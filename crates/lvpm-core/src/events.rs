//! What core reports while it works, as data.
//!
//! Core never prints. An operation hands each [`Event`] to the [`EventSink`] it
//! was given, and the front end decides what to do with it: the CLI renders
//! lines, a TUI would draw widgets, a test records them.
//!
//! An event is typed data, not prose: names, versions, URLs, paths, numbers and
//! enumerated values. Work that prints a line in two parts is a begin event and
//! an end event, so the front end owns the half-written line.

use crate::community::{Finding, NeedsReview};
use crate::git::GitOutcome;
use crate::released;
use crate::verify::NotChecked;
use serde::Serialize;
use std::path::PathBuf;
use std::time::Duration;

/// Where core sends its events. `emit` may be called from a worker thread.
pub trait EventSink: Send + Sync {
    fn emit(&self, event: Event);
}

/// One thing core reports. Variants are grouped by the module that emits them.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum Event {
    // ---- index ----
    /// A feed is about to be asked for its index. `first_run`: nothing of it is
    /// cached yet, so the whole body will be downloaded.
    FeedCheckStart { url: String, first_run: bool },
    /// The feed answered. `bytes` is what crossed the wire: none when the
    /// cached body was still current.
    FeedChecked {
        url: String,
        outcome: FeedOutcome,
        bytes: u64,
        elapsed: Duration,
    },
    /// A download failed in a way that may pass, and is tried again after
    /// `wait`. `error` is the cause's own text.
    DownloadRetrying {
        name: String,
        version: String,
        error: String,
        wait: Duration,
    },
    /// A local package that could not be read, and so is not in the index.
    /// `error` is the underlying error's own text, as the error reported it.
    LocalPackageIgnored { path: PathBuf, error: String },

    // ---- relink ----
    /// The relink VI's `Done` indicator could not be cleared before a run, so
    /// the VI is relied on to clear it itself. `error` is the cause's own text.
    RelinkDoneNotClearable { indicator: String, error: String },
    /// The watched indicator changed while a folder was being relinked.
    /// `value` is what the VI showed, verbatim.
    RelinkProgress { elapsed: Duration, value: String },
    /// The watched indicator could not be read; progress is not reported for
    /// the rest of the run. `error` is the cause's own text.
    RelinkProgressUnreadable { indicator: String, error: String },

    // ---- venv ----
    /// A project that had no manifest got one while its venv was created.
    VenvManifestWritten { path: PathBuf },
    /// The venv directory was deleted.
    VenvRemoved { dir: PathBuf },
    /// The venv's stored VI Server port can no longer be listened on — Windows
    /// reserved it since — so the venv moved to `to` before LabVIEW started.
    VenvPortMoved { from: u16, to: u16 },
    /// `launch` or `venv shortcut` could not give the venv's LabVIEW
    /// windows (or the shortcut) all they should have; the launch goes on.
    VenvWindowsWarning { why: String },
    /// LabVIEW `labview_year`'s installation has its own copy of these venv
    /// packages, and loads that copy instead ([`crate::shadow`]). Never empty.
    VenvShadowed {
        labview_year: u32,
        packages: Vec<crate::shadow::Shadowed>,
    },

    // ---- launch ----
    /// A LabVIEW is being started on a venv. `labview` is the installation's
    /// label, such as "LabVIEW 2026 (64-bit)".
    VenvLabviewStarting { labview: String, port: u16 },
    /// A LabVIEW on this venv is still starting — its process is alive, its
    /// VI Server port not yet open — so lvpm waits for it instead of starting
    /// a second one beside it.
    VenvLabviewStillStarting { port: u16 },
    /// The VI Server port is held in TIME_WAIT by a closed connection; LabVIEW
    /// on Linux started now would never listen, so lvpm waits up to 65 s.
    PortInTimeWait { port: u16 },

    // ---- viserver ----
    /// A LabVIEW is being started on an installation, to get its VI Server.
    LabviewStarting { labview: String, port: u16 },

    // ---- ops::env ----
    /// A command that named no destination found a venv and uses it, so an
    /// implicit lookup is never silent about what it found.
    VenvSelected { dir: PathBuf, labview: String },
    /// `lvpm sync` made the venv a project did not have yet.
    VenvCreated { dir: PathBuf, labview: String },
    /// A dry-run `lvpm sync` of a project with no venv: one would be made at `dir`.
    VenvWouldBeCreated { dir: PathBuf },
    /// A headless machine's project has a manifest and no venv, so the
    /// installation itself is used. `repo` is the project's directory.
    HeadlessInstallationChosen { repo: PathBuf, labview: String },

    // ---- vipm_interop ----
    /// A `vipm.toml` was read and converted. `unused` names the fields lvpm
    /// has no use for; `labview` is VIPM's pinned year, read as a minimum
    /// (`None` from `init`, which reports the year in `InitManifestWritten`).
    VipmManifestConverted {
        path: PathBuf,
        unused: Vec<String>,
        labview: Option<String>,
        dev_dependencies: usize,
    },

    // ---- ops::install ----
    /// A venv's merged palette addon was rebuilt from its packages' palettes.
    PalettesMerged {
        files: usize,
        packages: usize,
        /// Palette files an earlier lvpm left in a package's own addon, moved out.
        moved: usize,
        /// Shared `dir.mnu` files that differ between packages, and whose was kept.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        dir_mnu: Vec<crate::palette::DirMnuChoice>,
        /// The venv's LabVIEW is running: it reads palettes only at startup.
        restart: bool,
    },
    /// The manifest writes `labview` as a bare year, `"2024"`, the lvpm 0.3
    /// form. It is read as `">=2024"`, which is the form to write.
    LabviewBareYear { path: PathBuf, year: String },
    /// The manifest writes a group as `[dependencies.<group>]`, the lvpm 0.3
    /// form. It is read as the table `project::group_header` names
    /// (`[dev-dependencies]` for `dev`), the form to write.
    OldFormGroup { path: PathBuf, group: String },
    /// The install reads its packages from a project manifest. `name` and
    /// `labview` are what the manifest states, if anything.
    ManifestInUse {
        path: PathBuf,
        name: Option<String>,
        dependencies: usize,
        labview: Option<String>,
    },
    /// Where the install goes. `labview` is the installation's label and `path`
    /// its directory; with no `labview` the destination is a scratch tree and
    /// `path` is its application directory.
    InstallTarget {
        labview: Option<String>,
        path: PathBuf,
    },
    /// The indexes are about to be loaded; feed events follow.
    IndexesLoading,
    /// The indexes are loaded. `versions` counts every package version known.
    IndexesLoaded { versions: usize },
    /// A dependency is left alone because the installed version satisfies it.
    DependencySatisfied { name: String, version: String },
    /// A dependency of a resolved package that no index lists; it is skipped.
    DependencyUnresolved { name: String },
    /// What resolution chose, dependencies before dependents.
    Resolved { packages: Vec<PackageRef> },
    /// The manifest lists NI Package Manager dependencies, which lvpm does not
    /// install.
    NipmNotInstalled { count: usize },
    /// The manifest's `[dependency-groups]` this install leaves out, in file order.
    GroupsNotSelected { groups: Vec<String> },
    /// A package is already installed at the version resolution chose.
    PackageAlreadyInstalled { name: String, version: String },
    /// A newer version is installed than the one resolution chose, and the
    /// install was not told to downgrade.
    PackageNotDowngraded {
        name: String,
        installed: String,
        wanted: String,
    },
    /// An installed version is being replaced by `wanted`, its recorded files
    /// removed first. `dry_run`: they would be, and `old_files` is how many.
    PackageReplacing {
        name: String,
        installed: String,
        wanted: String,
        upgrade: bool,
        old_files: usize,
        dry_run: bool,
    },
    /// A package is about to be fetched and unpacked (or, on a dry run, only
    /// planned). Its line ends with [`Event::PackageDone`].
    PackageStart {
        name: String,
        version: String,
        dry_run: bool,
    },
    /// The package is on disk (`files` written) or, on a dry run, planned.
    PackageDone { files: usize, dry_run: bool },
    /// What a dry run would write for one package, in the order it would.
    PlannedWrites { files: Vec<PlannedFile> },
    /// Files the package ships that were already on disk and are left alone.
    FilesKept { count: usize },
    /// A venv holds LabVIEW-tree content only, so a group aimed elsewhere was
    /// not installed. `target_dir` is the group's `Target Dir`.
    GroupSkipped { target_dir: String, files: usize },
    /// The package's spec lists a file the archive does not hold.
    MissingFromArchive { entry: String },
    /// Hooks a package declares that this install did not run, as `Name=path`.
    HooksNotRun { hooks: Vec<String> },
    /// A venv install is done, and these packages declare a PostInstall hook
    /// that was held back because nothing allowed it (a headless hold is not counted). Never empty. One event
    /// for the install, not one for each package.
    VenvHooksNotRun { packages: Vec<String> },
    /// An install record in the destination cannot be read, is not valid JSON
    /// or is not a record, so the package it describes is not listed. `error` is the cause's text.
    InstallRecordIgnored { path: PathBuf, error: String },
    /// A package's install hooks were not run on a LabVIEW installation or a venv, for
    /// `reason`; or, with [`SkipReason::AlreadyInstalled`], were not run when
    /// it was installed, and may be now. A dry run says what it would skip.
    /// `run_now`: `lvpm run-hooks` can run its PostInstall at once. `allow` is
    /// what makes the next install run them, when there is anything to do.
    /// Told once per package, after the install's summary and before any error.
    HooksSkipped {
        package: String,
        hooks: Vec<HookKind>,
        reason: SkipReason,
        run_now: bool,
        dry_run: bool,
        allow: Option<AllowLine>,
    },
    /// The install is finished as far as the files go. On a dry run `files`
    /// would be written and nothing changed.
    /// `resave_failed` names the venv packages that landed without a resave.
    InstallDone {
        files: usize,
        /// How long the install took after the downloads: writing the files, and any
        /// resave. A dry run walks the same steps and reports its own time.
        took: Duration,
        dry_run: bool,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        resave_failed: Vec<String>,
    },
    /// The whole install command is over, after `took`. `failed`: it stopped
    /// with an error. A command refused while choosing what to do (the route)
    /// is not timed. Said by the front end, not by core.
    InstallTook {
        took: Duration,
        dry_run: bool,
        failed: bool,
    },
    /// A phase of the operation begins. Resolve begins once; Download and
    /// Unpack begin once for each package; Relink, Hooks and Refresh begin
    /// only when they run, and are otherwise reported by `PhaseSkipped`.
    PhaseStarted { phase: Phase },
    /// A phase of the operation did not run. `skipped` counts what it left
    /// undone, in the phase's own unit: folders to relink, hooks to run, files
    /// that a palette refresh would show. Zero when there was nothing to do.
    PhaseSkipped {
        phase: Phase,
        reason: SkipReason,
        skipped: usize,
    },
    /// A hook is about to run.
    HookStarting { package: String, hook: HookKind },
    /// A hook ran to the end after `took`.
    HookRan {
        package: String,
        hook: HookKind,
        took: Duration,
    },
    /// A hook could not run or failed. `error` is the cause's own text.
    HookFailed {
        package: String,
        hook: HookKind,
        error: String,
    },
    /// A PostInstall hook failed and the install record could not be told, so
    /// the package's uninstall hooks may still run. `error` is the cause's text.
    HookRecordNotUpdated { package: String, error: String },
    /// The PostInstall hooks of `count` packages are about to run, one by one.
    PostInstallHooksStarted { count: usize },
    /// A venv install is done; a LabVIEW already open on the venv has to be
    /// restarted to see it.
    LaunchHint,
    /// A venv install removed the staging folder an interrupted install left.
    StagingLeftoverRemoved { dir: PathBuf },
    /// A venv package folder that no install record named was removed, so
    /// the package lands in an empty one.
    UnrecordedFolderReplaced { dir: PathBuf },
    /// The venv's LabVIEW is about to start for the run's resaves.
    ResaveStarting,
    /// A staged package is being resaved, the `position`th of `total`
    /// packages in the run.
    ResaveStarted {
        package: String,
        position: usize,
        total: usize,
    },
    /// The package's LabVIEW files are saved in the venv's LabVIEW.
    ResaveDone {
        package: String,
        saved: usize,
        took: Duration,
    },
    /// The resave failed; the package lands as it is. `folder` is the
    /// package's folder in the venv, to mass compile.
    ResaveFailed {
        package: String,
        error: String,
        folder: PathBuf,
    },
    /// The venv's LabVIEW did not start, so `packages` landed unsaved.
    ResaveStartFailed {
        error: String,
        packages: Vec<String>,
    },
    /// The run's resaves, when any failed: `failed` of `packages`.
    ResaveRecap {
        failed: Vec<String>,
        packages: usize,
    },
    /// A package whose LabVIEW files are all saved in the venv's LabVIEW
    /// already: no resave, and no LabVIEW started for it.
    ResaveSkipped {
        package: String,
        labview: u32,
        position: usize,
        total: usize,
    },
    /// A dry run's packages with LabVIEW files, which a venv install with
    /// `--resave` may resave. The version check can still skip some.
    ResavePlanned { packages: Vec<String> },

    // ---- ops::linkfix ----
    /// `lvpm linkfix` is fixing the files under `roots` package roots.
    LinkfixStarted {
        roots: usize,
        methods: Vec<crate::linkfix::Method>,
        dry_run: bool,
        /// The LabVIEW bitness `clfn-wildcard` resolves for; `None` skips it.
        bitness: Option<u8>,
    },
    /// An install is preparing the LabVIEW files it wrote with linkfix.
    LinkfixPreparing,
    /// A dry run: an install would prepare its LabVIEW files with linkfix.
    LinkfixPlanned { files: usize },
    /// Linkfix could not run over an install's files. Not fatal: the files
    /// are installed as copied.
    LinkfixFailed { error: String },
    /// Linkfix changed this file. One event per changed file, before
    /// [`Event::LinkfixDone`].
    LinkfixFileChanged {
        path: PathBuf,
        changes: crate::linkfix::Changes,
    },
    /// Linkfix could not read or rewrite this file, for `error`. One event per
    /// such file, before [`Event::LinkfixDone`].
    LinkfixFileSkipped { path: PathBuf, error: String },
    /// What linkfix did, in totals. The files are in the events before it.
    LinkfixDone { report: LinkfixReport },
    /// `lvpm linkfix --report` wrote its JSON report here.
    LinkfixReportWritten { path: PathBuf },
    /// The venv's LabVIEW is about to open the `files` VIs linkfix made
    /// source-only, to find the broken ones. Nothing is saved.
    LoadCheckStarting { files: usize },
    /// `broken` of a package's `checked` source-only VIs do not run in the
    /// venv's LabVIEW. A resave may fix them; see issue #77.
    LoadCheckBroken {
        package: String,
        broken: Vec<PathBuf>,
        checked: usize,
    },
    /// The load check opened `checked` VIs; `broken` packages have broken ones.
    LoadCheckDone { checked: usize, broken: usize },
    /// The load check did not finish, so a broken VI may have gone unseen.
    LoadCheckIncomplete { error: String },

    // ---- ops::relink ----
    /// The relink pass begins: `folders` to walk with the relink VI at `vi`,
    /// `covered_by_parent` more that a folder above them already covers.
    RelinkStarted {
        folders: usize,
        covered_by_parent: usize,
        vi: PathBuf,
    },
    /// One folder is being relinked, for these packages.
    RelinkFolderStarted {
        packages: Vec<String>,
        folder: PathBuf,
    },
    /// The folder is relinked after `took`. `summary` is the relink VI's own
    /// account of what it saved, one line each.
    RelinkFolderDone {
        took: Duration,
        summary: Vec<String>,
    },
    /// The folder could not be relinked; the rest still run.
    RelinkFolderFailed { error: String },
    /// A dry run: what a relink pass would walk.
    RelinkPlanned {
        folders: usize,
        packages: Vec<PackageFolders>,
    },
    /// The LabVIEW started for a venv relink is left running, as asked.
    VenvLabviewLeftOpen { port: u16 },
    /// An installed package has no VIs, libraries or LLBs, so `lvpm relink`
    /// has nothing to do for it.
    NothingToRelink { package: String, version: String },

    // ---- ops::hooks ----
    /// `lvpm run-hooks` found no package with an extracted PostInstall hook.
    RerunHooksNothingToDo,
    /// A package's extracted PostInstall hook is no longer on disk.
    RerunHookViGone { package: String, vi: PathBuf },
    /// `lvpm run-hooks` is about to run a package's PostInstall hook; its line
    /// ends with [`Event::RerunHookRan`] or [`Event::RerunHookFailed`].
    RerunHookStarting { package: String },
    /// The hook ran to the end after `took`.
    RerunHookRan { package: String, took: Duration },
    /// The hook could not run or failed. `error` is the cause's own text.
    RerunHookFailed { package: String, error: String },

    // ---- ops::refresh ----
    /// The palettes and menus are being rebuilt.
    RefreshStarted,
    /// One refresh step (`what`) finished after `took`.
    RefreshStepDone { what: String, took: Duration },
    /// One refresh step failed; a LabVIEW restart does what it would have.
    RefreshStepFailed { what: String, error: String },
    /// No refresh could run at all. The files are installed regardless.
    RefreshUnavailable { error: String },

    // ---- ops::uninstall ----
    /// A package's recorded files are off the disk.
    PackageRemoved {
        name: String,
        version: String,
        files: usize,
    },
    /// One package of a sweep could not be uninstalled; the rest go on.
    UninstallFailed { name: String, error: String },
    /// The package being uninstalled is declared in the project's manifest,
    /// which uninstall does not edit.
    UninstallDeclaredInProject { package: String, manifest: String },
    /// Installed packages that require the package being uninstalled.
    UninstallRequiredBy {
        package: String,
        dependents: Vec<String>,
    },
    /// A dependency of the uninstalled package stays installed.
    DependencyKept { name: String, why: KeptBecause },
    /// PostUninstall.vi could not be copied out of the package's folder, which
    /// goes with the package, so it will not run.
    PostUninstallNotStaged { error: String },
    /// Uninstall hooks the package declares that did not run, as `Name=path`.
    UninstallHooksNotRun {
        package: String,
        hooks: Vec<String>,
        reason: UnrunReason,
        /// Whether `lvpm run-hooks` has an install hook to run for the
        /// package, which is what puts these hooks back.
        run_hooks_helps: bool,
    },

    // ---- ops::lock ----
    /// An archive is being fetched and hashed for the lock: the `position`th
    /// of `total` (counting from 1).
    LockHashing {
        name: String,
        version: String,
        position: usize,
        total: usize,
    },
    /// The releases of a GitHub dependency's repo (`owner/repo`) were listed,
    /// from GitHub or, when `cached`, from the cache.
    GitHubListed {
        name: String,
        repo: String,
        cached: bool,
    },
    /// A requirement of a locked package that no source lists; the lock
    /// records it as unresolved and goes on.
    RequirementUnresolved { name: String, required_by: String },
    /// `name` `version` is locked from an archive imported with `lvpm cache add`
    /// from `file`, which no source lists: another machine can sync it only
    /// with that file (ADR 11).
    ImportLocked {
        name: String,
        version: String,
        file: String,
    },
    /// A newer version of `name` than the `chosen` one was kept out by
    /// `[sources] min-age-days`: `released` (Unix seconds) is when `version`
    /// came out, and `eligible` when `min_age_days` days after that has
    /// passed. Both are RFC 3339 instants in JSON.
    HeldBack {
        name: String,
        version: String,
        chosen: String,
        #[serde(serialize_with = "as_rfc3339")]
        released: i64,
        #[serde(serialize_with = "as_rfc3339")]
        eligible: i64,
        min_age_days: u32,
    },
    /// What the lock written differs by from the one it replaced, by name.
    LockChanged { changes: Vec<LockChange> },
    /// The lock is on disk, holding `packages` packages.
    LockWritten { path: PathBuf, packages: usize },
    /// The attestation of a GitHub package is being looked up and checked.
    AttestationChecking { name: String, version: String },
    /// GitHub packages `[policy]` did not need an attestation of, locked with
    /// no signer because lvpm could not check, for `reason`. One event per
    /// distinct reason, after [`Event::LockWritten`].
    AttestationsNotChecked {
        packages: Vec<PackageRef>,
        reason: NotChecked,
    },
    /// An upgrade rewrote the constraint of a manifest entry, to admit the
    /// version it moved the package to: `from` and `to` are the constraint as
    /// the manifest writes it.
    ManifestUpdated {
        name: String,
        from: String,
        to: String,
    },
    /// `install` or `uninstall` changed one entry of the manifest. `dev`: the entry
    /// is in `[dev-dependencies]`; `group`: in `[dependency-groups.<group>]`.
    /// `created_table`: that group's table is new. `dry_run`: it is shown and
    /// not written.
    ManifestEdited {
        edit: ManifestEdit,
        dev: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        group: Option<String>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        created_table: bool,
        dry_run: bool,
    },
    /// `install` with a package name, inside a project and without
    /// `--no-project`, adds the package to `lvpm.toml`. `package` is as it was typed;
    /// `destination` is the destination flag it was given, if any (`--prefix`),
    /// which only picks where the project syncs. Said once the lock is made, so
    /// a package no source lists never gets it; `dry_run`: nothing is written,
    /// so it is what would be added.
    InstallAddsToProject {
        package: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        destination: Option<String>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        dry_run: bool,
    },
    /// `uninstall` with a package name, inside a project and without
    /// `--no-project`, removes the package from `lvpm.toml`. `package` is as it was typed;
    /// `destination` is the destination flag that picked the target, if any,
    /// which only says where the project syncs. Said once the package is known
    /// to be in the table `lvpm.toml` is edited in, the lock is made and no
    /// locked package requires it; `dry_run`: nothing is written, so it is what
    /// would be removed.
    UninstallRemovesFromProject {
        package: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        destination: Option<String>,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        dry_run: bool,
    },
    /// An `uninstall` took out a package that `lvpm.toml` still lists, in
    /// `[dev-dependencies]` when `dev`, `[dependency-groups.<group>]` when
    /// `group`: the next sync would put it back. `destination` is the
    /// destination flags the uninstall was given, as typed, with their values:
    /// the command that removes it for good needs them to act on the same target.
    UninstalledStillListed {
        name: String,
        dev: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        group: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        destination: Option<String>,
    },
    /// The lock on disk still represents the manifest, so it was left alone.
    LockUpToDate { path: PathBuf },
    /// An upgrade found nothing newer than the lock holds, so it was left
    /// alone.
    LockNothingNewer { path: PathBuf },
    /// A dry run: the lock the manifest resolves to now differs from the one
    /// on disk by `changes`, and nothing was written.
    LockWouldChange { changes: Vec<LockChange> },

    // ---- ops::sync ----
    /// LabVIEW runs headless here, so the sync acts as if `--locked` were
    /// given: it uses the lock only when it is there and current. The first
    /// thing a sync says.
    HeadlessImpliesLocked,
    /// There is no lock to sync from. `dry_run`: one would be made from the
    /// manifest, and none is written.
    SyncLockMissing { path: PathBuf, dry_run: bool },
    /// A requirement of a locked package that no source listed when the lock
    /// was made, so the sync does not install it.
    SyncUnresolved { name: String, required_by: String },
    /// This is the first sync of the project, and it takes out the installed
    /// packages that the new lock does not list.
    SyncMigration { removing: Vec<PackageRef> },
    /// What the sync does, before it does it; on a dry run, instead.
    SyncPlanned { steps: Vec<SyncStep>, dry_run: bool },
    /// The user said no to the removals of `removing`, and nothing was changed.
    SyncDeclined { removing: Vec<PackageRef> },
    /// The destination already holds exactly what the lock lists.
    SyncNothingToDo,

    // ---- ops::init ----
    /// `init` wrote the project's manifest. `labview` is the year its `labview`
    /// states, if it has one. `installed` labels every LabVIEW installation,
    /// newest first (`2026 (64-bit)`), and `retarget` is how to choose another
    /// one: `None` when at most one installation was found. `source_kind` is the
    /// kind of file `--from` read, and `source_labview` the year of the LabVIEW
    /// it targets: reported, never what `labview` says.
    InitManifestWritten {
        path: PathBuf,
        labview: Option<u32>,
        installed: Vec<String>,
        retarget: Option<Retarget>,
        source_labview: Option<u32>,
        source_kind: Option<SourceKind>,
    },
    /// No LabVIEW is installed and `--labview-version` was not given, so the
    /// manifest has no `labview`.
    InitNoLabview,
    /// `init` put the packages `from` (as typed) names in `[dependencies]`, and
    /// left out `skipped` that VIPM only lists for another package's sake.
    InitDependenciesAdded {
        from: String,
        added: Vec<AddedDependency>,
        skipped: usize,
    },
    /// `init` or `import` put the archives that `from` (as typed) carries into
    /// `folder` of the project (`files`, as `folder/name`), and `source` is the
    /// `[sources]` entry for it. `from` is no longer needed.
    InitArchivesExtracted {
        from: String,
        source: String,
        folder: String,
        files: Vec<String>,
    },
    /// `from` marks `name` `version` as included and holds no archive for it.
    /// The dependency is added all the same.
    InitPackageNotEmbedded {
        name: String,
        version: String,
        from: String,
    },
    /// `init` wrote a `.gitignore` at `path`, or `failed` to; one that was
    /// already there is left alone and says nothing.
    InitGitignore {
        path: PathBuf,
        failed: Option<String>,
    },
    /// What `init` did about a git repository.
    InitGit { outcome: GitOutcome },

    // ---- ops::build_app ----
    /// The application's build is about to start the venv's LabVIEW: its
    /// build specification `build_spec`, in LabVIEW `labview` (the year).
    /// Said only once the build's preconditions hold.
    AppBuildStarting { build_spec: String, labview: u32 },

    // ---- ops::query ----
    /// A package's archive is not cached and is about to be downloaded.
    ArchiveFetching { name: String, version: String },

    // ---- OCI sources ----
    /// The `[sources]` entry `name` is an OCI registry that no dependency is
    /// pinned to, so nothing is ever asked of it.
    OciSourceUnpinned { name: String },

    // ---- ops::publish ----
    /// A package is about to be uploaded to an OCI registry, as `repository`
    /// (`<prefix>/<name>`) tagged `tag`, at host `registry`.
    OciUploading {
        repository: String,
        tag: String,
        registry: String,
    },

    // ---- ops::community ----
    /// `lvpm index add` wrote `version` of `name` into the entry file `file`
    /// (`<entries-dir>/<key>.toml`, as the command was given the folder).
    IndexEntryAdded {
        name: String,
        version: String,
        file: String,
    },
    /// `lvpm index check` passed `version` of `name`: every rule holds.
    IndexVersionAccepted { name: String, version: String },
    /// `lvpm index check` refuses the PR for this one `finding`.
    IndexRefused { finding: Finding },
    /// `lvpm index check` passed the version, but its PR's author is not known
    /// to own it: a maintainer has to look.
    IndexNeedsReview { review: NeedsReview },
    /// The PR changes nothing `lvpm index check` has a rule for.
    IndexNothingToCheck,
}

/// How much a reader needs an event. Ordered: `Debug` is the least.
///
/// The console shows `Info` and above; `-v` adds `Debug`. The run log keeps
/// every event whatever its level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// Detail for someone chasing a problem: one line per file, and the like.
    Debug,
    /// What lvpm did.
    Info,
    /// Something is not as it should be, and the command went on.
    Warning,
    /// Something failed.
    Error,
}

impl Level {
    /// The word the run log writes.
    pub fn name(self) -> &'static str {
        match self {
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warning => "warning",
            Level::Error => "error",
        }
    }
}

impl Event {
    /// How much a reader needs this event. A front end shows what its
    /// verbosity admits; no wildcard here, so a new event has to choose.
    pub fn level(&self) -> Level {
        use Level::{Debug, Error, Info, Warning};
        match self {
            Event::PhaseStarted { .. }
            | Event::LinkfixFileChanged { .. }
            | Event::LinkfixFileSkipped { .. } => Debug,
            // linkfix is the default, so skipping LabVIEW's relink is not news.
            Event::PhaseSkipped {
                phase: Phase::Relink,
                reason: SkipReason::Declined,
                ..
            } => Debug,
            Event::HookFailed { .. }
            | Event::RerunHookFailed { .. }
            | Event::UninstallFailed { .. }
            | Event::IndexRefused { .. } => Error,
            Event::LocalPackageIgnored { .. }
            | Event::RelinkDoneNotClearable { .. }
            | Event::RelinkProgressUnreadable { .. }
            | Event::VenvPortMoved { .. }
            | Event::VenvWindowsWarning { .. }
            | Event::VenvShadowed { .. }
            | Event::DependencyUnresolved { .. }
            | Event::NipmNotInstalled { .. }
            | Event::PackageNotDowngraded { .. }
            | Event::MissingFromArchive { .. }
            | Event::HooksNotRun { .. }
            | Event::HooksSkipped { .. }
            | Event::HookRecordNotUpdated { .. }
            | Event::DownloadRetrying { .. }
            | Event::InstallRecordIgnored { .. }
            | Event::ResaveFailed { .. }
            | Event::ResaveStartFailed { .. }
            | Event::ResaveRecap { .. }
            | Event::LinkfixFailed { .. }
            | Event::RelinkFolderFailed { .. }
            | Event::RerunHookViGone { .. }
            | Event::RefreshStepFailed { .. }
            | Event::RefreshUnavailable { .. }
            | Event::UninstallDeclaredInProject { .. }
            | Event::UninstallRequiredBy { .. }
            | Event::PostUninstallNotStaged { .. }
            | Event::UninstallHooksNotRun { .. }
            | Event::RequirementUnresolved { .. }
            | Event::ImportLocked { .. }
            | Event::AttestationsNotChecked { .. }
            | Event::UninstalledStillListed { .. }
            | Event::SyncUnresolved { .. }
            | Event::SyncMigration { .. }
            | Event::InitNoLabview
            | Event::InitPackageNotEmbedded { .. }
            | Event::OciSourceUnpinned { .. }
            | Event::LabviewBareYear { .. }
            | Event::OldFormGroup { .. }
            | Event::LoadCheckBroken { .. }
            | Event::LoadCheckIncomplete { .. }
            | Event::IndexNeedsReview { .. } => Warning,
            Event::InstallDone { resave_failed, .. } if !resave_failed.is_empty() => Warning,
            Event::InitGitignore {
                failed: Some(_), ..
            } => Warning,
            Event::InitGit {
                outcome: GitOutcome::GitMissing | GitOutcome::Failed { .. },
            } => Warning,
            Event::FeedCheckStart { .. }
            | Event::FeedChecked { .. }
            | Event::RelinkProgress { .. }
            | Event::VenvManifestWritten { .. }
            | Event::VenvRemoved { .. }
            | Event::VenvLabviewStarting { .. }
            | Event::VenvLabviewStillStarting { .. }
            | Event::PortInTimeWait { .. }
            | Event::LabviewStarting { .. }
            | Event::VenvSelected { .. }
            | Event::VenvCreated { .. }
            | Event::VenvWouldBeCreated { .. }
            | Event::HeadlessInstallationChosen { .. }
            | Event::VipmManifestConverted { .. }
            | Event::PalettesMerged { .. }
            | Event::ManifestInUse { .. }
            | Event::InstallTarget { .. }
            | Event::IndexesLoading
            | Event::IndexesLoaded { .. }
            | Event::DependencySatisfied { .. }
            | Event::Resolved { .. }
            | Event::PackageAlreadyInstalled { .. }
            | Event::PackageReplacing { .. }
            | Event::PackageStart { .. }
            | Event::PackageDone { .. }
            | Event::PlannedWrites { .. }
            | Event::FilesKept { .. }
            | Event::GroupSkipped { .. }
            | Event::InstallDone { .. }
            | Event::InstallTook { .. }
            | Event::VenvHooksNotRun { .. }
            | Event::PhaseSkipped { .. }
            | Event::HookStarting { .. }
            | Event::HookRan { .. }
            | Event::PostInstallHooksStarted { .. }
            | Event::LaunchHint
            | Event::StagingLeftoverRemoved { .. }
            | Event::UnrecordedFolderReplaced { .. }
            | Event::ResaveStarting
            | Event::ResaveStarted { .. }
            | Event::ResaveDone { .. }
            | Event::ResaveSkipped { .. }
            | Event::ResavePlanned { .. }
            | Event::LinkfixStarted { .. }
            | Event::LinkfixPreparing
            | Event::LinkfixPlanned { .. }
            | Event::LinkfixDone { .. }
            | Event::LinkfixReportWritten { .. }
            | Event::RelinkStarted { .. }
            | Event::RelinkFolderStarted { .. }
            | Event::RelinkFolderDone { .. }
            | Event::RelinkPlanned { .. }
            | Event::VenvLabviewLeftOpen { .. }
            | Event::NothingToRelink { .. }
            | Event::RerunHooksNothingToDo
            | Event::RerunHookStarting { .. }
            | Event::RerunHookRan { .. }
            | Event::RefreshStarted
            | Event::RefreshStepDone { .. }
            | Event::PackageRemoved { .. }
            | Event::DependencyKept { .. }
            | Event::LockHashing { .. }
            | Event::GitHubListed { .. }
            | Event::HeldBack { .. }
            | Event::LockChanged { .. }
            | Event::LockWritten { .. }
            | Event::AttestationChecking { .. }
            | Event::ManifestUpdated { .. }
            | Event::ManifestEdited { .. }
            | Event::InstallAddsToProject { .. }
            | Event::LockUpToDate { .. }
            | Event::LockNothingNewer { .. }
            | Event::LockWouldChange { .. }
            | Event::HeadlessImpliesLocked
            | Event::SyncLockMissing { .. }
            | Event::SyncPlanned { .. }
            | Event::SyncNothingToDo
            | Event::InitManifestWritten { .. }
            | Event::InitDependenciesAdded { .. }
            | Event::InitArchivesExtracted { .. }
            | Event::InitGitignore { .. }
            | Event::InitGit { .. }
            | Event::AppBuildStarting { .. }
            | Event::ArchiveFetching { .. }
            | Event::OciUploading { .. }
            | Event::IndexEntryAdded { .. }
            | Event::IndexVersionAccepted { .. }
            | Event::GroupsNotSelected { .. }
            | Event::LoadCheckStarting { .. }
            | Event::LoadCheckDone { .. }
            | Event::SyncDeclined { .. }
            | Event::UninstallRemovesFromProject { .. }
            | Event::IndexNothingToCheck => Info,
        }
    }
}

/// A Unix time (seconds) as an RFC 3339 string.
fn as_rfc3339<S: serde::Serializer>(time: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&released::rfc3339(*time))
}

/// What kind of file `init --from` read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Vipc,
    VipmToml,
}

/// A dependency `init` wrote, with its constraint as the manifest writes it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AddedDependency {
    pub name: String,
    pub constraint: String,
}

/// What `--labview-version` takes to name another installation than the one
/// `init` chose, as `target::select` reads it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "by", content = "value", rename_all = "snake_case")]
pub enum Retarget {
    /// The other installation's year, when it differs from the chosen one's.
    Year(u32),
    /// An installation's path, for the other bitness of the chosen year.
    Path(PathBuf),
}

/// A package at a version, as a plan lists it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PackageRef {
    pub name: String,
    pub version: String,
}

/// What `add` or `remove` did to one entry of the manifest. A constraint is as
/// the manifest writes it, and `index` is the `[sources]` name the package is
/// pinned to, if it is.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "edit", rename_all = "snake_case")]
pub enum ManifestEdit {
    Added {
        name: String,
        constraint: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        index: Option<String>,
    },
    /// The entry was there, with another constraint or another source.
    Updated {
        name: String,
        from: String,
        to: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        index: Option<String>,
    },
    Removed {
        name: String,
        constraint: String,
    },
}

impl ManifestEdit {
    /// The `[sources]` name the edited entry is pinned to; a removal has none.
    pub fn source_pin(&self) -> Option<&str> {
        match self {
            ManifestEdit::Added { index, .. } | ManifestEdit::Updated { index, .. } => {
                index.as_deref()
            }
            ManifestEdit::Removed { .. } => None,
        }
    }
}

/// One difference between two locks.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum LockChange {
    Added {
        name: String,
        version: String,
    },
    Removed {
        name: String,
        version: String,
    },
    Changed {
        name: String,
        from: String,
        to: String,
    },
}

/// One change a sync makes to a destination, as its plan lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum SyncStep {
    /// The lock lists it and the destination has none.
    Install { name: String, version: String },
    /// The destination has it at another version, or from another archive,
    /// than the lock says, or at the locked version with a recorded file gone. At
    /// the locked version `from` equals `to` for both causes.
    Replace {
        name: String,
        from: String,
        to: String,
    },
    /// The destination has it and the sync does not want it.
    Remove {
        name: String,
        version: String,
        reason: RemoveReason,
        /// For [`RemoveReason::GroupsOnly`]: the groups that need the package.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        groups: Vec<String>,
    },
}

impl SyncStep {
    /// The package the step is about, as the plan spells it.
    pub fn name(&self) -> &str {
        match self {
            SyncStep::Install { name, .. }
            | SyncStep::Replace { name, .. }
            | SyncStep::Remove { name, .. } => name,
        }
    }
}

/// Why a sync takes an installed package out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoveReason {
    /// `lvpm.lock` does not list it.
    NotInLock,
    /// `lvpm.lock` lists it, but only dev dependencies need it, and this sync
    /// leaves those out.
    DevOnly,
    /// `lvpm.lock` lists it, but only groups need it, and this sync selects
    /// none of them. The groups are on the step.
    GroupsOnly,
    /// `lvpm.lock` lists it for `[dependencies]`, and `--only` leaves those out.
    DependenciesOnly,
}

/// A file a dry run would write.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannedFile {
    pub path: PathBuf,
    pub overwrites: bool,
}

/// The folders one package asked to have relinked.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PackageFolders {
    pub package: String,
    pub folders: Vec<PathBuf>,
}

/// The phases an install goes through, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Loading the indexes and choosing what to install.
    Resolve,
    /// Getting a package's archive: from the cache, a folder or a feed.
    Download,
    /// Writing a package's files. Nothing past this point can be taken back by
    /// cancelling.
    Unpack,
    /// Repairing the links of the LabVIEW files written, without LabVIEW.
    Linkfix,
    Relink,
    Hooks,
    Refresh,
}

/// What one linkfix run did, summed. Each changed and skipped file has its own
/// event ([`Event::LinkfixFileChanged`], [`Event::LinkfixFileSkipped`]).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LinkfixReport {
    pub dry_run: bool,
    pub looked_at: usize,
    /// How long the run took.
    pub took: Duration,
    pub changed: usize,
    pub clean: usize,
    /// Files linkfix could not read or rewrite.
    pub skipped: usize,
    pub totals: crate::linkfix::Changes,
    /// Files that kept their embedded compiled code, with the reason. Always
    /// named: LabVIEW may still ask to save them.
    pub not_separated: Vec<(PathBuf, String)>,
}

/// Why uninstall keeps a dependency of the package it removes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum KeptBecause {
    /// The project's manifest declares it.
    Declared { manifest: String },
    /// A package the project's manifest declares needs it.
    NeededByDeclared { manifest: String },
    /// These other installed packages still require it.
    RequiredBy { owners: Vec<String> },
}

/// Why a phase did not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// A scratch tree has no LabVIEW to relink with, run hooks in or refresh.
    ScratchDestination,
    /// LabVIEW runs headless here, where nothing opens the IDE.
    Headless,
    /// The caller asked for it to be left out.
    Declined,
    /// `--relink` asked for LabVIEW's load-and-save pass instead.
    RelinkInstead,
    /// An install hook that nothing allowed: hooks are off unless the project
    /// or the user's config names the package, or the command says `--hooks`.
    NotAllowed,
    /// The package is installed at this version already, with an install hook
    /// that was skipped and would be allowed now. The install leaves it alone.
    AlreadyInstalled,
}

/// What the user changes so the next install runs a package's hooks, or, for
/// a line that says `hooks = "skip"`, the key to delete. Data the front end
/// words.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AllowLine {
    /// Add `hooks = "run"` to the package's own line in `table`, which is
    /// named as it is between the brackets. `name` is as the line writes it.
    AddKey { name: String, table: String },
    /// A dependency that no line lists: add `name = { version = "*", hooks =
    /// "run" }` to `[dependencies]`.
    AddLine { name: String },
    /// `lvpm config set hooks.run <names>`: the names already allowed, then the
    /// `skipped` packages this command skipped. The command replaces the list,
    /// so pasting it drops nobody lvpm allows now.
    ConfigSet { names: Vec<String>, skipped: usize },
    /// Pass `--hooks`: where LabVIEW runs headless, no list allows a hook.
    PassHooks,
    /// The package's line in `table` says `hooks = "skip"`, which changes
    /// nothing: hooks are off unless it says `"run"`. Delete the key.
    SkipDoesNothing { name: String, table: String },
}

/// The hooks a package can ship.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HookKind {
    PreInstall,
    PostInstall,
    PreUninstall,
    PostUninstall,
}

impl HookKind {
    /// The name a package's spec and `lvpm list` give it.
    pub fn name(self) -> &'static str {
        match self {
            HookKind::PreInstall => "PreInstall",
            HookKind::PostInstall => "PostInstall",
            HookKind::PreUninstall => "PreUninstall",
            HookKind::PostUninstall => "PostUninstall",
        }
    }
}

/// Why an uninstall hook was declared and not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnrunReason {
    /// The install predates the extraction of uninstall hooks: nothing on disk
    /// to run.
    InstalledBeforeUninstallHooks,
    /// The record lists a hook as skipped: an install hook that did not run
    /// (nothing allowed it, headless, or it failed) leaves the uninstall hooks
    /// off, until `lvpm run-hooks` runs it.
    InstallHookSkipped,
    /// A package that declares only uninstall hooks was installed without being
    /// allowed to run hooks: they were extracted, and the record lists them.
    NotAllowedAtInstall,
}

/// How a feed answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FeedOutcome {
    /// The cached body is still current.
    Unchanged,
    /// A body came over the wire.
    Downloaded,
}

/// Drops every event: for unit tests that do not look at progress, and for a
/// read whose progress is not part of what the command prints.
pub(crate) struct NullSink;

impl EventSink for NullSink {
    fn emit(&self, _event: Event) {}
}

#[cfg(test)]
mod level_tests {
    use super::*;

    #[test]
    fn levels_are_ordered_and_named_for_the_log() {
        assert!(Level::Debug < Level::Info && Level::Info < Level::Warning);
        assert!(Level::Warning < Level::Error);
        let names: Vec<_> = [Level::Debug, Level::Info, Level::Warning, Level::Error]
            .iter()
            .map(|level| level.name())
            .collect();
        assert_eq!(names, ["debug", "info", "warning", "error"]);
    }

    #[test]
    fn the_conditional_levels_follow_their_data() {
        let done = |resave_failed: Vec<String>| Event::InstallDone {
            files: 1,
            took: Duration::ZERO,
            dry_run: false,
            resave_failed,
        };
        assert_eq!(done(vec![]).level(), Level::Info);
        assert_eq!(done(vec!["a".into()]).level(), Level::Warning);
        assert_eq!(
            Event::InitGit {
                outcome: GitOutcome::Initialized
            }
            .level(),
            Level::Info
        );
        assert_eq!(
            Event::InitGit {
                outcome: GitOutcome::GitMissing
            }
            .level(),
            Level::Warning
        );
        assert_eq!(
            Event::InitGit {
                outcome: GitOutcome::Failed { why: "x".into() }
            }
            .level(),
            Level::Warning
        );
    }

    #[test]
    fn per_file_linkfix_detail_and_the_default_relink_skip_are_debug() {
        let skip = |phase, reason| Event::PhaseSkipped {
            phase,
            reason,
            skipped: 1,
        };
        assert_eq!(
            skip(Phase::Relink, SkipReason::Declined).level(),
            Level::Debug
        );
        // Only the default's relink is quiet; a headless skip says what to do.
        assert_eq!(
            skip(Phase::Relink, SkipReason::Headless).level(),
            Level::Info
        );
        let file = Event::LinkfixFileSkipped {
            path: "a.vi".into(),
            error: "x".into(),
        };
        assert_eq!(file.level(), Level::Debug);
    }

    #[test]
    fn a_failed_hook_is_an_error_and_a_launch_hint_is_info() {
        let failed = Event::HookFailed {
            package: "p".into(),
            hook: HookKind::PostInstall,
            error: "x".into(),
        };
        assert_eq!(failed.level(), Level::Error);
        assert_eq!(Event::LaunchHint.level(), Level::Info);
    }
}
