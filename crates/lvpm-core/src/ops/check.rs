//! `check`: every VI under a folder, read as bytes, and each link in its linker
//! tables that leads to a file that is not there. The installation a venv is
//! bound to is a folder to look in, never a program to run.
//!
//! A link is looked for where LabVIEW would look. A relative one is stored
//! relative to the VI file itself, so its first `Up` leaves the file. A
//! `<vilib>`, `<userlib>` or `<instrlib>` one is looked for in the bound
//! installation first, then in each venv package's `1/` tree. Existence is
//! also searched under `Targets/**/vi.lib` below the bound installation for
//! FPGA and RT target libraries. Discovery never crosses into another
//! LabVIEW installation.
//! what the file system says, or, for a link inside a file, that the file is
//! there: an `.llb` has to list the member. An absolute link to a file that is
//! not on this machine is counted, not reported, and so is one lvpm will not
//! follow: a network path, or a name that would leave the folder it is under.
//!
//! A file that a venv install record lists belongs to that package, and a VI
//! may link into it only if the manifest names the package in a table the VI
//! may draw on. A file the bound installation holds is LabVIEW's own, since it
//! is looked for first, and so is one that no record lists.

use crate::errors::{Cancelled, CheckError};
use crate::linker::{self, Component, Kind, LinkPath, LinkerError, ViFacts};
use crate::manifest_edit::DependencyTable;
use crate::ops::OpEnv;
use crate::project::{Project, same_name};
use crate::venv::{self, Bound, Found};
use crate::{distribution, install, lvlib, paths, project, target};
use anyhow::{Context, Result, anyhow};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// One rule a VI breaks. Declared in the order the rules are listed in, which
/// is the order findings are sorted in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Problem {
    /// The file is not an RSRC container: text, a git-LFS pointer, a cut-short
    /// copy.
    NotResource,
    /// A linker table cannot be read: `block` is its four-character name and
    /// `offset` the file byte where the section or record that failed starts.
    Unreadable { block: &'static str, offset: usize },
    /// The VI was saved in a newer LabVIEW (`saved`, a year) than the
    /// project's minimum (`minimum`).
    TooNew { saved: u32, minimum: u32 },
    /// The VI keeps its compiled code in the file, not apart from the source.
    NotSeparated,
    /// A link to a file that is not there. `link` is shown as stored for a
    /// symbolic root (`<vilib>/x.vi`), and otherwise as the resolved path
    /// relative to the project root, with `/`.
    NotFound { link: String },
    /// A link into `package`, which the venv holds, that the manifest does not
    /// let the VI use: `only_in` is the table that names it, if one does (a
    /// library member may draw on `[dependencies]` only). `link` is as in
    /// `NotFound`.
    Undeclared {
        link: String,
        package: String,
        only_in: Option<DependencyTable>,
    },
}

/// A VI and a rule it breaks.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    /// The VI, relative to the project root, with `/`.
    pub vi: String,
    pub problem: Problem,
}

/// Why links were not looked for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Unchecked {
    /// A link into `folder` of the bound installation, which is not on this
    /// machine at `installation`, and no package holds the file.
    NoInstallation {
        folder: &'static str,
        installation: PathBuf,
    },
    /// A symbolic root lvpm does not resolve, as written: `<resource>`.
    Root(String),
    /// An absolute path to a file that is not on this machine: LabVIEW saves
    /// the path the file had where the VI was saved, and looks for the file by
    /// name when it loads the VI.
    Absolute,
    /// A path lvpm does not look for, since it could lead to another machine
    /// or out of the folder it names: a UNC or unknown path kind, an absolute
    /// path with no drive or root, or a name that is empty, `.`, `..`, or holds
    /// a separator, `:` or NUL.
    Unfollowed,
}

/// What a check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    /// How many VIs were read, readable or not.
    pub vis: usize,
    /// How many links were not looked for, for each cause.
    pub not_checked: BTreeMap<Unchecked, usize>,
    /// Whether the manifest names a LabVIEW to compare save versions with.
    pub saves_checked: bool,
    /// Sorted by VI, then rule, then link; each once.
    pub findings: Vec<Finding>,
}

impl Checked {
    /// All the links that were not looked for, whatever the cause.
    pub fn not_checked_total(&self) -> usize {
        self.not_checked.values().sum()
    }

    /// Whether no VI broke a rule.
    pub fn passed(&self) -> bool {
        self.findings.is_empty()
    }
}

/// What a check of the library `[distribution]` names found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library {
    /// The check of the library's members.
    pub checked: Checked,
    /// The `[dependencies]` no member links into, in manifest order.
    pub unused: Vec<String>,
}

/// [`check`] for the library's members only, and which of the declared
/// dependencies none of them uses.
pub fn check_library(env: &OpEnv) -> Result<Library, CheckError> {
    run(env, None, Scope::Members)
}

/// Read every `.vi .vit .vim .ctl .ctt` under `dir` (the project root when None; a
/// relative one is taken from the directory the command ran in) and say which
/// links lead nowhere. Findings are a result, not an error.
pub fn check(env: &OpEnv, dir: Option<&Path>) -> Result<Checked, CheckError> {
    Ok(run(env, dir, Scope::All)?.checked)
}

/// Which of the VIs under the folder a check reads.
#[derive(Clone, Copy)]
enum Scope {
    All,
    /// Only the members of the library `[distribution]` names, read where the
    /// library lists them: a build packages those, wherever they are.
    Members,
}

/// [`check`] and [`check_library`]: the check of the VIs in `scope`, and the
/// `[dependencies]` none of them links into.
fn run(env: &OpEnv, dir: Option<&Path>, scope: Scope) -> Result<Library, CheckError> {
    let repo = match &env.flags.project {
        Some(repo) => env.cwd.join(repo),
        None => match scope {
            Scope::All => venv::locate(&env.cwd, &env.config.venv_dir)?,
            // With no venv the binding check below says so.
            Scope::Members => match venv::probe(&env.cwd, &env.config.venv_dir) {
                Found::Venv(dir) | Found::ManifestOnly(dir) => Some(dir),
                Found::Nothing => None,
            },
        }
        .ok_or_else(|| {
            anyhow!(
                "no {} at or above {}",
                project::FILE_NAME,
                env.cwd.display()
            )
        })?,
    };
    // Every path below is taken from these two, so a `..` in either is
    // settled here, once: `join` and `shown` work on names, not on `..`.
    let repo = lexical(&repo);
    if !venv::binding_path(&repo.join(&env.config.venv_dir)).is_file() {
        return Err(CheckError::NoVenv(repo));
    }
    let bound = venv::binding(&repo, &env.config.venv_dir)?;
    env.check_bitness(&bound.target)?;
    let file = bound
        .manifest
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let (_, manifest) = env
        .manifest_for(None, Some(&bound.manifest))?
        .ok_or_else(|| anyhow!("no {file} in {}", bound.repo.display()))?;
    if matches!(scope, Scope::Members) && manifest.distribution.is_none() {
        return Err(
            anyhow!("no [distribution] in {file}: nothing says which VIs are the library").into(),
        );
    }
    let minimum = manifest
        .labview
        .as_deref()
        .map(project::labview_year)
        .transpose()
        .map_err(anyhow::Error::from)?;

    let start = dir.map_or_else(
        || bound.repo.clone(),
        |dir| lexical(&paths::resolve(&env.cwd, dir)),
    );
    if !start.is_dir() {
        return Err(CheckError::NoDir(dir.map_or(start, Path::to_path_buf)));
    }
    let members = members(&manifest, &bound.repo)?;
    let files: Vec<_> = match scope {
        Scope::All => {
            let mut files = Vec::new();
            let venv = [bound.dir.clone(), venv::staging_of(&bound.dir)];
            walk(&start, &venv, &mut files)?;
            let keys: HashSet<_> = members.iter().map(|file| key(file)).collect();
            (files.into_iter())
                .map(|file| {
                    let member = keys.contains(&key(&file));
                    (file, member)
                })
                .collect()
        }
        Scope::Members => (members.into_iter())
            .filter(|file| is_vi_file(file))
            .map(|file| (file, true))
            .collect(),
    };

    let search = Search::of(&bound)?;
    let mut seen = Seen::default();
    let mut checked = Checked {
        vis: files.len(),
        not_checked: BTreeMap::new(),
        saves_checked: minimum.is_some(),
        findings: Vec::new(),
    };
    for (file, member) in &files {
        if env.cancel.is_cancelled() {
            return Err(Cancelled.into());
        }
        let bytes = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
        let vi = shown(&bound.repo, file);
        let uses = Uses {
            project: &manifest,
            member: *member,
        };
        let broken = problems(
            &bytes,
            file,
            &search,
            &uses,
            &bound.repo,
            minimum,
            &mut seen,
        );
        checked
            .findings
            .extend(broken.into_iter().map(|problem| Finding {
                vi: vi.clone(),
                problem,
            }));
    }
    in_order(&mut checked.findings);
    let unused = unused(&manifest, &seen);
    checked.not_checked = seen.not_checked;
    Ok(Library { checked, unused })
}

/// What the links of the VIs read so far led to.
#[derive(Default)]
struct Seen {
    /// How many links were not looked for, for each cause.
    not_checked: BTreeMap<Unchecked, usize>,
    /// The packages a link led into.
    used: HashSet<String>,
}

/// The `[dependencies]` no link in `seen` led into, in manifest order.
fn unused(manifest: &Project, seen: &Seen) -> Vec<String> {
    // A link that was not looked for, whatever the cause, may lead into any package, so none is unused.
    if !seen.not_checked.is_empty() {
        return Vec::new();
    }
    // shortcut: a package loaded by path at run time has no link and is reported unused; a manifest opt-out would fix it if users ask.
    (manifest.dependencies.iter())
        .map(|(name, _)| name)
        .filter(|name| !seen.used.iter().any(|package| same_name(name, package)))
        .cloned()
        .collect()
}

/// The files of the library `[distribution]` names; none when the manifest has
/// no such table.
fn members(manifest: &Project, repo: &Path) -> Result<Vec<PathBuf>> {
    let Some(dist) = &manifest.distribution else {
        return Ok(Vec::new());
    };
    let library = repo.join(distribution::top_level_library(dist, repo)?);
    lvlib::members(&library)
}

/// A path as files are compared by: separators, `.` and `..` settled and, on
/// Windows, case folded, as the file system does.
fn key(path: &Path) -> PathBuf {
    let path = lexical(path);
    match cfg!(windows) {
        true => PathBuf::from(path.to_string_lossy().to_lowercase()),
        false => path,
    }
}

/// The one place the listing is put in order (VI, rule, link) and a repeat is
/// dropped.
fn in_order(findings: &mut Vec<Finding>) {
    findings.sort();
    findings.dedup();
}

/// `path` with `.` and `..` settled by name, as [`target::within`] does but
/// keeping case. A `..` that leads a relative path stays; one at a root goes.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if out
                    .components()
                    .all(|c| c == std::path::Component::ParentDir)
                {
                    out.push("..");
                } else {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The VIs, controls and templates under `dir`, in name order, leaving out the
/// venv and its staging folder, dot-names and links, which could lead out of
/// the project or round in a loop.
fn walk(dir: &Path, venv: &[PathBuf], out: &mut Vec<PathBuf>) -> Result<()> {
    // The type comes from the listing itself, so a link is never followed.
    let mut entries = std::fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .map(|entry| entry.and_then(|entry| Ok((entry.path(), entry.file_type()?))))
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    for (path, kind) in entries {
        let hidden = path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'));
        if hidden || kind.is_symlink() || venv.iter().any(|v| target::within(v, &path)) {
            continue;
        }
        if kind.is_dir() {
            walk(&path, venv, out)?;
        } else if is_vi_file(&path) {
            out.push(path);
        }
    }
    Ok(())
}

fn is_vi_file(path: &Path) -> bool {
    path.extension().is_some_and(|ext| {
        ["vi", "vit", "vim", "ctl", "ctt"]
            .contains(&ext.to_string_lossy().to_ascii_lowercase().as_str())
    })
}

/// What one VI's bytes break. A link that is looked for and not found is a
/// problem; one that cannot be looked for is counted in `seen`. `minimum`
/// is the oldest LabVIEW the project is for, when it says.
fn problems(
    bytes: &[u8],
    vi: &Path,
    search: &Search,
    uses: &Uses,
    repo: &Path,
    minimum: Option<u32>,
    seen: &mut Seen,
) -> Vec<Problem> {
    match ViFacts::read(bytes) {
        Ok(facts) => {
            let mut found = save_problems(&facts, minimum);
            found.extend(link_problems(&facts.links, vi, search, uses, repo, seen));
            found
        }
        // A header or directory that runs out is a cut-short file.
        Err(LinkerError::NotResource | LinkerError::Truncated { .. }) => {
            vec![Problem::NotResource]
        }
        Err(LinkerError::Unreadable { block, offset }) => {
            vec![Problem::Unreadable { block, offset }]
        }
    }
}

/// What the way a VI was saved breaks. A save too old to be a year (LabVIEW 8.x
/// and older) is not too new. A VI whose compiled-code flag cannot be read is
/// unreadable already, so it is neither separated nor not.
fn save_problems(facts: &ViFacts, minimum: Option<u32>) -> Vec<Problem> {
    let mut found = Vec::new();
    if let (Some(minimum), Some(saved)) = (minimum, facts.save_year)
        && saved > minimum
    {
        found.push(Problem::TooNew { saved, minimum });
    }
    if !facts.separate_compiled {
        found.push(Problem::NotSeparated);
    }
    found
}

fn link_problems(
    links: &[LinkPath],
    vi: &Path,
    search: &Search,
    uses: &Uses,
    repo: &Path,
    seen: &mut Seen,
) -> Vec<Problem> {
    let mut found = Vec::new();
    for link in links {
        match resolve(link, vi, search) {
            Resolved::File(file) => {
                let Some(package) = search.owner(&file) else {
                    seen.used.extend(search.shadowed(&file).map(str::to_string));
                    continue;
                };
                seen.used.insert(package.to_string());
                if let Some(only_in) = uses.barred(package) {
                    found.push(Problem::Undeclared {
                        link: shown_link(link, vi, repo),
                        package: package.to_string(),
                        only_in,
                    });
                }
            }
            Resolved::Skipped => {}
            Resolved::NotFound => found.push(Problem::NotFound {
                link: shown_link(link, vi, repo),
            }),
            Resolved::NotChecked(why) => *seen.not_checked.entry(why).or_default() += 1,
        }
    }
    found
}

/// Discover `vi.lib` roots under the bound installation's `Targets` tree.
/// This search never crosses into another LabVIEW installation.
fn target_library_roots(installation: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries = entries.filter_map(|entry| entry.ok()).collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.path());
        for entry in entries {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if path
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("vi.lib"))
                {
                    out.push(path);
                } else {
                    walk(&path, out);
                }
            }
        }
    }

    let targets = installation.join("Targets");
    let mut roots = Vec::new();
    walk(&targets, &mut roots);
    roots.sort();
    roots.dedup();
    roots
}

/// Where the places a symbolic link can lead are.
struct Search {
    /// The folder of the LabVIEW the venv is bound to.
    installation: PathBuf,
    /// Whether it is on this machine.
    present: bool,
    /// FPGA and RT `vi.lib` roots discovered below this installation's `Targets`.
    target_roots: Vec<PathBuf>,
    /// Each venv package's `<pkg>/1` tree, in name order.
    packages: Vec<PathBuf>,
    /// The package each file an install record lists belongs to, by [`key`].
    owners: HashMap<PathBuf, String>,
    /// The members of each `.llb` read so far, so each is read once a run.
    llbs: RefCell<HashMap<PathBuf, Vec<String>>>,
}

impl Search {
    fn of(bound: &Bound) -> Result<Search> {
        let mut packages = Vec::new();
        // A venv is not always made yet: its binding is, but `packages/` may be missing.
        let dir = bound.dir.join("packages");
        let entries = match std::fs::read_dir(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            read => read
                .with_context(|| format!("reading {}", dir.display()))?
                .collect::<std::io::Result<Vec<_>>>()?,
        };
        for entry in entries {
            let tree = entry.path().join("1");
            if tree.is_dir() {
                packages.push(tree);
            }
        }
        packages.sort();
        let mut owners = HashMap::new();
        for record in install::list_installed(&bound.store())? {
            for file in &record.files {
                owners.insert(key(Path::new(file)), record.name.clone());
            }
        }
        let target_roots = target_library_roots(&bound.target.path);
        Ok(Search {
            installation: bound.target.path.clone(),
            present: bound.target.path.is_dir(),
            target_roots,
            packages,
            owners,
            llbs: RefCell::default(),
        })
    }

    /// The package that owns `file`. A link inside a file (a member of an
    /// `.llb`, a class's control in its `.lvclass`) is owned by whoever owns
    /// that file, which is the one a record lists.
    fn owner(&self, file: &Path) -> Option<&str> {
        let owner = file
            .ancestors()
            .find_map(|path| self.owners.get(&key(path)));
        owner.map(String::as_str)
    }

    /// The packages that hold a copy of `file`, one of the installation's, which
    /// is looked for first: LabVIEW loads it and not theirs, but they are used.
    fn shadowed<'a>(&'a self, file: &'a Path) -> impl Iterator<Item = &'a str> {
        let below = file.strip_prefix(&self.installation).ok();
        (self.packages.iter()).filter_map(move |tree| self.owner(&tree.join(below?)))
    }
}

/// What the manifest lets one VI link into.
struct Uses<'a> {
    project: &'a Project,
    /// Whether the VI is a member of the distribution library, which is held to
    /// `[dependencies]`; any other VI (a test) may draw on every table.
    member: bool,
}

impl Uses<'_> {
    /// `None` when the VI may use `package`. Otherwise `Some(only_in)`: the
    /// first table that names it, if any does.
    fn barred(&self, package: &str) -> Option<Option<DependencyTable>> {
        let named: Vec<_> = (self.project.tables())
            .filter(|(_, lines)| lines.iter().any(|(name, _)| same_name(name, package)))
            .map(|(table, _)| table)
            .collect();
        let may =
            named.contains(&DependencyTable::Dependencies) || (!self.member && !named.is_empty());
        (!may).then(|| named.into_iter().next())
    }
}

/// Where a link leads. `File` is the path it resolved to; which package owns
/// that file is a separate lookup, [`Search::owner`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum Resolved {
    /// The file it names, or, inside a file, the path below that file.
    File(PathBuf),
    NotFound,
    /// It could not be looked for, and why.
    NotChecked(Unchecked),
    /// LabVIEW's "not a path": a subVI saved while missing. It names nothing.
    Skipped,
}

/// Where `link`, found in the VI file `vi`, leads.
fn resolve(link: &LinkPath, vi: &Path, search: &Search) -> Resolved {
    let found = |path: PathBuf| match search.exists(&path) {
        true => Resolved::File(path),
        false => Resolved::NotFound,
    };
    if link.kind != Kind::NotAPath && !followable(link) {
        return Resolved::NotChecked(Unchecked::Unfollowed);
    }
    match &link.kind {
        Kind::NotAPath => Resolved::Skipped,
        Kind::Other(_) => Resolved::NotChecked(Unchecked::Unfollowed),
        Kind::Relative => found(join(vi.to_path_buf(), &link.components)),
        // One that is not here was saved elsewhere; it is not a broken link.
        Kind::Absolute => match PathBuf::from(link.to_path_string()) {
            path if !path.is_absolute() => Resolved::NotChecked(Unchecked::Unfollowed),
            path => match found(path) {
                Resolved::NotFound => Resolved::NotChecked(Unchecked::Absolute),
                there => there,
            },
        },
        Kind::Symbolic(root) => {
            let Some(folder) = root.folder() else {
                return Resolved::NotChecked(Unchecked::Root(root.text().to_owned()));
            };
            let installation = join(search.installation.join(folder), &link.components);
            let held = search
                .exists(&installation)
                .then_some(installation)
                .or_else(|| {
                    (matches!(root, linker::Root::ViLib))
                        .then(|| {
                            search
                                .target_roots
                                .iter()
                                .map(|target| join(target.clone(), &link.components))
                                .find(|path| search.exists(path))
                        })
                        .flatten()
                })
                .or_else(|| {
                    search
                        .packages
                        .iter()
                        .map(|place| join(place.join(folder), &link.components))
                        .find(|path| search.exists(path))
                });
            match (held, search.present) {
                (Some(path), _) => Resolved::File(path),
                (None, true) => Resolved::NotFound,
                (None, false) => Resolved::NotChecked(Unchecked::NoInstallation {
                    folder,
                    installation: search.installation.clone(),
                }),
            }
        }
    }
}

/// Does every name of `link` stay in the folder it is under? Only a relative
/// path may go up.
fn followable(link: &LinkPath) -> bool {
    link.components.iter().all(|part| match part {
        Component::Up => link.kind == Kind::Relative,
        Component::Name(name) => {
            !matches!(name.as_str(), "" | "." | "..") && !name.contains(['/', '\\', ':', '\0'])
        }
    })
}

/// `base` with `parts` followed: an `Up` leaves the last name.
fn join(mut base: PathBuf, parts: &[Component]) -> PathBuf {
    for part in parts {
        match part {
            Component::Up => {
                base.pop();
            }
            Component::Name(name) => base.push(name),
        }
    }
    base
}

impl Search {
    /// Is there a file at `path`, or is `path` inside one? The nearest part of it
    /// that exists must be a file, not a folder: a link below a file leads into it,
    /// as `Logger.lvclass/Logger.ctl` does. An `.llb` has to list the member.
    fn exists(&self, path: &Path) -> bool {
        if path.is_file() {
            return true;
        }
        let Some(container) = path.ancestors().find(|ancestor| ancestor.exists()) else {
            return false;
        };
        if !container.is_file() {
            return false;
        }
        let is_llb = container
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("llb"));
        if !is_llb {
            return true;
        }
        let member = path
            .strip_prefix(container)
            .ok()
            .and_then(|below| below.components().next())
            .map(|name| name.as_os_str().to_string_lossy());
        let Some(name) = member else {
            return false;
        };
        let mut llbs = self.llbs.borrow_mut();
        // An `.llb` that cannot be read lists nothing.
        let members = llbs.entry(container.to_path_buf()).or_insert_with(|| {
            std::fs::read(container).map_or_else(
                |_| Vec::new(),
                |b| linker::llb_members(&b).unwrap_or_default(),
            )
        });
        members.iter().any(|member| match cfg!(windows) {
            true => member.eq_ignore_ascii_case(&name),
            false => *member == *name,
        })
    }
}

/// A path relative to the project root, with `/`; one outside it as it is.
fn shown(repo: &Path, path: &Path) -> String {
    match target::within(repo, path) {
        true => {
            let below = path.components().skip(repo.components().count());
            let names: Vec<_> = below.map(|c| c.as_os_str().to_string_lossy()).collect();
            names.join("/")
        }
        false => path.to_string_lossy().replace('\\', "/"),
    }
}

/// A link as the finding names it.
fn shown_link(link: &LinkPath, vi: &Path, repo: &Path) -> String {
    match &link.kind {
        Kind::Symbolic(root) => {
            let names = link.components.iter().map(|c| match c {
                Component::Up => "..",
                Component::Name(name) => name,
            });
            std::iter::once(root.text())
                .chain(names)
                .collect::<Vec<_>>()
                .join("/")
        }
        Kind::Relative => shown(repo, &join(vi.to_path_buf(), &link.components)),
        Kind::Absolute | Kind::NotAPath | Kind::Other(_) => {
            shown(repo, Path::new(&link.to_path_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cancel::CancelToken;
    use crate::events::NullSink;
    use crate::linker::{Block, Rsrc, decode_pth0, encode_pth0};
    use crate::ops::testing;
    use crate::project::Constraint;
    use crate::target::LvTarget;

    #[test]
    fn a_record_path_through_dot_dot_is_the_same_file() {
        // `lvpm install --project ..` from a subfolder writes records like this.
        let recorded = Path::new("repo/Sub/../.lv-venv/pkg/1/vi.lib/X/Dep.vi");
        assert_eq!(
            key(recorded),
            key(Path::new("repo/.lv-venv/pkg/1/vi.lib/X/Dep.vi"))
        );
    }

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/fixtures/check");

    /// A project folder with an `lvpm.toml`, a venv bound to an installation
    /// that is not made yet, and no LabVIEW detected. Removed when dropped.
    struct Sandbox {
        root: PathBuf,
        repo: PathBuf,
        installation: PathBuf,
        venv_dir: &'static str,
    }

    impl Sandbox {
        fn new(tag: &str, labview: Option<&str>) -> Sandbox {
            Sandbox::with_venv_dir(tag, labview, ".lv-venv")
        }

        fn with_venv_dir(tag: &str, labview: Option<&str>, venv_dir: &'static str) -> Sandbox {
            let root = testing::scratch_dir(&format!("check-{tag}"));
            let (repo, installation) = (root.join("repo"), root.join("LabVIEW 2026"));
            std::fs::create_dir_all(&repo).unwrap();
            let key = labview.map_or(String::new(), |v| format!("labview = \">={v}\"\n"));
            std::fs::write(repo.join("lvpm.toml"), format!("[project]\n{key}")).unwrap();
            let target = LvTarget {
                version: 26.3,
                bitness: 64,
                path: installation.clone(),
            };
            let made = venv::create(
                &repo,
                Some("2026"),
                None,
                Path::new(venv_dir),
                &[target],
                &NullSink,
            );
            made.unwrap();
            Sandbox {
                root,
                repo,
                installation,
                venv_dir,
            }
        }

        /// A fixture VI (or `.llb`, or `.lvlib`) copied to `to` under the project.
        fn put(&self, fixture: &str, to: &str) -> &Sandbox {
            let from = Path::new(FIXTURES).join("project").join(fixture);
            self.write(to, &std::fs::read(from).unwrap())
        }

        fn write(&self, to: &str, bytes: &[u8]) -> &Sandbox {
            let to = self.repo.join(to);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(to, bytes).unwrap();
            self
        }

        fn mkdir(&self, rel: &str) -> &Sandbox {
            std::fs::create_dir_all(self.repo.join(rel)).unwrap();
            self
        }

        /// The files a library VI is made of, as they are in the project.
        fn library(&self) -> &Sandbox {
            self.put("Lib.lvlib", "Lib.lvlib")
                .put("Good.vi", "Good.vi")
                .put("Helper.vi", "Helper.vi")
        }

        /// A file in the bound installation, which is made if it is not.
        fn installed(&self, rel: &str) -> &Sandbox {
            let to = self.installation.join(rel);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(to, "").unwrap();
            self
        }

        /// Lines added to the manifest.
        fn declare(&self, toml: &str) -> &Sandbox {
            let path = self.repo.join("lvpm.toml");
            let text = std::fs::read_to_string(&path).unwrap();
            std::fs::write(path, format!("{text}\n{toml}\n")).unwrap();
            self
        }

        /// A library `Lib.lvlib` that lists exactly `members`, which are in the project.
        fn library_of(&self, members: &[&str]) -> &Sandbox {
            let items: String = (members.iter())
                .map(|m| format!("<Item Name=\"{m}\" Type=\"VI\" URL=\"../{m}\"/>"))
                .collect();
            self.write(
                "Lib.lvlib",
                format!("<Library>{items}</Library>").as_bytes(),
            )
        }

        /// A package the venv holds: the fixture `rel` below `packages/` as
        /// `rel` in its `vi.lib`, and the install record that lists it.
        fn package(&self, name: &str, rel: &str) -> &Sandbox {
            let venv = self.repo.join(self.venv_dir);
            let to = venv.join("packages").join(name).join("1/vi.lib").join(rel);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(Path::new(FIXTURES).join("packages").join(rel), &to).unwrap();
            let record = serde_json::json!({
                "name": name, "version": "1.0", "installed_at": 0,
                "target": self.installation.to_string_lossy(),
                "files": [to.to_string_lossy().replace('\\', "/")], "skipped_hooks": [],
            });
            let record_path = venv.join(format!("installed/{name}.json"));
            std::fs::create_dir_all(record_path.parent().unwrap()).unwrap();
            std::fs::write(record_path, record.to_string()).unwrap();
            self
        }

        /// A project with `Lib.lvlib` as its distribution, `toml` after it in
        /// the manifest, and both fixture packages in its venv.
        fn with_packages(tag: &str, toml: &str) -> Sandbox {
            let sandbox = Sandbox::new(tag, None);
            sandbox
                .declare("[distribution]\ntop-level-library = \"Lib.lvlib\"")
                .declare(toml)
                .package("check_fixture_dep", DEP)
                .package("check_fixture_other", DEV);
            sandbox
        }

        fn env(&self) -> OpEnv<'static> {
            let mut env = testing::env(&self.repo);
            env.targets.clear();
            env.config.venv_dir = PathBuf::from(self.venv_dir);
            env
        }

        fn check(&self) -> Checked {
            check(&self.env(), None).unwrap()
        }

        fn check_in(&self, dir: &str) -> Result<Checked, CheckError> {
            check(&self.env(), Some(Path::new(dir)))
        }

        fn check_library(&self) -> Library {
            check_library(&self.env()).unwrap()
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn not_found(vi: &str, link: &str) -> Finding {
        Finding {
            vi: vi.into(),
            problem: Problem::NotFound { link: link.into() },
        }
    }

    /// The fixture packages' files, as they are below `packages/` and `vi.lib`.
    const DEP: &str = "Check Fixture/Dep.vi";
    const DEV: &str = "Check Fixture Dev/DevDep.vi";

    /// What `UsesDep.vi` and `UsesDevOnly.vi` link to.
    const DEP_LINK: &str = "<vilib>/Check Fixture/Dep.vi";
    const DEV_LINK: &str = "<vilib>/Check Fixture Dev/DevDep.vi";

    static NO_MANIFEST: std::sync::LazyLock<Project> = std::sync::LazyLock::new(Project::default);

    /// A VI no manifest table names anything for, and that is no library member.
    fn nobody() -> Uses<'static> {
        Uses {
            project: &NO_MANIFEST,
            member: false,
        }
    }

    const NI_LINK: &str = "<vilib>/Utility/Get Current LV Bitness.vi";
    const NI_FILE: &str = "vi.lib/Utility/Get Current LV Bitness.vi";

    #[test]
    fn a_clean_project_has_no_findings() {
        let sandbox = Sandbox::new("clean", Some("2026"));
        sandbox.library();
        let checked = sandbox.check();
        assert_eq!(checked.vis, 2);
        assert_eq!(checked.findings, []);
        assert_eq!(checked.not_checked_total(), 0);
        assert!(checked.saves_checked);
    }

    #[test]
    fn a_manifest_without_labview_says_save_versions_are_not_checked() {
        let sandbox = Sandbox::new("no-labview", None);
        sandbox.library();
        assert!(!sandbox.check().saves_checked);
    }

    #[test]
    fn a_missing_subvi_is_named_with_its_vi() {
        let sandbox = Sandbox::new("missing", None);
        sandbox.put("Broken.vi", "Broken.vi").mkdir("Sub");
        let checked = sandbox.check();
        assert_eq!(checked.vis, 1);
        assert_eq!(checked.findings, [not_found("Broken.vi", "Sub/Gone.vi")]);
    }

    #[test]
    fn a_link_through_an_llb_needs_the_member_to_be_listed() {
        let sandbox = Sandbox::new("llb", None);
        sandbox
            .put("UsesLlb.vi", "UsesLlb.vi")
            .put("Archive.llb", "Archive.llb");
        assert_eq!(
            sandbox.check().findings,
            [not_found("UsesLlb.vi", "Archive.llb/Removed.vi")]
        );
    }

    #[test]
    fn a_missing_llb_fails_every_link_through_it() {
        let sandbox = Sandbox::new("no-llb", None);
        sandbox.put("UsesLlb.vi", "UsesLlb.vi");
        assert_eq!(
            sandbox.check().findings,
            [
                not_found("UsesLlb.vi", "Archive.llb/InLlb.vi"),
                not_found("UsesLlb.vi", "Archive.llb/Removed.vi"),
            ]
        );
    }

    #[test]
    fn an_llb_that_is_not_one_lists_nothing() {
        let sandbox = Sandbox::new("bad-llb", None);
        sandbox
            .put("UsesLlb.vi", "UsesLlb.vi")
            .write("Archive.llb", b"not an llb");
        assert_eq!(sandbox.check().findings.len(), 2);
    }

    #[test]
    fn two_vis_with_the_same_missing_link_give_two_findings() {
        let sandbox = Sandbox::new("twice", None);
        sandbox
            .put("Broken.vi", "Broken.vi")
            .put("Broken.vi", "Broken2.vi");
        let checked = sandbox.check();
        assert_eq!(checked.vis, 2);
        assert_eq!(
            checked.findings,
            [
                not_found("Broken.vi", "Sub/Gone.vi"),
                not_found("Broken2.vi", "Sub/Gone.vi"),
            ]
        );
    }

    #[test]
    fn an_unreadable_linker_table_is_a_finding_at_its_offset() {
        let mut bytes = std::fs::read(Path::new(FIXTURES).join("project/Good.vi")).unwrap();
        let rsrc = Rsrc::read(&bytes).unwrap();
        let at = rsrc
            .blocks
            .iter()
            .find(|b| &b.kind == b"LIvi")
            .unwrap()
            .offset;
        bytes[at..at + 4].copy_from_slice(&u32::MAX.to_be_bytes());
        let sandbox = Sandbox::new("unreadable", None);
        sandbox.write("Good.vi", &bytes);
        let want = Finding {
            vi: "Good.vi".into(),
            problem: Problem::Unreadable {
                block: "LIvi",
                offset: at,
            },
        };
        assert_eq!(sandbox.check().findings, [want]);
    }

    #[test]
    fn text_named_vi_is_not_a_resource_file_and_neither_is_a_cut_short_one() {
        let sandbox = Sandbox::new("not-a-vi", None);
        let good = std::fs::read(Path::new(FIXTURES).join("project/Good.vi")).unwrap();
        sandbox
            .write("x.vi", b"not a VI")
            .write("cut.vi", &good[..20]);
        let vi = |vi: &str| Finding {
            vi: vi.into(),
            problem: Problem::NotResource,
        };
        assert_eq!(sandbox.check().findings, [vi("cut.vi"), vi("x.vi")]);
    }

    #[test]
    fn a_vilib_link_is_looked_for_in_the_bound_installation() {
        let sandbox = Sandbox::new("vilib-here", None);
        sandbox.put("UsesNi.vi", "UsesNi.vi").installed(NI_FILE);
        let checked = sandbox.check();
        assert_eq!((checked.vis, checked.findings.len()), (1, 0));
        assert_eq!(checked.not_checked_total(), 0);
    }

    #[test]
    fn an_fpga_target_vilib_link_is_looked_for_below_targets() {
        let sandbox = Sandbox::new("fpga-vilib-here", None);
        sandbox
            .put("UsesNi.vi", "UsesNi.vi")
            .installed("Targets/FPGA/vi.lib/Utility/Get Current LV Bitness.vi");
        let checked = sandbox.check();
        assert_eq!((checked.vis, checked.findings.len()), (1, 0));
        assert_eq!(checked.not_checked_total(), 0);
    }

    #[test]
    fn an_rt_target_vilib_link_is_looked_for_below_targets() {
        let sandbox = Sandbox::new("rt-vilib-here", None);
        sandbox
            .put("UsesNi.vi", "UsesNi.vi")
            .installed("Targets/RT/vi.lib/Utility/Get Current LV Bitness.vi");
        let checked = sandbox.check();
        assert_eq!((checked.vis, checked.findings.len()), (1, 0));
        assert_eq!(checked.not_checked_total(), 0);
    }

    #[test]
    fn target_duplicate_relative_paths_are_resolved_deterministically() {
        let dir = testing::scratch_dir("check-target-duplicate");
        let mut search = search_in(&dir);
        search.installation = dir.join("LabVIEW");
        search.present = true;
        let a = dir.join("LabVIEW/Targets/A/vi.lib");
        let b = dir.join("LabVIEW/Targets/B/vi.lib");
        for root in [&a, &b] {
            std::fs::create_dir_all(root.join("Shared")).unwrap();
            std::fs::write(root.join("Shared/Dep.vi"), "").unwrap();
        }
        search.target_roots = vec![a.clone(), b.clone()];
        let vilib = link(Kind::Symbolic(linker::Root::ViLib), &["Shared", "Dep.vi"]);
        assert_eq!(
            resolve(&vilib, &dir.join("V.vi"), &search),
            Resolved::File(a.join("Shared/Dep.vi"))
        );
    }

    #[test]
    fn target_discovery_stays_below_the_bound_installation() {
        let dir = testing::scratch_dir("check-target-discovery");
        let bound = dir.join("LabVIEW");
        let other = dir.join("Other LabVIEW");
        std::fs::create_dir_all(bound.join("Targets/FPGA/vi.lib")).unwrap();
        std::fs::create_dir_all(other.join("Targets/RT/vi.lib")).unwrap();
        assert_eq!(
            target_library_roots(&bound),
            vec![bound.join("Targets/FPGA/vi.lib")]
        );
    }

    #[test]
    fn target_vilib_precedes_a_package_but_not_other_symbolic_roots() {
        let dir = testing::scratch_dir("check-target-precedence");
        let mut search = search_in(&dir);
        search.installation = dir.join("LabVIEW");
        search.present = true;
        let target = dir.join("LabVIEW/Targets/FPGA/vi.lib");
        let package = dir.join("package/1");
        std::fs::create_dir_all(target.join("Shared")).unwrap();
        std::fs::create_dir_all(package.join("vi.lib/Shared")).unwrap();
        std::fs::create_dir_all(package.join("user.lib/Shared")).unwrap();
        std::fs::write(target.join("Shared/Dep.vi"), "").unwrap();
        std::fs::write(package.join("vi.lib/Shared/Dep.vi"), "").unwrap();
        std::fs::write(package.join("user.lib/Shared/Dep.vi"), "").unwrap();
        search.target_roots = vec![target.clone()];
        search.packages = vec![package.clone()];
        let vi = dir.join("V.vi");
        let vilib = link(Kind::Symbolic(linker::Root::ViLib), &["Shared", "Dep.vi"]);
        assert_eq!(
            resolve(&vilib, &vi, &search),
            Resolved::File(target.join("Shared/Dep.vi"))
        );
        let userlib = link(Kind::Symbolic(linker::Root::UserLib), &["Shared", "Dep.vi"]);
        assert_eq!(
            resolve(&userlib, &vi, &search),
            Resolved::File(package.join("user.lib/Shared/Dep.vi"))
        );
    }

    #[test]
    fn a_vilib_file_missing_from_the_installation_is_a_broken_link() {
        let sandbox = Sandbox::new("vilib-gone", None);
        sandbox
            .put("UsesNi.vi", "UsesNi.vi")
            .installed("vi.lib/other.vi");
        let checked = sandbox.check();
        assert_eq!(checked.findings, [not_found("UsesNi.vi", NI_LINK)]);
        assert_eq!(checked.not_checked_total(), 0);
    }

    #[test]
    fn with_the_installation_absent_vilib_links_are_not_checked_and_do_not_fail() {
        let sandbox = Sandbox::new("no-installation", None);
        sandbox.put("UsesNi.vi", "UsesNi.vi");
        let checked = sandbox.check();
        assert_eq!(checked.findings, []);
        let cause = Unchecked::NoInstallation {
            folder: "vi.lib",
            installation: sandbox.installation.clone(),
        };
        assert_eq!(checked.not_checked, BTreeMap::from([(cause, 1)]));
    }

    #[test]
    fn links_not_checked_do_not_hide_real_findings() {
        let sandbox = Sandbox::new("not-hidden", None);
        sandbox
            .put("UsesNi.vi", "UsesNi.vi")
            .put("Broken.vi", "Broken.vi")
            .mkdir("Sub");
        let checked = sandbox.check();
        assert_eq!(checked.vis, 2);
        assert_eq!(checked.findings, [not_found("Broken.vi", "Sub/Gone.vi")]);
        assert_eq!(checked.not_checked_total(), 1);
    }

    #[test]
    fn a_venv_package_holds_a_vilib_file_whether_or_not_the_installation_is_there() {
        let sandbox = Sandbox::new("package", None);
        sandbox.put("UsesNi.vi", "UsesNi.vi");
        sandbox.write(&format!(".lv-venv/packages/pkg/1/{NI_FILE}"), b"");
        let checked = sandbox.check();
        assert_eq!(checked.findings, []);
        assert_eq!(checked.not_checked_total(), 0);
    }

    #[test]
    fn without_a_venv_the_hint_is_the_one_a_manifest_alone_gets() {
        let root = testing::scratch_dir("check-no-venv");
        std::fs::write(root.join("lvpm.toml"), "[project]\n").unwrap();
        let why = check(&testing::env(&root), None).unwrap_err();
        assert!(why.to_string().contains("but no venv"), "{why}");
        assert!(
            why.to_string().contains("`lvpm venv create` makes one"),
            "{why}"
        );

        let bare = testing::scratch_dir("check-no-manifest");
        let why = check(&testing::env(&bare), None).unwrap_err();
        assert!(
            why.to_string().starts_with("no lvpm.toml at or above"),
            "{why}"
        );
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&bare);
    }

    #[test]
    fn a_project_flag_names_the_repo_from_anywhere() {
        let sandbox = Sandbox::new("project-flag", None);
        sandbox.put("Broken.vi", "Broken.vi");
        let mut env = sandbox.env();
        env.cwd = sandbox.root.clone();
        env.flags.project = Some(PathBuf::from("repo"));
        assert_eq!(check(&env, None).unwrap().findings.len(), 1);

        env.flags.project = Some(PathBuf::from("."));
        let why = check(&env, None).unwrap_err();
        assert!(why.to_string().contains("no venv in"), "{why}");
    }

    #[test]
    fn dir_limits_the_walk_and_names_paths_from_the_project_root() {
        let sandbox = Sandbox::new("dir", None);
        sandbox.put("Broken.vi", "Old/Broken.vi");
        sandbox
            .put("Lib.lvlib", "New/Lib.lvlib")
            .put("Good.vi", "New/Good.vi")
            .put("Helper.vi", "New/Helper.vi");
        let new = sandbox.check_in("New").unwrap();
        assert_eq!((new.vis, new.findings.len()), (2, 0));
        let old = sandbox.check_in("Old").unwrap();
        assert_eq!(
            old.findings,
            [not_found("Old/Broken.vi", "Old/Sub/Gone.vi")]
        );
        assert_eq!(sandbox.check().vis, 3);
    }

    #[test]
    fn a_dir_that_is_not_there_is_named_as_it_was_written() {
        let sandbox = Sandbox::new("no-dir", None);
        sandbox.put("Good.vi", "Good.vi");
        let why = sandbox.check_in("Nope").unwrap_err();
        assert!(matches!(&why, CheckError::NoDir(dir) if dir == Path::new("Nope")));
        assert_eq!(why.to_string(), "folder Nope does not exist");
    }

    #[test]
    fn no_vis_is_a_check_of_nothing() {
        let sandbox = Sandbox::new("empty", None);
        let checked = sandbox.check();
        assert_eq!((checked.vis, checked.findings.len()), (0, 0));
    }

    #[test]
    fn the_venv_dot_folders_and_other_files_are_not_walked() {
        // A venv folder that is not a dot-folder is skipped by being the venv.
        let sandbox = Sandbox::with_venv_dir("walk", None, "venv");
        sandbox.library();
        sandbox
            .put("Broken.vi", "venv/pkg/1/vi.lib/Broken.vi")
            .put("Broken.vi", "venv.staging/pkg/1/vi.lib/Broken.vi")
            .put("Broken.vi", ".hidden/Broken.vi")
            .write("notes.txt", b"x")
            .write(
                "Upper.VI",
                &std::fs::read(Path::new(FIXTURES).join("project/Helper.vi")).unwrap(),
            );
        let checked = sandbox.check();
        assert_eq!(checked.vis, 3, "Good, Helper and Upper.VI");
        // Upper.VI is Helper.vi's bytes: it links to Lib.lvlib only.
        assert_eq!(checked.findings, []);
    }

    #[test]
    fn a_linked_folder_is_not_followed() {
        let sandbox = Sandbox::new("symlink", None);
        let outside = sandbox.root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::copy(
            Path::new(FIXTURES).join("project/Broken.vi"),
            outside.join("Broken.vi"),
        )
        .unwrap();
        let link = sandbox.repo.join("linked");
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_dir(&outside, &link).or_else(|_| {
            // Without Developer Mode a junction needs no privilege.
            let junction = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&outside)
                .output()?;
            match junction.status.success() {
                true => Ok(()),
                false => Err(std::io::Error::other("mklink /J failed")),
            }
        });
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&outside, &link);
        made.expect("a link to a folder can be made");
        assert!(link.join("Broken.vi").is_file(), "the link leads there");
        assert_eq!(sandbox.check().vis, 0);
    }

    /// Broken.vi's bytes with its link `Sub/Gone.vi` rewritten, in the same
    /// number of bytes, as `../../Missing.vi`: two `Up`s, as a VI two levels
    /// below a file it calls stores it.
    fn two_ups_vi() -> Vec<u8> {
        let bytes = std::fs::read(Path::new(FIXTURES).join("project/Broken.vi")).unwrap();
        let from = b"\x03Sub\x07Gone.vi";
        let to = b"\x00\x0aMissing.vi";
        let mut out = Vec::new();
        let mut rest = &bytes[..];
        while let Some(at) = rest.windows(from.len()).position(|w| w == from) {
            out.extend(&rest[..at]);
            out.extend(to);
            rest = &rest[at + from.len()..];
        }
        out.extend(rest);
        let links = ViFacts::read(&out).unwrap().links;
        let ups = [Component::Up, Component::Up];
        assert_eq!(links[0].components[..2], ups);
        out
    }

    #[test]
    fn a_dotdot_in_the_project_flag_or_dir_changes_neither_what_is_found_nor_how_it_is_shown() {
        let sandbox = Sandbox::new("dotdot", None);
        sandbox.write("Top.vi", &two_ups_vi()).mkdir("Sub");
        std::fs::write(sandbox.root.join("Missing.vi"), "").unwrap();
        let mut env = sandbox.env();
        // From `repo/Sub`, the project is `..`; the VI's two `Up`s lead to the
        // file beside the repo, not into `repo/Sub`.
        env.cwd = sandbox.repo.join("Sub");
        env.flags.project = Some(PathBuf::from(".."));
        let checked = check(&env, None).unwrap();
        assert_eq!((checked.vis, checked.findings), (1, vec![]));
        std::fs::remove_file(sandbox.root.join("Missing.vi")).unwrap();
        assert_eq!(check(&env, None).unwrap().findings.len(), 1);

        // From `repo/Old`, DIR `../New` is `New`, and is shown so.
        let sandbox = Sandbox::new("dotdot-dir", None);
        sandbox.put("Broken.vi", "New/Broken.vi").mkdir("Old");
        let mut env = sandbox.env();
        env.cwd = sandbox.repo.join("Old");
        let checked = check(&env, Some(Path::new("../New"))).unwrap();
        assert_eq!(
            checked.findings,
            [not_found("New/Broken.vi", "New/Sub/Gone.vi")]
        );
    }

    #[test]
    fn a_pilot_control_is_read_and_is_not_unreadable() {
        use std::io::Read;
        let vip = Path::new(FIXTURES)
            .join("../pilots/labview_open_source_lib_data_manipulation-1.6.0.16.vip");
        let mut zip = zip::ZipArchive::new(std::fs::File::open(vip).unwrap()).unwrap();
        let mut bytes = Vec::new();
        let name = "File Group 0/vi.lib/LabVIEW Open Source Project/Data Manipulation/StringFormatter/Localization Decimal Separator -- enum.ctl";
        zip.by_name(name).unwrap().read_to_end(&mut bytes).unwrap();
        ViFacts::read(&bytes).expect("a typedef is readable");
        let sandbox = Sandbox::new("pilot-ctl", None);
        sandbox.write("T.ctl", &bytes);
        let unreadable = |f: &Finding| matches!(f.problem, Problem::Unreadable { .. });
        let checked = sandbox.check();
        assert_eq!(checked.vis, 1);
        assert!(!checked.findings.iter().any(unreadable));
    }

    #[test]
    fn a_cancelled_check_stops_before_it_reads_a_vi() {
        let sandbox = Sandbox::new("cancel", None);
        sandbox.put("Broken.vi", "Broken.vi");
        let mut env = sandbox.env();
        env.cancel = CancelToken::new();
        assert!(env.cancel.cancel());
        let why = check(&env, None).unwrap_err();
        assert!(matches!(why, CheckError::Cancelled), "{why}");
    }

    #[test]
    fn a_venv_bound_to_the_other_bitness_is_refused() {
        let sandbox = Sandbox::new("bitness", None);
        let mut env = sandbox.env();
        env.flags.labview_bitness = Some(32);
        let why = check(&env, None).unwrap_err();
        assert!(why.to_string().contains("not the 32-bit LabVIEW"), "{why}");
    }

    /// A search with an installation of its own, which is `present` if it is
    /// made, and no packages.
    fn search_in(dir: &Path) -> Search {
        Search {
            installation: dir.join("LabVIEW"),
            present: dir.join("LabVIEW").is_dir(),
            target_roots: Vec::new(),
            packages: Vec::new(),
            owners: HashMap::new(),
            llbs: RefCell::default(),
        }
    }

    fn link(kind: Kind, parts: &[&str]) -> LinkPath {
        let components = parts.iter().map(|p| match p {
            &".." => Component::Up,
            name => Component::Name(name.to_string()),
        });
        LinkPath {
            kind,
            components: components.collect(),
        }
    }

    #[test]
    fn a_relative_link_starts_from_the_vi_file_and_each_up_leaves_one_level() {
        let dir = testing::scratch_dir("check-resolve-rel");
        std::fs::create_dir_all(dir.join("a/b")).unwrap();
        std::fs::write(dir.join("a/x.vi"), "").unwrap();
        std::fs::write(dir.join("a/b/Helper.vi"), "").unwrap();
        let (vi, search) = (dir.join("a/b/V.vi"), search_in(&dir));
        // `Up` leaves the file, so `[Up, Helper.vi]` is the VI's own folder.
        let sibling = link(Kind::Relative, &["..", "Helper.vi"]);
        assert_eq!(
            resolve(&sibling, &vi, &search),
            Resolved::File(dir.join("a/b/Helper.vi"))
        );
        let parent = link(Kind::Relative, &["..", "..", "x.vi"]);
        assert_eq!(
            resolve(&parent, &vi, &search),
            Resolved::File(dir.join("a/x.vi"))
        );
        let gone = link(Kind::Relative, &["..", "..", "gone.vi"]);
        assert_eq!(resolve(&gone, &vi, &search), Resolved::NotFound);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_link_below_a_vi_or_a_class_file_is_found_inside_it() {
        let dir = testing::scratch_dir("check-resolve-inside");
        std::fs::create_dir_all(dir.join("a/Logger")).unwrap();
        std::fs::write(dir.join("a/Logger/Logger.lvclass"), "").unwrap();
        std::fs::write(dir.join("a/Logger/Init.vi"), "").unwrap();
        let (vi, search) = (dir.join("a/V.vi"), search_in(&dir));
        let class_control = link(
            Kind::Relative,
            &["..", "Logger", "Logger.lvclass", "Logger.ctl"],
        );
        assert_eq!(
            resolve(&class_control, &vi, &search),
            Resolved::File(dir.join("a/Logger/Logger.lvclass/Logger.ctl"))
        );
        let below_a_vi = link(Kind::Relative, &["..", "Logger", "Init.vi", "LabVIEW"]);
        assert_eq!(
            resolve(&below_a_vi, &vi, &search),
            Resolved::File(dir.join("a/Logger/Init.vi/LabVIEW"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_link_below_a_folder_still_needs_its_file() {
        let dir = testing::scratch_dir("check-resolve-folder");
        std::fs::create_dir_all(dir.join("a/Logger/Sub")).unwrap();
        std::fs::write(dir.join("a/Logger/Other.vi"), "").unwrap();
        let (vi, search) = (dir.join("a/V.vi"), search_in(&dir));
        for parts in [
            &["..", "Logger", "Gone.vi"][..],
            &["..", "Logger", "Sub", "Gone.vi"],
            &["..", "Nowhere", "Gone.vi"],
        ] {
            let gone = link(Kind::Relative, parts);
            assert_eq!(
                resolve(&gone, &vi, &search),
                Resolved::NotFound,
                "{parts:?}"
            );
        }
        // an `.llb` that does not list the member is not a file that holds it
        std::fs::write(dir.join("a/Empty.llb"), "").unwrap();
        let gone = link(Kind::Relative, &["..", "Empty.llb", "Gone.vi"]);
        assert_eq!(resolve(&gone, &vi, &search), Resolved::NotFound);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_absolute_link_is_counted_and_is_no_problem() {
        let dir = testing::scratch_dir("check-resolve-stale");
        let absolute = |path: &Path| decode_pth0(&encode_pth0(path).unwrap()).unwrap().0;
        let (vi, search) = (dir.join("V.vi"), search_in(&dir));
        let stale = absolute(&dir.join("elsewhere/Formatter.lvclass"));
        assert_eq!(
            resolve(&stale, &vi, &search),
            Resolved::NotChecked(Unchecked::Absolute)
        );
        let mut seen = Seen::default();
        let found = link_problems(&[stale], &vi, &search, &nobody(), &dir, &mut seen);
        assert_eq!(found, []);
        assert_eq!(seen.not_checked, BTreeMap::from([(Unchecked::Absolute, 1)]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_absolute_link_is_checked_as_it_is() {
        let dir = testing::scratch_dir("check-resolve-abs");
        let here = dir.join("x.vi");
        std::fs::write(&here, "").unwrap();
        let absolute = |path: &Path| decode_pth0(&encode_pth0(path).unwrap()).unwrap().0;
        let vi = dir.join("V.vi");
        let search = search_in(&dir);
        assert_eq!(
            resolve(&absolute(&here), &vi, &search),
            Resolved::File(here.clone())
        );
        // through a file that is here, it is found inside it
        assert_eq!(
            resolve(&absolute(&here.join("LabVIEW")), &vi, &search),
            Resolved::File(here.join("LabVIEW"))
        );
        assert_eq!(
            resolve(&absolute(&dir.join("gone.vi")), &vi, &search),
            Resolved::NotChecked(Unchecked::Absolute)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_link_that_could_leave_its_folder_is_not_followed() {
        let dir = testing::scratch_dir("check-resolve-unfollowed");
        std::fs::create_dir_all(dir.join("LabVIEW/vi.lib")).unwrap();
        std::fs::write(dir.join("secret.vi"), "").unwrap();
        let (vi, search) = (dir.join("a/V.vi"), search_in(&dir));
        let vilib = || Kind::Symbolic(linker::Root::ViLib);
        let unfollowed = [
            link(Kind::Other(3), &["server", "share", "x.vi"]),
            link(Kind::Relative, &["", "x.vi"]),
            LinkPath {
                kind: Kind::Relative,
                components: vec![Component::Name("..".into())],
            },
            link(Kind::Relative, &["..", r"a\..\..\secret.vi"]),
            link(Kind::Relative, &["..", "C:secret.vi"]),
            link(vilib(), &["..", "..", "secret.vi"]),
            link(vilib(), &[r"\\server\share", "x.vi"]),
            link(Kind::Absolute, &["", "server", "share", "x.vi"]),
        ];
        for path in &unfollowed {
            assert_eq!(
                resolve(path, &vi, &search),
                Resolved::NotChecked(Unchecked::Unfollowed),
                "{path:?}"
            );
        }
        // an absolute path with no drive is not joined onto the working folder
        #[cfg(windows)]
        assert_eq!(
            resolve(&link(Kind::Absolute, &["server", "x.vi"]), &vi, &search),
            Resolved::NotChecked(Unchecked::Unfollowed)
        );
        // going up from the VI is how a relative link reaches its neighbours
        assert_eq!(
            resolve(
                &link(Kind::Relative, &["..", "..", "secret.vi"]),
                &vi,
                &search
            ),
            Resolved::File(dir.join("secret.vi"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_root_lvpm_does_not_resolve_is_not_checked_and_a_not_a_path_is_skipped() {
        let dir = testing::scratch_dir("check-resolve-other");
        let (vi, search) = (dir.join("V.vi"), search_in(&dir));
        let resource = link(
            Kind::Symbolic(linker::Root::Other("<resource>".into())),
            &["x.vi"],
        );
        assert_eq!(
            resolve(&resource, &vi, &search),
            Resolved::NotChecked(Unchecked::Root("<resource>".into()))
        );
        let nothing = LinkPath {
            kind: Kind::NotAPath,
            components: Vec::new(),
        };
        assert_eq!(resolve(&nothing, &vi, &search), Resolved::Skipped);

        let mut seen = Seen::default();
        let links = [resource, nothing];
        assert_eq!(
            link_problems(&links, &vi, &search, &nobody(), &dir, &mut seen),
            []
        );
        assert_eq!(seen.not_checked.values().sum::<usize>(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_link_stored_in_two_tables_is_one_finding() {
        let dir = testing::scratch_dir("check-resolve-twice");
        // As stored: relative to the VI file, so it starts with an `Up`.
        let record = b"PTH0\0\0\0\x11\0\x01\0\x03\0\x03Sub\x07Gone.vi";
        let path = decode_pth0(record).unwrap().0;
        assert_eq!(path, link(Kind::Relative, &["..", "Sub", "Gone.vi"]));
        let table = [b"\0\x01LVIN\0\0\0\x01".as_slice(), record].concat();
        let empty: &[u8] = b"\0\x01FPHP\0\0\0\0\0\x03";
        let blocks = [
            (b"LIvi", &table[..]),
            (b"LIfp", &table[..]),
            (b"LIbd", empty),
        ]
        .map(|(kind, data)| Block {
            kind: *kind,
            id: 0,
            offset: 0,
            data: Some(data),
        })
        .to_vec();
        let links = Rsrc { blocks }.links().unwrap();
        let (vi, search) = (dir.join("V.vi"), search_in(&dir));
        let found = link_problems(&links, &vi, &search, &nobody(), &dir, &mut Seen::default());
        assert_eq!(
            found,
            [Problem::NotFound {
                link: "Sub/Gone.vi".into()
            }]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn findings_are_sorted_by_vi_then_rule_then_link_and_each_comes_once() {
        let vi = |vi: &str, problem| Finding {
            vi: vi.into(),
            problem,
        };
        let gone = |link: &str| Problem::NotFound { link: link.into() };
        let mut found = vec![
            vi("b.vi", gone("z")),
            vi("a.vi", gone("z")),
            vi("a.vi", gone("a")),
            vi("a.vi", gone("a")),
            vi(
                "a.vi",
                Problem::Unreadable {
                    block: "LIvi",
                    offset: 9,
                },
            ),
            vi("a.vi", Problem::NotResource),
        ];
        in_order(&mut found);
        assert_eq!(
            found,
            [
                vi("a.vi", Problem::NotResource),
                vi(
                    "a.vi",
                    Problem::Unreadable {
                        block: "LIvi",
                        offset: 9
                    }
                ),
                vi("a.vi", gone("a")),
                vi("a.vi", gone("z")),
                vi("b.vi", gone("z")),
            ]
        );
    }

    fn too_new(vi: &str, saved: u32, minimum: u32) -> Finding {
        Finding {
            vi: vi.into(),
            problem: Problem::TooNew { saved, minimum },
        }
    }

    fn not_separated(vi: &str) -> Finding {
        Finding {
            vi: vi.into(),
            problem: Problem::NotSeparated,
        }
    }

    /// The pilot VI saved in LabVIEW 2013 (see `a_pilot_control_is_read...`).
    fn pilot_vi_2013() -> Vec<u8> {
        use std::io::Read;
        let vip = Path::new(FIXTURES)
            .join("../pilots/labview_open_source_lib_data_manipulation-1.6.0.16.vip");
        let mut zip = zip::ZipArchive::new(std::fs::File::open(vip).unwrap()).unwrap();
        let name =
            "File Group 0/vi.lib/LabVIEW Open Source Project/Data Manipulation/KVP Parser.vi";
        let mut bytes = Vec::new();
        zip.by_name(name).unwrap().read_to_end(&mut bytes).unwrap();
        bytes
    }

    #[test]
    fn a_vi_saved_after_the_minimum_is_too_new_and_each_names_both_years() {
        let sandbox = Sandbox::new("too-new", Some("2025"));
        sandbox.library();
        let checked = sandbox.check();
        assert!(checked.saves_checked);
        assert_eq!(
            checked.findings,
            [
                too_new("Good.vi", 2026, 2025),
                too_new("Helper.vi", 2026, 2025)
            ]
        );
    }

    #[test]
    fn a_vi_saved_in_the_minimum_year_or_before_it_passes_and_one_year_after_does_not() {
        // The pilot VI links to files this project has not got: only its age is looked at.
        let too_new_under = |minimum: &str| {
            let sandbox = Sandbox::new(&format!("saved-2013-under-{minimum}"), Some(minimum));
            sandbox.write("KVP Parser.vi", &pilot_vi_2013());
            let found = sandbox.check().findings;
            found
                .into_iter()
                .filter(|f| matches!(f.problem, Problem::TooNew { .. }))
                .collect::<Vec<_>>()
        };
        assert_eq!(too_new_under("2026"), []);
        assert_eq!(too_new_under("2013"), []);
        assert_eq!(
            too_new_under("2012"),
            [too_new("KVP Parser.vi", 2013, 2012)]
        );
    }

    #[test]
    fn without_a_minimum_no_vi_is_too_new() {
        let sandbox = Sandbox::new("no-minimum", None);
        sandbox.library();
        let checked = sandbox.check();
        assert!(!checked.saves_checked);
        assert_eq!(checked.findings, []);
    }

    #[test]
    fn a_save_older_than_labview_9_has_no_year_and_is_never_too_new() {
        // The first byte of `vers` 4 is the major, in BCD: 0x08 is LabVIEW 8.
        let mut bytes = std::fs::read(Path::new(FIXTURES).join("project/Good.vi")).unwrap();
        let at = Rsrc::read(&bytes)
            .unwrap()
            .blocks
            .iter()
            .find(|b| &b.kind == b"vers" && b.id == 4)
            .unwrap()
            .offset;
        bytes[at + 4] = 0x08;
        assert_eq!(Rsrc::read(&bytes).unwrap().save_year(), None);
        let sandbox = Sandbox::new("vers-8", Some("2025"));
        sandbox.library().write("Good.vi", &bytes);
        assert_eq!(sandbox.check().findings, [too_new("Helper.vi", 2026, 2025)]);
    }

    #[test]
    fn a_vi_that_keeps_its_compiled_code_is_named_and_a_separated_one_is_not() {
        let sandbox = Sandbox::new("not-separated", None);
        sandbox
            .put("Lib.lvlib", "Lib.lvlib")
            .put("Helper.vi", "Helper.vi")
            .put("NotSeparated.vi", "NotSeparated.vi");
        assert_eq!(sandbox.check().findings, [not_separated("NotSeparated.vi")]);
    }

    #[test]
    fn a_vi_with_no_readable_compiled_code_flag_is_unreadable_never_a_pass() {
        // The `LVSR` section's size set to 4: too short to hold the flags at byte 8.
        let mut bytes = std::fs::read(Path::new(FIXTURES).join("project/Good.vi")).unwrap();
        let at = Rsrc::read(&bytes)
            .unwrap()
            .blocks
            .iter()
            .find(|b| &b.kind == b"LVSR")
            .unwrap()
            .offset;
        bytes[at..at + 4].copy_from_slice(&4u32.to_be_bytes());
        let sandbox = Sandbox::new("no-flag", Some("2025"));
        sandbox.write("Good.vi", &bytes);
        let want = Finding {
            vi: "Good.vi".into(),
            problem: Problem::Unreadable {
                block: "LVSR",
                offset: at,
            },
        };
        assert_eq!(sandbox.check().findings, [want]);
    }

    #[test]
    fn one_vi_breaking_several_rules_gives_one_finding_per_rule_in_rule_order() {
        let sandbox = Sandbox::new("several", Some("2025"));
        sandbox
            .put("NotSeparated.vi", "NotSeparated.vi")
            .put("Broken.vi", "Broken.vi")
            .mkdir("Sub");
        // NotSeparated.vi links Helper.vi and Lib.lvlib, neither of which is here.
        assert_eq!(
            sandbox.check().findings,
            [
                too_new("Broken.vi", 2026, 2025),
                not_found("Broken.vi", "Sub/Gone.vi"),
                too_new("NotSeparated.vi", 2026, 2025),
                not_separated("NotSeparated.vi"),
                not_found("NotSeparated.vi", "Helper.vi"),
                not_found("NotSeparated.vi", "Lib.lvlib"),
            ]
        );
    }

    fn undeclared(
        vi: &str,
        link: &str,
        package: &str,
        only_in: Option<DependencyTable>,
    ) -> Finding {
        Finding {
            vi: vi.into(),
            problem: Problem::Undeclared {
                link: link.into(),
                package: package.into(),
                only_in,
            },
        }
    }

    #[test]
    fn a_link_into_a_package_the_manifest_does_not_name_is_undeclared_until_it_is() {
        // The installation is not made, so the package is the only place the file is.
        let sandbox = Sandbox::with_packages("undeclared", "");
        sandbox
            .library_of(&["UsesDep.vi"])
            .put("UsesDep.vi", "UsesDep.vi");
        assert_eq!(
            sandbox.check().findings,
            [undeclared(
                "UsesDep.vi",
                DEP_LINK,
                "check_fixture_dep",
                None
            )]
        );
        sandbox.declare("[dependencies]\ncheck_fixture_dep = \"*\"");
        assert_eq!(sandbox.check().findings, []);
    }

    #[test]
    fn a_package_is_named_in_the_manifest_whatever_the_case() {
        let sandbox = Sandbox::with_packages("case", "[dependencies]\nCheck_Fixture_DEP = \"*\"");
        sandbox
            .library_of(&["UsesDep.vi"])
            .put("UsesDep.vi", "UsesDep.vi");
        assert_eq!(sandbox.check().findings, []);
    }

    #[test]
    fn a_package_that_is_installed_but_not_declared_is_not_enough() {
        let sandbox =
            Sandbox::with_packages("other-only", "[dependencies]\ncheck_fixture_other = \"*\"");
        sandbox
            .library_of(&["UsesDep.vi"])
            .put("UsesDep.vi", "UsesDep.vi");
        assert_eq!(
            sandbox.check().findings,
            [undeclared(
                "UsesDep.vi",
                DEP_LINK,
                "check_fixture_dep",
                None
            )]
        );
    }

    #[test]
    fn a_file_the_installation_holds_is_labviews_own_even_when_a_package_holds_it_too() {
        let sandbox = Sandbox::with_packages("precedence", "");
        sandbox
            .library_of(&["UsesDep.vi"])
            .put("UsesDep.vi", "UsesDep.vi")
            .installed(&format!("vi.lib/{DEP}"));
        assert_eq!(sandbox.check().findings, []);
    }

    #[test]
    fn a_vilib_file_that_no_record_lists_is_labviews_own() {
        let sandbox = Sandbox::with_packages("no-record", "");
        sandbox
            .library_of(&["UsesNi.vi"])
            .put("UsesNi.vi", "UsesNi.vi");
        sandbox.write(&format!(".lv-venv/packages/pkg/1/{NI_FILE}"), b"");
        assert_eq!(sandbox.check().findings, []);
    }

    #[test]
    fn a_member_may_use_only_dependencies_and_any_other_vi_any_table_but_none_is_no_table() {
        let group = DependencyTable::Group("ci".into());
        for (declared, only_in) in [
            (
                "[dependencies.dev]\ncheck_fixture_other = \"*\"",
                Some(DependencyTable::Group("dev".to_string())),
            ),
            (
                "[dependencies.ci]\ncheck_fixture_other = \"*\"",
                Some(group),
            ),
            ("", None),
        ] {
            let sandbox = Sandbox::with_packages("tables", declared);
            sandbox
                .library_of(&["UsesDevOnly.vi"])
                .put("UsesDevOnly.vi", "UsesDevOnly.vi")
                .put("Tests/TestDevOnly.vi", "Tests/TestDevOnly.vi");
            let member = undeclared("UsesDevOnly.vi", DEV_LINK, "check_fixture_other", only_in);
            let test = undeclared(
                "Tests/TestDevOnly.vi",
                DEV_LINK,
                "check_fixture_other",
                None,
            );
            let want = match declared.is_empty() {
                true => vec![test, member],
                false => vec![member],
            };
            assert_eq!(sandbox.check().findings, want, "{declared:?}");
        }
    }

    #[test]
    fn without_a_distribution_every_vi_may_use_every_declared_table() {
        let sandbox = Sandbox::new("no-distribution", None);
        sandbox
            .declare("[dependencies.dev]\ncheck_fixture_other = \"*\"")
            .package("check_fixture_other", DEV)
            .put("UsesDevOnly.vi", "UsesDevOnly.vi")
            .put("Lib.lvlib", "Lib.lvlib");
        assert_eq!(sandbox.check().findings, []);
    }

    #[test]
    fn a_top_level_library_that_is_not_there_fails_naming_it() {
        let sandbox = Sandbox::new("no-library", None);
        sandbox
            .declare("[distribution]\ntop-level-library = \"Nope.lvlib\"")
            .put("UsesDep.vi", "UsesDep.vi");
        let why = check(&sandbox.env(), None).unwrap_err();
        assert!(why.to_string().contains("Nope.lvlib"), "{why}");
    }

    #[test]
    fn a_library_that_lists_a_vi_that_is_not_there_fails_naming_it() {
        let sandbox = Sandbox::new("lists-a-gap", None);
        sandbox
            .declare("[distribution]\ntop-level-library = \"Lib.lvlib\"")
            .library_of(&["Gone.vi"]);
        let why = format!("{:#}", check(&sandbox.env(), None).unwrap_err());
        assert!(why.contains("Gone.vi"), "{why}");
    }

    #[test]
    fn a_member_of_an_llb_belongs_to_the_package_that_owns_the_llb() {
        let mut search = search_in(Path::new("/nowhere"));
        search
            .owners
            .insert(key(Path::new("/p/x.llb")), "pkg".to_string());
        assert_eq!(search.owner(Path::new("/p/x.llb")), Some("pkg"));
        assert_eq!(search.owner(Path::new("/p/x.llb/m.vi")), Some("pkg"));
        assert_eq!(search.owner(Path::new("/p/y.vi")), None);
    }

    #[test]
    fn a_link_inside_a_file_belongs_to_the_package_that_owns_the_file() {
        let mut search = search_in(Path::new("/nowhere"));
        search
            .owners
            .insert(key(Path::new("/p/C.lvclass")), "pkg".to_string());
        assert_eq!(search.owner(Path::new("/p/C.lvclass/C.ctl")), Some("pkg"));
        // a folder of that name owns nothing
        assert_eq!(search.owner(Path::new("/p/D/C.ctl")), None);
    }

    #[test]
    fn a_library_check_reads_the_members_and_no_other_vi() {
        let sandbox = Sandbox::with_packages("lib-members-only", "");
        sandbox
            .library_of(&["Helper.vi"])
            .put("Helper.vi", "Helper.vi")
            .put("Broken.vi", "Broken.vi");
        let checked = sandbox.check_library().checked;
        assert_eq!((checked.vis, checked.findings), (1, vec![]));
    }

    #[test]
    fn a_library_members_broken_link_is_a_finding() {
        let sandbox = Sandbox::with_packages("lib-member-broken", "");
        sandbox
            .library_of(&["Broken.vi"])
            .put("Broken.vi", "Broken.vi")
            .mkdir("Sub");
        let checked = sandbox.check_library().checked;
        assert_eq!(checked.findings, [not_found("Broken.vi", "Sub/Gone.vi")]);
    }

    #[test]
    fn a_vi_of_a_class_of_the_library_is_a_member() {
        let sandbox = Sandbox::with_packages("lib-class-member", "");
        sandbox
            .write(
                "Lib.lvlib",
                br#"<Library><Item Type="LVClass" Name="C.lvclass" URL="../C/C.lvclass"/></Library>"#,
            )
            .write(
                "C/C.lvclass",
                br#"<LVClass><Item Name="M.vi" Type="VI" URL="../M.vi"/></LVClass>"#,
            )
            .put("Broken.vi", "C/M.vi")
            .put("Broken.vi", "Other.vi");
        let checked = sandbox.check_library().checked;
        assert_eq!(checked.vis, 1);
        assert_eq!(checked.findings, [not_found("C/M.vi", "C/Sub/Gone.vi")]);
    }

    #[cfg(windows)]
    #[test]
    fn a_member_listed_in_another_case_is_still_checked() {
        let sandbox = Sandbox::with_packages("lib-member-case", "");
        sandbox
            .library_of(&["good.vi"])
            .put("Broken.vi", "Good.vi")
            .mkdir("Sub");
        let checked = sandbox.check_library().checked;
        assert_eq!(checked.findings, [not_found("good.vi", "Sub/Gone.vi")]);
    }

    #[test]
    fn a_member_under_a_dot_folder_is_checked_though_a_walk_skips_it() {
        let sandbox = Sandbox::with_packages("lib-dot-member", "");
        sandbox
            .library_of(&[".hidden/Broken.vi"])
            .put("Broken.vi", ".hidden/Broken.vi");
        let checked = sandbox.check_library().checked;
        assert_eq!(checked.vis, 1);
        assert_eq!(
            checked.findings,
            [not_found(".hidden/Broken.vi", ".hidden/Sub/Gone.vi")]
        );
        assert_eq!(sandbox.check().vis, 0, "`lvpm check` still skips dot-names");
    }

    #[test]
    fn a_library_check_with_no_venv_is_no_venv() {
        let root = testing::scratch_dir("check-lib-no-venv");
        let manifest = "[project]\n[distribution]\ntop-level-library = \"Lib.lvlib\"\n";
        std::fs::write(root.join("lvpm.toml"), manifest).unwrap();
        let no_venv = |root: &Path| {
            let why = check_library(&testing::env(root)).unwrap_err();
            assert!(matches!(why, CheckError::NoVenv(_)), "{why}");
        };
        no_venv(&root);
        // A venv folder that was never bound is none either.
        std::fs::create_dir_all(root.join(".lv-venv")).unwrap();
        no_venv(&root);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_vi_file_is_a_vi_vit_vim_ctl_or_ctt_in_any_case() {
        for yes in ["A.vi", "A.VIT", "A.vim", "A.ctl", "A.Ctt"] {
            assert!(is_vi_file(Path::new(yes)), "{yes}");
        }
        for no in ["A.lvlib", "A.lvclass", "A.txt", "vi"] {
            assert!(!is_vi_file(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn a_dependency_no_member_links_into_is_unused() {
        let sandbox = Sandbox::with_packages(
            "lib-unused",
            "[dependencies]\ncheck_fixture_dep = \"*\"\ncheck_fixture_other = \"*\"",
        );
        sandbox
            .library_of(&["UsesDep.vi"])
            .put("UsesDep.vi", "UsesDep.vi");
        assert_eq!(sandbox.check_library().unused, ["check_fixture_other"]);
    }

    #[test]
    fn a_dependency_a_member_links_into_is_not_unused() {
        let sandbox =
            Sandbox::with_packages("lib-used", "[dependencies]\ncheck_fixture_dep = \"*\"");
        sandbox
            .library_of(&["UsesDep.vi"])
            .put("UsesDep.vi", "UsesDep.vi");
        assert_eq!(sandbox.check_library().unused, Vec::<String>::new());
    }

    #[test]
    fn a_dependency_named_in_another_case_than_its_package_is_not_unused() {
        let sandbox =
            Sandbox::with_packages("lib-used-case", "[dependencies]\nCheck_Fixture_DEP = \"*\"");
        sandbox
            .library_of(&["UsesDep.vi"])
            .put("UsesDep.vi", "UsesDep.vi");
        assert_eq!(sandbox.check_library().unused, Vec::<String>::new());
    }

    #[test]
    fn one_vi_linking_into_a_declared_and_an_undeclared_package_uses_both_and_is_barred_from_one() {
        let dir = testing::scratch_dir("check-resolve-two-packages");
        let mut search = search_in(&dir);
        for (package, rel) in [("dep", DEP), ("other", DEV)] {
            let file = dir.join(package).join("1/vi.lib").join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "").unwrap();
            search.packages.push(dir.join(package).join("1"));
            search.owners.insert(key(&file), package.to_string());
        }
        let manifest = Project {
            dependencies: vec![("dep".into(), Constraint::Any)],
            ..Project::default()
        };
        let uses = Uses {
            project: &manifest,
            member: true,
        };
        let vilib = |rel: &str| {
            let parts: Vec<_> = rel.split('/').collect();
            link(Kind::Symbolic(linker::Root::ViLib), &parts)
        };
        let mut seen = Seen::default();
        let found = link_problems(
            &[vilib(DEP), vilib(DEV)],
            &dir.join("V.vi"),
            &search,
            &uses,
            &dir,
            &mut seen,
        );
        let barred = Problem::Undeclared {
            link: DEV_LINK.into(),
            package: "other".into(),
            only_in: None,
        };
        assert_eq!(found, [barred]);
        let both = ["dep", "other"].map(String::from);
        assert_eq!(seen.used, HashSet::from(both));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_dependency_only_a_vi_outside_the_library_uses_is_unused() {
        let sandbox = Sandbox::with_packages(
            "lib-outside-use",
            "[dependencies]
check_fixture_dep = \"*\"",
        );
        sandbox
            .library_of(&["Helper.vi"])
            .put("Helper.vi", "Helper.vi")
            .put("UsesDep.vi", "UsesDep.vi");
        assert_eq!(sandbox.check_library().unused, ["check_fixture_dep"]);
    }

    #[test]
    fn with_no_dependencies_declared_a_member_linking_into_a_package_is_undeclared_and_nothing_is_unused()
     {
        let sandbox = Sandbox::with_packages("lib-no-dependencies", "[dependencies]");
        sandbox
            .library_of(&["UsesDep.vi"])
            .put("UsesDep.vi", "UsesDep.vi");
        let library = sandbox.check_library();
        let barred = undeclared("UsesDep.vi", DEP_LINK, "check_fixture_dep", None);
        assert_eq!(library.checked.findings, [barred]);
        assert_eq!(library.unused, Vec::<String>::new());
    }

    #[test]
    fn unused_dependencies_come_in_manifest_order() {
        let sandbox = Sandbox::with_packages(
            "lib-order",
            "[dependencies]
zeta = \"*\"
alpha = \"*\"",
        );
        sandbox
            .library_of(&["Helper.vi"])
            .put("Helper.vi", "Helper.vi");
        assert_eq!(sandbox.check_library().unused, ["zeta", "alpha"]);
    }

    #[test]
    fn a_separator_is_not_folded_when_a_dependency_is_matched_to_its_package() {
        let sandbox = Sandbox::with_packages(
            "lib-separator",
            "[dependencies]
check_fixture-dep = \"*\"",
        );
        sandbox
            .library_of(&["UsesDep.vi"])
            .put("UsesDep.vi", "UsesDep.vi");
        assert_eq!(sandbox.check_library().unused, ["check_fixture-dep"]);
    }

    #[test]
    fn nothing_is_unused_while_a_library_link_could_not_be_looked_for() {
        let sandbox =
            Sandbox::with_packages("lib-unchecked", "[dependencies]\ncheck_fixture_dep = \"*\"");
        sandbox
            .library_of(&["UsesNi.vi"])
            .put("UsesNi.vi", "UsesNi.vi");
        // The installation is not here, so the link may lead into any package.
        assert_eq!(sandbox.check_library().unused, Vec::<String>::new());
        // Found in the installation, it leads into none.
        sandbox.installed(NI_FILE);
        assert_eq!(sandbox.check_library().unused, ["check_fixture_dep"]);
    }

    #[test]
    fn nothing_is_unused_while_any_link_was_not_looked_for() {
        let manifest = project::parse(
            "[project]\nname = \"x\"\nversion = \"1.0\"\n[dependencies]\nspare = \"*\"\n",
        )
        .unwrap();
        let mut seen = Seen::default();
        assert_eq!(unused(&manifest, &seen), ["spare"]);
        for why in [
            Unchecked::Absolute,
            Unchecked::Unfollowed,
            Unchecked::Root("<resource>".into()),
        ] {
            seen.not_checked = BTreeMap::from([(why, 1)]);
            assert_eq!(unused(&manifest, &seen), Vec::<String>::new());
        }
    }

    #[test]
    fn a_dependency_whose_file_the_installation_holds_too_is_not_unused() {
        let sandbox = Sandbox::with_packages(
            "lib-shadowed",
            "[dependencies]
check_fixture_dep = \"*\"",
        );
        sandbox
            .library_of(&["UsesDep.vi"])
            .put("UsesDep.vi", "UsesDep.vi")
            .installed(&format!("vi.lib/{DEP}"));
        let library = sandbox.check_library();
        assert_eq!(library.checked.findings, []);
        assert_eq!(library.unused, Vec::<String>::new());
    }

    #[test]
    fn the_check_cannot_start_a_labview() {
        let source = include_str!("check.rs");
        for needle in [["vi", "server"].concat(), ["detect", "_labview"].concat()] {
            assert!(!source.contains(&needle), "check.rs names {needle}");
        }
    }
}
