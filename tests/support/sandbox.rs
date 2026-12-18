//! One scenario's sandbox: a temp directory, a loopback feed, and the complete
//! environment a child `lvpm` runs in.
//!
//! The test process's own environment and working directory are never touched;
//! everything goes through `Command::env` and `Command::current_dir`, so
//! scenarios can run concurrently. The child starts from an empty environment
//! plus an allow-list, so nothing about the machine or its user leaks in.

use super::events::RecordingSink;
use super::feed::{Feed, PROJECT_FEED_DIR};
use super::fixtures::{FixturePackage, PACKAGES};
use super::global;
use super::golden::Output;
use super::normalise::{Anchors, normalise};
use super::process::{self, PORT_CLOSE_DEADLINE};
use super::project::{MANIFEST_FILE, ProjectManifest};
use super::selection::DISPOSABLE_LABVIEW_ENV_VAR;
use super::tree;
use super::venv::{self, LabviewInstall, VENV_DIR};
use lvpm_core::config::Config;
use lvpm_core::ops::{Destination, DestinationFlags, OpEnv};
use lvpm_core::target::{self, LvTarget};
use std::collections::HashSet;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;
use tempfile::TempDir;

/// The LabVIEW the `@labview` scenarios work with.
pub const LABVIEW_YEAR: &str = "2026";

/// What the restore runs to take the fixture package out of the LabVIEW
/// installation. `--no-project` because the work directory can hold a
/// scenario's project, which a bare named uninstall would edit.
const FIXTURE_UNINSTALL: [&str; 6] = [
    "uninstall",
    global::FIXTURE_NAME,
    "--no-project",
    "--global",
    "--labview-version",
    LABVIEW_YEAR,
];
/// The project root and the child's working directory.
pub const WORK_DIR: &str = "work";
pub const CACHE_DIR: &str = "cache";
pub const LOCAL_PACKAGES_DIR: &str = "local-packages";
pub const LOCAL_APP_DATA_DIR: &str = "local-app-data";
pub const APP_DATA_DIR: &str = "app-data";
pub const XDG_CONFIG_DIR: &str = "xdg-config";
pub const XDG_CACHE_DIR: &str = "xdg-cache";
/// An empty `GH_CONFIG_DIR`: a `gh` on the machine finds no login in it.
pub const GH_CONFIG_DIR: &str = "gh-config";
/// The token a scenario with a fake `gh` runs with: a long unique string.
pub const FAKE_GH_TOKEN: &str = "s7-4c1d9e-gh-token";
/// What the child sees as the user's home and profile.
pub const HOME_DIR: &str = "home";
/// Where a scenario keeps the copy of a recording it has altered.
pub const ALTERED_RECORDINGS_DIR: &str = "altered-recordings";
/// The scenario's destination directory, relative to the project.
pub const DEST_DIR: &str = "dest";
pub const ALPHA_FOLDER: &str = "folder";
const TEMP_DIR_PREFIX: &str = "lvpm-acceptance-";

/// No lvpm command takes this long; a hang is a bug. A venv install with
/// `--resave` took over 2 minutes in a real LabVIEW for the pilots' 4 packages.
const RUN_TIMEOUT: Duration = Duration::from_secs(600);
/// The variable that puts lvpm in CI mode. A child has it
/// only when its sandbox was told so.
const HEADLESS_ENV_VAR: &str = "LVPM_CONFIG_CI";
/// NI's own switch, read by the LabVIEW a headless child starts (a resave, a
/// load check): without it that LabVIEW blocks on an activation prompt. lvpm
/// does not read it.
const LABVIEW_HEADLESS_ENV_VAR: &str = "LV_RTE_HEADLESS";
/// The only variables a child inherits from the test process: enough for
/// Windows and the Rust runtime to work, and nothing that names a person, a
/// machine or a configuration,.
const INHERITED_ENV_VARS: &[&str] = &[
    "SystemRoot",
    "windir",
    "PATH",
    "TEMP",
    "TMP",
    "TMPDIR",
    "ComSpec",
    "PATHEXT",
    "NUMBER_OF_PROCESSORS",
    "PROCESSOR_ARCHITECTURE",
    "OS",
    "SystemDrive",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "CommonProgramFiles",
    "ProgramData",
    // NI's Linux image sets it for its LabVIEW, which a child starts.
    "EnableCICDFeaturesForLabVIEW",
];
/// Proxy variables, in the spellings different libraries read.
const PROXY_ENV_VARS: &[&str] = &["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"];
const NO_PROXY_ENV_VARS: &[&str] = &["NO_PROXY", "no_proxy"];

/// `path` without the folders that hold a `gh`.
fn path_without_gh(path: Option<std::ffi::OsString>) -> std::ffi::OsString {
    // `glab` too: a GitLab scenario must not get the user's own token from it.
    let holds_gh = |dir: &PathBuf| {
        ["gh", "gh.exe", "glab", "glab.exe"]
            .iter()
            .any(|gh| dir.join(gh).is_file())
    };
    let kept = path
        .iter()
        .flat_map(std::env::split_paths)
        .filter(|dir| !holds_gh(dir));
    std::env::join_paths(kept).unwrap_or_default()
}

/// The ports something other than this test run is listening on, read once.
/// A venv's VI Server port follows from its path, so a sandbox is made at a
/// path whose port is free; otherwise `venv status` would report a LabVIEW
/// that is not there and `launch` would refuse to start one.
static FOREIGN_LISTENERS: LazyLock<HashSet<u16>> = LazyLock::new(|| {
    Command::new("netstat")
        .arg("-an")
        .output()
        .map(|out| venv::listening_ports(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or_default()
});
/// Whether a port can be listened on: Windows reserves blocks anew at each
/// boot, and lvpm moves a venv off a reserved port, away from `predicted_port`.
fn binds(port: u16) -> bool {
    std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_ok()
}

/// A sandbox directory whose venv port is none of those: any one path has a
/// small chance of colliding, so this is a handful of tries at most.
const MAX_DIR_ATTEMPTS: usize = 1_000;

fn create_dir_avoiding(taken: &HashSet<u16>, binds: &dyn Fn(u16) -> bool) -> TempDir {
    for _ in 0..MAX_DIR_ATTEMPTS {
        let dir = tempfile::Builder::new()
            .prefix(TEMP_DIR_PREFIX)
            .tempdir()
            .expect("create the sandbox directory");
        let port = venv::predicted_port(&dir.path().join(WORK_DIR).join(VENV_DIR));
        if !taken.contains(&port) && binds(port) {
            return dir;
        }
    }
    panic!("no sandbox path in {MAX_DIR_ATTEMPTS} tries has a free venv port");
}

/// The subcommands that put packages on a destination, take them off it, or
/// relink what is on it: each acts on the destination the way `install` does.
const CHANGES_PACKAGES: &[&str] = &["sync", "install", "uninstall", "add", "remove", "relink"];
/// Of those, the ones that make the destination equal a lock, so that they
/// take out whatever the lock does not list, whatever package they name.
const SYNCS: &[&str] = &["sync", "add", "remove"];
/// The subcommands that run in the LabVIEW `--labview-version` names, whatever
/// venv is about: hooks, a palette refresh, a start.
const ACTS_ON_A_LABVIEW: &[&str] = &["run-hooks", "refresh", "start"];
/// Of those, the ones that name no package.
const NAMES_NO_PACKAGE: &[&str] = &["refresh", "start"];

/// The LabVIEW installations on this machine, read once.
static MACHINE_TARGETS: LazyLock<Vec<LvTarget>> =
    LazyLock::new(|| target::detect_installed().unwrap_or_default());

/// The value of a flag that takes one: `--prefix dest` or `--prefix=dest`.
fn flag_value<'a>(
    arg: &'a str,
    flag: &str,
    rest: &mut impl Iterator<Item = &'a str>,
) -> Option<&'a str> {
    match arg.strip_prefix(flag) {
        Some("") => rest.next(),
        Some(value) => value.strip_prefix('='),
        None => None,
    }
}

/// Why running `lvpm <args>` from `cwd` would install or uninstall on a real
/// LabVIEW installation, or `None` when its destination is a `--prefix` tree or
/// a venv, or it would fail before reaching one. A `sync`, and so an `add` or a
/// `remove`, takes out every package its lock does not list, so no scenario may
/// point one at the user's own installation. `install <package>` inside a
/// project is an `add`, and settles its destination the same way. So does a
/// `relink`. `run-hooks`, `refresh` and `start` act in the LabVIEW that
/// `--labview-version` names, venv or not, and are settled that way.
///
/// The destination is found the way `lvpm` finds it: core's own settling of the
/// flags, the project's venv and `targets`, which are the machine's. A child
/// is headless only when the sandbox says so (`Sandbox::set_headless`, which
/// `headless` here must repeat): it inherits nothing that says so. A headless
/// child is how a project without a venv reaches an installation, so it is
/// settled that way here too. The one exception is the fixture scenario that
/// has proved the installation clean, and which has a LabVIEW answering VI
/// Server already: it may install, relink, run the hooks of and uninstall the
/// fixture package, and refresh and start (which then starts nothing), and
/// nothing else.
pub fn real_installation_risk(
    args: &[&str],
    cwd: &Path,
    targets: &[LvTarget],
    fixture_armed: bool,
    headless: bool,
) -> Option<String> {
    let mut positional: Vec<&str> = Vec::new();
    let mut flags = DestinationFlags::default();
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        if arg == "--global" {
            flags.global = true;
        } else if let Some(prefix) = flag_value(arg, "--prefix", &mut rest) {
            flags.prefix = Some(PathBuf::from(prefix));
        } else if let Some(year) = flag_value(arg, "--labview-version", &mut rest) {
            flags.labview_version = Some(year.to_string());
        } else if let Some(bits) = flag_value(arg, "--labview-bitness", &mut rest) {
            flags.labview_bitness = bits.parse().ok();
        } else if let Some(project) = flag_value(arg, "--project", &mut rest) {
            flags.project = Some(PathBuf::from(project));
        } else if !arg.starts_with('-') {
            positional.push(arg);
        }
    }
    let command = *positional.first()?;
    let by_labview = ACTS_ON_A_LABVIEW.contains(&command);
    if !CHANGES_PACKAGES.contains(&command) && !by_labview {
        return None;
    }
    let sink = RecordingSink::default();
    let config = Config {
        log_dir: Default::default(),
        venv_title: Default::default(),
        cache: PathBuf::new(),
        hooks_run: Vec::new(),
        local_sources: Vec::new(),
        venv_dir: PathBuf::from(VENV_DIR),
        ..Default::default()
    };
    let mut env = OpEnv::new(&sink, config, targets.to_vec(), cwd.to_path_buf());
    env.flags = flags;
    env.headless = headless;
    // Where it does not resolve, the command fails before it changes anything.
    // Read, not write: `lvpm` itself refuses `--labview-version` without
    // `--global`, and this guard must refuse whatever it would not.
    let roots = match by_labview {
        // `run-hooks`, `refresh` and `start` all settle `--global` alone as
        // `lvpm` does, through `flagged_roots`.
        true => env
            .flagged_roots()
            .ok()
            .filter(|roots| roots.target.is_some())?,
        false => {
            let Ok(Destination::Global(roots)) = env.read_destination() else {
                return None;
            };
            roots
        }
    };
    let names_only_the_fixture = NAMES_NO_PACKAGE.contains(&command)
        || positional
            .get(1)
            .is_some_and(|package| package.split('@').next() == Some(global::FIXTURE_NAME));
    // A named install or uninstall without `--no-project` edits a project and
    // syncs it, if the work directory holds one: treat it as a sync.
    let syncs = SYNCS.contains(&command)
        || (["install", "uninstall"].contains(&command) && !args.contains(&"--no-project"));
    if fixture_armed && !syncs && names_only_the_fixture {
        return None;
    }
    let installation = roots
        .target
        .map_or_else(String::new, |target| format!(" ({})", target.label()));
    Some(format!(
        "refusing to run `lvpm {}`: its destination is a real LabVIEW installation{installation}, \
         and `{command}` would change it",
        args.join(" ")
    ))
}

/// What the sandbox has learned from running `lvpm`, kept because it is gone
/// from disk by the time the output is normalised (`venv remove`).
#[derive(Debug, Default)]
struct Learned {
    venv_port: Option<u16>,
    labview: Option<LabviewInstall>,
    /// The LabVIEW installation's own VI Server port.
    labview_port: Option<u16>,
    /// Set once the scenario has checked the installation is free of the
    /// fixture, which is what allows it to be touched and cleaned up.
    global_fixture_armed: bool,
    /// Whether `%ProgramData%/lvpm` existed before the scenario started.
    store_existed: bool,
    /// A `@disposable-labview` scenario in a container thrown away after the
    /// run: the guard against changing the installation is off for it.
    disposable_labview: bool,
}

#[derive(Debug)]
pub struct Sandbox {
    dir: TempDir,
    feed: OnceLock<Feed>,
    /// The `host:port` of the scenario's loopback OCI registry, once it has one.
    registry: OnceLock<String>,
    learned: Mutex<Learned>,
    /// Folders configured as local sources after the sandbox's own.
    more_local_sources: Mutex<Vec<PathBuf>>,
    /// Whether the children run with `LVPM_CONFIG_CI` set: only the scenarios
    /// that ask for it, and only their own children.
    headless: AtomicBool,
    /// The GitHub API the children use and the token they carry, once a
    /// scenario has said; until then they have neither.
    github: Mutex<Option<(String, Option<String>)>>,
    /// Variables a scenario has set for the children, and only for them.
    child_env: Mutex<Vec<(String, String)>>,
}

impl Sandbox {
    pub fn new() -> Sandbox {
        let dir = create_dir_avoiding(&FOREIGN_LISTENERS, &binds);
        let sandbox = Sandbox {
            dir,
            feed: OnceLock::new(),
            registry: OnceLock::new(),
            learned: Mutex::new(Learned::default()),
            more_local_sources: Mutex::new(Vec::new()),
            headless: AtomicBool::new(false),
            github: Mutex::new(None),
            child_env: Mutex::new(Vec::new()),
        };
        for name in [
            WORK_DIR,
            CACHE_DIR,
            LOCAL_PACKAGES_DIR,
            LOCAL_APP_DATA_DIR,
            APP_DATA_DIR,
            XDG_CONFIG_DIR,
            XDG_CACHE_DIR,
            GH_CONFIG_DIR,
            HOME_DIR,
        ] {
            std::fs::create_dir_all(sandbox.root().join(name)).expect("create a sandbox directory");
        }
        sandbox
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    pub fn work_dir(&self) -> PathBuf {
        self.root().join(WORK_DIR)
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root().join(CACHE_DIR)
    }

    pub fn venv_dir(&self) -> PathBuf {
        self.work_dir().join(VENV_DIR)
    }

    /// Where `lvpm config set` writes on this platform.
    pub fn config_file(&self) -> PathBuf {
        let base = if cfg!(windows) {
            LOCAL_APP_DATA_DIR
        } else {
            XDG_CONFIG_DIR
        };
        self.root().join(base).join("lvpm").join("config.toml")
    }

    pub fn serve_feed(&mut self, packages: &[FixturePackage]) {
        self.feed = OnceLock::from(Feed::start(packages));
    }

    /// The loopback feed: the fixture packages, started on first use unless
    /// `serve_feed` started another.
    pub fn feed(&self) -> &Feed {
        self.feed.get_or_init(|| Feed::start(PACKAGES))
    }

    /// Make the working directory a project whose only source is the feed of
    /// fixture packages.
    pub fn use_loopback_project(&self) {
        self.use_project_source(PROJECT_FEED_DIR);
    }

    /// A project whose only source is the loopback feed's `dir`.
    pub fn use_project_source(&self, dir: &str) {
        self.write_manifest(
            &ProjectManifest::new().source("loopback", &self.feed().source_url(dir)),
        );
    }

    /// The same project as `use_loopback_project`, requiring at least the
    /// given LabVIEW year.
    pub fn use_loopback_project_for_labview(&self, year: &str) {
        let source = self.feed().source_url(PROJECT_FEED_DIR);
        self.write_manifest(
            &ProjectManifest::new()
                .labview(year)
                .source("loopback", &source),
        );
    }

    /// A project for LabVIEW `year` whose `[sources]` are the loopback feed's
    /// `dirs`, in this order, each named as its folder is.
    pub fn use_project_sources(&self, year: &str, dirs: &[&str]) {
        let manifest = dirs
            .iter()
            .fold(ProjectManifest::new().labview(year), |m, dir| {
                m.source(dir.trim_matches('/'), &self.feed().source_url(dir))
            });
        self.write_manifest(&manifest);
    }

    fn write_manifest(&self, manifest: &ProjectManifest) {
        std::fs::write(self.work_dir().join(MANIFEST_FILE), manifest.render())
            .expect("write the project manifest");
    }

    /// An empty destination directory in the working directory.
    pub fn make_empty_dest(&self) {
        std::fs::create_dir_all(self.work_dir().join(DEST_DIR)).expect("create the destination");
    }

    /// A folder in the working directory holding `alpha-1.0.vip`.
    pub fn make_folder_with_alpha(&self) {
        let alpha = FixturePackage::find("alpha", "1.0");
        let folder = self.work_dir().join(ALPHA_FOLDER);
        std::fs::create_dir_all(&folder).expect("create the folder");
        std::fs::write(folder.join(alpha.file_name()), alpha.build_vip()).expect("write alpha");
    }

    /// Put a package in the folder lvpm reads local packages from, so that
    /// `install <name>` finds it without any feed listing it.
    pub fn put_local_package(&self, package: &FixturePackage) {
        let path = self
            .root()
            .join(LOCAL_PACKAGES_DIR)
            .join(package.file_name());
        std::fs::write(path, package.build_vip()).expect("write the local package");
    }

    /// Take a package out of the folder lvpm reads local packages from.
    pub fn remove_local_package(&self, package: &FixturePackage) {
        let path = self
            .root()
            .join(LOCAL_PACKAGES_DIR)
            .join(package.file_name());
        std::fs::remove_file(path).expect("remove the local package");
    }

    /// Empty the folder lvpm reads local packages from.
    pub fn clear_local_packages(&self) {
        let folder = self.root().join(LOCAL_PACKAGES_DIR);
        for entry in std::fs::read_dir(&folder).expect("read the local package folder") {
            std::fs::remove_file(entry.expect("a directory entry").path())
                .expect("remove a local package");
        }
    }

    /// Take the folder lvpm reads local packages from away altogether. It is
    /// still configured as a source, as a folder that has since been deleted is.
    pub fn remove_local_packages_dir(&self) {
        std::fs::remove_dir_all(self.root().join(LOCAL_PACKAGES_DIR))
            .expect("remove the local package folder");
    }

    /// Configure one more folder to read local packages from, after the
    /// sandbox's own, and make it.
    pub fn add_local_source_folder(&self, name: &str) -> PathBuf {
        let folder = self.root().join(name);
        std::fs::create_dir_all(&folder).expect("create the folder");
        self.more_local_sources().push(folder.clone());
        folder
    }

    fn more_local_sources(&self) -> MutexGuard<'_, Vec<PathBuf>> {
        self.more_local_sources
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Run the children against a loopback OCI registry at `origin`
    /// (`host:port`): its address is `<registry>` in their output, and no proxy
    /// stands between them and it.
    pub fn set_registry(&self, origin: &str) {
        self.registry
            .set(origin.to_string())
            .expect("one registry per scenario");
        for name in NO_PROXY_ENV_VARS {
            self.set_child_env(name, "127.0.0.1,localhost");
        }
    }

    /// Where a scenario's Docker config (`config.json`) is kept.
    pub fn docker_config_dir(&self) -> PathBuf {
        self.root().join("docker-config")
    }

    /// Where a scenario's credential helpers are installed.
    pub fn helper_dir(&self) -> PathBuf {
        self.root().join("helpers")
    }

    /// Where a scenario's fake `gh` is installed.
    pub fn gh_dir(&self) -> PathBuf {
        self.root().join("gh-bin")
    }

    /// From now on, run the children with `GH_TOKEN` set and a `PATH` that has
    /// no `gh` but the one a scenario installs in [`Sandbox::gh_dir`]: a `gh` on
    /// the machine is never run. Without an installed one, gh is not installed.
    pub fn use_fake_gh(&self) {
        std::fs::create_dir_all(self.gh_dir()).expect("create the gh directory");
        let system = path_without_gh(std::env::var_os("PATH"));
        let path = std::iter::once(self.gh_dir()).chain(std::env::split_paths(&system));
        let path = std::env::join_paths(path).expect("the gh directory joins PATH");
        self.set_child_env("PATH", &path.to_string_lossy());
        self.set_child_env("GH_TOKEN", FAKE_GH_TOKEN);
    }

    /// From now on, let the children reach a loopback GitLab fake past the
    /// proxy, and find no `gh` or `glab` of the machine's.
    pub fn use_gitlab(&self) {
        for name in NO_PROXY_ENV_VARS {
            self.set_child_env(name, "127.0.0.1,localhost");
        }
        let has_path = (self.child_env.lock())
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|(name, _)| name == "PATH");
        if !has_path {
            let path = path_without_gh(std::env::var_os("PATH"));
            self.set_child_env("PATH", &path.to_string_lossy());
        }
    }

    /// The directory of the scenario's fake `glab`.
    pub fn glab_dir(&self) -> PathBuf {
        self.root().join("glab")
    }

    /// From now on, run the children with the fake `glab` in front of a
    /// system `PATH` that has no other.
    pub fn use_fake_glab(&self) {
        let system = path_without_gh(std::env::var_os("PATH"));
        let path = std::iter::once(self.glab_dir()).chain(std::env::split_paths(&system));
        let path = std::env::join_paths(path).expect("the glab directory joins PATH");
        self.set_child_env("PATH", &path.to_string_lossy());
    }

    /// From now on, run the children with `DOCKER_CONFIG` at the scenario's
    /// Docker config, and its helper directory in front of the system `PATH`
    /// and nothing else added, so only the helpers a scenario installed are found.
    pub fn use_docker_config(&self) {
        let (config, helpers) = (self.docker_config_dir(), self.helper_dir());
        std::fs::create_dir_all(&config).expect("create the Docker config directory");
        std::fs::create_dir_all(&helpers).expect("create the helper directory");
        self.set_child_env("DOCKER_CONFIG", &config.to_string_lossy());
        let system = std::env::var_os("PATH").unwrap_or_default();
        let path = std::iter::once(helpers).chain(std::env::split_paths(&system));
        let path = std::env::join_paths(path).expect("the helper directory joins PATH");
        self.set_child_env("PATH", &path.to_string_lossy());
    }

    /// Empty the cache: no feed body, no archive, no import.
    pub fn empty_cache(&self) {
        let cache = self.cache_dir();
        std::fs::remove_dir_all(&cache).expect("empty the cache");
        std::fs::create_dir_all(&cache).expect("recreate the cache directory");
    }

    /// Where the cache keeps the archive with this SHA-256.
    pub fn cache_blob(&self, sha256: &str) -> PathBuf {
        self.cache_dir()
            .join("content")
            .join("sha256")
            .join(&sha256[..2])
            .join(sha256)
    }

    /// Make the working directory a project that reads only the folder of
    /// local packages: no hosted source, and not the public feeds. `labview`
    /// is the oldest LabVIEW it is meant for, if it says.
    pub fn use_local_project(&self, labview: Option<&str>) {
        let manifest = match labview {
            Some(year) => ProjectManifest::new().labview(year),
            None => ProjectManifest::new(),
        };
        self.write_manifest(&manifest);
    }

    /// Let this scenario's commands change the LabVIEW installation. Panics
    /// unless `LVPM_TEST_DISPOSABLE_LABVIEW=1` says the machine is thrown away
    /// after the run, which only CI's container scripts set.
    pub fn use_disposable_labview(&self) {
        assert!(
            std::env::var(DISPOSABLE_LABVIEW_ENV_VAR).is_ok_and(|v| v == "1"),
            "a disposable LabVIEW needs {DISPOSABLE_LABVIEW_ENV_VAR}=1"
        );
        self.copy_labview_conf_into_home();
        self.learned().disposable_labview = true;
    }

    /// On Linux lvpm and the LabVIEW it starts read VI Server's settings from
    /// $HOME, which a child has as the sandbox's home: the real one is copied
    /// there. Nothing on Windows, where they are beside the exe.
    fn copy_labview_conf_into_home(&self) {
        if cfg!(windows) {
            return;
        }
        let real = real_labview_conf();
        let copy = self.global_labview_conf();
        std::fs::create_dir_all(copy.parent().unwrap()).expect("create the conf folder");
        std::fs::copy(&real, &copy)
            .unwrap_or_else(|e| panic!("copy {} into the sandbox: {e}", real.display()));
    }

    /// Whether `use_disposable_labview` was called for this scenario.
    pub fn is_disposable_labview(&self) -> bool {
        self.learned().disposable_labview
    }

    /// The global LabVIEW's `labview.conf` as a child sees it, on Linux.
    pub fn global_labview_conf(&self) -> PathBuf {
        self.root().join(HOME_DIR).join(labview_conf_below_home())
    }

    /// From now on, run the sandbox's children with `LVPM_CONFIG_CI` set (or
    /// not). The test process's own environment is never touched.
    pub fn set_headless(&self, headless: bool) {
        self.headless.store(headless, Ordering::SeqCst);
    }

    /// Lets the children past the sandbox's loopback proxy, which keeps every
    /// other scenario off the network.
    pub fn reach_the_real_network(&self) {
        for name in NO_PROXY_ENV_VARS {
            self.set_child_env(name, "*");
        }
    }

    /// From now on, run the sandbox's children with `name` set to `value`, an
    /// empty one included. The test process's own environment is never touched.
    pub fn set_child_env(&self, name: &str, value: &str) {
        let mut vars = self
            .child_env
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        vars.retain(|(set, _)| set != name);
        vars.push((name.to_string(), value.to_string()));
    }

    /// From now on, run the children without `name` in their environment, though
    /// an earlier step of the scenario (such as [`Sandbox::use_fake_gh`]) set it.
    pub fn remove_child_env(&self, name: &str) {
        let mut vars = self
            .child_env
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        vars.retain(|(set, _)| set != name);
    }

    /// From now on, run the children against the GitHub API at `api`, with
    /// `token` as `GH_TOKEN` when there is one. Nothing else reaches them.
    pub fn set_github(&self, api: &str, token: Option<&str>) {
        let github = (api.to_string(), token.map(str::to_string));
        *self.github.lock().unwrap_or_else(PoisonError::into_inner) = Some(github);
    }

    fn is_headless(&self) -> bool {
        self.headless.load(Ordering::SeqCst)
    }

    /// Run `lvpm` as a scenario's setup, which must succeed.
    pub fn setup_lvpm(&self, args: &[&str]) {
        let output = self.run_lvpm(args, None);
        assert_eq!(
            output.exit_code,
            0,
            "setup `lvpm {}` failed: {output:?}",
            args.join(" ")
        );
    }

    /// Run the built `lvpm` with `args` in this sandbox; `input` is what its
    /// stdin carries, for commands that ask a question.
    pub fn run_lvpm(&self, args: &[&str], input: Option<&str>) -> Output {
        self.run_lvpm_in(&self.work_dir(), args, input)
    }

    /// [`Sandbox::run_lvpm`] in `cwd` instead of the working directory.
    pub fn run_lvpm_in(&self, cwd: &Path, args: &[&str], input: Option<&str>) -> Output {
        self.refuse_a_real_installation(args, cwd, &MACHINE_TARGETS);
        let mut command = Command::new(env!("CARGO_BIN_EXE_lvpm"));
        command.args(args).current_dir(cwd);
        self.apply_environment(&mut command);
        let output = process::run_within(command, input, RUN_TIMEOUT)
            .unwrap_or_else(|why| panic!("`lvpm {}` did not finish: {why}", args.join(" ")));
        self.learn_venv_port();
        output
    }

    /// Panics rather than let `lvpm <args>` change a real LabVIEW installation
    /// (see `real_installation_risk`), unless the scenario called
    /// `use_disposable_labview`.
    fn refuse_a_real_installation(&self, args: &[&str], cwd: &Path, targets: &[LvTarget]) {
        if self.learned().disposable_labview {
            return;
        }
        let fixture_armed = self.learned().global_fixture_armed;
        let headless = self.is_headless();
        if let Some(why) = real_installation_risk(args, cwd, targets, fixture_armed, headless) {
            panic!("{why}");
        }
    }

    /// The environment of a child: empty, then the allow-list, then the
    /// sandbox's own settings.
    pub fn apply_environment(&self, command: &mut Command) {
        command.env_clear();
        for name in INHERITED_ENV_VARS {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        // A LabVIEW started without USER never answers VI Server on Linux. NI's
        // image runs as root, which names no person; any other user stays out.
        if !cfg!(windows) && std::env::var_os("USER").is_some_and(|user| user == "root") {
            command.env("USER", "root");
        }
        let root = self.root();
        let home = root.join(HOME_DIR);
        let local_sources: Vec<PathBuf> = std::iter::once(root.join(LOCAL_PACKAGES_DIR))
            .chain(self.more_local_sources().iter().cloned())
            .collect();
        command
            .env("USERPROFILE", &home)
            .env("HOME", &home)
            .env("LOCALAPPDATA", root.join(LOCAL_APP_DATA_DIR))
            .env("APPDATA", root.join(APP_DATA_DIR))
            .env("XDG_CONFIG_HOME", root.join(XDG_CONFIG_DIR))
            .env("XDG_CACHE_HOME", root.join(XDG_CACHE_DIR))
            .env("GH_CONFIG_DIR", root.join(GH_CONFIG_DIR))
            .env("LVPM_CONFIG_CACHE", self.cache_dir())
            .env(
                "LVPM_CONFIG_SOURCES_LOCAL",
                std::env::join_paths(&local_sources).expect("local source paths join"),
            );
        // Without a feed to catch them, requests would leave the machine.
        let proxy = self.feed().proxy_url();
        for name in PROXY_ENV_VARS {
            command.env(name, &proxy);
        }
        for name in NO_PROXY_ENV_VARS {
            command.env(name, "");
        }
        if self.is_headless() {
            command.env(HEADLESS_ENV_VAR, "true");
            command.env(LABVIEW_HEADLESS_ENV_VAR, "1");
        }
        for (name, value) in &*self
            .child_env
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            command.env(name, value);
        }
        if let Some((api, token)) = &*self.github.lock().unwrap_or_else(PoisonError::into_inner) {
            command.env("GITHUB_API_URL", api);
            // The fake is on loopback, which the proxy above would catch.
            for name in NO_PROXY_ENV_VARS {
                command.env(name, "127.0.0.1,localhost");
            }
            // A `gh` on the machine answers `gh auth token` from the user's
            // keyring, which an empty GH_CONFIG_DIR does not hide: none is run.
            // Unless the scenario set one (`use_fake_gh`): that holds its fake gh.
            let sets_path = (self.child_env.lock())
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .any(|(name, _)| name == "PATH");
            if !sets_path {
                command.env("PATH", path_without_gh(std::env::var_os("PATH")));
            }
            if let Some(token) = token {
                command.env("GH_TOKEN", token);
            }
        }
    }

    /// Find the installation of LabVIEW `LABVIEW_YEAR` the way `lvpm` does, so
    /// that its directory and build number can be told apart from the rest of
    /// the output.
    pub fn detect_labview(&self) {
        let listing = self.run_lvpm(&["targets"], None);
        let install = venv::find_labview(&listing.stdout, LABVIEW_YEAR)
            .unwrap_or_else(|| panic!("LabVIEW {LABVIEW_YEAR} is not installed: {listing:?}"));
        self.learned().labview = Some(install);
        // A venv's ini is copied from the conf in $HOME, so a child must find
        // the real one there (NI's image keeps `unattended=True` in it).
        if !cfg!(windows) && real_labview_conf().is_file() {
            self.copy_labview_conf_into_home();
        }
    }

    fn learn_venv_port(&self) {
        if let Some(port) = venv::read_port(&self.work_dir()) {
            // The first port is the predicted one (the sandbox's path was
            // picked for it). A later launch may find it held, in TIME_WAIT
            // say, and lvpm then takes another port of its venv range.
            let first_launch = self.learned().venv_port.is_none();
            let predicted = venv::predicted_port(&self.venv_dir());
            assert!(
                match first_launch {
                    true => port == predicted,
                    false => venv::VENV_PORTS.contains(&port),
                },
                "lvpm gave the venv port {port}: predicted {predicted}, first launch {first_launch}"
            );
            self.learned().venv_port = Some(port);
        }
    }

    /// Stop whatever the sandbox started that is still running (a LabVIEW on
    /// its venv), and say whether the venv's VI Server port is now quiet.
    pub fn close_venv_labview(&self) -> bool {
        let Some(port) = self.learned().venv_port else {
            return true;
        };
        process::stop_processes_in(&self.venv_dir());
        process::wait_until_port_is_quiet(port, PORT_CLOSE_DEADLINE)
    }

    /// `text` with this sandbox's own paths, address and clock readings
    /// replaced.
    pub fn normalised_text(&self, text: &str) -> String {
        let origin = self.feed.get().map(Feed::origin);
        let temp_dir = std::env::temp_dir();
        let learned = self.learned();
        let mut anchors = Anchors::new(self.root());
        anchors.feed_origin = origin.as_deref();
        anchors.registry_origin = self.registry.get().map(String::as_str);
        anchors.labview_dir = learned
            .labview
            .as_ref()
            .map(|install| install.dir.as_path());
        anchors.labview_version = learned
            .labview
            .as_ref()
            .map(|install| install.version.as_str());
        anchors.venv_port = learned.venv_port;
        anchors.labview_port = learned.labview_port;
        anchors.temp_dir = Some(temp_dir.as_path());
        normalise(text, &anchors)
    }

    /// The output as it is recorded: normalised, with no file listing.
    pub fn normalised(&self, output: &Output) -> Output {
        Output {
            stdout: self.normalised_text(&output.stdout),
            stderr: self.normalised_text(&output.stderr),
            exit_code: output.exit_code,
            tree: output.tree.clone(),
        }
    }

    /// The names of the files under `relative` (to the working directory), for
    /// files LabVIEW rewrites on every save, which cannot be hashed.
    pub fn list_file_names(&self, relative: &str) -> String {
        let work = self.work_dir();
        tree::list_names(&work.join(relative), &work)
    }

    /// The files under `relative` (to the working directory), each with the
    /// SHA-256 of its normalised content, as recorded in `tree.txt`.
    pub fn list_files(&self, relative: &str) -> String {
        let work = self.work_dir();
        tree::list_files(&work.join(relative), &work, |text| {
            self.normalised_text(text)
        })
    }

    /// Make sure the LabVIEW installation is free of the fixture package and
    /// that its VI Server is answering, then allow the scenario to install the
    /// fixture into it. Refuses (panics) otherwise: nothing that was not put
    /// there by this scenario may ever be removed, and a LabVIEW is never
    /// started or restarted on the user's behalf.
    pub fn require_clean_labview_installation(&self) {
        let labview = self.detected_labview();
        let program_data = global::program_data();
        let existing = global::leftovers(&labview.dir, &program_data, &global::marker_path());
        assert!(
            existing.is_empty(),
            "refusing to touch the LabVIEW installation: {existing:?} already exist"
        );
        let prefs = real_labview_prefs(&labview.dir);
        let ini = std::fs::read_to_string(&prefs)
            .unwrap_or_else(|e| panic!("reading {}: {e}", prefs.display()));
        let port = global::vi_server_port(&ini);
        assert!(
            global::vi_server_enabled(&ini),
            "LabVIEW {LABVIEW_YEAR} has VI Server switched off in {}",
            prefs.display()
        );
        self.copy_labview_conf_into_home();
        // A run that holds the claim found nothing on the port, so it starts
        // its own LabVIEW, and ends it when the run is over. A headless run
        // claims nothing: its CI script started the LabVIEW.
        if !process::port_is_listening(port) {
            let started = global::start_claimed_labview(&labview.dir, port)
                .unwrap_or_else(|why| panic!("{why}"));
            assert!(
                started,
                "LabVIEW {LABVIEW_YEAR} is not answering VI Server on port {port}, and this run \
                 does not hold the global LabVIEW claim, so it starts none"
            );
        }
        let mut learned = self.learned();
        learned.labview_port = Some(port);
        learned.store_existed = global::store_dir(&program_data).exists();
        learned.global_fixture_armed = true;
    }

    /// The directory of the LabVIEW `detect_labview` found.
    pub fn labview_dir(&self) -> PathBuf {
        self.detected_labview().dir
    }

    fn detected_labview(&self) -> LabviewInstall {
        let detected = self.learned().labview.clone();
        // The lock is released before this can panic, so a refusal does not
        // poison what `Drop` needs to clean up with.
        detected.unwrap_or_else(|| panic!("detect LabVIEW {LABVIEW_YEAR} first"))
    }

    /// What has been learned so far. A scenario that panicked while holding
    /// the lock must still be cleaned up after, so a poisoned lock is used as is.
    fn learned(&self) -> MutexGuard<'_, Learned> {
        self.learned.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the fixture's hook wrote to the marker file, if it has run since
    /// the marker was last removed.
    pub fn hook_marker(&self) -> Option<String> {
        global::read_marker(&global::marker_path())
    }

    pub fn remove_hook_marker(&self) {
        std::fs::remove_file(global::marker_path()).ok();
    }

    /// What of the fixture package is still on the LabVIEW installation or in
    /// lvpm's store.
    pub fn fixture_leftovers(&self) -> Vec<PathBuf> {
        let labview = self.detected_labview();
        global::leftovers(
            &labview.dir,
            &global::program_data(),
            &global::marker_path(),
        )
    }

    /// The fixture's payload on the installation.
    pub fn fixture_payload(&self) -> PathBuf {
        global::fixture_dir(&self.detected_labview().dir).join("payload.vi")
    }

    /// Put the installation back as the scenario found it: uninstall the
    /// fixture through lvpm if lvpm still has it, delete whatever is left of
    /// it, and report anything that could not be removed.
    pub fn restore_labview_installation(&self) -> Result<(), String> {
        let (armed, store_existed) = {
            let learned = self.learned();
            (learned.global_fixture_armed, learned.store_existed)
        };
        if !armed {
            return Ok(());
        }
        let labview = self.detected_labview();
        let program_data = global::program_data();
        if !global::manifests(&program_data).is_empty() {
            self.run_lvpm(&FIXTURE_UNINSTALL, None);
        }
        global::remove_leftovers(&labview.dir, &program_data, &global::marker_path())?;
        if !store_existed {
            global::remove_empty_dirs(&global::store_dir(&program_data));
        }
        self.learned().global_fixture_armed = false;
        match self.fixture_leftovers().as_slice() {
            [] => Ok(()),
            left => Err(format!("still present: {left:?}")),
        }
    }
}

impl Drop for Sandbox {
    /// A scenario that failed half way must not leave a LabVIEW or the
    /// fixture package behind.
    fn drop(&mut self) {
        if let Err(why) = self.restore_labview_installation() {
            eprintln!("could not remove the fixture from the LabVIEW installation: {why}");
        }
        let venv_was_made = self.learned().venv_port.is_some();
        if venv_was_made {
            process::stop_processes_in(&self.venv_dir());
        }
    }
}

/// The preferences the global LabVIEW reads: `LabVIEW.ini` beside the exe on
/// Windows, the test process's own `labview.conf` on Linux.
fn real_labview_prefs(labview_dir: &Path) -> PathBuf {
    match cfg!(windows) {
        true => labview_dir.join("LabVIEW.ini"),
        false => real_labview_conf(),
    }
}

/// The test process's own `labview.conf`, on Linux.
fn real_labview_conf() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME is set")).join(labview_conf_below_home())
}

/// Where LabVIEW on Linux keeps its preferences, below the user's home.
fn labview_conf_below_home() -> PathBuf {
    Path::new("natinst/.config")
        .join(format!("LabVIEW-{LABVIEW_YEAR}"))
        .join("labview.conf")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::support::feed::{JKI_FEED_INDEX, NI_FEED_DIR, index_path};
    use crate::support::fixtures::PACKAGES;

    fn sandbox_with_feed() -> Sandbox {
        let mut sandbox = Sandbox::new();
        sandbox.serve_feed(PACKAGES);
        sandbox
    }

    // ---- nothing reaches the user's own LabVIEW installation ----

    /// The installation of a machine that has LabVIEW 2026, which is not the
    /// one these tests run on.
    fn labview_2026() -> LvTarget {
        LvTarget {
            version: 26.3,
            bitness: 64,
            path: PathBuf::from("LabVIEW 2026"),
        }
    }

    fn risky(command_line: &str, fixture_armed: bool) -> bool {
        let args: Vec<&str> = command_line.split_whitespace().collect();
        let cwd = tempfile::tempdir().expect("a working directory");
        real_installation_risk(&args, cwd.path(), &[labview_2026()], fixture_armed, false).is_some()
    }

    /// Would `command_line`, run headless in a project that has a manifest for
    /// LabVIEW 2026 and no venv, change a real installation?
    fn risky_headless_in_a_project(command_line: &str) -> bool {
        let args: Vec<&str> = command_line.split_whitespace().collect();
        let cwd = tempfile::tempdir().expect("a working directory");
        std::fs::write(
            cwd.path().join(MANIFEST_FILE),
            "[project]\nname = \"demo\"\nlabview = \">=2026\"\n",
        )
        .expect("write a manifest");
        real_installation_risk(&args, cwd.path(), &[labview_2026()], false, true).is_some()
    }

    #[test]
    fn a_sync_install_or_uninstall_into_a_prefix_tree_is_allowed_whatever_else_is_said() {
        for command in [
            "sync --prefix dest",
            "sync --dry-run --prefix dest",
            "install --prefix dest",
            "install beta --prefix=dest",
            "uninstall beta --prefix dest",
            "install beta --prefix dest --labview-version 2026",
            "--prefix dest sync --global --labview-version 2026",
        ] {
            assert!(!risky(command, false), "{command}");
        }
    }

    #[test]
    fn a_sync_install_or_uninstall_that_settles_on_a_real_installation_is_refused() {
        for command in [
            "install beta --labview-version 2026",
            "install --labview-version 2026",
            "sync --labview-version=2026",
            "sync --global --labview-version 2026",
            "sync --dry-run --labview-version 2026",
            "uninstall --all --labview-version 2026",
            "uninstall beta --global --labview-version 2026",
        ] {
            assert!(risky(command, false), "{command}");
        }
    }

    #[test]
    fn an_add_syncs_so_it_is_refused_at_a_real_installation_and_allowed_into_a_prefix_tree() {
        for command in [
            "add gamma --prefix dest",
            "add gamma@>=0.5 --group dev --prefix=dest",
            "add gamma --dry-run --prefix dest",
        ] {
            assert!(!risky(command, false), "{command}");
        }
        for command in [
            "add gamma --labview-version 2026",
            "add gamma@1.0 --group dev --labview-version=2026",
            "add gamma --dry-run --global --labview-version 2026",
        ] {
            assert!(risky(command, false), "{command}");
        }
        // Not even the fixture, which an install may put there once armed: an
        // add syncs, and a sync takes out what the lock does not list.
        assert!(risky("add lvpm_test_fixture --labview-version 2026", true));
        // Nothing it settles on is a real installation without a destination.
        assert!(!risky("add gamma", false));
        assert!(risky_headless_in_a_project("add gamma"));
        assert!(!risky_headless_in_a_project("add gamma --prefix dest"));
    }

    #[test]
    fn a_remove_syncs_so_it_is_refused_at_a_real_installation_and_allowed_into_a_prefix_tree() {
        for command in [
            "remove gamma --prefix dest",
            "remove gamma --group dev --prefix=dest",
            "remove gamma --dry-run --prefix dest",
        ] {
            assert!(!risky(command, false), "{command}");
        }
        for command in [
            "remove gamma --labview-version 2026",
            "remove gamma --group dev --labview-version=2026",
            "remove gamma --dry-run --global --labview-version 2026",
        ] {
            assert!(risky(command, false), "{command}");
        }
        assert!(risky(
            "remove lvpm_test_fixture --labview-version 2026",
            true
        ));
        assert!(!risky("remove gamma", false));
        assert!(risky_headless_in_a_project("remove gamma"));
        assert!(!risky_headless_in_a_project("remove gamma --prefix dest"));
    }

    #[test]
    fn a_named_install_in_a_project_is_an_add_and_settles_on_the_same_destination() {
        // Without a destination flag it is an add: a headless project with no
        // venv means the installation. With one it is the plain install it was.
        assert!(risky_headless_in_a_project("install gamma"));
        assert!(!risky_headless_in_a_project("install gamma --prefix dest"));
        assert!(risky(
            "install gamma --global --labview-version 2026",
            false
        ));
    }

    #[test]
    fn one_that_settles_nowhere_fails_before_it_changes_anything_and_is_allowed() {
        // No prefix, no venv, no LabVIEW named, and the child is not headless:
        // `lvpm` says to pick a destination.
        for command in [
            "sync",
            "install",
            "install beta",
            "sync --locked --frozen",
            "uninstall --all",
        ] {
            assert!(!risky(command, false), "{command}");
        }
    }

    #[test]
    fn a_labview_version_alone_is_refused_though_lvpm_itself_refuses_it_too() {
        // `lvpm` says "add --global" to these; the guard stays a superset of
        // that rule, so a regression of it fails here instead of in LabVIEW.
        for command in [
            "install beta --labview-version 2026",
            "sync --labview-version 2026",
        ] {
            assert!(risky(command, false), "{command}");
        }
    }

    #[test]
    fn a_global_alone_settles_on_the_only_installation_and_is_refused() {
        for command in [
            "sync --global",
            "install beta --global",
            "uninstall --all --global",
        ] {
            assert!(risky(command, false), "{command}");
        }
    }

    #[test]
    fn a_global_with_a_labview_version_is_refused() {
        for command in [
            "sync --global --labview-version 2026",
            "install beta --global --labview-version=2026",
        ] {
            assert!(risky(command, false), "{command}");
        }
    }

    #[test]
    fn a_labview_bitness_picks_between_two_installations_of_a_year_and_is_still_refused() {
        // `--global` alone with both bitnesses installed asks "which LabVIEW?",
        // so a guard that ignores `--labview-bitness` lets the one `lvpm`
        // settles on through.
        let both = |bitness| LvTarget {
            version: 26.3,
            bitness,
            path: PathBuf::from(format!("LabVIEW 2026 {bitness}")),
        };
        let targets = [both(64), both(32)];
        let cwd = tempfile::tempdir().expect("a working directory");
        let risky_here = |command_line: &str| {
            let args: Vec<&str> = command_line.split_whitespace().collect();
            real_installation_risk(&args, cwd.path(), &targets, false, false).is_some()
        };
        assert!(!risky_here("install beta --global"), "which LabVIEW?");
        for command in [
            "install beta --global --labview-bitness 32",
            "install beta --global --labview-bitness=64",
            "install beta --labview-bitness 32 --global --labview-version 2026",
        ] {
            assert!(risky_here(command), "{command}");
        }
    }

    #[test]
    fn the_fixture_uninstall_the_restore_runs_names_global_and_the_guard_lets_it_through() {
        let command = FIXTURE_UNINSTALL.join(" ");
        assert!(command.contains(" --global "), "{command}");
        assert!(!risky(&command, true));
        assert!(risky(&command, false), "before it is armed");
    }

    #[test]
    fn only_the_fixture_may_be_installed_or_uninstalled_and_only_once_the_installation_is_proved_clean()
     {
        for command in [
            "install lvpm_test_fixture --no-project --labview-version 2026",
            "install lvpm_test_fixture@1.0 --no-project --labview-version 2026",
            "uninstall lvpm_test_fixture --no-project --labview-version 2026",
        ] {
            assert!(!risky(command, true), "{command}");
            assert!(risky(command, false), "{command} before it is armed");
        }
        for command in [
            "install beta --labview-version 2026",
            "uninstall --all --labview-version 2026",
            "uninstall alpha --labview-version 2026",
            "sync --labview-version 2026",
            "sync lvpm_test_fixture --labview-version 2026",
            // Without --no-project these edit and sync a project, if there is one.
            "install lvpm_test_fixture --global --labview-version 2026",
            "uninstall lvpm_test_fixture --global --labview-version 2026",
        ] {
            assert!(risky(command, true), "{command} while armed");
        }
    }

    /// Is `command_line`, run in a project that has a venv bound to LabVIEW
    /// 2026, a risk to a real installation?
    fn risky_in_a_project_with_a_venv(command_line: &str) -> bool {
        let args: Vec<&str> = command_line.split_whitespace().collect();
        let cwd = tempfile::tempdir().expect("a working directory");
        std::fs::write(
            cwd.path().join(MANIFEST_FILE),
            "[project]\nname = \"demo\"\nlabview = \">=2026\"\n",
        )
        .expect("write a manifest");
        let lvpm_dir = cwd.path().join(VENV_DIR);
        std::fs::create_dir_all(&lvpm_dir).expect("create the venv");
        let binding = serde_json::json!({
            "target_key": "LabVIEW-2026-64bit",
            "target_path": "LabVIEW 2026",
            "version": 26.3,
            "bitness": 64,
            "port": 3400,
            "created_at": 0,
        });
        std::fs::write(lvpm_dir.join("venv.json"), binding.to_string()).expect("write the binding");
        real_installation_risk(&args, cwd.path(), &[labview_2026()], false, false).is_some()
    }

    #[test]
    fn a_relink_settles_like_an_install_so_it_is_refused_at_a_real_installation() {
        for command in [
            "relink beta --labview-version 2026",
            "relink --all --global --labview-version 2026",
            "relink beta --global --labview-version=2026",
        ] {
            assert!(risky(command, false), "{command}");
        }
        for command in [
            "relink beta --prefix dest",
            "relink --all --prefix=dest",
            "relink beta",
        ] {
            assert!(!risky(command, false), "{command}");
        }
        // The venv wins, as it does for an install: its LabVIEW is not the installation.
        assert!(!risky_in_a_project_with_a_venv(
            "relink beta --labview-version 2026"
        ));
        assert!(risky_headless_in_a_project("relink beta"));
    }

    #[test]
    fn a_run_hooks_is_refused_at_the_installation_the_flag_names_even_beside_a_venv() {
        for command in [
            "run-hooks beta --labview-version 2026",
            "run-hooks --all --labview-version=2026",
        ] {
            assert!(risky(command, false), "{command}");
            assert!(
                risky_in_a_project_with_a_venv(command),
                "{command} in a venv"
            );
        }
        for command in ["run-hooks beta --prefix dest", "run-hooks beta"] {
            assert!(!risky(command, false), "{command}");
        }
        // `--global` alone settles on the one installation, for run-hooks as for install.
        assert!(risky("run-hooks --all --global", false));
    }

    #[test]
    fn a_refresh_is_refused_at_the_installation_the_flag_names_even_beside_a_venv() {
        assert!(risky("refresh --labview-version 2026", false));
        assert!(risky("refresh --global", false));
        assert!(risky_in_a_project_with_a_venv(
            "refresh --labview-version 2026"
        ));
        for command in ["refresh --prefix dest", "refresh"] {
            assert!(!risky(command, false), "{command}");
        }
    }

    #[test]
    fn a_start_is_refused_at_the_installation_the_flag_names_even_beside_a_venv() {
        assert!(risky("start --labview-version 2026", false));
        // `--global` alone settles on the one installation, as it does for a write.
        assert!(risky("start --global", false));
        assert!(risky_in_a_project_with_a_venv(
            "start --labview-version=2026"
        ));
        for command in ["start --prefix dest", "start"] {
            assert!(!risky(command, false), "{command}");
        }
    }

    #[test]
    fn once_the_installation_is_proved_clean_the_fixture_may_be_relinked_and_run_and_the_rest_is_refused()
     {
        for command in [
            "relink lvpm_test_fixture --labview-version 2026",
            "run-hooks lvpm_test_fixture --labview-version 2026",
            "refresh --labview-version 2026",
            "start --labview-version 2026",
        ] {
            assert!(!risky(command, true), "{command} while armed");
            assert!(risky(command, false), "{command} before it is armed");
        }
        for command in [
            "relink beta --labview-version 2026",
            "relink --all --labview-version 2026",
            "run-hooks beta --labview-version 2026",
            "run-hooks --all --labview-version 2026",
        ] {
            assert!(risky(command, true), "{command} while armed");
        }
    }

    #[test]
    fn commands_that_neither_sync_install_nor_uninstall_are_not_the_guards_business() {
        for command in ["list --labview-version 2026", "search a", "lock", "targets"] {
            assert!(!risky(command, false), "{command}");
        }
        // The value of a destination flag is not a command.
        assert!(!risky(
            "--prefix install list --labview-version 2026",
            false
        ));
    }

    #[test]
    fn a_child_never_inherits_the_headless_switch_that_would_make_a_sync_mean_the_installation() {
        assert!(
            !INHERITED_ENV_VARS
                .iter()
                .any(|name| name.eq_ignore_ascii_case(HEADLESS_ENV_VAR)
                    || name.eq_ignore_ascii_case(LABVIEW_HEADLESS_ENV_VAR))
        );
    }

    #[test]
    fn a_headless_sync_that_settles_on_the_installation_is_refused_and_one_into_a_prefix_is_not() {
        // The headless rule sends a project with no venv to the installation.
        for command in [
            "sync",
            "install",
            "sync --no-locked",
            "install --labview-version 2026",
        ] {
            assert!(risky_headless_in_a_project(command), "{command}");
        }
        for command in [
            "sync --prefix dest",
            "install --prefix dest",
            "sync --no-locked --prefix dest",
        ] {
            assert!(!risky_headless_in_a_project(command), "{command}");
        }
    }

    #[test]
    fn a_child_has_the_headless_switch_only_when_its_sandbox_was_told_to() {
        let sandbox = Sandbox::new();
        // lvpm's CI mode and NI's switch for the LabVIEW it starts, together.
        let has_switch = |sandbox: &Sandbox| {
            let env = child_environment(sandbox);
            variable(&env, HEADLESS_ENV_VAR).is_some()
                && variable(&env, LABVIEW_HEADLESS_ENV_VAR).is_some()
        };
        assert!(!has_switch(&sandbox));
        sandbox.set_headless(true);
        assert!(has_switch(&sandbox));
        sandbox.set_headless(false);
        assert!(!has_switch(&sandbox));
    }

    #[test]
    fn a_child_has_a_variable_only_when_its_sandbox_was_told_to_and_an_empty_one_still_counts() {
        let sandbox = Sandbox::new();
        let value = |sandbox: &Sandbox| {
            variable(&child_environment(sandbox), "LVPM_YES").map(str::to_string)
        };
        assert_eq!(value(&sandbox), None);
        sandbox.set_child_env("LVPM_YES", "1");
        assert_eq!(value(&sandbox).as_deref(), Some("1"));
        sandbox.set_child_env("LVPM_YES", "");
        assert_eq!(value(&sandbox).as_deref(), Some(""));
        assert_eq!(value(&Sandbox::new()), None);
    }

    #[test]
    #[should_panic(expected = "refusing to run `lvpm sync --labview-version 2026`")]
    fn the_sandbox_will_not_run_a_sync_at_a_real_installation() {
        let sandbox = Sandbox::new();
        let args = ["sync", "--labview-version", "2026"];
        sandbox.refuse_a_real_installation(&args, &sandbox.work_dir(), &[labview_2026()]);
    }

    #[test]
    #[should_panic(expected = "refusing to run `lvpm add gamma --labview-version 2026`")]
    fn the_sandbox_will_not_run_an_add_at_a_real_installation() {
        let sandbox = Sandbox::new();
        let args = ["add", "gamma", "--labview-version", "2026"];
        sandbox.refuse_a_real_installation(&args, &sandbox.work_dir(), &[labview_2026()]);
    }

    #[test]
    #[should_panic(expected = "refusing to run `lvpm remove gamma --labview-version 2026`")]
    fn the_sandbox_will_not_run_a_remove_at_a_real_installation() {
        let sandbox = Sandbox::new();
        let args = ["remove", "gamma", "--labview-version", "2026"];
        sandbox.refuse_a_real_installation(&args, &sandbox.work_dir(), &[labview_2026()]);
    }

    #[test]
    fn the_sandbox_lets_the_fixture_scenario_install_the_fixture_once_it_has_proved_the_installation_clean()
     {
        let sandbox = Sandbox::new();
        let args = [
            "install",
            "lvpm_test_fixture",
            "--no-project",
            "--labview-version",
            "2026",
        ];
        let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sandbox.refuse_a_real_installation(&args, &sandbox.work_dir(), &[labview_2026()]);
        }));
        assert!(refused.is_err(), "refused before it is armed");

        sandbox.learned().global_fixture_armed = true;
        sandbox.refuse_a_real_installation(&args, &sandbox.work_dir(), &[labview_2026()]);
        // Nothing was armed on the installation, so there is nothing to restore.
        sandbox.learned().global_fixture_armed = false;
    }

    /// The environment a child would get, as the child prints it.
    fn child_environment(sandbox: &Sandbox) -> String {
        let mut command = if cfg!(windows) {
            let mut command = Command::new("cmd");
            command.args(["/C", "set"]);
            command
        } else {
            Command::new("env")
        };
        sandbox.apply_environment(&mut command);
        process::run_within(command, None, RUN_TIMEOUT)
            .unwrap()
            .stdout
    }

    fn variable<'a>(environment: &'a str, name: &str) -> Option<&'a str> {
        environment.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            key.eq_ignore_ascii_case(name).then_some(value)
        })
    }

    #[test]
    fn the_child_reads_and_writes_config_and_cache_inside_the_sandbox() {
        let sandbox = sandbox_with_feed();
        let cache = sandbox.run_lvpm(&["config", "get", "cache"], None);
        assert_eq!(cache.stdout.trim(), sandbox.cache_dir().to_string_lossy());

        let set = sandbox.run_lvpm(&["config", "set", "venv.dir", ".venv"], None);
        assert_eq!(set.exit_code, 0, "{set:?}");
        assert!(
            sandbox.config_file().is_file(),
            "no config at {}",
            sandbox.config_file().display()
        );
    }

    #[test]
    fn the_child_starts_from_an_empty_environment_plus_the_allow_list() {
        let environment = child_environment(&sandbox_with_feed());
        for leaked in [
            "USERNAME",
            "USERDOMAIN",
            "COMPUTERNAME",
            "LOGNAME",
            "USER",
            "RUST_BACKTRACE",
        ] {
            assert_eq!(
                variable(&environment, leaked),
                None,
                "{leaked} leaked: {environment}"
            );
        }
        if cfg!(windows) {
            assert!(
                variable(&environment, "SystemRoot").is_some(),
                "{environment}"
            );
        }
    }

    #[test]
    fn the_childs_home_profile_and_config_homes_are_inside_the_sandbox() {
        let sandbox = sandbox_with_feed();
        let environment = child_environment(&sandbox);
        let inside = |name: &str| {
            let value = variable(&environment, name).unwrap_or_else(|| panic!("{name} unset"));
            Path::new(value).starts_with(sandbox.root())
        };
        for name in [
            "USERPROFILE",
            "HOME",
            "LOCALAPPDATA",
            "APPDATA",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "LVPM_CONFIG_CACHE",
        ] {
            assert!(inside(name), "{name} is outside the sandbox: {environment}");
        }
    }

    #[test]
    fn every_proxy_spelling_points_at_the_loopback_feed_and_no_proxy_is_empty() {
        let sandbox = sandbox_with_feed();
        let environment = child_environment(&sandbox);
        for name in ["HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy"] {
            assert_eq!(
                variable(&environment, name),
                Some(sandbox.feed().proxy_url().as_str()),
                "{name}"
            );
        }
        assert_eq!(variable(&environment, "NO_PROXY"), Some(""));
    }

    #[test]
    fn a_loopback_project_search_uses_only_its_own_feed() {
        let sandbox = sandbox_with_feed();
        sandbox.use_loopback_project();
        let output = sandbox.run_lvpm(&["search", "a"], None);
        assert_eq!(output.exit_code, 0, "{output:?}");
        assert!(
            output.stdout.contains("alpha") && output.stdout.contains("beta"),
            "{output:?}"
        );
        assert_eq!(sandbox.feed().hits(&index_path(PROJECT_FEED_DIR)), 1);
        assert_eq!(sandbox.feed().hits(&index_path(NI_FEED_DIR)), 0);
    }

    #[test]
    fn a_run_outside_a_project_reaches_both_default_feeds_through_the_proxy() {
        let sandbox = sandbox_with_feed();
        let output = sandbox.run_lvpm(&["search", "a"], None);
        assert_eq!(output.exit_code, 0, "{output:?}");
        assert!(output.stdout.contains("beta"), "{output:?}");
        assert_eq!(sandbox.feed().hits(&index_path(NI_FEED_DIR)), 1);
        assert_eq!(sandbox.feed().hits(JKI_FEED_INDEX), 1);
    }

    #[test]
    fn normalised_output_hides_the_sandboxs_own_address_and_durations() {
        let sandbox = sandbox_with_feed();
        sandbox.use_loopback_project();
        let output = sandbox.normalised(&sandbox.run_lvpm(&["search", "a"], None));
        assert!(
            output
                .stderr
                .contains("downloading feed http://<FEED>/feed/index.vipr"),
            "{output:?}"
        );
        assert!(output.stderr.contains("in <DUR>"), "{output:?}");
    }

    #[test]
    fn a_learned_venv_port_anchors_normalised_text_after_the_venv_is_gone() {
        let sandbox = sandbox_with_feed();
        let port = venv::predicted_port(&sandbox.venv_dir());
        let state = sandbox.venv_dir();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("venv.json"), format!(r#"{{"port":{port}}}"#)).unwrap();
        sandbox.learn_venv_port();
        std::fs::remove_dir_all(sandbox.venv_dir()).unwrap();
        assert_eq!(
            sandbox.normalised_text(&format!("VI Server port {port}")),
            "VI Server port <PORT>"
        );
    }

    #[test]
    #[should_panic(expected = "lvpm gave the venv port")]
    fn a_venv_port_that_is_not_the_predicted_one_is_an_error() {
        let sandbox = sandbox_with_feed();
        let wrong = venv::predicted_port(&sandbox.venv_dir()) + 1;
        let state = sandbox.venv_dir();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join("venv.json"), format!(r#"{{"port":{wrong}}}"#)).unwrap();
        sandbox.learn_venv_port();
    }

    #[test]
    fn a_later_venv_port_in_the_venv_range_is_accepted() {
        let sandbox = sandbox_with_feed();
        let predicted = venv::predicted_port(&sandbox.venv_dir());
        let state = sandbox.venv_dir();
        std::fs::create_dir_all(&state).unwrap();
        // 3400 is where lvpm wraps to from 3999.
        for port in [predicted, 3400] {
            std::fs::write(state.join("venv.json"), format!(r#"{{"port":{port}}}"#)).unwrap();
            sandbox.learn_venv_port();
        }
        assert_eq!(sandbox.learned().venv_port, Some(3400));
    }

    #[test]
    #[should_panic(expected = "lvpm gave the venv port")]
    fn a_later_venv_port_outside_the_venv_range_is_an_error() {
        let sandbox = sandbox_with_feed();
        let predicted = venv::predicted_port(&sandbox.venv_dir());
        let state = sandbox.venv_dir();
        std::fs::create_dir_all(&state).unwrap();
        for port in [predicted, 3363] {
            std::fs::write(state.join("venv.json"), format!(r#"{{"port":{port}}}"#)).unwrap();
            sandbox.learn_venv_port();
        }
    }

    #[test]
    fn a_sandbox_is_made_at_a_path_whose_venv_port_is_free() {
        // Everything but ports 3500..3510 is taken: the path found must hash there.
        let taken: HashSet<u16> = (3400..4000)
            .filter(|port| !(3500..3510).contains(port))
            .collect();
        let dir = create_dir_avoiding(&taken, &|_| true);
        let port = venv::predicted_port(&dir.path().join(WORK_DIR).join(VENV_DIR));
        assert!((3500..3510).contains(&port), "{port}");

        // Of those, 3500..3505 cannot be bound — reserved by Windows, say.
        let dir = create_dir_avoiding(&taken, &|p| !(3500..3505).contains(&p));
        let port = venv::predicted_port(&dir.path().join(WORK_DIR).join(VENV_DIR));
        assert!((3505..3510).contains(&port), "{port}");
    }

    #[test]
    fn a_sandbox_never_gets_a_venv_port_something_else_listens_on() {
        for _ in 0..5 {
            let sandbox = sandbox_with_feed();
            let port = venv::predicted_port(&sandbox.venv_dir());
            assert!(!FOREIGN_LISTENERS.contains(&port), "{port}");
        }
    }

    #[test]
    fn a_detected_labview_anchors_its_dir_and_build_number() {
        let sandbox = sandbox_with_feed();
        sandbox.learned().labview = Some(LabviewInstall {
            dir: PathBuf::from(r"C:\LV\2026"),
            version: "26.3".into(),
        });
        assert_eq!(
            sandbox.normalised_text(r"LabVIEW 2026 (64-bit)  v26.3  (C:\LV\2026)"),
            "LabVIEW 2026 (64-bit)  v<LV_VERSION>  (<LABVIEW>)"
        );
    }

    #[test]
    fn a_sandbox_without_a_venv_has_a_quiet_port_to_report() {
        assert!(sandbox_with_feed().close_venv_labview());
    }

    #[test]
    fn a_local_project_reads_the_local_package_folder_and_no_feed() {
        let sandbox = sandbox_with_feed();
        let alpha = FixturePackage::find("alpha", "1.0");
        let beta = FixturePackage::find("beta", "1.0");
        sandbox.put_local_package(alpha);
        sandbox.put_local_package(beta);
        sandbox.use_local_project(Some("2024"));
        let manifest = std::fs::read_to_string(sandbox.work_dir().join(MANIFEST_FILE)).unwrap();
        assert!(manifest.contains("labview = \">=2024\""), "{manifest}");
        let output = sandbox.run_lvpm(&["search", "a"], None);
        assert_eq!(output.exit_code, 0, "{output:?}");
        assert!(output.stdout.contains("alpha"), "{output:?}");
        assert_eq!(sandbox.feed().hits(&index_path(PROJECT_FEED_DIR)), 0);
        assert_eq!(sandbox.feed().hits(&index_path(NI_FEED_DIR)), 0);

        let folder = sandbox.root().join(LOCAL_PACKAGES_DIR);
        sandbox.remove_local_package(beta);
        assert!(!folder.join(beta.file_name()).exists());
        assert!(folder.join(alpha.file_name()).exists());
        sandbox.clear_local_packages();
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);

        sandbox.use_local_project(None);
        let manifest = std::fs::read_to_string(sandbox.work_dir().join(MANIFEST_FILE)).unwrap();
        assert!(!manifest.contains("labview"), "{manifest}");
    }

    #[test]
    fn a_labview_project_manifest_is_one_lvpm_can_read() {
        let sandbox = sandbox_with_feed();
        sandbox.use_loopback_project_for_labview(LABVIEW_YEAR);
        let manifest = std::fs::read_to_string(sandbox.work_dir().join(MANIFEST_FILE)).unwrap();
        assert!(manifest.contains("labview = \">=2026\""), "{manifest}");
        sandbox.setup_lvpm(&["search", "a"]);
    }

    #[test]
    fn a_project_can_point_at_any_feed_dir_of_the_server() {
        let sandbox = sandbox_with_feed();
        sandbox.use_project_source(crate::support::feed::CATALOG_FEED_DIR);
        let output = sandbox.run_lvpm(&["search", "bulk"], None);
        assert_eq!(output.exit_code, 0, "{output:?}");
        assert!(output.stdout.contains("bulk_package_01"), "{output:?}");
    }

    #[test]
    fn the_alpha_folder_holds_the_fixture_archive_byte_for_byte() {
        let sandbox = sandbox_with_feed();
        sandbox.make_folder_with_alpha();
        let written = std::fs::read(sandbox.work_dir().join(ALPHA_FOLDER).join("alpha-1.0.vip"));
        assert_eq!(
            written.unwrap(),
            FixturePackage::find("alpha", "1.0").build_vip()
        );
        sandbox.make_empty_dest();
        assert!(sandbox.work_dir().join(DEST_DIR).is_dir());
    }

    #[test]
    fn the_file_listing_is_relative_to_the_working_directory_and_normalised() {
        let sandbox = sandbox_with_feed();
        sandbox.use_loopback_project();
        sandbox.setup_lvpm(&["install", "alpha", "--no-project", "--prefix", DEST_DIR]);
        let listing = sandbox.list_files(DEST_DIR);
        assert!(listing.starts_with("dest/\n"), "{listing}");
        assert!(
            listing.contains("dest/LabVIEW/vi.lib/lvpm_fixture/alpha.txt "),
            "{listing}"
        );
        assert!(
            !listing.contains(sandbox.root().to_string_lossy().as_ref()),
            "{listing}"
        );
        assert_eq!(sandbox.list_files("never-made"), "(absent)\n");
    }

    #[test]
    fn two_installs_of_the_same_package_list_identically() {
        let listing_of = || {
            let sandbox = sandbox_with_feed();
            sandbox.use_loopback_project();
            sandbox.setup_lvpm(&["install", "beta", "--no-project", "--prefix", DEST_DIR]);
            sandbox.list_files(DEST_DIR)
        };
        assert_eq!(
            listing_of(),
            listing_of(),
            "manifests must not carry clock or path noise"
        );
    }

    #[test]
    fn a_local_package_installs_by_name_without_any_feed_listing_it() {
        let sandbox = sandbox_with_feed();
        sandbox.put_local_package(FixturePackage::find("lvpm_vi_fixture", "1.0"));
        sandbox.setup_lvpm(&["install", "lvpm_vi_fixture", "--prefix", DEST_DIR]);
        let payload = sandbox
            .work_dir()
            .join(DEST_DIR)
            .join("LabVIEW/vi.lib/lvpm_vi_fixture/payload.vi");
        assert!(std::fs::metadata(payload).unwrap().len() > 10_000);
        let names = sandbox.list_file_names(DEST_DIR);
        assert!(
            names.contains("payload.vi\n"),
            "names only, no hash: {names}"
        );
    }

    #[test]
    fn the_installation_fixture_extracts_its_real_hook_when_installed_into_a_scratch_tree() {
        let sandbox = sandbox_with_feed();
        sandbox.put_local_package(FixturePackage::find("lvpm_test_fixture", "1.0"));
        sandbox.setup_lvpm(&["install", "lvpm_test_fixture", "--prefix", DEST_DIR]);
        let hook = sandbox
            .work_dir()
            .join(DEST_DIR)
            .join(".lvpm/hooks/lvpm_test_fixture-PostInstall.vi");
        assert_eq!(&std::fs::read(hook).unwrap()[..4], b"RSRC");
    }

    #[test]
    #[should_panic(expected = "detect LabVIEW 2026 first")]
    fn the_installation_cannot_be_touched_before_labview_is_detected() {
        sandbox_with_feed().require_clean_labview_installation();
    }

    #[test]
    fn restoring_an_installation_the_scenario_never_touched_does_nothing() {
        assert_eq!(sandbox_with_feed().restore_labview_installation(), Ok(()));
    }

    #[test]
    #[should_panic(expected = "setup `lvpm install` failed")]
    fn a_setup_command_that_fails_stops_the_scenario() {
        sandbox_with_feed().setup_lvpm(&["install"]);
    }
}
