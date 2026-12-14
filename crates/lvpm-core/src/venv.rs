//! A project's own package tree — the LabVIEW counterpart of a virtualenv.
//!
//! `.lv-venv/` by default is an LVAddons *location*: one addon per
//! package, each mirroring the LabVIEW install dir under `<pkg>/1/`. A LabVIEW
//! started with `LVAddons.AdditionalLocations` pointing here overlays them onto
//! its own tree, so a package in the venv links exactly as it would from the
//! real `vi.lib` — `<vilib>`-relative, portable — while the installation stays
//! untouched. Starting that LabVIEW is [`crate::launch`]'s job; this module is
//! the binding on disk, and how a command finds the venv it means.
//!
//! No activation step. Like cargo and npm, a command run anywhere inside a
//! project uses that project's venv; `--project <DIR>` names one from outside,
//! and `--global` says the installation itself is meant.

use crate::events::{Event, EventSink};
use crate::manifest_edit;
use crate::paths;
use crate::project;
use crate::target::{self, LvTarget, Roots};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};

/// `LVAddons.AdditionalLocations` exists from LabVIEW 2024 Q1 on.
const MIN_LV: f64 = 24.0;

#[derive(Debug, Clone, Serialize)]
pub struct Venv {
    /// The repo root — where `lvpm.toml` lives.
    pub repo: PathBuf,
    /// The configured project directory, used as an LVAddons location.
    pub dir: PathBuf,
    /// The LabVIEW this venv's payload is saved for.
    pub target: LvTarget,
    /// The VI Server port a LabVIEW started on this venv listens on — its
    /// own, so the user's primary IDE on the default port is never mistaken
    /// for it.
    pub port: u16,
    /// The manifest file the venv was created from, relative to `repo`
    /// (`None`: `lvpm.toml`).
    #[serde(skip)]
    pub manifest: Option<PathBuf>,
}

/// What `venv create` pins. The payload is relinked and saved in this
/// LabVIEW's format, which is why it is a binding and not a preference: a
/// venv saved for 2026 must not receive files saved for 2025, or be opened by
/// a 2025 that cannot load it.
#[derive(Debug, Serialize, Deserialize)]
struct Binding {
    target_key: String,
    target_path: String,
    version: f64,
    bitness: u8,
    port: u16,
    created_at: u64,
    /// The manifest's file name, beside the venv; a binding without one means `lvpm.toml`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manifest: Option<PathBuf>,
}

/// The project manifest at `repo` that a binding names.
fn bound_manifest(repo: &Path, manifest: Option<&Path>) -> PathBuf {
    repo.join(manifest.unwrap_or(Path::new(project::FILE_NAME)))
}

pub(crate) fn binding_path(dir: &Path) -> PathBuf {
    dir.join("venv.json")
}

/// Where the binding lived before packages moved to `packages/` and the
/// venv's state out of `.lvpm/`.
fn legacy_binding_path(dir: &Path) -> PathBuf {
    dir.join(".lvpm").join("venv.json")
}

/// A venv of the old layout is found, so a command names it, but not used:
/// its packages sit where LabVIEW no longer looks.
fn reject_legacy(dir: &Path) -> Result<()> {
    ensure!(
        !legacy_binding_path(dir).exists(),
        "{} uses the old venv layout; close its LabVIEW, then run `lvpm venv remove` and `lvpm venv create`, followed by `lvpm install`",
        dir.display()
    );
    Ok(())
}

/// The staging folder of the venv at `dir`: see [`Venv::staging_dir`].
pub fn staging_of(dir: &Path) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_os_string();
    name.push(".staging");
    dir.with_file_name(name)
}

impl Venv {
    /// The project manifest this venv belongs to.
    pub fn manifest_path(&self) -> PathBuf {
        bound_manifest(&self.repo, self.manifest.as_deref())
    }

    /// Roots for installing one package: its own addon under the venv.
    pub fn roots_for_pkg(&self, pkg: &str) -> Result<Roots> {
        // The name becomes a directory LabVIEW enumerates;
        ensure!(
            crate::community::installable_name(pkg)
                && pkg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-&".contains(c)),
            "package name {pkg:?} cannot be an addon folder name"
        );
        ensure!(
            !pkg.eq_ignore_ascii_case(crate::palette::ADDON_NAME),
            "package name {pkg:?} is reserved for lvpm's merged palette addon"
        );
        Ok(Roots::project(&self.dir, &self.target, pkg))
    }

    /// The LVAddons location: one addon per package, `<pkg>/1`.
    pub fn packages_dir(&self) -> PathBuf {
        self.dir.join("packages")
    }

    /// Roots for what reads the store or removes from it.
    pub fn store(&self) -> Roots {
        Roots::project_store(&self.dir, &self.target)
    }

    /// Where an install stages a package before it moves in: the venv folder's
    /// sibling (`.lv-venv.staging`). LabVIEW loads every folder under the venv
    /// as an addon, and a sibling is on the same volume, so the move is a rename.
    pub fn staging_dir(&self) -> PathBuf {
        staging_of(&self.dir)
    }

    /// The ini a LabVIEW on this venv is started with.
    pub(crate) fn ini_path(&self) -> PathBuf {
        self.dir.join("labview.ini")
    }

    /// The compiled-object cache of a LabVIEW on this venv. Its own, because
    /// the shared one is a single SQLite file: a second instance on it gets
    /// SQLITE_BUSY on every insert, and the venv's compiled code would mix
    /// with the primary IDE's.
    pub(crate) fn objcache_dir(&self) -> PathBuf {
        self.dir.join("objcache")
    }

    /// The `LabVIEW Data` folder of a LabVIEW on this venv — autosave,
    /// `ExtraVILib`, probes, crash reports — so one instance never offers to
    /// recover another's files. Fresh: the user's own customisations there
    /// (icon templates, right-click plugins) are not carried over.
    pub(crate) fn data_dir(&self) -> PathBuf {
        self.dir.join("data")
    }

    /// `TEMP`/`TMP` of a LabVIEW on this venv. LabVIEW names its log after
    /// version and user only (`LabVIEW_64_<ver>_<user>_cur.txt`), so two
    /// instances on the shared `%TEMP%` would write into the same file.
    pub(crate) fn temp_dir(&self) -> PathBuf {
        self.dir.join("temp")
    }

    /// The process id of the LabVIEW lvpm last started on this venv.
    pub(crate) fn pid_path(&self) -> PathBuf {
        self.dir.join("labview.pid")
    }
}

/// What the nearest project at or above a directory amounts to.
pub enum Found {
    /// A repo with a created venv.
    Venv(PathBuf),
    /// A repo with an `lvpm.toml` and no venv — set up, or not, is the
    /// caller's call: an error on a developer's machine, the machine itself
    /// on a headless one.
    ManifestOnly(PathBuf),
    /// Not inside a project at all.
    Nothing,
}

/// Walk up from `cwd` to the first venv or manifest, whichever comes first.
/// `venv_dir` is the configured venv directory, relative to a project.
pub fn probe(cwd: &Path, venv_dir: &Path) -> Found {
    for dir in cwd.ancestors() {
        let venv = dir.join(venv_dir);
        if binding_path(&venv).is_file() || legacy_binding_path(&venv).is_file() {
            return Found::Venv(dir.to_path_buf());
        }
        if dir.join(project::FILE_NAME).is_file() {
            return Found::ManifestOnly(dir.to_path_buf());
        }
    }
    Found::Nothing
}

/// The repo whose venv a command run from `cwd` means: the nearest ancestor
/// holding a created venv. An `lvpm.toml` with no venv beside it is an error
/// rather than a fall-through to the installation — installing globally when
/// the user believes they are installing into a project is the one outcome
/// that must never happen quietly.
pub(crate) fn locate(cwd: &Path, venv_dir: &Path) -> Result<Option<PathBuf>> {
    match probe(cwd, venv_dir) {
        Found::Venv(dir) => Ok(Some(dir)),
        Found::ManifestOnly(dir) => bail!(
            "{} has a {} but no venv\n\
             `lvpm sync` creates one and installs into it, `lvpm venv create` makes one with options; --global installs into the LabVIEW installation itself",
            dir.display(),
            project::FILE_NAME
        ),
        Found::Nothing => Ok(None),
    }
}

/// The venv a command means, if any: `--project` names the repo outright,
/// otherwise it is looked up from `cwd`. `targets` are the LabVIEW
/// installations detected on this machine.
pub fn find(
    project: Option<&Path>,
    cwd: &Path,
    venv_dir: &Path,
    targets: &[LvTarget],
) -> Result<Option<Venv>> {
    find_inner(project, cwd, venv_dir, targets, false)
}

/// [`find`] for `venv remove`, which also takes a venv of the old layout.
pub fn find_for_removal(
    project: Option<&Path>,
    cwd: &Path,
    venv_dir: &Path,
    targets: &[LvTarget],
) -> Result<Option<Venv>> {
    find_inner(project, cwd, venv_dir, targets, true)
}

fn find_inner(
    project: Option<&Path>,
    cwd: &Path,
    venv_dir: &Path,
    targets: &[LvTarget],
    legacy: bool,
) -> Result<Option<Venv>> {
    match project {
        Some(repo) => load_inner(repo, venv_dir, targets, legacy).map(Some),
        None => match locate(cwd, venv_dir)? {
            Some(repo) => load_inner(&repo, venv_dir, targets, legacy).map(Some),
            None => Ok(None),
        },
    }
}

/// Read a venv's binding and find the LabVIEW it names among `targets`. `repo`
/// is an absolute path: the caller took it from the directory the command ran in.
pub(crate) fn load(repo: &Path, venv_dir: &Path, targets: &[LvTarget]) -> Result<Venv> {
    load_inner(repo, venv_dir, targets, false)
}

fn load_inner(repo: &Path, venv_dir: &Path, targets: &[LvTarget], legacy: bool) -> Result<Venv> {
    let repo = paths::clean(repo);
    let dir = repo.join(venv_dir);
    let b = match legacy && legacy_binding_path(&dir).is_file() {
        true => read_binding_at(&repo, &legacy_binding_path(&dir))?,
        false => read_binding(&repo, &dir)?,
    };

    let target = targets
        .iter()
        .find(|t| t.key() == b.target_key && t.path == Path::new(&b.target_path))
        .cloned()
        .ok_or_else(|| {
            anyhow!(
                "this venv is bound to {} at {}, which is not installed here\n\
                 `lvpm venv remove`, then `lvpm venv create` binds it to what is",
                b.target_key,
                b.target_path
            )
        })?;
    Ok(Venv {
        repo,
        dir,
        target,
        port: b.port,
        manifest: b.manifest,
    })
}

/// The binding file of the venv at `dir`, in the repo `repo`.
fn read_binding(repo: &Path, dir: &Path) -> Result<Binding> {
    reject_legacy(dir)?;
    read_binding_at(repo, &binding_path(dir))
}

fn read_binding_at(repo: &Path, bp: &Path) -> Result<Binding> {
    let text = std::fs::read_to_string(bp).with_context(|| {
        format!(
            "no venv in {} — `lvpm venv create` makes one",
            repo.display()
        )
    })?;
    let b: Binding =
        serde_json::from_str(&text).with_context(|| format!("reading {}", bp.display()))?;
    // A bare file name: the binding must not point the manifest outside the repo.
    if let Some(name) = &b.manifest {
        ensure!(
            name.components().count() == 1
                && matches!(
                    name.components().next(),
                    Some(std::path::Component::Normal(_))
                ),
            "invalid manifest file name {} in {}",
            name.display(),
            bp.display()
        );
    }
    Ok(b)
}

/// What a venv's binding says, taken as it is: the LabVIEW it names is not
/// looked for among the installations of this machine, so a venv bound to one
/// that is not here can still be read. Nothing is started or detected.
#[derive(Debug, Clone)]
pub struct Bound {
    /// The repo root — where `lvpm.toml` lives.
    pub repo: PathBuf,
    /// The venv folder.
    pub dir: PathBuf,
    /// The installation the venv was bound to, as stored.
    pub target: LvTarget,
    /// The manifest the venv was created from.
    pub manifest: PathBuf,
}

impl Bound {
    /// Roots for what reads the store, as [`Venv::store`] does.
    pub fn store(&self) -> Roots {
        Roots::project_store(&self.dir, &self.target)
    }
}

/// The venv of `repo` named by its binding, with no requirement that the
/// LabVIEW it is bound to is installed here.
pub fn binding(repo: &Path, venv_dir: &Path) -> Result<Bound> {
    let repo = paths::clean(repo);
    let dir = repo.join(venv_dir);
    let b = read_binding(&repo, &dir)?;
    Ok(Bound {
        manifest: bound_manifest(&repo, b.manifest.as_deref()),
        repo,
        dir,
        target: LvTarget {
            version: b.version,
            bitness: b.bitness,
            path: PathBuf::from(b.target_path),
        },
    })
}

/// Create the venv directory `venv_dir` names for the project at or above `start` (or at `start`
/// itself, with a manifest skeleton, when there is none) and bind it to one of
/// the `targets`: `labview_version` if given, else the manifest's own — which is
/// the project's *minimum*, so a newer IDE may be chosen over it, never an
/// older one. Installs nothing; that is `lvpm install`. `start` is an absolute
/// path: the caller took it from the directory the command ran in. An explicit
/// `manifest` (already read) places the venv beside it instead.
pub fn create(
    start: &Path,
    labview_version: Option<&str>,
    manifest: Option<(PathBuf, project::Project)>,
    venv_dir: &Path,
    targets: &[LvTarget],
    sink: &dyn EventSink,
) -> Result<Venv> {
    let start = paths::clean(start);
    let (repo, manifest_path, proj) = match manifest {
        Some((path, proj)) => {
            let repo = path.parent().map(Path::to_path_buf).unwrap_or(start);
            (repo, path, Some(proj))
        }
        None => {
            let repo = match project::find_manifest(&start) {
                Some(m) => m.parent().map(Path::to_path_buf).unwrap_or(start),
                None => start,
            };
            let path = repo.join(project::FILE_NAME);
            let proj = match path.is_file() {
                true => Some(project::read(&path)?),
                false => None,
            };
            (repo, path, proj)
        }
    };
    let dir = repo.join(venv_dir);
    reject_legacy(&dir)?;
    if binding_path(&dir).is_file() {
        bail!(
            "{} already has a venv — `lvpm venv remove` first to bind it afresh",
            repo.display()
        );
    }

    let min_lv = proj.as_ref().and_then(|p| p.labview.as_deref());
    // Read before anything is chosen, so a `labview` that is no year is refused
    // whichever way the installation is picked.
    let min_year = min_lv.map(project::labview_year).transpose()?;

    ensure!(!targets.is_empty(), "no LabVIEW installations detected");
    let target =
        target::select_for_project(targets, labview_version, min_year)?.ok_or_else(|| {
            anyhow!(
                "which LabVIEW? pass --labview-version <YYYY>, or set {} in {}\n\
                 hint: `lvpm targets` lists what is installed",
                match crate::vipm_interop::is_toml(&manifest_path) {
                    true => "labview-version",
                    false => "labview",
                },
                manifest_path.display()
            )
        })?;
    ensure!(
        target.version >= MIN_LV,
        "{} cannot mount a venv: LVAddons.AdditionalLocations needs LabVIEW 2024 Q1 or later",
        target.label()
    );

    // Recorded only when it is not `lvpm.toml`, which a binding without one means.
    let manifest = manifest_path
        .file_name()
        .filter(|n| *n != project::FILE_NAME)
        .map(PathBuf::from);
    // A project that has no manifest yet gets one, pinned to the LabVIEW it
    // was just bound to — that is what the minimum means from here on.
    if proj.is_none() {
        let skeleton = manifest_edit::skeleton(
            &manifest_edit::folder_name(&repo),
            None,
            Some(target.year()),
        );
        manifest_edit::create_file(&manifest_path, &skeleton)
            .with_context(|| format!("writing {}", manifest_path.display()))?;
        sink.emit(Event::VenvManifestWritten {
            path: manifest_path,
        });
    }

    // A failure below must not leave a half-made venv for the next run to trip on.
    // symlink_metadata: a dangling link is still something that was there before.
    let made_here = std::fs::symlink_metadata(&dir).is_err();
    let dir_for_cleanup = dir.clone();
    let write = || -> Result<Venv> {
        std::fs::create_dir_all(dir.join("packages"))
            .with_context(|| format!("creating {}", dir.display()))?;
        // The payload is disposable and machine-bound: the manifests inside hold
        // absolute paths. Self-ignoring, the way cargo's `target/` is.
        std::fs::write(dir.join(".gitignore"), "*\n")?;
        let port = free_port(&dir)?;
        let b = Binding {
            target_key: target.key(),
            target_path: target.path.to_string_lossy().into_owned(),
            version: target.version,
            bitness: target.bitness,
            port,
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            manifest: manifest.clone(),
        };
        let v = Venv {
            repo,
            dir,
            target,
            port,
            manifest,
        };
        // The venv's own ini is copied from the target's at its first LabVIEW
        // start (`launch::write_ini`), not here, so a venv can be bound to an
        // installation whose ini nobody has written yet.
        std::fs::write(binding_path(&v.dir), serde_json::to_string_pretty(&b)?)?;
        Ok(v)
    };
    write().inspect_err(|_| {
        if made_here {
            let _ = std::fs::remove_dir_all(&dir_for_cleanup);
        }
    })
}

/// Delete the venv — payload, store, binding, all of it.
///
/// Core asks nothing: the front end asks, and says so with `confirmed`. A
/// venv that was not confirmed is left as it is.
pub fn remove(v: &Venv, confirmed: bool, sink: &dyn EventSink) -> Result<()> {
    ensure!(confirmed, "not removed");
    std::fs::remove_dir_all(&v.dir).with_context(|| {
        let mut why = format!("removing {}", v.dir.display());
        if crate::launch::is_listening(v.port) {
            why.push_str(
                " — a LabVIEW is running on this venv and holds files open; close it first",
            );
        }
        why
    })?;
    sink.emit(Event::VenvRemoved { dir: v.dir.clone() });
    Ok(())
}

/// Where a venv's VI Server port search starts: a hash of the venv's path into
/// 3400–3999, clear of the 33xx LabVIEW's own defaults use. The port the venv
/// stores is [`free_port`]'s pick from here, since Windows reserves blocks of
/// ports anew at each boot and a LabVIEW told to listen on one never starts
/// VI Server.
pub(crate) fn port_for(dir: &Path) -> u16 {
    let key = dir.to_string_lossy().to_lowercase().replace('\\', "/");
    // FNV-1a, 64-bit — small, dependency-free, and good enough to spread a
    // handful of repo paths across six hundred ports.
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FIRST_PORT + (h % PORT_RANGE as u64) as u16
}

const FIRST_PORT: u16 = 3400;
const PORT_RANGE: u16 = 600;

/// The first port from `start` on, through the venv range and round to its
/// start, that `bindable` accepts.
fn pick_port(start: u16, bindable: &dyn Fn(u16) -> bool) -> Option<u16> {
    (0..PORT_RANGE)
        .map(|i| FIRST_PORT + (start - FIRST_PORT + i) % PORT_RANGE)
        .find(|&p| bindable(p))
}

/// Whether this process could listen on `port`. Loopback only: a wildcard bind
/// would raise a firewall prompt, and a reserved port refuses either.
fn binds(port: u16) -> bool {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok()
}

/// A port for `dir`'s venv that nothing holds and Windows has not reserved: the
/// hashed one if it can be, else the next in range, else one the OS assigns.
fn free_port(dir: &Path) -> Result<u16> {
    let free = |p| binds(p) && !crate::launch::is_listening(p);
    match pick_port(port_for(dir), &free) {
        Some(p) => Ok(p),
        None => Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port()),
    }
}

/// The venv with a port LabVIEW can listen on, moved and saved if the stored one
/// became reserved since. A port a LabVIEW already listens on is kept. Called
/// only before a LabVIEW is started or contacted: reading a venv changes nothing.
pub fn ensure_port(v: &Venv, sink: &dyn EventSink) -> Result<Venv> {
    let keep = binds(v.port) || crate::launch::is_listening(v.port);
    repair_port(v, keep, || free_port(&v.dir), sink)
}

fn repair_port(
    v: &Venv,
    keep: bool,
    next: impl FnOnce() -> Result<u16>,
    sink: &dyn EventSink,
) -> Result<Venv> {
    if keep {
        return Ok(v.clone());
    }
    let to = next()?;
    let bp = binding_path(&v.dir);
    let mut b: Binding = serde_json::from_str(&std::fs::read_to_string(&bp)?)
        .with_context(|| format!("reading {}", bp.display()))?;
    b.port = to;
    // Staged and renamed: a reader racing the repair sees the old or new binding, never half.
    let staged = bp.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&staged, serde_json::to_string_pretty(&b)?)
        .and_then(|()| std::fs::rename(&staged, &bp))
        .inspect_err(|_| {
            std::fs::remove_file(&staged).ok();
        })
        .with_context(|| format!("writing {}", bp.display()))?;
    sink.emit(Event::VenvPortMoved { from: v.port, to });
    Ok(Venv {
        port: to,
        ..v.clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config;
    use crate::events::NullSink;

    fn labview_2026() -> LvTarget {
        LvTarget {
            version: 26.3,
            bitness: 64,
            path: PathBuf::from("LabVIEW 2026"),
        }
    }

    fn scratch_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lvpm-venv-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A package name becomes the addon folder: `&` is allowed (real package
    /// names carry it), anything that walks out of `packages/` is not.
    #[test]
    fn addon_folder_names_allow_ampersand_and_refuse_paths() {
        let dir = PathBuf::from("venv");
        let v = Venv {
            repo: PathBuf::from("repo"),
            dir: dir.clone(),
            target: labview_2026(),
            port: 3363,
            manifest: None,
        };
        for pkg in ["", ".", "..", "../pkg", r"..\pkg", "/pkg", r"C:\pkg"] {
            assert!(v.roots_for_pkg(pkg).is_err(), "{pkg:?}");
        }
        for pkg in ["pkg", "pkg&extra"] {
            assert!(v.roots_for_pkg(pkg).is_ok(), "{pkg:?}");
        }
    }

    #[test]
    fn port_is_stable_in_range_and_indifferent_to_case_and_slashes() {
        let a = port_for(Path::new(r"C:\Git\Repo\.lv-venv"));
        assert_eq!(a, port_for(Path::new("c:/git/repo/.lv-venv")));
        assert!((3400..4000).contains(&a));
        assert_ne!(a, port_for(Path::new(r"C:\Git\Other\.lv-venv")));
    }

    #[test]
    fn a_port_is_picked_from_the_hash_on_skipping_what_cannot_be_bound_and_wrapping() {
        assert_eq!(pick_port(3412, &|_| true), Some(3412));
        assert_eq!(
            pick_port(3412, &|p| !(3412..=3417).contains(&p)),
            Some(3418)
        );
        assert_eq!(pick_port(3999, &|p| p != 3999), Some(3400));
        assert_eq!(pick_port(3412, &|_| false), None);
    }

    #[test]
    fn a_stored_port_that_became_reserved_is_moved_saved_and_reported_and_a_good_one_kept() {
        use crate::ops::testing::Recorded;
        let root = scratch_dir("port-move");
        let v = create(
            &root,
            Some("2026"),
            None,
            Path::new(".lv-venv"),
            &[labview_2026()],
            &NullSink,
        )
        .unwrap();
        let sink = Recorded::default();

        let kept = repair_port(&v, true, || panic!("not asked for a new port"), &sink).unwrap();
        assert_eq!(kept.port, v.port);
        assert!(sink.events().is_empty());

        let to = if v.port == 3999 { 3400 } else { v.port + 1 };
        let moved = repair_port(&v, false, || Ok(to), &sink).unwrap();
        assert_eq!(moved.port, to);
        let found = load(&root, Path::new(".lv-venv"), &[labview_2026()]).unwrap();
        assert_eq!(found.port, to, "the binding file has the new port");
        assert!(matches!(
            sink.events()[..],
            [Event::VenvPortMoved { from, to: t }] if from == v.port && t == to
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_binding_is_read_without_the_labview_it_names_being_installed() {
        let repo = scratch_dir("binding");
        let venv_dir = Path::new(".lv-venv");
        let why = binding(&repo, venv_dir).unwrap_err();
        assert!(format!("{why:#}").contains("no venv in"), "{why:#}");

        let made = create(
            &repo,
            Some("2026"),
            None,
            venv_dir,
            &[labview_2026()],
            &NullSink,
        );
        let v = made.unwrap();
        // `load` wants the installation; `binding` does not.
        assert!(load(&repo, venv_dir, &[]).is_err());
        let bound = binding(&repo, venv_dir).unwrap();
        assert_eq!(bound.repo, repo);
        assert_eq!(bound.dir, v.dir);
        assert_eq!(bound.target.path, labview_2026().path);
        assert_eq!(bound.target.year(), 2026);
        assert_eq!(bound.target.bitness, 64);
        assert_eq!(bound.store().store_dir(), v.store().store_dir());
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn a_venv_of_the_old_layout_is_refused_except_for_its_removal() {
        let repo = scratch_dir("legacy");
        let venv_dir = Path::new(".lv-venv");
        let targets = [labview_2026()];
        let v = create(&repo, Some("2026"), None, venv_dir, &targets, &NullSink).unwrap();
        assert!(v.packages_dir().is_dir());
        let legacy = legacy_binding_path(&v.dir);
        std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
        std::fs::rename(binding_path(&v.dir), &legacy).unwrap();

        let why = find(None, &repo, venv_dir, &targets).unwrap_err();
        assert!(format!("{why:#}").contains("old venv layout"), "{why:#}");
        let why = create(&repo, Some("2026"), None, venv_dir, &targets, &NullSink).unwrap_err();
        assert!(format!("{why:#}").contains("old venv layout"), "{why:#}");
        let found = find_for_removal(None, &repo, venv_dir, &targets).unwrap();
        assert_eq!(found.map(|f| f.dir), Some(v.dir));
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn locate_walks_up_to_a_created_venv_and_refuses_a_bare_manifest() {
        let root = scratch_dir("locate");
        let repo = root.join("repo");
        let deep = repo.join("src").join("deep");
        std::fs::create_dir_all(&deep).unwrap();

        // Neither manifest nor venv anywhere above: not a project.
        let venv_dir = Path::new(config::DEFAULT_VENV_DIR);
        assert!(locate(&deep, venv_dir).unwrap().is_none());

        // A manifest with no venv is a project that has not been set up —
        // an error, never a silent fall-through to the global install. The
        // probe underneath still names the repo, for the headless case.
        std::fs::write(repo.join(project::FILE_NAME), "[project]\n").unwrap();
        assert!(locate(&deep, venv_dir).is_err());
        assert!(matches!(probe(&deep, venv_dir), Found::ManifestOnly(ref d) if d == &repo));

        // Once created, found from anywhere below.
        let created = repo.join(venv_dir);
        std::fs::create_dir_all(&created).unwrap();
        std::fs::write(binding_path(&created), "{}").unwrap();
        assert_eq!(
            locate(&deep, venv_dir).unwrap().as_deref(),
            Some(repo.as_path())
        );
        assert_eq!(
            locate(&repo, venv_dir).unwrap().as_deref(),
            Some(repo.as_path())
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_venv_is_refused_for_a_manifest_labview_that_is_no_year_or_newer_than_the_installation() {
        for (labview, said) in [
            ("soon", "not a minimum LabVIEW year"),
            ("2030", "is older than"),
        ] {
            let repo = scratch_dir(&format!("minimum-{labview}"));
            std::fs::write(
                repo.join(project::FILE_NAME),
                format!("[project]\nlabview = \">={labview}\"\n"),
            )
            .unwrap();
            let why = create(
                &repo,
                Some("2026"),
                None,
                Path::new(".lv-venv"),
                &[labview_2026()],
                &NullSink,
            )
            .unwrap_err();
            let why = format!("{why:#}");
            assert!(why.contains(said), "{labview}: {why}");
            assert!(!repo.join(".lv-venv").exists());
            let _ = std::fs::remove_dir_all(&repo);
        }
    }

    #[test]
    fn create_uses_the_venv_directory_and_installations_it_is_given() {
        let repo = scratch_dir("create");
        let targets = [labview_2026()];

        let v = create(
            &repo,
            Some("2026"),
            None,
            Path::new(".given-venv"),
            &targets,
            &NullSink,
        )
        .unwrap();
        assert_eq!(v.dir, repo.join(".given-venv"));
        assert_eq!(v.target.path, labview_2026().path);
        assert!(binding_path(&v.dir).is_file());
        // Found again through the same two inputs, and no others.
        let found = find(None, &repo, Path::new(".given-venv"), &targets).unwrap();
        assert_eq!(found.unwrap().dir, v.dir);

        let none = scratch_dir("create-none");
        let why = create(&none, Some("2026"), None, Path::new(".v"), &[], &NullSink).unwrap_err();
        assert_eq!(why.to_string(), "no LabVIEW installations detected");
        assert!(!none.join(".v").exists());

        let _ = std::fs::remove_dir_all(&repo);
        let _ = std::fs::remove_dir_all(&none);
    }

    #[test]
    fn the_binding_names_the_manifest_and_refuses_one_outside_the_repo() {
        let repo = scratch_dir("bound-manifest");
        let targets = [labview_2026()];
        let v = create(
            &repo,
            Some("2026"),
            None,
            Path::new(".v"),
            &targets,
            &NullSink,
        )
        .unwrap();
        assert_eq!(v.manifest_path(), repo.join(project::FILE_NAME));

        let bp = binding_path(&v.dir);
        let mut b: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&bp).unwrap()).unwrap();
        for (name, ok) in [
            ("vipm.toml", true),
            ("../x.toml", false),
            ("sub/x.toml", false),
        ] {
            b["manifest"] = name.into();
            std::fs::write(&bp, b.to_string()).unwrap();
            match load(&repo, Path::new(".v"), &targets) {
                Ok(v) => assert!(ok && v.manifest_path() == repo.join(name), "{name}"),
                Err(e) => assert!(
                    !ok && e.to_string().contains("invalid manifest"),
                    "{name}: {e:#}"
                ),
            }
        }
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn environment_paths_and_package_names_are_scoped_to_the_new_layout() {
        let dir = scratch_dir("paths");
        let target = LvTarget {
            version: 26.3,
            bitness: 64,
            path: dir.join("LabVIEW"),
        };
        let v = Venv {
            repo: dir.clone(),
            dir: dir.clone(),
            target,
            port: 3456,
            manifest: None,
        };
        assert_eq!(v.packages_dir(), dir.join("packages"));
        assert_eq!(v.ini_path(), dir.join("labview.ini"));
        assert_eq!(v.objcache_dir(), dir.join("objcache"));
        assert_eq!(v.data_dir(), dir.join("data"));
        assert_eq!(v.temp_dir(), dir.join("temp"));
        assert_eq!(v.pid_path(), dir.join("labview.pid"));
        // Refused names: addon_folder_names_allow_ampersand_and_refuse_paths.
        for pkg in ["pkg", "pkg&extra"] {
            assert_eq!(
                v.roots_for_pkg(pkg).unwrap().application,
                dir.join("packages").join(pkg).join("1")
            );
        }

        std::fs::write(v.ini_path(), "[LabVIEW]\ncustom=True\n").unwrap();
        crate::launch::write_ini(&v, &[], true).unwrap();
        let ini = std::fs::read_to_string(v.ini_path()).unwrap();
        let location = v.packages_dir().to_string_lossy().into_owned();
        let location = if location.contains(' ') {
            format!("\"{location}\"")
        } else {
            location
        };
        assert!(
            ini.lines()
                .any(|line| line == format!("LVAddons.AdditionalLocations={location}")),
            "{ini}"
        );
        assert!(ini.contains("custom=True"));
        assert!(v.packages_dir().is_dir());
        assert!(!dir.join(".lvpm").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
