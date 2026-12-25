//! lvpm — an open-source package manager for LabVIEW packages.

// The CLI is where terminal I/O belongs; the workspace-wide `clippy.toml` bars
// it from `lvpm-core` only.
#![allow(clippy::disallowed_methods)]

use lvpm_core::errors::EditError;
use lvpm_core::events::{Event, EventSink, SyncStep};
use lvpm_core::github::{GitHub, gh, gh_auth_token};
use lvpm_core::manifest_edit::DependencyTable;
use lvpm_core::oci::{Oci, logins};
use lvpm_core::ops::build_app::VenvAppLauncher;
use lvpm_core::ops::install::InstallOptions;
use lvpm_core::ops::lock::{Upgrade, UpgradeTarget};
use lvpm_core::ops::publish::PublishTarget;
use lvpm_core::ops::relink::RelinkOptions;
use lvpm_core::ops::route::{self, InstallMode, InstallRequest, UninstallMode, UninstallRequest};
use lvpm_core::ops::sync::{Answer, LockFlags, SyncOptions, strictness};
use lvpm_core::ops::{self, Destination, DestinationFlags, OpEnv};
use lvpm_core::{config, git, launch, target, venv, viserver};

mod logfile;
mod render;
mod update_notice;

use anyhow::{Context, Result, anyhow, bail, ensure};
use clap::builder::TypedValueParser as _;
use clap::{CommandFactory, Parser, Subcommand};
use serde_json::json;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser)]
#[command(
    styles = help_styles(),
    name = "lvpm",
    version,
    about = "Open-source package manager for LabVIEW packages (.lvpkg; reads .vip and .ogp)"
)]
struct Cli {
    /// Which LabVIEW version, e.g. 2026; a write into LabVIEW itself also needs --global. See `lvpm targets`.
    #[arg(long = "labview-version", global = true, value_name = "YYYY")]
    labview_version: Option<String>,

    /// Install into a scratch directory instead of a LabVIEW installation.
    #[arg(long, global = true, value_name = "DIR")]
    prefix: Option<PathBuf>,

    /// Use only the 32- or 64-bit LabVIEW, to pick one when both of a version are installed.
    #[arg(
        long,
        global = true,
        value_name = "BITS",
        value_parser = clap::builder::PossibleValuesParser::new(["32", "64"]).map(|bits| bits.parse::<u8>().expect("a possible value is a number")),
        conflicts_with = "prefix"
    )]
    labview_bitness: Option<u8>,

    /// Write into LabVIEW itself, even from a project with a venv; alone, it picks the project's LabVIEW, the venv's, or the only installation.
    #[arg(long, global = true, conflicts_with = "project")]
    global: bool,

    /// The project to act on: its venv for venv commands, or the folder `init`
    /// writes a project into. Without it, commands look upwards from the
    /// current directory.
    #[arg(long, global = true, value_name = "DIR", conflicts_with = "prefix")]
    project: Option<PathBuf>,

    /// Revalidate remote feeds and re-read local packages instead of trusting cached stats.
    #[arg(long, global = true)]
    refresh: bool,

    /// Also print the detail lvpm leaves out by default, such as each file
    /// linkfix changed. The run log always has it.
    #[arg(long, short = 'v', global = true)]
    verbose: bool,

    /// Write JSON Lines to stdout: one `{"event", "data"}` object per event,
    /// then one `{"result"}` or `{"error"}`. The diagnostics commands
    /// (app-probe, vi-probe, vi-save, vi-run) do not take it.
    #[arg(long, global = true)]
    json: bool,

    /// Answer yes to every question, including sync's question before it removes packages.
    // Derive gives a `bool` clap's strict true/false parser, which would refuse
    // LVPM_YES=1 and LVPM_YES=; the falsey parser is what a flag gets by default.
    #[arg(long, short = 'y', global = true, env = "LVPM_YES", value_parser = yes_parser())]
    yes: bool,

    #[command(subcommand)]
    cmd: Cmd,
}

/// Help in colour: bold yellow headings, green commands and flags. clap drops
/// the colour for a pipe and under `NO_COLOR`.
fn help_styles() -> clap::builder::Styles {
    use clap::builder::styling::{AnsiColor, Effects, Styles};
    Styles::styled()
        .header(AnsiColor::Yellow.on_default() | Effects::BOLD)
        .usage(AnsiColor::Yellow.on_default() | Effects::BOLD)
        .literal(AnsiColor::Green.on_default() | Effects::BOLD)
        .placeholder(AnsiColor::Cyan.on_default())
}

/// The parser `--yes` reads LVPM_YES with, shared with its test.
fn yes_parser() -> clap::builder::FalseyValueParser {
    clap::builder::FalseyValueParser::new()
}

/// Shared by `install` and `relink`, so the two cannot drift apart.
#[derive(clap::Args, Clone)]
struct RelinkArgs {
    /// Give up on a single folder after this many seconds.
    #[arg(long = "relink-timeout", value_name = "SECS", default_value_t = 900)]
    timeout: u64,
    /// Echo this indicator on the relink VI's front panel while it works.
    #[arg(long = "relink-progress", value_name = "NAME")]
    progress: Option<String>,
    /// Leave the LabVIEW started for a venv relink running afterwards.
    #[arg(long)]
    keep_open: bool,
}

impl From<&RelinkArgs> for RelinkOptions {
    fn from(args: &RelinkArgs) -> RelinkOptions {
        RelinkOptions {
            timeout: args.timeout,
            progress: args.progress.clone(),
            keep_open: args.keep_open,
        }
    }
}

/// What `install` and `sync` share about putting files on disk.
#[derive(clap::Args, Clone)]
struct ApplyArgs {
    /// Show what would be written, then stop.
    #[arg(long)]
    dry_run: bool,
    /// Leave package files as copied: skip link repair and source-only
    /// preparation (linkfix).
    #[arg(long)]
    no_linkfix: bool,
    /// Accepted and ignored: LabVIEW's relink pass is opt-in (`--relink`).
    /// Does not skip linkfix.
    #[arg(long, hide = true)]
    no_relink: bool,
    /// Load and save the installed VIs in LabVIEW instead of running
    /// linkfix. Not the resave: see --resave.
    #[arg(long = "relink", conflicts_with = "no_relink")]
    force_relink: bool,
    /// Venv installs: open and save each package in the venv's LabVIEW
    /// before it lands, for packages with files saved in an older LabVIEW.
    /// Takes about a minute per package. Linkfix still runs, unless
    /// --relink replaces it.
    #[arg(long)]
    resave: bool,
    /// Venv installs: after linkfix, open the VIs it made source-only in the
    /// venv's LabVIEW, save nothing, and warn of any that load broken. Starts
    /// the venv's LabVIEW and opens every such VI, so it is off by default.
    #[arg(long)]
    load_check: bool,
    /// Run every package's install hooks for this command. They are package
    /// code, run inside LabVIEW with your rights, and are off by default for
    /// any package not allowed by `hooks = "run"` in lvpm.toml or `hooks.run`
    /// in the user config. In CI mode (the `ci` setting) none run without this: most hooks add palettes, menus or markers for an IDE
    /// nobody opens there.
    #[arg(long = "hooks")]
    run_hooks: bool,
    #[command(flatten)]
    relink: RelinkArgs,
}

impl ApplyArgs {
    /// The first of the flags that only matter to a project's sync, as typed.
    // shortcut: `--relink-timeout` has a default, so a typed one reads as none, and the hidden `--no-relink` is accepted and ignored here as everywhere; refuse them when clap's value_source is carried here.
    fn flag_given(&self) -> Option<&'static str> {
        let typed = [
            (self.dry_run, "--dry-run"),
            (self.no_linkfix, "--no-linkfix"),
            (self.force_relink, "--relink"),
            (self.run_hooks, "--hooks"),
            (self.relink.keep_open, "--keep-open"),
            (self.relink.progress.is_some(), "--relink-progress"),
        ];
        typed
            .into_iter()
            .find_map(|(given, name)| given.then_some(name))
    }

    fn options(&self, no_deps: bool, allow_downgrade: bool) -> InstallOptions {
        InstallOptions {
            dry_run: self.dry_run,
            no_deps,
            no_linkfix: self.no_linkfix,
            no_relink: self.no_relink,
            force_relink: self.force_relink,
            resave: self.resave,
            load_check: self.load_check,
            run_hooks: self.run_hooks,
            allow_downgrade,
            relink: (&self.relink).into(),
            // Set by the operation, which knows the project.
            ..InstallOptions::default()
        }
    }
}

/// How `sync`, and `install` with no package in a project, treat lvpm.lock.
#[derive(clap::Args, Clone)]
struct SyncArgs {
    /// Fail, and change nothing, if lvpm.lock is missing or out of date. In
    /// CI mode (the `ci` setting) this is the default.
    #[arg(long, conflicts_with_all = ["frozen", "no_locked"])]
    locked: bool,
    /// Sync lvpm.lock as it is, even out of date, without making a new one.
    /// Fails if there is no lock.
    #[arg(long, conflicts_with = "no_locked")]
    frozen: bool,
    /// Make a new lvpm.lock first if it is missing or out of date, even in
    /// CI mode, where --locked is the default.
    #[arg(long)]
    no_locked: bool,
    /// Also install this dependency group (repeatable); [dependencies] is installed by default
    #[arg(long, value_name = "NAME")]
    group: Vec<String>,
    /// Also install these dependency groups (comma-separated, repeatable); the same as --group without a package
    #[arg(long, value_name = "GROUP", value_delimiter = ',')]
    with: Vec<String>,
    /// Leave these groups out, after include-groups are expanded (comma-separated, repeatable)
    #[arg(
        long,
        value_name = "GROUP",
        value_delimiter = ',',
        conflicts_with = "only"
    )]
    without: Vec<String>,
    /// Install only these groups and what they include (comma-separated, repeatable): not [dependencies]
    #[arg(long, value_name = "GROUP", value_delimiter = ',', conflicts_with_all = ["group", "with"])]
    only: Vec<String>,
}

impl SyncArgs {
    fn options(&self, apply: &ApplyArgs, headless: bool) -> SyncOptions {
        let strictness = strictness(
            headless,
            LockFlags {
                locked: self.locked,
                frozen: self.frozen,
                no_locked: self.no_locked,
            },
        );
        SyncOptions {
            lock: strictness.policy,
            headless_implied: strictness.implied_by_headless,
            groups: [&self.group[..], &self.with].concat(),
            without: self.without.clone(),
            only: self.only.clone(),
            install: apply.options(false, false),
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Browse the catalog and install packages in a terminal user interface.
    ///
    /// Installs go into the project's venv. Without a project venv, the TUI
    /// refuses to install into LabVIEW and tells you to use `lvpm install
    /// <name> --global`. It takes no options.
    Tui,
    /// List detected LabVIEW installations.
    Targets,
    /// Start the selected LabVIEW and wait until its VI Server answers.
    /// Already running: reports the port and does nothing.
    Start {
        /// Seconds to wait for the VI Server to come up.
        #[arg(long, default_value_t = 120)]
        wait: u64,
    },
    /// Start a project here: write an lvpm.toml named after the folder, or after a
    /// --from vipm.toml's [project] name.
    ///
    /// `labview` is --labview-version, else the newest installed LabVIEW. Then make a git
    /// repository (left alone inside one) and bind a venv to that LabVIEW when it can. An
    /// existing lvpm.toml is never replaced, and nothing is written unless every check passes.
    Init {
        /// Add the packages a VIPM .vipc or vipm.toml chose as dependencies, and extract the
        /// package archives a .vipc holds into a project folder that [sources] names. Its own
        /// LabVIEW is only reported.
        /// Relative to the working directory. A .dragon file is refused.
        #[arg(long, value_name = "FILE")]
        from: Option<PathBuf>,
    },
    /// Write the packages a VIPM .vipc or vipm.toml chose into this project's lvpm.toml,
    /// once, and extract the package archives a .vipc holds into a folder of the project
    /// that [sources] names. Installs nothing.
    ///
    /// Reads the file as `init --from` does. Makes lvpm.toml when there is none; an
    /// existing one keeps everything else.
    Import {
        /// The .vipc or vipm.toml, relative to the working directory.
        file: PathBuf,
        /// Also pin the packages a .vipc lists only as another's dependency.
        #[arg(long)]
        all: bool,
        /// Put the packages in [dependencies.<GROUP>]. Default: the table
        /// that declares the package already, else [dependencies].
        #[arg(long, value_name = "GROUP")]
        group: Option<String>,
        /// Extract a .vipc's archives into this folder of the project. Default: the
        /// .vipc's own folder when that is inside the project (not the project folder
        /// itself), else packages/. Relative to the working directory.
        #[arg(long, value_name = "DIR")]
        extract_to: Option<PathBuf>,
        /// Say what would be written, and write nothing.
        #[arg(long)]
        dry_run: bool,
    },
    /// Install a package by name, or name@version; `add` is the same command.
    /// In a project a bare install is `lvpm sync` and a named install adds the package to lvpm.toml, locks and syncs; --no-project installs it alone.
    #[command(visible_alias = "add", mut_arg("group", |arg| arg.help(
        "With a package: save it in [dependencies.NAME]. Without: also install this group (repeatable)"
    )))]
    Install {
        /// Package to install. Omit it in a project to sync the project.
        #[arg(conflicts_with_all = ["locked", "frozen", "no_locked", "with", "without", "only"])]
        package: Option<String>,
        /// Not supported with a lock: lvpm.lock always holds the full set.
        #[arg(long, value_name = "FILE")]
        manifest: Option<PathBuf>,
        /// Do not install dependencies.
        #[arg(long)]
        no_deps: bool,
        /// Install the package alone, as outside a project: lvpm.toml and
        /// lvpm.lock are left as they are.
        #[arg(long, requires = "package", conflicts_with = "project")]
        no_project: bool,
        /// Take the package only from this [sources] name; writes index = "<NAME>".
        #[arg(
            long = "index",
            value_name = "NAME",
            requires = "package",
            conflicts_with = "no_project"
        )]
        source_pin: Option<String>,
        /// Replace an installed package with an older version. Without this,
        /// resolving to something older than what is installed is refused.
        #[arg(long)]
        allow_downgrade: bool,
        #[command(flatten)]
        apply: ApplyArgs,
        #[command(flatten)]
        sync: SyncArgs,
    },
    /// Make the destination hold exactly what lvpm.lock lists: install what is
    /// missing, replace what is at another version, and uninstall what the
    /// lock does not list, saying so first.
    ///
    /// In a terminal it asks before removing a package the lock does not list;
    /// without one it goes ahead, except that --global needs --yes, and so
    /// does a sync that would remove every installed package and install none.
    /// --yes answers the question.
    ///
    /// With no lvpm.lock, or one that is out of date, a new one is made first.
    Sync {
        #[command(flatten)]
        apply: ApplyArgs,
        #[command(flatten)]
        sync: SyncArgs,
    },
    /// Relink an already-installed package, without reinstalling it.
    ///
    /// The install manifest records what went where, so this is the same pass
    /// `install --relink` runs. Separate from the default linkfix pass.
    Relink {
        /// Package to relink. Omit when using --all.
        package: Option<String>,
        /// Relink every package installed in this target, in one pass.
        #[arg(long, conflicts_with = "package")]
        all: bool,
        #[command(flatten)]
        relink: RelinkArgs,
    },
    /// Run a package's PostInstall hook now, without reinstalling it.
    ///
    /// A hook is package code, run inside LabVIEW with your rights. Running
    /// this command is your say-so for that package: use it for a hook that
    /// failed during install or that install skipped (hooks are off by
    /// default). Hooks are not decoration:
    /// ni_lib_advanced_http_client_api's PostInstall is the only thing that
    /// repairs the Call Library paths its builder broke.
    RunHooks {
        /// Package whose PostInstall hook to run. Omit when using --all.
        package: Option<String>,
        /// Run the PostInstall hook of every installed package that has one,
        /// allowed or not. In an installation, each that succeeds also turns on
        /// its uninstall hooks; a venv never runs those.
        #[arg(long, conflicts_with = "package")]
        all: bool,
        /// Seconds to wait for one hook to finish.
        #[arg(long, default_value_t = 300)]
        timeout: u64,
    },
    /// Rebuild the palettes and the File/Tools/Help menus from disk.
    ///
    /// `install` does this on its own, after the post-install hooks. Run it by
    /// hand when LabVIEW was not running then, or after copying palette files
    /// in some other way — it is what makes a package's palette and Tools
    /// entries appear without restarting LabVIEW.
    Refresh {
        /// Seconds to wait for the refresh to finish.
        #[arg(long, default_value_t = 300)]
        timeout: u64,
    },
    /// Remove a package; `remove` is the same command.
    /// In a project a named uninstall takes the package out of lvpm.toml, locks and syncs; --no-project and --all leave the project's files alone.
    #[command(visible_alias = "remove")]
    Uninstall {
        /// Package to remove. Omit when using --all.
        package: Option<String>,
        /// Remove every package installed in this target.
        #[arg(long, conflicts_with = "package")]
        all: bool,
        /// Uninstall the package alone, as outside a project: lvpm.toml and
        /// lvpm.lock are left as they are.
        #[arg(long, requires = "package", conflicts_with = "project")]
        no_project: bool,
        /// Remove dependencies nothing else needs too, without prompting.
        #[arg(long, conflicts_with_all = ["all", "keep_deps"])]
        with_deps: bool,
        /// Keep dependencies, without prompting. In a project it is refused and
        /// needs --no-project: lvpm.lock decides what stays.
        #[arg(long, conflicts_with_all = ["all", "with_deps"])]
        keep_deps: bool,
        /// Remove the package even though other installed packages require
        /// it, leaving them without it. Without this, that is refused. In a
        /// project it is refused too and needs --no-project: lvpm.lock decides
        /// what stays.
        #[arg(long, conflicts_with = "all")]
        force: bool,
        /// It is in [dependencies.<NAME>]. Only an uninstall in a project
        /// takes it.
        #[arg(long, value_name = "NAME", conflicts_with = "all")]
        group: Option<String>,
        #[command(flatten)]
        apply: ApplyArgs,
    },
    /// Invoke parameterless Application-class methods by raw id, and report
    /// what LabVIEW says. Re-establishes method ids on a new LabVIEW: 1036
    /// means "no such method here", anything else means the id resolved.
    ///
    /// **Invokes whatever it hits** — sweep with care.
    AppProbe {
        /// Method id, decimal or 0x-prefixed hex. Repeatable.
        #[arg(value_name = "ID", required = true)]
        ids: Vec<String>,
    },
    /// Open a VI reference over VI Server, report its Execution:State and release
    /// it. Proves the transport against a running LabVIEW without changing
    /// anything on disk; a VI that opens but cannot run reports `state Bad`.
    ViProbe {
        /// VIs to open references to. Several are opened one after another
        /// on one connection and held until the last one is in, so a shared
        /// hierarchy loads once; a VI that fails to open is reported and the
        /// rest still run.
        #[arg(required = true)]
        vi: Vec<PathBuf>,
        /// Seconds to wait for LabVIEW to answer a single open. A top-level VI
        /// pulling a large class hierarchy can need minutes.
        #[arg(long, default_value_t = 30)]
        timeout: u64,
    },
    /// Load a VI over VI Server and save it back — the relink primitive.
    ViSave {
        /// VI to load and re-save in place.
        vi: PathBuf,
    },
    /// Set controls, run a VI, and read values back — the hook-VI primitive.
    ViRun {
        /// VI to run.
        vi: PathBuf,
        /// Set a control first: name=type:value with type bool|i32|dbl|str,
        /// e.g. --set "Iterations=i32:10". Repeatable.
        #[arg(long = "set", value_name = "NAME=TYPE:VALUE")]
        sets: Vec<String>,
        /// Read one control or indicator afterwards. Repeatable.
        #[arg(long = "get", value_name = "NAME")]
        gets: Vec<String>,
        /// Read every control and indicator afterwards.
        #[arg(long)]
        get_all: bool,
        /// Seconds to wait for the VI to finish.
        #[arg(long, default_value_t = 120)]
        timeout: u64,
        /// Start the VI without waiting and poll this indicator while it runs.
        #[arg(long, value_name = "NAME")]
        watch: Option<String>,
        /// How often to poll --watch, in milliseconds.
        #[arg(long, default_value_t = 250)]
        poll_ms: u64,
        /// Boolean indicator that goes true when the VI is finished.
        #[arg(long, value_name = "NAME", default_value = "Done")]
        done: String,
    },
    /// Manage the project's venv: its own package tree under `.lv-venv/` by default,
    /// mounted into LabVIEW as an LVAddons location by `lvpm launch`.
    #[command(subcommand)]
    Venv(VenvCmd),
    /// Read or change user-level lvpm settings.
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Import package archives into the shared cache.
    #[command(subcommand)]
    Cache(CacheCmd),
    /// Work on a community index: a GitHub repo of `packages/<name>.toml`
    /// entry files, which a project lists as `github:owner/repo` in `[sources]`.
    #[command(subcommand)]
    Index(IndexCmd),
    /// Build what lvpm.toml describes: the library as dist/<name>-<version>.lvpkg
    /// and the application its build specification names.
    ///
    /// With no flag, builds every kind lvpm.toml declares: [distribution] and
    /// [application]. --package and --app pick one.
    ///
    /// The package: reads [distribution] and the library's member list, and
    /// writes the members into a .lvpkg; LabVIEW is not needed. Building the
    /// same files twice gives the same bytes. First checks the library's
    /// members as `lvpm check` does, and writes nothing when one breaks a
    /// rule. The check needs a venv; --no-check skips it.
    ///
    /// The application: runs the build specification [application] names in
    /// the venv's LabVIEW and writes bom.cdx.json next to the build. Needs a
    /// current lvpm.lock and a venv synced to it.
    Build {
        /// Skip the member check; builds without a venv.
        #[arg(long)]
        no_check: bool,
        /// Build only the application [application] names.
        #[arg(long)]
        app: bool,
        /// Build only the .lvpkg [distribution] names.
        #[arg(long)]
        package: bool,
    },
    /// Copy dist/<name>-<version>.lvpkg into a folder feed, or push it to an
    /// OCI registry.
    ///
    /// Publishes the package lvpm build wrote for the current manifest. A
    /// published version is never replaced: publishing a version the folder
    /// or the registry already holds fails and changes nothing.
    Publish {
        /// The folder feed to copy the package into (it must exist), or
        /// oci://host/prefix to push it to <prefix>/<name>:<version> there.
        #[arg(long)]
        to: PathBuf,
    },
    /// Read every VI under DIR without LabVIEW and name each one that breaks a
    /// rule: saved in a newer LabVIEW than lvpm.toml's `labview`, compiled code
    /// not separated from the source, a link to a file that is not there, or a
    /// link into an installed package that lvpm.toml does not let the VI use.
    ///
    /// DIR is the whole project when left out. Each finding is listed with its
    /// VI; the exit code is 1 when there is any, and 0 when there is none.
    Check {
        /// The folder to check, relative to the working directory. Default: the project.
        dir: Option<PathBuf>,
    },
    /// Start LabVIEW on the project's venv, optionally opening a project file.
    ///
    /// LabVIEW reads the venv's contents when it starts, so a LabVIEW that
    /// was already open on it needs a fresh launch to see newly installed
    /// packages.
    Launch {
        /// A `.lvproj` (or any LabVIEW file) to open in the started LabVIEW.
        lvproj: Option<PathBuf>,
        /// Extra `KEY=VALUE` written into the venv's labview.ini, e.g.
        /// `--ini NIER=True --ini DPrintfLogging=True` for a crash report and
        /// verbose log. Repeatable; the keys stay in that ini until removed.
        #[arg(long = "ini", value_name = "KEY=VALUE")]
        ini_keys: Vec<String>,
        /// Disable LabVIEW's multiple-instance mode. If another LabVIEW is
        /// running, it may receive the project instead of the venv instance.
        /// CI mode does this too.
        #[arg(long)]
        no_multiple_instances: bool,
        /// Start even when the venv does not hold what lvpm.lock lists
        /// (a package missing or at another version, files gone, a relink owed).
        #[arg(long)]
        no_check: bool,
        /// Wait for Enter before exiting on an error, so a console opened by
        /// a shortcut stays up long enough to read it.
        #[arg(long, hide = true)]
        pause_on_error: bool,
    },
    /// Keep a tag in the window titles of one LabVIEW until it exits.
    /// Started hidden by `launch`; see the `venv.title` setting.
    #[command(hide = true)]
    TitleWatch {
        /// Process id of the LabVIEW to watch.
        #[arg(long)]
        pid: u32,
        /// The text to put in each title, e.g. `[my-project]`.
        #[arg(long)]
        tag: String,
        /// `end`, `start` or `off`.
        #[arg(long, default_value = "end")]
        position: String,
        /// Windows app id to give each window, grouping them in the taskbar.
        #[arg(long, requires_all = ["relaunch", "relaunch_icon", "relaunch_name"])]
        app_id: Option<String>,
        /// Command line a taskbar pin of the group runs.
        #[arg(long)]
        relaunch: Option<String>,
        /// Icon of that pin; an `.ico` also goes on each window.
        #[arg(long)]
        relaunch_icon: Option<String>,
        /// Name of that pin.
        #[arg(long)]
        relaunch_name: Option<String>,
    },
    /// Resolve lvpm.toml's dependencies and write lvpm.lock: every package, direct
    /// or transitive, with its exact version, SHA-256 and source.
    ///
    /// Commit lvpm.lock with the project. Locking reads the manifest and the
    /// sources only, never what is installed. A lock that still represents
    /// the manifest is left as it is.
    Lock {
        /// Write nothing: exit 0 if lvpm.lock exists and is not out of date,
        /// otherwise exit non-zero and say why on one line. Reads no source.
        #[arg(long)]
        check: bool,
        /// Move every package to the newest version the constraints allow.
        #[arg(long, conflicts_with_all = ["check", "upgrade_package"])]
        upgrade: bool,
        /// Move this package to the newest version the constraints allow, or
        /// to VERSION, and leave the rest where lvpm.lock has them unless they
        /// cannot stay. If a manifest constraint excludes VERSION it is
        /// rewritten, keeping its kind; "*" is never rewritten. Repeat it for
        /// more than one package.
        #[arg(
            long,
            value_name = "PACKAGE[@VERSION]",
            value_parser = UpgradeTarget::parse,
            conflicts_with = "check"
        )]
        upgrade_package: Vec<UpgradeTarget>,
    },
    /// Rewrite installed VI links and set libraries/classes source-only the
    /// way LabVIEW saves them, without LabVIEW. Defaults to the venv in
    /// effect; `--tree` takes any LabVIEW-shaped folder or venv store.
    Linkfix {
        /// A folder to fix instead of the venv: a venv store, or a
        /// LabVIEW-shaped tree with `vi.lib`, `user.lib`, ... at its top.
        #[arg(long, value_name = "DIR")]
        tree: Option<PathBuf>,
        /// Report what would change, write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Leave compiled-code settings unchanged. Same as leaving
        /// `source-only` out of `--fix`.
        #[arg(long)]
        keep_compiled_code: bool,
        /// Apply only these methods, comma-separated (default: all). Running
        /// them one at a time shows which one a later save dialog is about.
        #[arg(
            long,
            value_delimiter = ',',
            value_name = "METHOD",
            value_parser = clap::builder::PossibleValuesParser::new(
                lvpm_core::linkfix::Method::ALL.map(lvpm_core::linkfix::Method::name)
            )
        )]
        fix: Vec<String>,
        /// Write, per changed or skipped file, what each method changed (or
        /// why the file was skipped) as JSON.
        #[arg(long, value_name = "FILE")]
        report: Option<PathBuf>,
        /// The bitness of the LabVIEW a `--tree` is for (32 or 64), which the
        /// `clfn-wildcard` method resolves Call Library wildcards for. A venv
        /// knows its own.
        #[arg(long, value_name = "32|64")]
        bitness: Option<u8>,
    },
    /// Show what lvpm has installed into the selected target.
    List,
    /// Show a package's details: its description, requirements, files and
    /// versions. Downloads the archive into the cache if it is not there yet.
    Info {
        /// The package, and optionally which version or constraint (`1.0`,
        /// `>=1.0`, `*`): newest if not given.
        #[arg(value_name = "PACKAGE[@VERSION]")]
        package: String,
    },
    /// Search the indexes, or with --all list the whole catalog.
    Search {
        /// Text to look for in package names and display names, ignoring case.
        /// Required unless --all is given.
        #[arg(required_unless_present = "all")]
        query: Option<String>,
        /// List every version of every package, with no cap on the rows, and
        /// the source each came from.
        #[arg(long)]
        all: bool,
    },
}

#[derive(Subcommand)]
enum VenvCmd {
    /// Create `.lv-venv/` for the project here by default and bind it to a LabVIEW:
    /// `--labview-version`, else the manifest's `labview`.
    Create {
        /// Use this manifest (an `lvpm.toml` or a `vipm.toml`) instead of
        /// looking for an `lvpm.toml`; the venv goes beside it and no
        /// skeleton is written.
        #[arg(long, value_name = "FILE")]
        manifest: Option<PathBuf>,
    },
    /// Which venv commands run here would use, and what it is bound to.
    Status,
    /// Delete the venv and everything installed in it.
    Remove,
    /// Write a Windows shortcut that runs `lvpm launch` on this venv, with
    /// the venv's icon. Goes in the project folder unless `--desktop` or
    /// `--out` says otherwise.
    Shortcut {
        /// A `.lvproj` (or any LabVIEW file) the shortcut opens.
        lvproj: Option<PathBuf>,
        /// Put the shortcut on the desktop.
        #[arg(long, conflicts_with = "out")]
        desktop: bool,
        /// Where to write the shortcut: a `.lnk` path, or a folder to put it in.
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum CacheCmd {
    /// Import a .vip/.ogp/.lvpkg file or the packages directly inside a directory.
    Add {
        /// A `.vip`, `.ogp` or `.lvpkg` file, or a directory holding them.
        path: PathBuf,
    },
    /// List what the cache holds: each package version it has, whether it was
    /// imported or downloaded, and where from.
    List {
        /// Only this package's entries.
        name: Option<String>,
    },
    /// Take packages out of the cache: every entry of each `name`, or of
    /// `name@version`, imported or downloaded, and the archives nothing else
    /// refers to. Installed packages, lvpm.toml and lvpm.lock stay as they
    /// are. Asks first when lvpm.lock lists an imported version at its SHA-256 and no
    /// downloaded copy of it would stay in the cache.
    Remove {
        /// `name` for every version, or `name@version`.
        #[arg(required = true)]
        targets: Vec<String>,
    },
    /// Remove every archive no cache entry and no index refers to (the ones
    /// `cache list` counts as held for sync) and say how many and how much
    /// space that freed. Entries, installed packages, lvpm.toml and lvpm.lock
    /// stay as they are; `sync` fetches an archive it needs again.
    Prune,
    /// Fetch the package indexes again: the public NI and JKI indexes,
    /// lvpm.toml's [sources] (a github: index for the project's dependencies
    /// only), and re-read each sources.local folder. Each feed is a
    /// conditional request, so an unchanged one costs no download; github:
    /// index files are downloaded again. What it
    /// stores is what every later command reads without asking the network.
    Refresh,
}

#[derive(Subcommand)]
enum IndexCmd {
    /// List a package's file in an entry file of the index checkout
    /// ENTRIES_DIR (`packages/`): creates `<name>.toml` for a new name, or
    /// appends the version to the file its owner already has.
    ///
    /// Refuses, and writes nothing, when the name belongs to another
    /// --github, the version is listed, or --url is not a file of
    /// --github's GitHub releases.
    Add {
        /// The folder of entry files, `packages/` of the index repo; it must exist.
        entries_dir: PathBuf,
        /// The package file `lvpm build` made.
        package: PathBuf,
        /// The repo that publishes the package, owner/repo.
        #[arg(long, value_name = "OWNER/REPO")]
        github: String,
        /// Where the package file is downloaded from: the release asset's URL.
        #[arg(long)]
        url: String,
    },
    /// The index bot's verdict on a PR: checks the PR's checkout HEAD against
    /// BASE, a checkout of the index it targets.
    ///
    /// Prints `accepted <name> <version>` for each new version that passes
    /// every rule, and a `refused ...` line with a fix for each rule it
    /// breaks; exits 1 if there is any. Reads the checkouts as data, runs
    /// nothing of the PR, and downloads each new version from its owner's
    /// releases, with no token, to check its hash, its metadata and its
    /// attestation (which needs `gh` and a GitHub token). A new name that
    /// vipm.io already lists is refused. With --json the result carries the
    /// verdict (`merge`, `refuse` or `review`) and the comment to leave on a
    /// PR that is refused or left for review.
    Check {
        /// A checkout of the index the PR targets.
        #[arg(long, value_name = "DIR")]
        base: PathBuf,
        /// A checkout of the PR.
        #[arg(long, value_name = "DIR")]
        head: PathBuf,
        /// The login the PR is from. A new version is its author's own when the
        /// author is the owner of its `github`, or a public member of the
        /// organisation that owns it. Any other PR is left for a maintainer, as
        /// is one with no --author.
        #[arg(long, value_name = "LOGIN")]
        author: Option<String>,
    },
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Set a user-level setting. `sources.local` accepts directories and `hooks.run` package names; omit them to clear the list.
    Set {
        /// The setting: `cache`, `hooks.run`, `sources.local` or `venv.dir`.
        key: String,
        /// Its value; `sources.local` takes directories and `hooks.run` package names, any number.
        values: Vec<String>,
    },
    /// Show the effective value of a setting.
    Get {
        /// The setting: `cache`, `hooks.run`, `sources.local` or `venv.dir`.
        key: String,
    },
}

/// Where the user said the packages go, as typed: `global` is the `--global` they
/// wrote, and nothing else (not a venv, not a headless LabVIEW).
fn destination_flags(cli: &Cli) -> DestinationFlags {
    DestinationFlags {
        labview_version: cli.labview_version.clone(),
        labview_bitness: cli.labview_bitness,
        prefix: cli.prefix.clone(),
        global: cli.global,
        project: cli.project.clone(),
    }
}

/// The environment every command runs in, built once from the flags and the
/// process: core reads neither.
fn op_env<'a>(cli: &Cli, sink: &'a dyn EventSink) -> Result<OpEnv<'a>> {
    let mut env = OpEnv::new(
        sink,
        config::load()?,
        target::detect()?,
        std::env::current_dir()?,
    );
    env.flags = destination_flags(cli);
    env.refresh = cli.refresh;
    env.headless = env.config.ci;
    env.github = GitHub::from_lookup(|name| std::env::var(name).ok(), gh_auth_token)
        .with_gh_runner(gh::real_runner());
    env.oci = Arc::new(Oci::with_credentials(logins::from_lookup(|name| {
        std::env::var_os(name)
    })?));
    Ok(env)
}

impl Cmd {
    /// The commands that talk to a LabVIEW for a developer to read and print
    /// as they go, so have no result for `--json`.
    fn is_diagnostic(&self) -> bool {
        matches!(
            self,
            Cmd::AppProbe { .. } | Cmd::ViProbe { .. } | Cmd::ViSave { .. } | Cmd::ViRun { .. }
        )
    }
}

/// What a command that succeeded has left to print: its text for stdout, a
/// warning for stderr, and its result for `--json`.
struct Report {
    text: String,
    warning: String,
    result: serde_json::Value,
    /// The command ran and found something wrong: its output is printed as
    /// usual, and the exit code is 1.
    failed: bool,
}

impl Report {
    fn new(text: String, result: impl serde::Serialize) -> Result<Report> {
        Ok(Report {
            text,
            warning: String::new(),
            result: serde_json::to_value(result)?,
            failed: false,
        })
    }

    /// A command whose result is only its name.
    fn said(text: String, command: &str) -> Report {
        Report {
            text,
            warning: String::new(),
            result: json!({ "command": command }),
            failed: false,
        }
    }

    fn done(command: &str) -> Report {
        Report::said(String::new(), command)
    }

    fn warning(self, warning: String) -> Report {
        Report { warning, ..self }
    }

    fn failed(self, failed: bool) -> Report {
        Report { failed, ..self }
    }

    fn exit_code(&self) -> std::process::ExitCode {
        match self.failed {
            true => std::process::ExitCode::FAILURE,
            false => std::process::ExitCode::SUCCESS,
        }
    }
}

/// Whether `lvpm tui` was given one of lvpm's global options, which it refuses:
/// an ignored --prefix would send installs into LabVIEW instead.
fn tui_gets_options(cli: &Cli) -> bool {
    cli.labview_version.is_some()
        || cli.labview_bitness.is_some()
        || cli.prefix.is_some()
        || cli.global
        || cli.project.is_some()
        || cli.refresh
        || cli.verbose
        || cli.json
}

/// Stack for the thread that runs lvpm. Parsing the command tree needs more than the 1 MiB a
/// Windows main thread has in a debug build (clap_derive 4.6.8 and later overflow it). The
/// stack is reserved address space, committed only as it is used.
const STACK_BYTES: usize = 8 * 1024 * 1024;

fn main() -> std::process::ExitCode {
    let worker = std::thread::Builder::new()
        .stack_size(STACK_BYTES)
        .spawn(run_cli)
        .expect("a thread with a larger stack");
    match worker.join() {
        Ok(code) => code,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// Exit codes: 0 done, 1 the command failed or `check` found a problem, 2 the arguments are wrong (clap's).
fn run_cli() -> std::process::ExitCode {
    use std::process::ExitCode;
    let cli = Cli::parse();
    if cli.json && cli.cmd.is_diagnostic() {
        Cli::command()
            .error(
                clap::error::ErrorKind::ArgumentConflict,
                "--json is not taken by app-probe, vi-probe, vi-save or vi-run",
            )
            .exit();
    }
    if let Cmd::Tui = cli.cmd {
        if tui_gets_options(&cli) {
            Cli::command()
                .error(
                    clap::error::ErrorKind::ArgumentConflict,
                    "`lvpm tui` takes no options: it picks the destination itself",
                )
                .exit();
        }
        return match lvpm_tui::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Error: {}", render::printable(format!("{error:?}")));
                ExitCode::FAILURE
            }
        };
    }
    if let Cmd::TitleWatch {
        pid,
        tag,
        position,
        app_id,
        relaunch,
        relaunch_icon,
        relaunch_name,
    } = &cli.cmd
    {
        // Hidden, with no console: nothing to print to, so only the exit code.
        let watched = title_watch(
            *pid,
            tag,
            position,
            [app_id, relaunch, relaunch_icon, relaunch_name],
        );
        return if watched.is_ok() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    // Only for a person reading the console, so never under --json.
    let notice = match cli.json {
        true => None,
        false => config::load()
            .ok()
            .and_then(|c| update_notice::start(&c.cache)),
    };
    let result = run(&cli);
    if let (
        Cmd::Launch {
            pause_on_error: true,
            ..
        },
        Err(e),
    ) = (&cli.cmd, &result)
    {
        eprintln!(
            "Error: {}\n\npress Enter to close",
            render::printable(format!("{e:#}"))
        );
        let _ = std::io::stdin().read_line(&mut String::new());
        return ExitCode::FAILURE;
    }
    match (result, cli.json) {
        (Ok(report), false) => {
            eprint!("{}", report.warning);
            print!("{}", report.text);
            if let Some(notice) = notice {
                notice.finish();
            }
            report.exit_code()
        }
        (Ok(report), true) => {
            render::json::print(&render::json::result(&report.result));
            report.exit_code()
        }
        // As `main() -> Result` would print it, but a feed's text in an error
        // cannot drive the terminal.
        (Err(error), false) => {
            // Red "Error:" on a terminal; anstream drops it for a pipe.
            let line = error_line(&error, false);
            match line.strip_prefix("Error:") {
                Some(rest) => anstream::eprintln!("\x1b[31mError:\x1b[0m{rest}"),
                None => eprintln!("{line}"),
            }
            ExitCode::FAILURE
        }
        (Err(error), true) => {
            render::json::print(&error_line(&error, true));
            ExitCode::FAILURE
        }
    }
}

/// The one line a failed command ends with: the JSON error line under `--json`
/// (on stdout), else `Error: ...` (on stderr), as `main() -> Result` would print
/// it, but a feed's text in an error cannot drive the terminal.
fn error_line(error: &anyhow::Error, json: bool) -> String {
    if json {
        return render::json::error(error);
    }
    let text = render::lock::listing_error(error).unwrap_or_else(|| format!("{error:?}"));
    format!("Error: {}", render::printable(text))
}

fn run(cli: &Cli) -> Result<Report> {
    // `args_os`, since `args` panics on an argument that is not Unicode.
    let rerun =
        render::rerun_command(std::env::args_os().map(|arg| arg.to_string_lossy().into_owned()));
    let console: Box<dyn EventSink> = match cli.json {
        true => Box::new(render::json::JsonSink),
        false => Box::new(render::CliSink::stdio(rerun.clone(), cli.verbose)),
    };
    let log = logfile::LogSink::new(console);
    let env = op_env(cli, &log)?;
    // The venv the command is on, for its log; a broken venv is the command's to report.
    let on_venv = (!cli.global && cli.prefix.is_none())
        .then(|| {
            venv::find(
                cli.project.as_deref(),
                &env.cwd,
                &env.config.venv_dir,
                &env.targets,
            )
        })
        .and_then(Result::ok)
        .flatten();
    log.attach(logfile::path(&env.config.log_dir, on_venv.as_ref()));
    let result = dispatch(cli, env, &rerun);
    log.finish(&result);
    result
}

/// Tell the front ends how long an install or sync took, and whether it stopped.
fn emit_took(env: &OpEnv, started: std::time::Instant, dry_run: bool, result: &Result<()>) {
    env.sink.emit(Event::InstallTook {
        took: started.elapsed(),
        dry_run,
        failed: result.is_err(),
    });
}

fn dispatch(cli: &Cli, mut env: OpEnv<'_>, rerun: &str) -> Result<Report> {
    match &cli.cmd {
        Cmd::Tui => unreachable!("main runs the TUI before any sink is made"),
        Cmd::TitleWatch { .. } => unreachable!("main runs title-watch before any sink is made"),
        Cmd::Targets => {
            let targets = ops::query::targets(&env)?;
            Report::new(render::query::targets(&targets), targets)
        }
        Cmd::Start { wait } => {
            let started = ops::start::start(&env, *wait)?;
            Ok(Report::said(render::viserver::started(&started), "start"))
        }
        Cmd::Init { from } => {
            let done = ops::init::run(&env, from.as_deref(), &git::spawn)
                .map_err(|why| anyhow!(render::init::error(&why)))?;
            Report::new(render::init::initialized(&done), &done)
        }
        Cmd::Import {
            file,
            all,
            group,
            extract_to,
            dry_run,
        } => {
            let done = ops::init::import(
                &env,
                file,
                *all,
                group.as_deref(),
                extract_to.as_deref(),
                *dry_run,
            )
            .map_err(|why| anyhow!(render::init::error(&why)))?;
            Report::new(render::init::imported(&done), &done)
        }
        Cmd::Install {
            package,
            manifest,
            no_deps,
            no_project,
            source_pin,
            allow_downgrade,
            apply,
            sync,
        } => {
            let started = std::time::Instant::now();
            let request = InstallRequest {
                package: package.as_deref(),
                manifest: manifest.as_deref(),
                no_deps: *no_deps,
                allow_downgrade: *allow_downgrade,
                no_project: *no_project,
                saving_flags: &saving_flags(&sync.group, source_pin.as_deref()),
            };
            let mode = route::install_mode(&env, &request)
                .map_err(|why| anyhow!(render::sync::route_error(&why)))?;
            let result = match (mode, package.as_deref()) {
                (InstallMode::Sync, _) => {
                    cmd_sync(&env, cli, &sync.options(apply, env.headless), rerun)
                }
                // A named install in a project is an add, and always names one.
                (InstallMode::Add, Some(spec)) => {
                    let table = saved_into(&sync.group)?;
                    cmd_install_adds(&env, spec, table, source_pin.as_deref(), apply)
                }
                (InstallMode::Add | InstallMode::Additive, package) => {
                    ops::install::install(&env, package, &apply.options(*no_deps, *allow_downgrade))
                }
            };
            emit_took(&env, started, apply.dry_run, &result);
            result.map(|()| Report::done("install"))
        }
        Cmd::Sync { apply, sync } => {
            // As `install` does: a bare `install` is a sync and prints the same.
            let started = std::time::Instant::now();
            let result = cmd_sync(&env, cli, &sync.options(apply, env.headless), rerun);
            emit_took(&env, started, apply.dry_run, &result);
            result.map(|()| Report::done("sync"))
        }
        Cmd::Relink {
            package,
            all,
            relink,
        } => ops::relink::relink(&env, package.as_deref(), *all, &relink.into())
            .map(|()| Report::done("relink")),
        Cmd::Linkfix {
            tree,
            dry_run,
            keep_compiled_code,
            fix,
            report,
            bitness,
        } => {
            use lvpm_core::linkfix::Method;
            let mut methods: Vec<Method> = match fix.is_empty() {
                true => Method::ALL.to_vec(),
                false => fix.iter().filter_map(|m| Method::parse(m)).collect(),
            };
            if *keep_compiled_code {
                methods.retain(|m| *m != Method::SourceOnly);
            }
            let opts = ops::linkfix::LinkfixOptions {
                tree: tree.clone(),
                dry_run: *dry_run,
                methods,
                report: report.clone(),
                bitness: *bitness,
            };
            ops::linkfix::linkfix(&env, &opts).map(|()| Report::done("linkfix"))
        }
        Cmd::RunHooks {
            package,
            all,
            timeout,
        } => ops::hooks::run_hooks(&env, package.as_deref(), *all, *timeout)
            .map(|()| Report::done("run-hooks")),
        Cmd::Refresh { timeout } => {
            ops::refresh::refresh(&env, *timeout).map(|()| Report::done("refresh"))
        }
        Cmd::Uninstall {
            package,
            all,
            no_project,
            with_deps,
            keep_deps,
            force,
            group,
            apply,
        } => {
            let request = UninstallRequest {
                package: package.as_deref(),
                all: *all,
                no_project: *no_project,
                keep_deps: *keep_deps,
                force: *force,
                table_flag: table_flag(group.as_deref()),
                apply_flag: apply.flag_given(),
            };
            let mode = route::uninstall_mode(&env, &request)
                .map_err(|why| anyhow!(render::sync::route_error(&why)))?;
            match (mode, package.as_deref()) {
                (UninstallMode::Project, Some(name)) => {
                    cmd_uninstall_project(&env, name, group.as_deref(), apply)
                }
                _ => cmd_uninstall(&env, cli, &request, *with_deps),
            }
            .map(|()| Report::done("uninstall"))
        }
        Cmd::AppProbe { ids } => cmd_app_probe(&env, ids).map(|()| Report::done("app-probe")),
        Cmd::ViProbe { vi, timeout } => {
            cmd_vi_probe(&env, vi, *timeout).map(|()| Report::done("vi-probe"))
        }
        Cmd::ViSave { vi } => cmd_vi_save(&env, vi).map(|()| Report::done("vi-save")),
        Cmd::ViRun {
            vi,
            sets,
            gets,
            get_all,
            timeout,
            watch,
            poll_ms,
            done,
        } => cmd_vi_run(
            &env,
            vi,
            sets,
            gets,
            *get_all,
            *timeout,
            watch.as_deref(),
            *poll_ms,
            done,
        )
        .map(|()| Report::done("vi-run")),
        Cmd::Venv(sub) => cmd_venv(&env, sub, cli.json, cli.yes),
        Cmd::Cache(CacheCmd::Refresh) => {
            env.refresh = true;
            let catalog = ops::query::catalog_of_project(&env)?;
            let result = json!({
                "sources": catalog.sources,
                "failed": catalog.failed,
                "versions": catalog.entries.len(),
            });
            Report::new(render::query::cache_refresh(&catalog), result)
        }
        Cmd::Cache(CacheCmd::List { name }) => {
            let contents = ops::query::cache_list(&env, name.as_deref())?;
            Report::new(
                render::query::cache_list(&contents, name.as_deref()),
                &contents,
            )
        }
        Cmd::Cache(CacheCmd::Remove { targets }) => {
            let plan = ops::query::cache_remove_plan(&env, targets)?;
            if !plan.needed_by_lock.is_empty() && !cli.yes {
                let needed = render::query::cache_removal_needed(&plan.needed_by_lock);
                if stdin_is_terminal() && !cli.json {
                    let question = format!("{needed}\nremove anyway? [y/N] ");
                    let stdin = std::io::stdin();
                    if !read_yes(&mut stdin.lock(), &mut std::io::stderr(), &question)? {
                        bail!("nothing was removed");
                    }
                } else {
                    let why = match cli.json {
                        true => "--json gives no terminal to ask in",
                        false => "no terminal to ask in",
                    };
                    bail!("{needed}\n{why}\nnext: {rerun}");
                }
            }
            let deleted = ops::query::cache_remove(&env, &plan.entries)?;
            let result = json!({ "removed": plan.entries, "archives_deleted": deleted });
            Report::new(render::query::cache_remove(&plan.entries, deleted), result)
        }
        Cmd::Cache(CacheCmd::Prune) => {
            let deleted = ops::query::cache_prune(&env)?;
            let result = json!({ "archives_deleted": deleted });
            Report::new(render::query::cache_prune(deleted), result)
        }
        Cmd::Cache(CacheCmd::Add { path }) => {
            let imports = ops::query::cache_add(&env, path)?;
            // No hint for a folder that held nothing to import.
            let hint = if imports.is_empty() {
                None
            } else {
                ops::query::cache_add_source_hint(&env, path)
            };
            Report::new(
                render::query::cache_add(&imports, hint.as_deref()),
                &imports,
            )
        }
        Cmd::Index(IndexCmd::Add {
            entries_dir,
            package,
            github,
            url,
        }) => {
            ops::community::add(&env, entries_dir, package, github, url)
                .map_err(render::community::add_error)?;
            Ok(Report::done("index-add"))
        }
        Cmd::Index(IndexCmd::Check { base, head, author }) => {
            let checked = ops::community::check(&env, base, head, author.as_deref())?;
            Report::new(String::new(), render::community::check_result(&checked))
                .map(|report| report.failed(!checked.refused.is_empty()))
        }
        Cmd::Config(ConfigCmd::Set { key, values }) => {
            ops::query::config_set(&env, key, values)?;
            Ok(Report::said(format!("set {key}\n"), "config"))
        }
        Cmd::Config(ConfigCmd::Get { key }) => {
            let values = ops::query::config_get(&env, key)?;
            let text = values.iter().map(|value| format!("{value}\n")).collect();
            Report::new(text, json!({ "key": key, "values": values }))
        }
        Cmd::Build {
            no_check,
            app,
            package,
        } => cmd_build(&env, *no_check, *app, *package, cli.json),
        Cmd::Publish { to } => {
            let done = ops::publish::publish(&env, &PublishTarget::from_arg(to)?)?;
            let text = render::publish::published(&done);
            // A script that gets exit 1 needs the digest to sign the package.
            let mut result = match &done {
                ops::publish::Published::Oci {
                    reference, digest, ..
                } => {
                    json!({ "command": "publish", "reference": reference.to_string(), "digest": digest })
                }
                ops::publish::Published::Folder { .. } => json!({ "command": "publish" }),
            };
            // The package is live but its SBOM is not attached: what was
            // published is printed all the same, then the warning, and the
            // command fails. Both go to stderr, as a failure does: stdout
            // would print after stderr, which puts the warning first.
            match render::publish::sbom_failure(&done) {
                None => Report::new(text, result),
                Some(warning) => {
                    result["warning"] = warning.trim_end().into();
                    let all = format!("{text}{warning}");
                    Ok(Report::new(String::new(), result)?
                        .warning(all)
                        .failed(true))
                }
            }
        }
        Cmd::Check { dir } => {
            let checked = ops::check::check(&env, dir.as_deref())?;
            let warning = render::check::warnings(&checked, dir.as_deref());
            Ok(Report::new(
                render::check::listing(&checked),
                render::check::result(&checked),
            )?
            .warning(warning)
            .failed(!checked.passed()))
        }
        Cmd::Launch {
            lvproj,
            ini_keys,
            no_multiple_instances,
            no_check,
            ..
        } => {
            let launched = ops::launch_cmd::launch(
                &env,
                lvproj.as_deref(),
                ini_keys,
                !no_check,
                !no_multiple_instances,
            )?;
            Ok(Report::said(render::launch::launched(&launched), "launch"))
        }
        Cmd::Lock {
            check,
            upgrade,
            upgrade_package,
        } => {
            let done = |_| Ok(Report::done("lock"));
            match (check, upgrade, upgrade_package.as_slice()) {
                (true, ..) => ops::lock::check(&env)
                    .map(|()| Report::new(String::new(), json!({ "up_to_date": true }))),
                (_, true, _) => ops::lock::upgrade(&env, &Upgrade::Everything).map(done),
                (_, _, []) => ops::lock::lock(&env).map(done),
                (_, _, packages) => {
                    ops::lock::upgrade(&env, &Upgrade::Packages(packages.to_vec())).map(done)
                }
            }
            .map_err(|why| anyhow!(render::lock::error(&why)))?
        }
        Cmd::List => {
            let (installed, in_venv) = ops::query::list(&env)?;
            Report::new(render::query::list(&installed, in_venv), &installed)
        }
        Cmd::Search { query, all: true } => {
            let catalog = ops::query::catalog(&env, query.as_deref())?;
            let text = render::query::catalog(query.as_deref(), &catalog);
            let warning = render::query::unread_sources(&catalog.failed);
            Ok(Report::new(text, &catalog)?.warning(warning))
        }
        Cmd::Info { package } => {
            let info = ops::query::info(&env, package)?;
            let warning = render::query::unread_sources(&info.failed);
            Ok(Report::new(render::query::info(&info), &info)?.warning(warning))
        }
        Cmd::Search { query, all: false } => {
            let query = query
                .as_deref()
                .expect("clap requires a query without --all");
            let found = ops::query::search(&env, query)?;
            Report::new(render::query::search(query, &found), &found)
        }
    }
}

/// The table `--group` names, checked before anything is read.
fn dependency_table(group: Option<&str>) -> Result<DependencyTable> {
    let table = match group {
        Some(group) => DependencyTable::Group(group.to_string()),
        None => DependencyTable::Dependencies,
    };
    if let DependencyTable::Group(group) = &table {
        lvpm_core::project::valid_group_name(group)?;
    }
    Ok(table)
}

/// The table a named install saves into: the one `--group`, else `[dependencies]`.
fn saved_into(groups: &[String]) -> Result<DependencyTable> {
    ensure!(groups.len() <= 1, "a package goes into one group");
    dependency_table(groups.first().map(String::as_str))
}

/// Each flag, as typed, that says where a named install saves the package.
fn saving_flags(groups: &[String], index: Option<&str>) -> Vec<&'static str> {
    [
        (!groups.is_empty(), "--group"),
        (index.is_some(), "--index"),
    ]
    .into_iter()
    .filter_map(|(given, flag)| given.then_some(flag))
    .collect()
}

/// `--group`, as typed: the table a project uninstall takes a package out of.
fn table_flag(group: Option<&str>) -> Option<&'static str> {
    group.map(|_| "--group")
}

/// A named `uninstall` in a project takes the package out of the project's
/// `lvpm.toml`, and says so once it is known to be listed in the table.
fn cmd_uninstall_project(
    env: &OpEnv,
    package: &str,
    group: Option<&str>,
    apply: &ApplyArgs,
) -> Result<()> {
    let table = dependency_table(group)?;
    let announce = Event::UninstallRemovesFromProject {
        package: package.to_string(),
        destination: env.destination_flag().map(str::to_string),
        dry_run: apply.dry_run,
    };
    let options = apply.options(false, false);
    ops::add_remove::remove_announcing(env, package, table.clone(), &options, announce)
        .map_err(|why| edit_error(env, &why, "uninstall", package, &table, None))
}

/// `uninstall` that leaves the project alone: the named package, or `--all`, out
/// of the destination.
fn cmd_uninstall(
    env: &OpEnv,
    cli: &Cli,
    request: &UninstallRequest,
    with_deps: bool,
) -> Result<()> {
    use ops::uninstall::Dependencies;
    let ask = |names: &[String]| {
        // Under --json stdin is no place for an answer.
        ensure!(
            !cli.json,
            "dependencies can be removed: {}. Pass --with-deps, --keep-deps or --yes under --json",
            names.join(", ")
        );
        let stdin = std::io::stdin();
        confirm_dependencies(
            names,
            stdin_is_terminal(),
            &mut stdin.lock(),
            &mut std::io::stderr(),
        )
    };
    let deps = match (with_deps, request.keep_deps) {
        (true, _) => Dependencies::Remove,
        (_, true) => Dependencies::Keep,
        _ if cli.yes => Dependencies::Remove,
        _ => Dependencies::Ask(&ask),
    };
    ops::uninstall::uninstall(env, request.package, request.all, deps, request.force).map_err(
        |why| match why.downcast::<EditError>() {
            Ok(required) => anyhow!(render::edit::direct_error(
                &required,
                env.destination_flags_as_typed().as_deref(),
                request.no_project
            )),
            Err(other) => other,
        },
    )
}

/// A named `install` in a project: an add, which says so once the lock is made.
fn cmd_install_adds(
    env: &OpEnv,
    package: &str,
    table: DependencyTable,
    source_pin: Option<&str>,
    apply: &ApplyArgs,
) -> Result<()> {
    let announce = Event::InstallAddsToProject {
        package: package.to_string(),
        destination: env.destination_flag().map(str::to_string),
        dry_run: apply.dry_run,
    };
    let options = apply.options(false, false);
    ops::add_remove::add_announcing(env, package, table.clone(), source_pin, &options, announce)
        .map_err(|why| edit_error(env, &why, "install", package, &table, source_pin))
}

/// What a project `install` or `uninstall` of `package` that failed prints: its
/// next step is the command as typed (the table, the source pin and the
/// destination flags it was given), so it acts on the same package and target.
fn edit_error(
    env: &OpEnv,
    why: &EditError,
    verb: &str,
    package: &str,
    table: &DependencyTable,
    index: Option<&str>,
) -> anyhow::Error {
    let project = env
        .flags
        .project
        .as_ref()
        .map(|dir| dir.display().to_string());
    anyhow!(render::edit::error(
        why,
        &render::edit::Typed {
            verb,
            package,
            table,
            index,
            destination: env.destination_flags_as_typed().as_deref(),
            target: env.target_flags_as_typed().as_deref(),
            project: project.as_deref(),
        },
    ))
}

/// A refused build is a result, not an error: its stdout and `--json` are
/// `check`'s, and the exit code is 1. With both kinds, the package is shown as
/// soon as it is written in the text output, so an application that then fails
/// does not hide it; under `--json` a failure prints no result object, only the
/// error line every command ends with.
fn cmd_build(env: &OpEnv, no_check: bool, app: bool, package: bool, json: bool) -> Result<Report> {
    let project = ops::build::project(env)?;
    let kinds = ops::build::kinds(&project, app, package, no_check)?;
    let launcher = VenvAppLauncher::new(env.work_dir());
    let shown_early = kinds.package && kinds.app && !json;
    let show = |outcome: &ops::build::Outcome| {
        if let (true, ops::build::Outcome::Built(built)) = (shown_early, outcome) {
            eprint!("{}", render::build::built_warning(built));
            print!("{}", render::build::built(built));
        }
    };
    // shortcut: Ctrl-C skips Drop and leaves the spawned LabVIEW running, handle SIGINT in cmd_build when users report it.
    let outcomes =
        ops::build::run(env, kinds, no_check, &launcher, show).map_err(render::build::run_error)?;
    if let [ops::build::Outcome::Refused(library)] = outcomes.as_slice() {
        let checked = &library.checked;
        return Ok(Report::new(
            render::check::listing(checked),
            render::build::refusal_result(checked),
        )?
        .warning(render::build::refusal_warning(checked))
        .failed(true));
    }
    let built = outcomes.iter().find_map(|outcome| match outcome {
        ops::build::Outcome::Built(built) => Some(built),
        _ => None,
    });
    let application = outcomes.iter().find_map(|outcome| match outcome {
        ops::build::Outcome::AppBuilt(built) => Some(built),
        _ => None,
    });
    let late = built.filter(|_| !shown_early);
    let text = late.map(render::build::built).unwrap_or_default()
        + &application
            .map(render::build::app_built)
            .unwrap_or_default();
    let warning = late.map(render::build::built_warning).unwrap_or_default();
    Ok(Report::new(text, render::build::result(built, application))?.warning(warning))
}

/// `sync` and a bare `install`: asks, goes ahead or refuses before it removes a
/// package lvpm.lock does not keep (see [`on_removal`]). With no one to ask, a
/// sync that would empty the destination is refused as well: core decides that
/// (`SyncError::WouldEmpty`), and this words it with the command typed. A dry
/// run is never asked or refused: core puts the question only to a sync that
/// would remove.
fn cmd_sync(env: &OpEnv, cli: &Cli, options: &SyncOptions, rerun: &str) -> Result<()> {
    let global = env.flags.global;
    let decision = on_removal(cli.yes, cli.json, stdin_is_terminal(), global);
    // An error finding the roots is dropped here: `sync_asking` finds them
    // too, and reports it.
    let target = global.then(|| global_target(env.flagged_roots().ok().and_then(|r| r.target)));
    let ask_context = AskContext {
        json: cli.json,
        target: target.as_deref(),
        rerun,
    };
    // The terminal is taken when the question is put, not for the whole sync.
    let ask = sync_ask(
        decision,
        &ask_context,
        || std::io::stdin().lock(),
        std::io::stderr(),
    );
    ops::sync::sync_asking(env, options, &ask).map_err(|why| match &why {
        lvpm_core::errors::SyncError::WouldEmpty { removing } => {
            anyhow!(render::sync::emptying_refusal(removing, cli.json, rerun))
        }
        _ => sync_failure(&why, options.headless_implied),
    })
}

/// What `lvpm sync` prints of an error of core.
fn sync_failure(why: &lvpm_core::errors::SyncError, headless_implied: bool) -> anyhow::Error {
    anyhow!(match headless_implied {
        true => render::sync::headless_error(why),
        false => render::sync::error(why),
    })
}

/// `lvpm title-watch`: see [`lvpm_core::watcher`].
fn title_watch(pid: u32, tag: &str, position: &str, taskbar: [&Option<String>; 4]) -> Result<()> {
    let pos: lvpm_core::config::TitlePosition = position.parse()?;
    #[cfg(windows)]
    {
        let taskbar = match taskbar {
            [Some(id), Some(relaunch), Some(icon), Some(name)] => {
                Some(lvpm_core::watcher::Taskbar {
                    id: id.clone(),
                    relaunch: relaunch.clone(),
                    icon: icon.clone(),
                    name: name.clone(),
                })
            }
            _ => None,
        };
        lvpm_core::watcher::watch(pid, tag, pos, taskbar)
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, tag, pos, taskbar);
        bail!("title-watch is Windows-only");
    }
}

fn cmd_venv(env: &OpEnv, sub: &VenvCmd, under_json: bool, yes: bool) -> Result<Report> {
    match sub {
        VenvCmd::Create { manifest } => {
            let created = ops::venv_cmd::create(env, manifest.as_deref())?;
            Ok(Report::said(
                render::venv::created(&created, manifest.as_deref()),
                "venv",
            ))
        }
        VenvCmd::Status => {
            let status = ops::venv_cmd::status(env)?;
            let log = status
                .as_ref()
                .map(|s| logfile::path(&env.config.log_dir, Some(&s.venv)))
                .unwrap_or_default();
            let text = render::venv::status(status.as_ref(), &env.cwd, &log);
            Report::new(
                text,
                json!({ "exists": status.is_some(), "status": status }),
            )
        }
        VenvCmd::Remove => {
            let venv = ops::venv_cmd::existing(env)?;
            // Under --json stdin is no place for an answer.
            if under_json && !yes {
                bail!(
                    "`venv remove` asks before it deletes; pass --yes (or set LVPM_YES=1) to delete under --json"
                );
            }
            ops::venv_cmd::remove(env, &venv, yes || confirm_removal(&venv)?)?;
            Ok(Report::done("venv"))
        }
        VenvCmd::Shortcut {
            lvproj,
            desktop,
            out,
        } => {
            let written =
                ops::venv_cmd::shortcut(env, lvproj.as_deref(), *desktop, out.as_deref())?;
            Report::new(render::venv::shortcut(&written), &written)
        }
    }
}

/// Ask whether uninstall takes the dependencies nothing else needs with it.
/// Refused where nobody can answer: a script says which with a flag.
fn confirm_dependencies(
    names: &[String],
    interactive: bool,
    input: &mut impl std::io::BufRead,
    output: &mut impl std::io::Write,
) -> Result<bool> {
    ensure!(
        interactive,
        "dependencies can be removed: {}. Pass --with-deps or --keep-deps in non-interactive mode",
        names.join(", ")
    );
    read_yes(
        input,
        output,
        &format!(
            "remove unshared dependencies ({}) too? [y/N] ",
            names.join(", ")
        ),
    )
}

/// Put a question and read one line: "y" or "yes" in any case is yes, and
/// anything else, an empty line or end of input is no.
fn read_yes(
    input: &mut impl std::io::BufRead,
    output: &mut impl std::io::Write,
    question: &str,
) -> Result<bool> {
    write!(output, "{question}")?;
    output.flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    let answer = answer.trim();
    Ok(answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes"))
}

/// Is stdin a terminal, so that someone can answer a question? Debug builds
/// (what `cargo test` runs) also treat `LVPM_TEST_STDIN_TERMINAL` being set as
/// yes. It is not `LVPM_TEST_TERMINAL`, which says output is a terminal and
/// turns on the update notice.
fn stdin_is_terminal() -> bool {
    use std::io::IsTerminal;
    (cfg!(debug_assertions) && std::env::var_os("LVPM_TEST_STDIN_TERMINAL").is_some())
        || std::io::stdin().is_terminal()
}

/// What `sync` does about the packages it would remove.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum OnRemoval {
    /// `--yes` answered in advance.
    PreApproved,
    /// Go ahead with no one to ask, unless the sync would empty the
    /// destination: core decides that, see [`Answer::Unattended`].
    Unattended,
    Ask,
    Refuse,
}

/// The flags half of the rule for a removal that asks. "No removal" and
/// `--dry-run` are decided before this. `--yes` answers; a terminal (and not
/// `--json`) is asked; with none, a `--global` target is refused and anything
/// else goes ahead unattended.
fn on_removal(yes: bool, json: bool, terminal: bool, global: bool) -> OnRemoval {
    match (yes, terminal && !json, global) {
        (true, _, _) => OnRemoval::PreApproved,
        (false, true, _) => OnRemoval::Ask,
        (false, false, true) => OnRemoval::Refuse,
        (false, false, false) => OnRemoval::Unattended,
    }
}

/// The LabVIEW a `--global` sync would change, as `LabVIEW 2026 (64-bit)`, or
/// a name for it when no target is found.
fn global_target(target: Option<target::LvTarget>) -> String {
    target.map_or_else(
        || "the LabVIEW installation".to_string(),
        |target| format!("LabVIEW {} ({}-bit)", target.year(), target.bitness),
    )
}

/// Where the sync that may ask is going, for the words of its question and of
/// its refusal.
struct AskContext<'a> {
    /// `--json` is on: why a refusal says there is no terminal.
    json: bool,
    /// The LabVIEW a `--global` sync would change, as `LabVIEW 2026 (64-bit)`;
    /// none for any other destination.
    target: Option<&'a str>,
    /// The command the user typed, with `--yes` added: what a refusal suggests.
    rerun: &'a str,
}

/// What a sync does when it would remove `removals`, as the callback of
/// [`ops::sync::sync_asking`]: go ahead unasked, ask on `output` and read the
/// answer from what `input` gives when the question is put, or fail with the
/// way out. The wording is [`render::sync`]'s.
fn sync_ask<R: std::io::BufRead, W: std::io::Write>(
    decision: OnRemoval,
    ask_context: &AskContext,
    input: impl Fn() -> R,
    output: W,
) -> impl Fn(&[SyncStep]) -> Result<Answer> {
    let (json, target, rerun) = (
        ask_context.json,
        ask_context.target.map(str::to_string),
        ask_context.rerun.to_string(),
    );
    let output = RefCell::new(output);
    move |removals| {
        match decision {
            OnRemoval::PreApproved => return Ok(Answer::PreApproved),
            OnRemoval::Unattended => return Ok(Answer::Unattended),
            OnRemoval::Ask | OnRemoval::Refuse => {}
        }
        let removing = ops::sync::package_refs(removals);
        if decision == OnRemoval::Refuse {
            bail!(render::sync::removal_refusal(
                &removing,
                target.as_deref(),
                json,
                &rerun
            ));
        }
        let question = render::sync::removal_question(&removing, target.as_deref());
        read_yes(&mut input(), &mut *output.borrow_mut(), &question).map(Answer::Asked)
    }
}

/// Ask whether to delete the venv: core takes no input, so the front end asks.
fn confirm_removal(v: &venv::Venv) -> Result<bool> {
    eprint!(
        "delete {} and everything installed in it? [y/N] ",
        v.dir.display()
    );
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim().eq_ignore_ascii_case("y"))
}

/// Invoke Application methods by id and print each answer.
///
/// Error 1036 is the useful one — *Method selector is invalid*, i.e. this
/// LabVIEW has no such method — which is what makes a sweep tell an id that
/// exists from one that does not. A parameterless call is all it sends, so a
/// method that wants arguments answers with a complaint about those instead,
/// and that too proves the id resolved.
fn cmd_app_probe(env: &OpEnv, ids: &[String]) -> Result<()> {
    let roots = env.flagged_roots()?;
    let Some(t) = roots.target.clone() else {
        bail!("app-probe needs a real LabVIEW target, not --prefix");
    };
    let port = viserver::check_vi_server(&t)?;
    println!("connecting to {} on port {port}", t.label());
    let mut conn =
        viserver::Connection::connect("127.0.0.1", port, std::time::Duration::from_secs(300))?;

    for raw in ids {
        let s = raw.trim();
        let id = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => s.parse::<u32>(),
        }
        .with_context(|| format!("{raw:?} is not a method id"))?;

        let t0 = std::time::Instant::now();
        let r = conn.invoke_app_id(id);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        match r {
            Ok(()) => println!("  {id:>6} ({id:#06x})  ok                {ms:>7.0} ms"),
            Err(e) => {
                let code = viserver::error_code(&e);
                match code {
                    Some(c) => println!(
                        "  {id:>6} ({id:#06x})  error {c:<11} {ms:>7.0} ms{}",
                        match c {
                            1036 => "  (no such method here)",
                            1032 => "  (exists, but not remotely accessible)",
                            _ => "",
                        }
                    ),
                    None => println!("  {id:>6} ({id:#06x})  {e:#}"),
                }
            }
        }
    }
    conn.close();
    Ok(())
}

/// Which LabVIEW the `vi-*` primitives talk to: a venv's own instance when a
/// venv is in effect (started if none is running — and left running, it is the
/// user's to close), else the target's. Returns a label and the port.
fn vi_server_for(env: &OpEnv, what: &str) -> Result<(String, u16)> {
    match env.read_destination()? {
        Destination::Venv(v) => {
            let inst = launch::ensure_instance(
                &v,
                false,
                std::time::Duration::from_secs(180),
                env.headless,
                env.sink,
            )?;
            Ok((format!("{} on the venv", v.target.label()), inst.port))
        }
        Destination::Global(r) | Destination::Scratch(r) => {
            let Some(t) = r.target else {
                bail!("{what} needs a real LabVIEW target, not --prefix");
            };
            let port = viserver::check_vi_server(&t)?;
            Ok((t.label(), port))
        }
    }
}

fn cmd_vi_probe(env: &OpEnv, vis: &[PathBuf], timeout: u64) -> Result<()> {
    let (label, port) = vi_server_for(env, "vi-probe")?;
    println!("connecting to {label} on port {port}");

    let started = std::time::Instant::now();
    let mut conn =
        viserver::Connection::connect("127.0.0.1", port, std::time::Duration::from_secs(timeout))?;
    println!(
        "  handshake ok            {:>7.0} ms",
        started.elapsed().as_secs_f64() * 1000.0
    );

    // Every reference stays open until the last VI is in: a hierarchy the
    // VIs share is then loaded once instead of once per VI.
    let mut held = Vec::new();
    let (mut failed, mut broken) = (0usize, 0usize);
    for vi in vis {
        let name = vi.file_name().unwrap_or_default().to_string_lossy();
        let t0 = std::time::Instant::now();
        let ms = || t0.elapsed().as_secs_f64() * 1000.0;
        match conn.open_vi_reference(vi) {
            Ok(vi_ref) => {
                // A broken VI opens too: its Execution:State says which it is.
                let state = match conn.exec_state(vi_ref) {
                    Ok(state) => {
                        broken += usize::from(state == viserver::ExecState::Bad);
                        format!("state {state}")
                    }
                    Err(e) => format!("state unknown ({e:#})"),
                };
                println!("  opened {name} -> {vi_ref}  {:>7.0} ms  {state}", ms());
                held.push(vi_ref);
            }
            Err(e) => {
                failed += 1;
                println!("  FAILED {name}: {e:#}  {:>7.0} ms", ms());
                // A transport error leaves the connection unusable; a VI Server
                // error code does not.
                if viserver::error_code(&e).is_none() {
                    bail!("connection lost while opening {}", vi.display());
                }
            }
        }
    }

    for vi_ref in held {
        conn.release(vi_ref)?;
    }
    conn.close();
    println!(
        "  released + closed       {:>7.0} ms total",
        started.elapsed().as_secs_f64() * 1000.0
    );
    if broken > 0 {
        println!(
            "  {broken} of {} VIs are broken (Execution:State Bad)",
            vis.len()
        );
    }
    ensure!(failed == 0, "{failed} of {} VIs did not open", vis.len());
    Ok(())
}

fn cmd_vi_save(env: &OpEnv, vi: &std::path::Path) -> Result<()> {
    let (_, port) = vi_server_for(env, "vi-save")?;
    if !vi.is_file() {
        bail!("no such VI: {}", vi.display());
    }
    let before = std::fs::metadata(vi)?.modified()?;

    let mut conn =
        viserver::Connection::connect("127.0.0.1", port, std::time::Duration::from_secs(300))?;

    let t0 = std::time::Instant::now();
    let vi_ref = conn.open_vi_reference(vi)?;
    let load_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = std::time::Instant::now();
    let result = conn.save_instrument(vi_ref, vi);
    let save_ms = t1.elapsed().as_secs_f64() * 1000.0;

    conn.release(vi_ref)?;
    conn.close();
    result?;

    // The reply carrying err=0 says the request was accepted; the file's
    // timestamp is what says the save actually happened.
    let after = std::fs::metadata(vi)?.modified()?;
    println!("  load {load_ms:>7.0} ms   save {save_ms:>7.0} ms");
    if after > before {
        println!("  file rewritten — relink persisted");
    } else {
        println!("  file NOT rewritten: LabVIEW accepted the save but had nothing to write");
        println!("  (expected when the VI is already current and its links resolved)");
    }
    Ok(())
}

/// Parse a `--set` argument: `name=type:value` with type bool|i32|dbl|str,
/// or `type[]` for a one-dimensional array of that type, whose value is a
/// comma-separated list (`names=str[]:alpha,beta`). There is no escape for a
/// comma inside an array element; `type[]:` on its own is the empty array.
///
/// The type is explicit because LabVIEW rejects a mismatched variant with
/// error 91 — better to be unambiguous here than to guess whether "125"
/// means an integer or a double.
fn parse_set(arg: &str) -> Result<(String, viserver::LvValue)> {
    use viserver::LvValue;
    let (name, rest) = arg
        .split_once('=')
        .with_context(|| format!("--set {arg:?}: expected name=type:value"))?;
    let (ty, raw) = rest.split_once(':').with_context(|| {
        format!("--set {arg:?}: expected type:value with type bool|i32|dbl|str")
    })?;
    let value = match ty.strip_suffix("[]") {
        // An empty array still has to name its element type, so it comes from
        // the type word rather than from a value we could inspect.
        Some(elem) if raw.is_empty() => LvValue::empty_array(element_code(elem, arg)?),
        Some(elem) => LvValue::array(
            raw.split(',')
                .map(|v| scalar(elem, v, arg))
                .collect::<Result<_>>()?,
        )?,
        None => scalar(ty, raw, arg)?,
    };
    Ok((name.to_string(), value))
}

/// One scalar of `--set`'s named type. `arg` only ever appears in errors.
fn scalar(ty: &str, raw: &str, arg: &str) -> Result<viserver::LvValue> {
    use viserver::LvValue;
    Ok(match ty {
        "bool" => LvValue::Bool(
            raw.parse()
                .with_context(|| format!("--set {arg:?}: {raw:?} is not a bool"))?,
        ),
        "i32" => LvValue::I32(
            raw.parse()
                .with_context(|| format!("--set {arg:?}: {raw:?} is not an i32"))?,
        ),
        "dbl" => LvValue::Dbl(
            raw.parse()
                .with_context(|| format!("--set {arg:?}: {raw:?} is not a number"))?,
        ),
        "str" => LvValue::Str(raw.to_string()),
        other => bail!("--set {arg:?}: unknown type {other:?} (use bool|i32|dbl|str, or type[])"),
    })
}

/// The type code `--set`'s type word names, without a value to go with it.
fn element_code(ty: &str, arg: &str) -> Result<u16> {
    scalar(ty, "0", arg)
        .or_else(|_| scalar(ty, "false", arg))
        .with_context(|| format!("--set {arg:?}: unknown array element type {ty:?}"))?
        .type_code()
}

/// Poll `watch` on a VI that is already running, printing every change, until
/// `done` reads true or the budget runs out.
///
/// The point of the interval statistics is that LabVIEW runs one VI Server per
/// process and serialises calls against it, so a busy VI could in principle
/// starve the polls. Reporting the gaps says whether that happens rather than
/// leaving it to assumption.
fn poll_progress(
    conn: &mut viserver::Connection,
    vi_ref: viserver::VIRef,
    watch: &str,
    done: &str,
    poll_ms: u64,
    timeout: u64,
) -> Result<()> {
    let started = std::time::Instant::now();
    let budget = std::time::Duration::from_secs(timeout);
    let mut last = String::new();
    let mut gaps: Vec<f64> = Vec::new();
    let mut prev = started;
    let mut done_readable = true;

    loop {
        let value = conn.ctrl_val_get(vi_ref, watch)?;
        let now = std::time::Instant::now();
        gaps.push(now.duration_since(prev).as_secs_f64() * 1000.0);
        prev = now;

        let shown = value.to_string();
        if shown != last {
            println!(
                "  {:>7.0} ms  {watch} = {shown}",
                started.elapsed().as_secs_f64() * 1000.0
            );
            last = shown;
        }

        // A running VI answers reads exactly as a finished one does, so the VI
        // has to tell us itself.
        if done_readable {
            match conn.ctrl_val_get(vi_ref, done) {
                Ok(viserver::LvValue::Bool(true)) => {
                    println!(
                        "  {:>7.0} ms  {done} = true",
                        started.elapsed().as_secs_f64() * 1000.0
                    );
                    break;
                }
                Ok(viserver::LvValue::Bool(false)) => {}
                Ok(other) => {
                    eprintln!("  note: {done} is {other}, not a boolean — polling until timeout");
                    done_readable = false;
                }
                Err(e) => {
                    eprintln!("  note: cannot read {done} ({e}) — polling until timeout");
                    done_readable = false;
                }
            }
        }

        if started.elapsed() >= budget {
            println!("  timeout after {timeout}s with {done} still false");
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(poll_ms));
    }

    if !gaps.is_empty() {
        let mut sorted = gaps.clone();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let sum: f64 = gaps.iter().sum();
        println!(
            "  {} polls, interval min/median/max {:.0}/{:.0}/{:.0} ms (asked for {poll_ms})",
            gaps.len(),
            sorted[0],
            sorted[sorted.len() / 2],
            sorted[sorted.len() - 1],
        );
        let _ = sum;
    }
    Ok(())
}

// A diagnostics command: plans/lvpm-lockfile.md keeps `vi-run` in the CLI
// (Slice 14), so its flat argument list, one per `vi-run` option, stays.
#[allow(clippy::too_many_arguments)]
fn cmd_vi_run(
    env: &OpEnv,
    vi: &std::path::Path,
    sets: &[String],
    gets: &[String],
    get_all: bool,
    timeout: u64,
    watch: Option<&str>,
    poll_ms: u64,
    done: &str,
) -> Result<()> {
    let (_, port) = vi_server_for(env, "vi-run")?;
    let sets: Vec<_> = sets.iter().map(|s| parse_set(s)).collect::<Result<_>>()?;

    let mut conn =
        viserver::Connection::connect("127.0.0.1", port, std::time::Duration::from_secs(timeout))?;
    let vi_ref = conn.open_vi_reference(vi)?;

    // Everything after the open must not leak the reference on failure, so
    // collect the result and release before reporting it.
    let result = (|| -> Result<()> {
        for (name, value) in &sets {
            conn.ctrl_val_set(vi_ref, name, value.clone())?;
            println!("  set  {name} = {value}");
        }
        let t0 = std::time::Instant::now();
        let name = vi
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        match watch {
            // Start it and read the front panel while it works.
            Some(w) => {
                conn.run_vi_async(vi_ref)?;
                println!(
                    "  started {name} in {:.0} ms (not waiting)",
                    t0.elapsed().as_secs_f64() * 1000.0
                );
                poll_progress(&mut conn, vi_ref, w, done, poll_ms, timeout)?;
            }
            None => {
                conn.run_vi(vi_ref)?;
                println!(
                    "  ran  {name} in {:.0} ms",
                    t0.elapsed().as_secs_f64() * 1000.0
                );
            }
        }
        if get_all {
            for (name, value) in conn.ctrl_val_get_panel(vi_ref)? {
                println!("  get  {name} = {value}");
            }
        }
        for name in gets {
            let value = conn.ctrl_val_get(vi_ref, name)?;
            println!("  get  {name} = {value}");
        }
        Ok(())
    })();

    conn.release(vi_ref)?;
    conn.close();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_can_disable_multiple_instances() {
        let given = |args: &[&str]| match Cli::try_parse_from(args).unwrap().cmd {
            Cmd::Launch {
                no_multiple_instances,
                ..
            } => no_multiple_instances,
            _ => unreachable!("a launch command"),
        };
        assert!(!given(&["lvpm", "launch"]));
        assert!(given(&["lvpm", "launch", "--no-multiple-instances"]));
    }

    #[test]
    fn a_relink_flag_on_a_direct_uninstall_is_refused_like_the_other_sync_flags() {
        let given = |flags: &[&str]| {
            let args = ["lvpm", "uninstall", "alpha"]
                .into_iter()
                .chain(flags.iter().copied());
            match Cli::try_parse_from(args).unwrap().cmd {
                Cmd::Uninstall { apply, .. } => apply.flag_given(),
                _ => unreachable!("an uninstall"),
            }
        };
        assert_eq!(given(&[]), None);
        assert_eq!(given(&["--relink"]), Some("--relink"));
        assert_eq!(given(&["--hooks"]), Some("--hooks"));
        assert_eq!(given(&["--hooks", "--keep-open"]), Some("--hooks"));
        assert_eq!(given(&["--keep-open"]), Some("--keep-open"));
        assert_eq!(
            given(&["--relink-progress", "bar"]),
            Some("--relink-progress")
        );
        assert_eq!(given(&["--dry-run", "--keep-open"]), Some("--dry-run"));
        // Not told apart from its default, and hidden: the plan records both.
        assert_eq!(given(&["--relink-timeout", "5"]), None);
        assert_eq!(given(&["--no-relink"]), None);
    }

    #[test]
    fn every_saving_flag_given_is_named_in_the_order_group_index() {
        let given = |flags: &[&str]| {
            let args = ["lvpm", "install", "caraya"]
                .into_iter()
                .chain(flags.iter().copied());
            match Cli::try_parse_from(args).unwrap().cmd {
                Cmd::Install {
                    source_pin, sync, ..
                } => saving_flags(&sync.group, source_pin.as_deref()),
                _ => unreachable!("an install"),
            }
        };
        assert!(given(&[]).is_empty());
        assert_eq!(given(&["--group", "ci"]), ["--group"]);
        assert_eq!(given(&["--index", "second"]), ["--index"]);
        assert_eq!(
            given(&["--group", "dev", "--index", "second"]),
            ["--group", "--index"]
        );
        assert_eq!(
            given(&["--index", "second", "--group", "ci"]),
            ["--group", "--index"]
        );
    }

    #[test]
    fn a_named_install_saves_into_a_group_or_dependencies() {
        let groups = |names: &[&str]| {
            names
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            saved_into(&groups(&[])).unwrap(),
            DependencyTable::Dependencies
        );
        assert_eq!(
            saved_into(&groups(&["ci"])).unwrap(),
            DependencyTable::Group("ci".into())
        );
        assert_eq!(
            saved_into(&groups(&["dev"])).unwrap(),
            DependencyTable::Group("dev".to_string())
        );
        let two = saved_into(&groups(&["ci", "test"])).unwrap_err();
        assert_eq!(two.to_string(), "a package goes into one group");
    }

    #[test]
    fn lvpm_tui_refuses_every_global_option() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(["lvpm", "tui"].into_iter().chain(args.iter().copied())).unwrap()
        };
        assert!(!tui_gets_options(&parse(&[])));
        let globals: Vec<_> = Cli::command()
            .get_arguments()
            .filter(|a| a.is_global_set())
            .map(|a| {
                (
                    a.get_long().unwrap().to_string(),
                    a.get_action().takes_values(),
                )
            })
            .collect();
        for (long, takes_value) in globals {
            // `lvpm tui` answers its own prompts, so --yes is harmless there.
            if long == "yes" {
                continue;
            }
            let flag = format!("--{long}");
            // 64 is a value every one of them takes: a year, a bitness, a folder.
            let args: Vec<&str> = if takes_value {
                vec![&flag, "64"]
            } else {
                vec![&flag]
            };
            assert!(tui_gets_options(&parse(&args)), "{flag} is let through");
        }
    }

    #[test]
    fn lvpm_tui_accepts_yes() {
        let cli = Cli::try_parse_from(["lvpm", "tui", "--yes"]).unwrap();
        assert!(cli.yes);
        assert!(!tui_gets_options(&cli));
    }

    #[test]
    fn there_is_no_update_command() {
        // Upgrading is `lvpm lock --upgrade` then `lvpm sync`, as uv does it.
        let err = Cli::try_parse_from(["lvpm", "update"]).err().unwrap();
        assert_eq!(err.kind(), clap::error::ErrorKind::InvalidSubcommand);
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn lvpm_yes_is_off_only_for_falsey_values() {
        // Without touching the process env: the parser `--yes` reads LVPM_YES
        // through, the same one the arg is declared with.
        let cmd = Cli::command();
        let arg = cmd.get_arguments().find(|a| a.get_id() == "yes").unwrap();
        assert_eq!(arg.get_env(), Some(std::ffi::OsStr::new("LVPM_YES")));
        let parser = yes_parser();
        for (value, on) in [
            ("0", false),
            ("false", false),
            ("FALSE", false),
            ("no", false),
            ("off", false),
            ("", false),
            ("1", true),
            ("true", true),
            ("banana", true),
        ] {
            let parsed = parser
                .parse_ref(&cmd, Some(arg), std::ffi::OsStr::new(value))
                .unwrap();
            assert_eq!(parsed, on, "{value:?}");
        }
    }

    #[test]
    fn yes_and_y_are_global() {
        // Only the true cases: an exported LVPM_YES makes the absent case true too.
        for args in [
            &["lvpm", "--yes", "venv", "remove"][..],
            &["lvpm", "venv", "remove", "-y"],
            &["lvpm", "sync", "--yes"],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert!(cli.yes, "{args:?}");
        }
    }

    #[test]
    fn the_yes_help_names_the_sync_question() {
        let help = Cli::command().render_long_help().to_string();
        assert!(
            help.contains(
                "Answer yes to every question, including sync's question before it removes packages"
            ),
            "{help}"
        );
    }

    #[test]
    fn resave_is_asked_for_by_flag_on_install_sync_add_and_uninstall() {
        let resave = |args: &[&str]| match Cli::try_parse_from(args).unwrap().cmd {
            Cmd::Install { apply, .. } | Cmd::Sync { apply, .. } | Cmd::Uninstall { apply, .. } => {
                apply.options(false, false).resave
            }
            _ => unreachable!(),
        };
        assert!(resave(&["lvpm", "install", "x", "--resave"]));
        assert!(resave(&["lvpm", "sync", "--resave"]));
        assert!(resave(&["lvpm", "add", "x", "--resave"]));
        assert!(!resave(&["lvpm", "install", "x"]));
        assert!(!resave(&["lvpm", "sync"]));
        assert!(!resave(&["lvpm", "add", "x"]));
        assert!(resave(&["lvpm", "uninstall", "x", "--resave"]));
        assert!(!resave(&["lvpm", "uninstall", "x"]));
    }

    #[test]
    fn the_load_check_is_asked_for_by_flag_and_off_by_default() {
        let load_check = |args: &[&str]| match Cli::try_parse_from(args).unwrap().cmd {
            Cmd::Install { apply, .. } | Cmd::Sync { apply, .. } => {
                apply.options(false, false).load_check
            }
            _ => unreachable!(),
        };
        assert!(load_check(&["lvpm", "install", "x", "--load-check"]));
        assert!(load_check(&["lvpm", "sync", "--load-check"]));
        assert!(load_check(&["lvpm", "add", "x", "--load-check"]));
        assert!(!load_check(&["lvpm", "install", "x"]));
        assert!(!load_check(&["lvpm", "sync"]));
        assert!(!load_check(&["lvpm", "add", "x"]));
    }

    #[test]
    fn a_labview_bitness_of_32_or_64_parses_and_reaches_the_flags() {
        for (value, bits) in [("32", 32), ("64", 64)] {
            let cli = Cli::try_parse_from(["lvpm", "--labview-bitness", value, "targets"]).unwrap();
            assert_eq!(cli.labview_bitness, Some(bits));
        }
        assert_eq!(
            Cli::try_parse_from(["lvpm", "targets"])
                .unwrap()
                .labview_bitness,
            None
        );
    }

    #[test]
    fn any_other_labview_bitness_is_a_usage_error_listing_the_two() {
        for value in ["16", "40", "x64", "0"] {
            let error = Cli::try_parse_from(["lvpm", "--labview-bitness", value, "targets"])
                .err()
                .unwrap_or_else(|| panic!("{value} parsed"));
            assert_eq!(
                error.kind(),
                clap::error::ErrorKind::InvalidValue,
                "{value}"
            );
            assert_eq!(error.exit_code(), 2, "{value}");
            let text = error.to_string();
            assert!(
                text.contains("[possible values: 32, 64]"),
                "{value}: {text}"
            );
        }
    }

    #[test]
    fn a_labview_bitness_cannot_be_combined_with_a_prefix() {
        let args = [
            "lvpm",
            "--prefix",
            "dest",
            "--labview-bitness",
            "32",
            "list",
        ];
        let error = Cli::try_parse_from(args).err().unwrap();
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    fn lock_args(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(["lvpm", "lock"].into_iter().chain(args.iter().copied()))
    }

    #[test]
    fn a_check_writes_nothing_so_it_cannot_upgrade_and_an_upgrade_is_all_or_some() {
        for args in [
            &["--check", "--upgrade"][..],
            &["--check", "--upgrade-package", "beta"],
            &["--upgrade", "--upgrade-package", "beta"],
        ] {
            assert!(lock_args(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn upgrade_package_repeats() {
        let cli = lock_args(&[
            "--upgrade-package",
            "beta@1.5",
            "--upgrade-package",
            "alpha",
        ])
        .unwrap();
        assert!(matches!(
            cli.cmd,
            Cmd::Lock { upgrade_package, .. } if upgrade_package == [
                UpgradeTarget::parse("beta@1.5").unwrap(),
                UpgradeTarget::parse("alpha").unwrap(),
            ]
        ));
    }

    #[test]
    fn on_removal_decides_from_all_sixteen_flag_combinations() {
        use OnRemoval::{Ask, PreApproved, Refuse, Unattended};
        // (yes, json, terminal, global) -> what sync does
        let table = [
            ((false, false, false, false), Unattended),
            ((false, false, false, true), Refuse),
            ((false, false, true, false), Ask),
            ((false, false, true, true), Ask),
            ((false, true, false, false), Unattended),
            ((false, true, false, true), Refuse),
            ((false, true, true, false), Unattended),
            ((false, true, true, true), Refuse),
            ((true, false, false, false), PreApproved),
            ((true, false, false, true), PreApproved),
            ((true, false, true, false), PreApproved),
            ((true, false, true, true), PreApproved),
            ((true, true, false, false), PreApproved),
            ((true, true, false, true), PreApproved),
            ((true, true, true, false), PreApproved),
            ((true, true, true, true), PreApproved),
        ];
        for ((yes, json, terminal, global), expected) in table {
            assert_eq!(
                on_removal(yes, json, terminal, global),
                expected,
                "yes={yes} json={json} terminal={terminal} global={global}"
            );
        }
    }

    #[test]
    fn confirm_dependencies_keeps_its_wording_and_refuses_without_a_terminal() {
        let names = ["beta".to_string(), "gamma".to_string()];
        let mut out = Vec::new();
        assert!(confirm_dependencies(&names, true, &mut "y\n".as_bytes(), &mut out).unwrap());
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "remove unshared dependencies (beta, gamma) too? [y/N] "
        );
        let refused = confirm_dependencies(&names, false, &mut "y\n".as_bytes(), &mut Vec::new());
        assert!(refused.unwrap_err().to_string().contains("beta, gamma"));
    }

    #[test]
    fn read_yes_puts_the_question_and_says_yes_only_to_y_or_yes() {
        let answered = |line: &str| {
            let mut out = Vec::new();
            let said = read_yes(&mut line.as_bytes(), &mut out, "go? [y/N] ").unwrap();
            assert_eq!(String::from_utf8(out).unwrap(), "go? [y/N] ");
            said
        };
        for yes in ["y\n", "y\r\n", "Y\n", "yes\n", "YES\n", " y \n", "y"] {
            assert!(answered(yes), "{yes:?}");
        }
        for no in ["n\n", "\n", "", "yes please\n", "nope\n"] {
            assert!(!answered(no), "{no:?}");
        }
    }

    #[test]
    fn a_failing_read_is_an_error_and_not_an_answer() {
        struct Broken;
        impl std::io::Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("stdin is gone"))
            }
        }
        let broken = || std::io::BufReader::new(Broken);
        let said = read_yes(&mut broken(), &mut Vec::new(), "go? [y/N] ");
        assert_eq!(said.unwrap_err().to_string(), "stdin is gone");
        // The sync gets that error, not an answer, so it stops before any change.
        let (result, _) = put_from(
            OnRemoval::Ask,
            &context(false, None, ""),
            broken,
            &[removal("extra", "1.0")],
        );
        assert_eq!(result.unwrap_err().to_string(), "stdin is gone");
    }

    const LABVIEW: &str = "LabVIEW 2026 (64-bit)";

    fn removal(name: &str, version: &str) -> SyncStep {
        SyncStep::Remove {
            name: name.into(),
            version: version.into(),
            reason: lvpm_core::events::RemoveReason::NotInLock,
            groups: Vec::new(),
        }
    }

    /// What `sync_ask` answers to `removals`, and what it wrote to stderr.
    fn put(
        decision: OnRemoval,
        ask_context: &AskContext,
        typed_answer: &str,
        removals: &[SyncStep],
    ) -> (Result<Answer>, String) {
        put_from(decision, ask_context, || typed_answer.as_bytes(), removals)
    }

    /// An input that fails the test when read: for decisions that ask nothing.
    fn unread() -> &'static [u8] {
        panic!("the terminal was read without a question")
    }

    fn put_from<R: std::io::BufRead>(
        decision: OnRemoval,
        ask_context: &AskContext,
        input: impl Fn() -> R,
        removals: &[SyncStep],
    ) -> (Result<Answer>, String) {
        let mut written = Vec::new();
        let answer = sync_ask(decision, ask_context, input, &mut written)(removals);
        (answer, String::from_utf8(written).unwrap())
    }

    fn context(
        json: bool,
        target: Option<&'static str>,
        rerun: &'static str,
    ) -> AskContext<'static> {
        AskContext {
            json,
            target,
            rerun,
        }
    }

    #[test]
    fn sync_ask_puts_the_question_and_reads_the_answer() {
        let one = [removal("extra", "1.0")];
        let two = [removal("extra", "1.0"), removal("zeta", "1.0")];
        for (answer, said) in [("y\n", true), ("YES\n", true), ("n\n", false), ("", false)] {
            let (result, written) = put(OnRemoval::Ask, &context(false, None, ""), answer, &one);
            assert_eq!(result.unwrap(), Answer::Asked(said), "{answer:?}");
            assert_eq!(written, "remove 1 package (extra 1.0)? [y/N] ");
        }
        let (_, written) = put(OnRemoval::Ask, &context(false, None, ""), "n\n", &two);
        assert_eq!(written, "remove 2 packages (extra 1.0, zeta 1.0)? [y/N] ");
        let global = context(false, Some(LABVIEW), "lvpm sync --global --yes");
        let (_, written) = put(OnRemoval::Ask, &global, "n\n", &one);
        assert_eq!(
            written,
            "remove 1 package from LabVIEW 2026 (64-bit) (extra 1.0)? [y/N] "
        );
        let seven: Vec<SyncStep> = (1..=7).map(|n| removal(&format!("p{n}"), "1.0")).collect();
        let (_, written) = put(OnRemoval::Ask, &context(false, None, ""), "n\n", &seven);
        assert_eq!(
            written,
            "remove 7 packages (p1 1.0, p2 1.0, p3 1.0, p4 1.0, p5 1.0 and 2 more)? [y/N] "
        );
    }

    #[test]
    fn without_a_terminal_a_sync_that_is_not_global_answers_unattended_under_json_too() {
        // A venv, a headless LabVIEW without --global and a --prefix all have global false.
        let extra = [removal("extra", "1.0")];
        for json in [false, true] {
            let decision = on_removal(false, json, false, false);
            let (result, written) = put_from(decision, &context(json, None, ""), unread, &extra);
            // Unattended: core still refuses a sync that would empty the destination (#95).
            assert_eq!(result.unwrap(), Answer::Unattended, "json={json}");
            assert_eq!(written, "", "json={json}");
        }
        let global = context(false, Some(LABVIEW), "lvpm sync --global --yes");
        let decision = on_removal(true, false, true, true);
        let (result, written) = put_from(decision, &global, unread, &extra);
        assert_eq!(
            (result.unwrap(), written.as_str()),
            (Answer::PreApproved, "")
        );
    }

    #[test]
    fn a_global_sync_without_a_terminal_is_refused_naming_the_packages_the_target_and_yes() {
        let removals = [removal("extra", "1.0")];
        for (json, why) in [
            (false, "no terminal to ask in"),
            (true, "--json gives no terminal to ask in"),
        ] {
            let decision = on_removal(false, json, false, true);
            let global = context(json, Some(LABVIEW), "lvpm sync --global --yes");
            let (result, written) = put_from(decision, &global, unread, &removals);
            assert_eq!(
                result.unwrap_err().to_string(),
                format!(
                    "sync would remove 1 package from {LABVIEW}: extra 1.0\n{why}\n\
                     next: lvpm sync --global --yes"
                )
            );
            assert_eq!(written, "", "a refusal asks nothing");
        }
        let typed = context(
            false,
            Some(LABVIEW),
            "lvpm install --labview-version 2025 --global --group docs --yes",
        );
        let two = [removal("extra", "1.0"), removal("zeta", "1.0")];
        let (result, _) = put_from(OnRemoval::Refuse, &typed, unread, &two);
        assert_eq!(
            result.unwrap_err().to_string(),
            "sync would remove 2 packages from LabVIEW 2026 (64-bit): extra 1.0, zeta 1.0\n\
             no terminal to ask in\n\
             next: lvpm install --labview-version 2025 --global --group docs --yes"
        );
    }

    #[test]
    fn the_refusal_comes_back_through_the_sync_error_printers_whole() {
        let global = context(true, Some(LABVIEW), "lvpm sync --global --yes");
        let removals = [removal("extra", "1.0")];
        let (result, _) = put_from(OnRemoval::Refuse, &global, unread, &removals);
        let refusal = result.unwrap_err();
        let text = refusal.to_string();
        // What core hands back for an error of the callback.
        let error = lvpm_core::errors::SyncError::Other(refusal);
        for headless_implied in [false, true] {
            assert_eq!(sync_failure(&error, headless_implied).to_string(), text);
        }
        assert_eq!(text.lines().count(), 3, "{text}");
    }

    #[test]
    fn the_s10d_spec_says_sync_asks_and_not_that_it_has_no_prompt() {
        let spec = include_str!("../docs/specs/lvpm-unattended-s10d.md");
        let spec = spec.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(spec.contains("sync asks before it removes a package the lock does not keep"));
        assert!(!spec.contains("`sync` has no prompt"));
    }

    #[test]
    fn the_sync_help_says_it_asks_in_a_terminal_before_removing() {
        let help = Cli::command()
            .find_subcommand_mut("sync")
            .unwrap()
            .render_long_help()
            .to_string();
        let help = help.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            help.contains("In a terminal it asks before removing a package the lock does not list"),
            "{help}"
        );
    }

    #[test]
    fn global_target_names_the_labview_year_and_bitness_or_falls_back() {
        let target = target::LvTarget {
            version: 26.3,
            bitness: 64,
            path: PathBuf::from("LV"),
        };
        assert_eq!(global_target(Some(target)), LABVIEW);
        assert_eq!(global_target(None), "the LabVIEW installation");
    }

    #[test]
    fn global_parses_into_the_destination_flags_only_when_it_is_typed() {
        let global = |args: &[&str]| {
            let args = ["lvpm", "sync"].into_iter().chain(args.iter().copied());
            destination_flags(&Cli::try_parse_from(args).unwrap()).global
        };
        assert!(!global(&["--prefix", "dest"]));
        // No flag typed, no `--global`: a venv or a headless LabVIEW adds none.
        assert!(!global(&[]));
        assert!(!global(&["--labview-version", "2026"]));
        assert!(global(&["--global"]));
        assert!(global(&["--global", "--labview-version", "2026"]));
    }

    /// No acceptance scenario can make the `--global` refusal, since `--global`
    /// needs a real LabVIEW, so it is pinned here through what `main` prints.
    #[test]
    fn the_global_refusal_is_printed_whole_plain_and_under_json() {
        for (json, line) in [
            (
                false,
                "Error: sync would remove 1 package from LabVIEW 2026 (64-bit): extra 1.0\n\
                 no terminal to ask in\n\
                 next: lvpm sync --global --yes",
            ),
            (
                true,
                r#"{"error":"sync would remove 1 package from LabVIEW 2026 (64-bit): extra 1.0\n--json gives no terminal to ask in\nnext: lvpm sync --global --yes"}"#,
            ),
        ] {
            let global = context(json, Some(LABVIEW), "lvpm sync --global --yes");
            let decision = on_removal(false, json, false, true);
            let removals = [removal("extra", "1.0")];
            let (result, _) = put_from(decision, &global, unread, &removals);
            // What cmd_sync makes of the error of core, and what main prints of that.
            let error = lvpm_core::errors::SyncError::Other(result.unwrap_err());
            let shown = sync_failure(&error, false);
            assert_eq!(error_line(&shown, json), line, "json={json}");
        }
    }

    #[test]
    fn uninstall_dependency_flags_conflict_with_each_other_and_all() {
        let parse = |args: &[&str]| {
            Cli::try_parse_from(
                ["lvpm", "uninstall"]
                    .into_iter()
                    .chain(args.iter().copied()),
            )
        };
        assert_eq!(
            parse(&["pkg", "--with-deps", "--keep-deps"])
                .err()
                .map(|e| e.kind()),
            Some(clap::error::ErrorKind::ArgumentConflict)
        );
        assert_eq!(
            parse(&["--all", "--with-deps"]).err().map(|e| e.kind()),
            Some(clap::error::ErrorKind::ArgumentConflict)
        );
        assert!(parse(&["pkg", "--with-deps"]).is_ok());
    }

    fn install_sync(args: &[&str]) -> Result<SyncArgs, clap::Error> {
        let cli = Cli::try_parse_from(["lvpm", "install"].into_iter().chain(args.iter().copied()))?;
        match cli.cmd {
            Cmd::Install { sync, .. } => Ok(sync),
            _ => unreachable!(),
        }
    }

    #[test]
    fn group_flags_split_on_commas_and_accumulate() {
        let g = install_sync(&["--with", "test,ci"]).unwrap();
        assert_eq!(g.with, ["test", "ci"]);
        let g = install_sync(&["--with", "test", "--with", "ci"]).unwrap();
        assert_eq!(g.with, ["test", "ci"]);
        let g = install_sync(&["--with", "a,b", "--with", "c", "--without", "b,d"]).unwrap();
        assert_eq!(g.with, ["a", "b", "c"]);
        assert_eq!(g.without, ["b", "d"]);
        let g = install_sync(&["--only", "test,build"]).unwrap();
        assert_eq!(g.only, ["test", "build"]);
        assert!(g.with.is_empty() && g.without.is_empty());
    }

    #[test]
    fn group_flags_keep_spaces_for_select_to_trim() {
        let g = install_sync(&["--with", "test, ci", "--without", "x,"]).unwrap();
        assert_eq!(g.with, ["test", " ci"]);
        assert_eq!(g.without, ["x", ""]);
    }

    #[test]
    fn group_flags_refuse_contradictory_combinations() {
        assert_eq!(
            install_sync(&["--only", "a", "--with", "b"])
                .err()
                .map(|e| e.kind()),
            Some(clap::error::ErrorKind::ArgumentConflict)
        );
        assert_eq!(
            install_sync(&["--only", "a", "--without", "b"])
                .err()
                .map(|e| e.kind()),
            Some(clap::error::ErrorKind::ArgumentConflict)
        );
        assert_eq!(
            install_sync(&["oglib_error", "--with", "a"])
                .err()
                .map(|e| e.kind()),
            Some(clap::error::ErrorKind::ArgumentConflict)
        );
        assert_eq!(
            install_sync(&["oglib_error", "--without", "a"])
                .err()
                .map(|e| e.kind()),
            Some(clap::error::ErrorKind::ArgumentConflict)
        );
        assert_eq!(
            install_sync(&["oglib_error", "--only", "a"])
                .err()
                .map(|e| e.kind()),
            Some(clap::error::ErrorKind::ArgumentConflict)
        );
        assert!(install_sync(&["--manifest", "app.toml", "--with", "dev"]).is_ok());
        assert!(install_sync(&["--with", "a", "--without", "b"]).is_ok());
    }
}
