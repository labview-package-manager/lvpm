//! Errors that carry what went wrong as data.
//!
//! The message of each is neutral: it says what failed and names no lvpm
//! command; it names a flag only when that flag's value is what is wrong. A
//! front end words the hint that follows, because only it knows what the user
//! can type. GitHub and Docker-login faults (they name `gh`, `GH_TOKEN` or
//! `docker login`, not an lvpm command) are the exception: their texts carry
//! the hint, so every front end would word it the same.

use crate::events::{PackageRef, SyncStep};
use crate::git_host::{GitHostKind, RepoRef};
use crate::github::TokenSource;
use crate::lockfile::StaleReason;
use crate::manifest_edit::DependencyTable;
use crate::oci::FeedUrl;
use crate::solve::Conflict;
use crate::timefmt::{rfc3339, time_until};
use crate::verify::Refusal;
use std::fmt;
use std::path::PathBuf;

/// The operation's [`CancelToken`](crate::cancel::CancelToken) was cancelled
/// before the operation wrote a package file. Operations that fail with an
/// [`anyhow::Error`] carry it as the cause, for the caller to downcast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("cancelled")]
pub struct Cancelled;

impl From<Cancelled> for LockError {
    fn from(_: Cancelled) -> LockError {
        LockError::Cancelled
    }
}

impl From<Cancelled> for SyncError {
    fn from(_: Cancelled) -> SyncError {
        SyncError::Cancelled
    }
}

impl From<Cancelled> for CheckError {
    fn from(_: Cancelled) -> CheckError {
        CheckError::Cancelled
    }
}

impl From<Cancelled> for EditError {
    fn from(_: Cancelled) -> EditError {
        EditError::Cancelled
    }
}

// A cancel is one variant at every level, however many errors it passed
// through, so a front end matches on one shape. These three are written out
// because `#[from]` would wrap `LockError::Cancelled` instead.
impl From<LockError> for SyncError {
    fn from(cause: LockError) -> SyncError {
        match cause {
            LockError::Cancelled => SyncError::Cancelled,
            other => SyncError::Lock(other),
        }
    }
}

impl From<LockError> for EditError {
    fn from(cause: LockError) -> EditError {
        match cause {
            LockError::Cancelled => EditError::Cancelled,
            other => EditError::Lock(other),
        }
    }
}

impl From<SyncError> for EditError {
    fn from(cause: SyncError) -> EditError {
        match cause {
            SyncError::Cancelled => EditError::Cancelled,
            other => EditError::Sync(other),
        }
    }
}

/// Why `lock` wrote no lock, or `check` did not find one that fits.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// There is no `lvpm.toml` at or above `searched_from`.
    #[error("no lvpm.toml found in {} or above", .searched_from.display())]
    NoManifest { searched_from: PathBuf },
    /// The manifest does not say which LabVIEW to lock for.
    #[error("lvpm.toml has no labview")]
    NoLabview,
    /// The manifest's `labview` is not a minimum year such as `">=2025"`.
    #[error("labview = {value:?} in lvpm.toml is not a minimum LabVIEW year")]
    LabviewNotAYear { value: String },
    /// No set of versions satisfies the manifest.
    #[error("{0}")]
    Conflict(Conflict),
    /// Archives that could be neither read from the cache nor fetched, all of
    /// them: one run reports every one it could not get.
    #[error("{} archive(s) could not be fetched", .0.len())]
    ArchivesUnavailable(Vec<ArchiveFailure>),
    /// Versions the lock already holds whose archive no source has with the
    /// locked SHA-256, all of them. Locking again keeps a version's SHA-256:
    /// other bytes under it are never pinned in its place.
    #[error("{} locked archive(s) could not be had", .0.len())]
    LockedArchives(Vec<LockedArchiveProblem>),
    /// Locked OCI versions whose tag now names another manifest, all of them.
    /// Only an upgrade accepts the new manifest; nothing was written.
    #[error("{} locked OCI version(s) now have another manifest", .0.len())]
    TagMoved(Vec<MovedTag>),
    /// Pinned packages that an OCI source could not list, all of them: one run
    /// reports every one, and none is read as "not listed" by a source that is
    /// asked next. Nothing was written.
    #[error("{} pinned package(s) could not be listed", .0.len())]
    OciListing(Vec<ListingFailure>),
    /// Files whose SHA-256 is not the one their community index lists, all of
    /// them. Nothing was written.
    #[error("{} downloaded file(s) differ from the index", .0.len())]
    IndexFilesDiffer(Vec<IndexHashMismatch>),
    /// There is no lock where it should be.
    #[error("there is no lvpm.lock at {}", .path.display())]
    NoLock { path: PathBuf },
    /// The lock is there but is not a lock: `reason` is the cause, in its own
    /// words.
    #[error("{} cannot be read: {reason}", .path.display())]
    UnreadableLock { path: PathBuf, reason: String },
    /// The lock no longer represents the manifest.
    #[error("lvpm.lock is out of date")]
    Stale(StaleReason),
    /// An upgrade names a package that the lock does not hold.
    #[error("{name} is not in lvpm.lock")]
    NotLocked { name: String },
    /// An upgrade names a version that no source lists.
    #[error("no {name} {version} is in any source")]
    NoSuchVersion { name: String, version: String },
    /// An upgrade names a version that needs a newer LabVIEW than the
    /// project's.
    #[error(
        "{name} {version} requires LabVIEW {needs_year}; this project is locked for {project_year}"
    )]
    NeedsNewerLabview {
        name: String,
        version: String,
        needs_year: u32,
        project_year: u32,
    },
    /// A package pinned to a hosted source that does not list it. No other
    /// source is asked for it, so there is nothing to lock. `source_name` is
    /// the `[sources]` name and `feed` its index URL. An OCI source that cannot
    /// list a pinned package fails as [`LockError::OciListing`] instead.
    #[error(
        "{package} is pinned to \"{source_name}\" ({feed}), which does not list it; {}",
        crate::solve::OTHER_SOURCES_IGNORED
    )]
    PinnedNotListed {
        package: String,
        source_name: String,
        feed: String,
    },
    /// The `[policy]` refuses these GitHub and OCI packages, all of them: one run
    /// reports every one. Nothing was written. `trusted_publishers` is the
    /// policy's list, which an untrusted signer is told it is not on.
    #[error("{} package(s) refused", .refusals.len())]
    Refused {
        refusals: Vec<AttestationRefusal>,
        trusted_publishers: Vec<String>,
    },
    /// The registry could not say whether these OCI packages are signed, all
    /// of them. That is no answer to the `[policy]`, whatever it says: a
    /// failing registry must not pass for an unsigned package. Nothing was
    /// written.
    #[error("{} signature lookup(s) failed", .0.len())]
    SignatureLookup(Vec<SignatureLookupFailure>),
    /// The operation's token was cancelled; nothing was written.
    #[error("cancelled")]
    Cancelled,
    /// Anything else that went wrong while reading or writing: its own text.
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Where a package comes from, as far as its attestation goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// A release of this GitHub repository, `owner/repo`.
    GitHub { repo: String },
    /// A release of this GitLab project, its URL: GitLab holds no attestation
    /// lvpm can check.
    GitLab { project: String },
    /// A package in this OCI source: its `oci://<registry>/<prefix>` URL.
    Oci { source: String },
}

/// One package the `[policy]` refuses, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttestationRefusal {
    pub name: String,
    pub version: String,
    pub origin: Origin,
    pub kind: Refusal,
}

/// A file whose SHA-256 is not the one a community index lists for it. Nothing
/// of it was kept.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "the file of {name} {version} from {index} has sha256 {actual}, but the index lists {pinned}"
)]
pub struct IndexHashMismatch {
    pub name: String,
    pub version: String,
    /// The index, `github-index:owner/repo`.
    pub index: String,
    /// The `owner/repo` the entry file names as the package's owner.
    pub publisher: String,
    /// The SHA-256 the index lists.
    pub pinned: String,
    /// The SHA-256 the file has.
    pub actual: String,
}

/// A community index entry's file that is longer than the download limit. Only
/// the limit was read, and nothing of it was kept.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the file of {name} {version} is larger than the download limit of {limit} bytes")]
pub struct IndexFileTooLarge {
    pub name: String,
    pub version: String,
    pub limit: u64,
}

/// A community index entry whose `url` is not a file of its publisher's
/// releases, so nothing was read from it. The url is not kept: it is the
/// index's, and unchecked.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "the file of {name} {version} from {index} is not in the releases of {publisher}; fix: the index must list a url {}", where_releases_are(*.host, publisher)
)]
pub struct IndexUrlRefused {
    pub name: String,
    pub version: String,
    /// The index, `github-index:owner/repo` or `gitlab-index:<project URL>`.
    pub index: String,
    /// The repo the entry file names as the package's owner: `owner/repo`, or
    /// a GitLab project's URL.
    pub publisher: String,
    /// Which host the publisher is on.
    pub host: GitHostKind,
}

/// Where `publisher`'s release files are, as the fix names it.
fn where_releases_are(host: GitHostKind, publisher: &str) -> String {
    match host {
        GitHostKind::GitHub => format!("under github.com/{publisher}/releases/download/"),
        GitHostKind::GitLab => format!("that is a release link of {publisher}"),
    }
}

/// A community index repo that cannot be read, as its repo itself answers: it
/// is not there, is private to this caller, or GitHub could not say. Its source
/// fails, and no later source stands in for it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "the community index {index} cannot be read: {why}. fix: spell it as owner/repo as on GitHub in [sources], or remove it"
)]
pub struct IndexRepoUnreachable {
    /// The index, `github-index:owner/repo`.
    pub index: String,
    /// What the repo answered, in its own words.
    pub why: String,
}

/// A locked OCI version that its source now lists at another manifest digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovedTag {
    pub name: String,
    pub version: String,
    /// The manifest digest the lock records.
    pub locked: String,
    /// The manifest digest the source lists now.
    pub found: String,
}

/// Why a package pinned to an OCI source could not be listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListingFault {
    /// The registry has no repository for it.
    NotListed,
    /// `401` or `403`: the package is missing, or the login cannot read it. A
    /// registry that hides what a login cannot read answers this for both.
    Refused,
    /// No answer, or one that is no listing; the cause in words.
    Unreachable(String),
    /// The login could not be had or was refused: one fault for the whole
    /// registry host, in words, and the same for every package on it.
    Host(String),
}

/// One package pinned to an OCI source that the source could not list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingFailure {
    pub package: String,
    /// The `[sources]` name.
    pub source: String,
    /// The source's URL, `oci://registry/prefix`.
    pub feed: FeedUrl,
    pub fault: ListingFault,
}

/// What failed, and no lvpm-command hint: the front end words the way on (see
/// `src/render/lock.rs`). A refusal keeps its `docker login` hint, which names
/// no lvpm command.
impl fmt::Display for ListingFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            package,
            source,
            feed,
            fault,
        } = self;
        let registry = feed.registry();
        match fault {
            ListingFault::NotListed => {
                write!(
                    f,
                    "{package}: source \"{source}\" ({feed}) does not list it"
                )
            }
            ListingFault::Refused => write!(
                f,
                "{package}: registry {registry} refused the lookup for source \"{source}\"; the \
                 package is missing or your login cannot read it; run docker login {registry}"
            ),
            ListingFault::Unreachable(cause) => write!(
                f,
                "{package}: source \"{source}\" ({feed}) is unreachable: {cause}"
            ),
            ListingFault::Host(said) => write!(f, "{package}: {said}"),
        }
    }
}

/// Every pinned package the OCI sources could not list, in package order: what
/// [`crate::index::load`] fails with, for the caller to downcast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingFailures(Vec<ListingFailure>);

impl ListingFailures {
    pub fn new(mut failures: Vec<ListingFailure>) -> ListingFailures {
        failures.sort_by_cached_key(|f| crate::project::name_key(&f.package));
        ListingFailures(failures)
    }

    pub fn failures(&self) -> &[ListingFailure] {
        &self.0
    }

    pub fn into_failures(self) -> Vec<ListingFailure> {
        self.0
    }
}

/// One line for each failure: the plain text of a caller that does not word
/// them itself.
impl fmt::Display for ListingFailures {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let lines: Vec<String> = self.0.iter().map(ToString::to_string).collect();
        f.write_str(&lines.join(
            "
",
        ))
    }
}

impl std::error::Error for ListingFailures {}

/// One OCI package whose signature the registry could not be asked about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureLookupFailure {
    pub name: String,
    pub version: String,
    pub registry: String,
    /// What the registry client said, which holds no secret.
    pub cause: String,
}

/// One archive that could not be had, and why, in the cause's own words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveFailure {
    pub name: String,
    pub version: String,
    pub reason: String,
    /// `reason` is a whole sentence that names the package itself, and is
    /// shown as it is.
    pub in_full: bool,
}

/// Why `sync` changed nothing, or stopped part-way.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// The manifest or the lock cannot be used as they are, or a new lock
    /// could not be made: [`LockError`]'s own words.
    #[error(transparent)]
    Lock(LockError),
    /// Locked archives that no source holds as the lock has them, all of them:
    /// nothing was changed.
    #[error("{} locked archive(s) could not be had", .0.len())]
    Archives(Vec<LockedArchiveProblem>),
    /// A change failed after others were made. `done` and `left` say which
    /// packages are on each side of it.
    #[error("sync stopped before it was done: {cause}")]
    Incomplete {
        done: Vec<SyncStep>,
        left: Vec<SyncStep>,
        cause: String,
    },
    /// The operation's token was cancelled; nothing was changed.
    #[error("cancelled")]
    Cancelled,
    /// With no one to ask and no `--yes`, the sync would have removed every
    /// installed package and installed none; nothing was changed. `removing`
    /// names them.
    #[error("sync would remove every installed package and install none")]
    WouldEmpty { removing: Vec<PackageRef> },
    /// Anything else that went wrong: its own text.
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Why `add` or `remove` changed nothing in `lvpm.toml` and `lvpm.lock`, or
/// put both back as they were.
#[derive(Debug, thiserror::Error)]
pub enum EditError {
    /// The edit could not be locked: [`LockError`]'s own words.
    #[error(transparent)]
    Lock(LockError),
    /// The destination could not be synced to the new lock: [`SyncError`]'s own
    /// words. Both files are as they were.
    #[error(transparent)]
    Sync(SyncError),
    /// The operation's token was cancelled; both files are as they were.
    #[error("cancelled")]
    Cancelled,
    /// A package was written `name@` with nothing after the `@`.
    #[error("a constraint is expected after \"@\" in \"{name}@\"")]
    EmptyConstraint { name: String },
    /// `remove` names a package that is in no dependency table. `installed`:
    /// it is installed in the target all the same.
    #[error("{name} is not a dependency of this project")]
    NotADependency { name: String, installed: bool },
    /// `remove` names a package that locked packages require, so it cannot go:
    /// `required_by` requires it directly, and `roots` are the packages the
    /// project lists that need it, which are to go first, each with every table
    /// of `lvpm.toml` that lists it (none for a direct `uninstall`, which has
    /// no project). Nothing was changed. A direct `uninstall` says the same
    /// when its installed records do.
    #[error("{name} is required by installed packages: {}", .required_by.join(", "))]
    Required {
        name: String,
        required_by: Vec<String>,
        roots: Vec<(String, Vec<DependencyTable>)>,
    },
    /// With `--global`, the project would sync into a LabVIEW installation
    /// itself, and the sync would uninstall `packages` (name and version) besides
    /// the one the edit takes away: other projects, or the user, may have put
    /// them there. Nothing was changed.
    // Named add and remove refuse this rather than ask.
    #[error(
        "the sync would uninstall packages from LabVIEW that you did not name: {}",
        names_and_versions(.packages)
    )]
    ForeignInInstallation { packages: Vec<(String, String)> },
    /// `remove` names a package that is not in the table asked for.
    #[error("{name} is not in [dependencies.{group}]")]
    NotInGroup { name: String, group: String },
    /// `remove` names a package that is in other dependency tables, every one
    /// that holds it: `[dependencies]`, then the groups in file order.
    #[error("{name} is in {}", bracketed(.found_in))]
    InOtherTable {
        name: String,
        found_in: Vec<DependencyTable>,
    },
    /// Anything else that went wrong: its own text.
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Why `init` wrote nothing.
#[derive(Debug, thiserror::Error)]
pub enum InitError {
    /// The folder `--project` names is not there.
    #[error("{} does not exist", .dir.display())]
    ProjectMissing { dir: PathBuf },
    /// The folder already has an `lvpm.toml`, which init never replaces.
    #[error("{} already exists", .path.display())]
    ManifestExists { path: PathBuf },
    /// `--labview-version` is not a LabVIEW year.
    #[error("--labview-version {value} is not a LabVIEW year (expected e.g. 2025)")]
    BadLabview { value: String },
    /// `--from` names a `.dragon` file; the file is not opened. `file` is as typed.
    #[error(
        "{file}: .dragon files are not supported and not planned (VIPM discontinued the format); \
         export a .vipc from VIPM instead"
    )]
    DragonFile { file: String },
    /// The `--from` file cannot be read or is not a usable `.vipc` or `vipm.toml`;
    /// `why` leads with the file as typed.
    #[error("{why}")]
    BadSource { why: String },
    /// `--extract-to` is not a folder inside the project; `dir` is as typed.
    #[error("--extract-to {dir} is not a folder inside the project")]
    ExtractOutside { dir: String },
    /// A file of the `.vipc` already exists in the folder with other bytes;
    /// `file` is `folder/name`.
    #[error(
        "{file} already exists with other bytes than the .vipc holds; \
         move it away (lvpm import can choose another folder with --extract-to)"
    )]
    ExtractConflict { file: String },
    /// Anything else that went wrong: its own text.
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Why `check` read no VI, or why `build` stopped.
#[derive(Debug, thiserror::Error)]
pub enum CheckError {
    /// The folder to check is not there, as it was written.
    #[error("folder {} does not exist", .0.display())]
    NoDir(PathBuf),
    /// The project at this folder has no venv to check against.
    #[error("no venv in {} — `lvpm venv create` makes one", .0.display())]
    NoVenv(PathBuf),
    /// The operation's token was cancelled; nothing was written.
    #[error("cancelled")]
    Cancelled,
    /// Anything else that went wrong: its own text.
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Why an install or uninstall request could not be routed to a mode.
#[derive(Debug, thiserror::Error)]
pub enum RouteError {
    /// There is no project to sync, and no package to install: no `lvpm.toml`
    /// at or above `searched_from`.
    #[error("give a package name")]
    NoPackage { searched_from: PathBuf },
    /// In a project a bare install is a sync and a named one an add, and a lock
    /// always holds the full set of packages, so these ask for something it
    /// cannot do. `adding`: it was a package that was named.
    #[error("not supported with a lock (lvpm.lock always holds the full set)")]
    NotWithLock {
        option: LockIncompatible,
        adding: bool,
    },
    /// In a project a named uninstall takes the package out of `lvpm.toml` and
    /// the lock decides what stays, so `flag` (`--keep-deps`, `--force`) asks for
    /// what the sync would undo.
    #[error("{flag} cannot be used in a project, because lvpm.lock decides what stays")]
    UninstallNotWithLock { flag: &'static str },
    /// A direct uninstall was given `flag`, which only an uninstall in a project
    /// takes: `--group`, `--dry-run`, `--no-linkfix`, `--relink`, `--hooks`.
    /// `because` is why the uninstall is direct.
    #[error("{flag} can only be used when uninstalling a package from a project")]
    OnlyInAProject {
        flag: &'static str,
        because: DirectBecause,
    },
    /// A named install that would not edit `lvpm.toml` was given `flags`
    /// (`--group`, `--index`, each one given), which say where in it to save the
    /// package. `no_project`: it is `--no-project` that makes the install
    /// direct, else there is no project.
    #[error(
        "{} can only be used when installing a package into a project, which saves it in lvpm.toml",
        .flags.join(" and ")
    )]
    SaveOnlyInAProject {
        flags: Vec<&'static str>,
        no_project: bool,
    },
    /// Anything else that went wrong: its own text.
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Why an uninstall is direct, which decides how it is told to be a project's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectBecause {
    /// No package is named (`--all`, or nothing): naming one is the way in.
    NoPackage,
    /// `--no-project` was given.
    NoProject,
    /// No `lvpm.toml` was found at or above the current directory.
    NotInAProject,
}

/// What a request asks for that a sync from a lock cannot give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockIncompatible {
    /// Leaving out the dependencies of the packages.
    NoDeps,
    /// Letting a package go to an older version: a sync installs the lock's
    /// version, older or newer, so there is nothing to allow.
    AllowDowngrade,
    /// Reading the dependencies from another manifest.
    Manifest,
}

/// Why a git host's releases could not be had, in the words a user reads:
/// every text starts with the package and its repo (`github.com/owner/repo`,
/// or a GitLab project's URL).
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("{name} ({repo}): {fault}")]
pub struct GitHostError {
    pub name: String,
    /// Boxed, so that the error stays small enough for a `Result` (clippy's
    /// `result_large_err`).
    pub repo: Box<RepoRef>,
    pub fault: GitHostFault,
}

/// The name GitHub's code knows the error by.
pub type GitHubError = GitHostError;
/// The name GitHub's code knows the fault by.
pub type GitHubFault = GitHostFault;

/// What went wrong with a git host's repo, without the package it was asked for.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum GitHostFault {
    /// Two releases hold the same version of the package.
    #[error(
        "version {version} is in two releases, {first_tag} and {second_tag}; delete one of the files"
    )]
    TwoReleases {
        version: String,
        first_tag: String,
        second_tag: String,
    },
    /// The rate limit is used up. `token_source` is where the token that was
    /// sent came from, if one was; `reset` is when the limit resets, in Unix
    /// seconds, and `now` is when the answer came, so the text can say how long.
    #[error("{}", rate_limited(*.host, *.token_source, *.reset, *.now))]
    RateLimited {
        host: GitHostKind,
        token_source: Option<TokenSource>,
        reset: Option<i64>,
        now: i64,
    },
    /// The repo is not there, or not visible to the caller.
    #[error("{}", not_found(*.host, *.token_source))]
    NotFound {
        host: GitHostKind,
        token_source: Option<TokenSource>,
    },
    /// The host did not accept the token that was sent.
    #[error("{} rejected the token from {token_source}; unset it or {}", host.label(), sign_in_again(*.host))]
    TokenRejected {
        host: GitHostKind,
        token_source: TokenSource,
    },
    /// A 401 or 403 that is not a rate limit; `message` is the host's own.
    #[error("{} refused access ({message})", host.label())]
    Refused { host: GitHostKind, message: String },
    /// Releases hold the package, none at a version the constraint admits.
    /// `newest` is the newest version a release holds; `skipped` counts the
    /// drafts and pre-releases left out.
    #[error("no release has a version {constraint}; the newest is {newest}{}", skipped_note(*.skipped))]
    NoFittingVersion {
        constraint: String,
        newest: String,
        skipped: usize,
    },
    /// No release holds a file named for the package, `name`-<version>.lvpkg
    /// or .vip; `skipped` counts the drafts and pre-releases left out, and
    /// `foreign` the links to other hosts, which are not read.
    #[error("no release holds {name}-<version>.lvpkg or .vip{}{}", skipped_note(*.skipped), foreign_note(*.foreign))]
    NoReleaseFile {
        name: String,
        skipped: usize,
        foreign: usize,
    },
    /// The file holds another package than its name says: `expected` is
    /// `<name> <version>` as the file name gives them, `found` the same as the
    /// package inside gives them.
    #[error(
        "{file} holds {found}, not {expected}; the file name must be <name>-<version> of the package inside"
    )]
    ContentsDiffer {
        // Boxed, so that a fault stays small enough for a `Result` (clippy's
        // `result_large_err`).
        file: Box<str>,
        expected: Box<str>,
        found: Box<str>,
    },
    /// The releases could not be read: the network, any other failing status,
    /// or a body that is not what the API sends. `cause` is the failure's own
    /// words.
    #[error("cannot read the releases; check your network and try again: {cause}")]
    Unreadable { cause: String },
}

/// What to do about a token the host rejected.
fn sign_in_again(host: GitHostKind) -> &'static str {
    match host {
        GitHostKind::GitHub => "run gh auth login",
        GitHostKind::GitLab => "run glab auth login",
    }
}

/// What follows a "no release" text when links to other hosts were left out.
fn foreign_note(foreign: usize) -> String {
    match foreign {
        0 => String::new(),
        n => format!(" ({n} links to other hosts are not read)"),
    }
}

fn rate_limited(
    host: GitHostKind,
    token_source: Option<TokenSource>,
    reset: Option<i64>,
    now: i64,
) -> String {
    let label = host.label();
    let until = reset.map_or(String::new(), |reset| {
        format!(
            " until {} ({})",
            rfc3339(reset),
            time_until(reset.saturating_sub(now))
        )
    });
    match token_source {
        Some(source) => {
            format!("{label}'s rate limit for the token from {source} is used up{until}")
        }
        None => format!("{label}'s rate limit is used up{until}; {}", host.sign_in()),
    }
}

/// What follows a "no release" text when drafts and pre-releases were left out.
fn skipped_note(skipped: usize) -> String {
    match skipped {
        0 => String::new(),
        n => format!(" ({n} pre-releases and drafts skipped)"),
    }
}

fn not_found(host: GitHostKind, token_source: Option<TokenSource>) -> String {
    match token_source {
        Some(source) => format!("not found, or the token from {source} cannot see it"),
        None => format!("not found. If it is private, {}", host.sign_in()),
    }
}

/// `name version`, comma-separated.
fn names_and_versions(packages: &[(String, String)]) -> String {
    (packages.iter())
        .map(|(name, version)| format!("{name} {version}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The tables as their headers read, in a sentence: `[a]`, `[a] and [b]`,
/// `[a], [b] and [c]`.
fn bracketed(tables: &[DependencyTable]) -> String {
    let headers: Vec<String> = tables
        .iter()
        .map(|table| format!("[{}]", table.key()))
        .collect();
    match headers.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// A locked archive that sync could not get as the lock has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedArchiveProblem {
    pub name: String,
    pub version: String,
    /// The SHA-256 the lock records for it.
    pub sha256: String,
    pub fault: ArchiveFault,
}

/// What is wrong with a locked archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchiveFault {
    /// Neither the cache nor any source has an archive with the locked
    /// SHA-256.
    NotFound,
    /// A source lists it and could not be read or fetched from, in the cause's
    /// own words: sync tells the user this instead of "not found". `in_full`:
    /// the words are a whole sentence that names the package itself.
    Unfetched { reason: String, in_full: bool },
    /// An archive of that name and version was found, and its bytes are not
    /// the locked ones: it is never installed.
    DiffersFromLock { found_sha256: String },
}

#[cfg(test)]
mod tests {
    use super::*;
    #[allow(unused_imports)]
    use crate::git_host::{GitHostKind, RepoRef};

    #[test]
    fn a_name_found_in_several_tables_names_each_in_one_sentence() {
        let in_tables = |found_in: Vec<DependencyTable>| {
            EditError::InOtherTable {
                name: "beta".into(),
                found_in,
            }
            .to_string()
        };
        let group = |name: &str| DependencyTable::Group(name.into());
        assert_eq!(
            in_tables(vec![DependencyTable::Group("dev".to_string())]),
            "beta is in [dependencies.dev]"
        );
        assert_eq!(
            in_tables(vec![DependencyTable::Dependencies, group("ci")]),
            "beta is in [dependencies] and [dependencies.ci]"
        );
        assert_eq!(
            in_tables(vec![DependencyTable::Dependencies, group("ci")]),
            "beta is in [dependencies] and [dependencies.ci]"
        );
    }

    #[test]
    fn a_cancel_is_one_variant_at_every_level_and_says_only_cancelled() {
        assert!(matches!(
            SyncError::from(LockError::Cancelled),
            SyncError::Cancelled
        ));
        assert!(matches!(SyncError::from(Cancelled), SyncError::Cancelled));
        assert!(matches!(
            EditError::from(LockError::Cancelled),
            EditError::Cancelled
        ));
        assert!(matches!(
            EditError::from(SyncError::Cancelled),
            EditError::Cancelled
        ));
        assert!(matches!(
            EditError::from(SyncError::from(LockError::Cancelled)),
            EditError::Cancelled
        ));
        assert!(matches!(EditError::from(Cancelled), EditError::Cancelled));
        for text in [
            LockError::Cancelled.to_string(),
            SyncError::Cancelled.to_string(),
            EditError::Cancelled.to_string(),
        ] {
            assert_eq!(text, "cancelled");
        }
    }

    fn github(fault: GitHubFault) -> String {
        GitHubError {
            name: "pkg".into(),
            repo: Box::new(RepoRef::github("o/r")),
            fault,
        }
        .to_string()
    }

    #[test]
    fn every_github_text_starts_with_the_package_and_its_repo_and_says_what_to_do() {
        let (reset, now) = (Some(1_793_455_500), 1_793_455_500 - 720);
        let table = [
            (
                GitHubFault::RateLimited {
                    host: GitHostKind::GitHub,
                    token_source: None,
                    reset,
                    now,
                },
                "GitHub's rate limit is used up until 2026-10-31T14:05:00Z (in 12 min); run gh auth login or set GH_TOKEN",
            ),
            (
                GitHubFault::RateLimited {
                    host: GitHostKind::GitHub,
                    token_source: Some(TokenSource::GhToken),
                    reset,
                    now,
                },
                "GitHub's rate limit for the token from GH_TOKEN is used up until 2026-10-31T14:05:00Z (in 12 min)",
            ),
            (
                GitHubFault::RateLimited {
                    host: GitHostKind::GitHub,
                    token_source: None,
                    reset: None,
                    now,
                },
                "GitHub's rate limit is used up; run gh auth login or set GH_TOKEN",
            ),
            (
                GitHubFault::RateLimited {
                    host: GitHostKind::GitHub,
                    token_source: Some(TokenSource::GhAuthToken),
                    reset: None,
                    now,
                },
                "GitHub's rate limit for the token from gh auth token is used up",
            ),
            (
                GitHubFault::NotFound {
                    host: GitHostKind::GitHub,
                    token_source: None,
                },
                "not found. If it is private, run gh auth login or set GH_TOKEN",
            ),
            (
                GitHubFault::NotFound {
                    host: GitHostKind::GitHub,
                    token_source: Some(TokenSource::GitHubToken),
                },
                "not found, or the token from GITHUB_TOKEN cannot see it",
            ),
            (
                GitHubFault::TokenRejected {
                    host: GitHostKind::GitHub,
                    token_source: TokenSource::GhToken,
                },
                "GitHub rejected the token from GH_TOKEN; unset it or run gh auth login",
            ),
            (
                GitHubFault::Refused {
                    host: GitHostKind::GitHub,
                    message: "Resource not accessible".into(),
                },
                "GitHub refused access (Resource not accessible)",
            ),
            (
                GitHubFault::NoFittingVersion {
                    constraint: ">=1.2.2".into(),
                    newest: "1.2.1.16".into(),
                    skipped: 0,
                },
                "no release has a version >=1.2.2; the newest is 1.2.1.16",
            ),
            (
                GitHubFault::NoFittingVersion {
                    constraint: "*".into(),
                    newest: "1.0".into(),
                    skipped: 2,
                },
                "no release has a version *; the newest is 1.0 (2 pre-releases and drafts skipped)",
            ),
            (
                GitHubFault::NoReleaseFile {
                    foreign: 0,
                    name: "pkg".into(),
                    skipped: 0,
                },
                "no release holds pkg-<version>.lvpkg or .vip",
            ),
            (
                GitHubFault::NoReleaseFile {
                    foreign: 0,
                    name: "pkg".into(),
                    skipped: 1,
                },
                "no release holds pkg-<version>.lvpkg or .vip (1 pre-releases and drafts skipped)",
            ),
            (
                GitHubFault::ContentsDiffer {
                    file: "pkg-1.0.lvpkg".into(),
                    expected: "pkg 1.0".into(),
                    found: "other 1.1".into(),
                },
                "pkg-1.0.lvpkg holds other 1.1, not pkg 1.0; the file name must be <name>-<version> of the package inside",
            ),
            (
                GitHubFault::Unreadable {
                    cause: "HTTP 502".into(),
                },
                "cannot read the releases; check your network and try again: HTTP 502",
            ),
        ];
        for (fault, text) in table {
            assert_eq!(github(fault), format!("pkg (github.com/o/r): {text}"));
        }
    }

    #[test]
    fn a_refused_index_url_says_its_fix_after_one_space() {
        let refused = IndexUrlRefused {
            name: "foo".into(),
            version: "1.0".into(),
            index: "github-index:o/r".into(),
            publisher: "a/x".into(),
            host: crate::git_host::GitHostKind::GitHub,
        };
        assert_eq!(
            refused.to_string(),
            "the file of foo 1.0 from github-index:o/r is not in the releases of a/x; fix: the index must list a url under github.com/a/x/releases/download/"
        );
    }

    #[test]
    fn any_other_lock_error_keeps_its_wrapper() {
        assert!(matches!(
            EditError::from(LockError::NoLabview),
            EditError::Lock(LockError::NoLabview)
        ));
        assert!(matches!(
            SyncError::from(LockError::NoLabview),
            SyncError::Lock(LockError::NoLabview)
        ));
    }
}
