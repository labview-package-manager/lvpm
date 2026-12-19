//! [`InstallSession`]: what an install or an uninstall carries from its first
//! package to its last.
//!
//! One HTTP client and cache for the downloads, one VI Server connection for
//! the hooks, and the work that waits for the end: the folders to relink and
//! the PostInstall hooks to run once the files are in place. [`finish`] spends
//! it, and an uninstall feeds the same session removals instead of installs.
//!
//! [`finish`]: super::install::finish

use super::env::{Destination, OpEnv};
use super::hooks::{HookCall, HookLink, PostInstallHook, run_reported_hook};
use super::resave::Resaver;
use super::staging::Staging;
use crate::cache::{Cache, Stored};
use crate::cancel::CancelToken;
use crate::errors::IndexUrlRefused;
use crate::events::Event;
use crate::fetch::{self, Route};
use crate::git_host::{GitHost, GitHostKind, RepoRef};
use crate::github::{self, GitHub};
use crate::gitlab::GitLab;
use crate::index::{self, Entry};
use crate::oci::{self, Access, Oci};
use crate::target::{LvTarget, Roots};
use crate::venv::Venv;
use crate::verify::{Invalid, Outcome};
use anyhow::Result;
use reqwest::blocking::Client;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What fetching an archive needs, opened when the first archive is wanted:
/// an uninstall never gets here. Locking has no destination and so no session;
/// it fetches through the same thing, as `info` does on a cache miss.
pub(super) struct Downloads {
    client: Client,
    cache: Cache,
    cancel: CancelToken,
    github: GitHub,
    gitlab: GitLab,
    oci: Arc<Oci>,
}

impl Downloads {
    pub(super) fn open(env: &OpEnv) -> Result<Downloads> {
        Downloads::open_in(env, &env.config.cache)
    }

    /// [`open`](Self::open), with the cache under `cache` instead of the
    /// configured one.
    pub(super) fn open_in(env: &OpEnv, cache: &Path) -> Result<Downloads> {
        Ok(Downloads {
            client: Client::builder()
                .user_agent(concat!("lvpm/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(std::time::Duration::from_secs(30))
                // One package download; it is retried twice on a transient failure.
                .timeout(std::time::Duration::from_secs(120))
                .build()?,
            cache: Cache::open(cache)?,
            cancel: env.cancel.clone(),
            github: env.github.clone(),
            gitlab: env.gitlab.clone(),
            oci: env.oci.clone(),
        })
    }

    /// The archive's bytes, from the cache, a local file, the entry's feed or,
    /// for an `oci://` entry, the registry by its manifest digest.
    /// A GitHub entry is sent the GitHub token; no other entry is. When the
    /// environment's token is cancelled, [`Cancelled`](crate::errors::Cancelled).
    ///
    /// An index entry's url is checked first, before any read or request, and
    /// refused with [`IndexUrlRefused`](crate::errors::IndexUrlRefused) unless it
    /// is a file of its publisher's releases.
    ///
    /// shortcut: a retry is silent here (no event sink); only
    /// [`InstallSession::fetch`] tells it, so the downloads a project sync does
    /// up front (`sync::fetch_locked`), `lvpm lock` and `lvpm info` retry
    /// without a line. Pass the sink in when those should say it too.
    pub(super) fn fetch(&self, entry: &Entry) -> Result<Vec<u8>> {
        self.fetch_noting(entry, &mut |_, _| {})
    }

    /// [`fetch`](Self::fetch), telling `retrying` the failure and the wait
    /// before each retry of a download.
    pub(super) fn fetch_noting(
        &self,
        entry: &Entry,
        retrying: &mut dyn FnMut(&anyhow::Error, std::time::Duration),
    ) -> Result<Vec<u8>> {
        self.check_index_url(entry)?;
        if entry.url.starts_with(oci::SCHEME) {
            return fetch::oci_package(&self.cache, &self.oci, entry, &self.cancel);
        }
        // The repo a token may go to: a git host's release entry's, or the
        // GitLab publisher of an index entry, whose files may be private. A
        // GitHub index entry is public, and downloaded with no token.
        let gitlab_publisher = (entry.index_pin.as_ref())
            .filter(|pin| pin.host == GitHostKind::GitLab)
            .map(|pin| pin.publisher_repo(&entry.source));
        let repo = index::git_repo(entry).or(gitlab_publisher);
        let access = || match &repo {
            Some(repo) => {
                let (url, credential) = self.host(repo.kind).download(&entry.url);
                Route {
                    url: Some(url),
                    credential,
                }
            }
            None => Route::none(),
        };
        let bytes = fetch::package_noting(
            &self.cache,
            &self.client,
            entry,
            access,
            &self.cancel,
            retrying,
        );
        match &repo {
            Some(repo) => {
                bytes.map_err(|why| self.host(repo.kind).download_error(why, &entry.name, repo))
            }
            None => bytes,
        }
    }

    /// The host `kind` names.
    fn host(&self, kind: GitHostKind) -> &dyn GitHost {
        match kind {
            GitHostKind::GitHub => &self.github,
            GitHostKind::GitLab => &self.gitlab,
        }
    }

    /// An index entry's url, refused unless it is a release file of its
    /// publisher (R4), before anything is read from it; any other entry passes.
    ///
    /// A GitLab publisher's is checked only when the file is not cached: a link
    /// that names the project by id is compared through the API, and a cached
    /// file, whose bytes the index pins, reads nothing from the url.
    fn check_index_url(&self, entry: &Entry) -> Result<()> {
        let Some(pin) = (entry.index_pin.as_ref()).filter(|pin| pin.host == GitHostKind::GitLab)
        else {
            return Ok(fetch::check_index_url(entry, &self.github.web_base())?);
        };
        if fetch::on_hand(&self.cache, entry)?.is_some() {
            return Ok(());
        }
        let publisher = pin.publisher_repo(&entry.source);
        if self
            .gitlab
            .is_release_file(&self.client, &entry.url, &publisher)
        {
            return Ok(());
        }
        Err(IndexUrlRefused {
            name: entry.name.clone(),
            version: entry.version.to_string(),
            index: entry.source.clone(),
            publisher: publisher.repo,
            host: pin.host,
        }
        .into())
    }

    /// The releases of a git host's dependency's repo, from the cache unless
    /// `refresh` says to ask the host; see [`GitHost::releases`].
    pub(super) fn releases(
        &self,
        repo: &RepoRef,
        name: &str,
        refresh: bool,
    ) -> Result<github::Listing> {
        (self.host(repo.kind)).releases(&self.cache, &self.client, repo, name, refresh)
    }

    /// The attestation outcome for the archive of `repo` (`owner/repo`) held in
    /// the cache under `sha256`; see [`github::attestation::outcome`].
    pub(super) fn attestation(&self, repo: &str, sha256: &str) -> Outcome {
        // The cache and GitHub both key by the lowercase digest; a lock may not.
        let sha256 = sha256.to_ascii_lowercase();
        let blob = self.cache.blob_path(&sha256);
        github::attestation::outcome(&self.client, &self.github, repo, &sha256, &blob)
    }

    /// The attestation outcome for the OCI package `entry`: its signature is a
    /// Sigstore bundle attached to its OCI manifest, which gh checks against
    /// that manifest's own bytes (see [`github::attestation::verify_bundle`]).
    /// Both go through the cache, which holds a file by its SHA-256 whole.
    ///
    /// A registry that fails to answer, or whose answer is no bundle, is an
    /// [`oci::Error`]: never "unsigned". A bundle whose certificate names no
    /// repository is [`Invalid::NoSourceRepository`], and gh is not run.
    pub(super) fn oci_attestation(&self, entry: &Entry) -> Result<Outcome> {
        let manifest_ref = index::manifest_reference(entry)?;
        let repo = manifest_ref.repo(Access::Pull);
        let digest = manifest_ref.name();
        let Some(bundle) = self.oci.sigstore_bundle(&repo, digest)? else {
            return Ok(Outcome::Unattested);
        };
        let Some(source) = oci::sigstore::source_repository(&bundle) else {
            return Ok(Outcome::Invalid(Invalid::NoSourceRepository));
        };
        let manifest = self.oci.get_manifest(&repo, digest)?;
        let manifest_file = self.cache.blob_path(&self.keep(&manifest.bytes)?);
        // gh refuses a bundle whose file name has no .json or .jsonl extension.
        let bundle_file = self.cache.json_file(&bundle)?;
        let sha = digest.trim_start_matches("sha256:");
        Ok(github::attestation::verify_bundle(
            &self.github,
            &source,
            sha,
            &manifest_file,
            &bundle_file,
        ))
    }

    /// What the cache holds under this SHA-256, without removing anything.
    pub(super) fn stored(&self, sha256: &str) -> Stored {
        self.cache.lookup(sha256)
    }

    /// Keep bytes in the cache under their own SHA-256, so that a later read
    /// of that SHA-256 finds them.
    pub(super) fn keep(&self, bytes: &[u8]) -> Result<String> {
        self.cache.store(bytes)
    }
}

pub struct InstallSession {
    dest: Destination,
    store: Roots,
    downloads: Option<Downloads>,
    /// Opened by the first hook and shared by the rest, so a LabVIEW is asked
    /// once however many packages have hooks.
    hook_connection: Option<HookLink>,
    /// Per package, in install order: the folders its files landed in.
    /// Relinking happens after every package is on disk, so no package can be
    /// relinked against a dependency that is not there yet.
    pub(super) relink_work: Vec<(String, Vec<PathBuf>)>,
    /// Every LabVIEW-tree file written so far, for the linkfix pass.
    pub(super) linkfix_files: Vec<PathBuf>,
    /// PostInstall hooks extracted so far, executed only after the relink
    /// pass has made them runnable.
    pub(super) post_install_hooks: Vec<PostInstallHook>,
    /// Packages of a venv install whose PostInstall hook was held back because
    /// nothing allowed it; told once, as a count, when the install is done.
    pub(super) venv_hooks_not_run: Vec<String>,
    /// The LabVIEW a venv install with `--resave` resaves its staged packages in.
    pub(super) resaver: Resaver,
}

impl InstallSession {
    pub fn new(dest: Destination) -> InstallSession {
        InstallSession {
            store: dest.store(),
            dest,
            downloads: None,
            hook_connection: None,
            relink_work: Vec::new(),
            linkfix_files: Vec::new(),
            post_install_hooks: Vec::new(),
            venv_hooks_not_run: Vec::new(),
            resaver: Resaver::default(),
        }
    }

    pub fn destination(&self) -> &Destination {
        &self.dest
    }

    /// The store is one per destination: what reads or removes installed
    /// packages goes through it.
    pub fn store(&self) -> &Roots {
        &self.store
    }

    /// The LabVIEW installation the destination belongs to, if it has one: a
    /// scratch tree has none.
    pub fn target(&self) -> Option<&LvTarget> {
        self.store.target.as_ref()
    }

    pub fn venv(&self) -> Option<&Venv> {
        match &self.dest {
            Destination::Venv(v) => Some(v),
            _ => None,
        }
    }

    /// Where a package's own files go. In a venv every package is an addon of
    /// its own; elsewhere the store is the destination.
    pub fn roots_for(&self, package: &str) -> Result<Roots> {
        match self.venv() {
            Some(v) => v.roots_for_pkg(package),
            None => Ok(self.store.clone()),
        }
    }

    /// The archive's bytes, from the cache, a local file or the entry's feed.
    pub fn fetch(&mut self, env: &OpEnv, entry: &Entry) -> Result<Vec<u8>> {
        if self.downloads.is_none() {
            self.downloads = Some(Downloads::open(env)?);
        }
        let sink = env.sink;
        (self.downloads.as_ref().expect("opened above")).fetch_noting(entry, &mut |why, wait| {
            sink.emit(Event::DownloadRetrying {
                name: entry.name.clone(),
                version: entry.version.to_string(),
                // A signed grant in a redirect's query must not reach the log.
                error: match why.downcast_ref::<reqwest::Error>() {
                    Some(sent) => github::without_query(format!("{why:#}"), sent),
                    None => format!("{why:#}"),
                },
                wait,
            })
        })
    }

    /// Run one hook on the session's VI Server connection, opening it if no
    /// hook has yet, and report how it went. Whether it ran to the end.
    pub fn run_hook(&mut self, env: &OpEnv, target: &LvTarget, call: &HookCall) -> bool {
        let venv = match &self.dest {
            Destination::Venv(v) => Some(v),
            _ => None,
        };
        run_reported_hook(env, &mut self.hook_connection, target, venv, call)
    }

    /// Resave a staged venv package; anywhere else there is nothing to do.
    pub(super) fn resave(&mut self, env: &OpEnv, staging: &Staging, package: &str) {
        if let Destination::Venv(v) = &self.dest {
            self.resaver
                .resave(v, env.headless, env.sink, staging, package);
        }
    }

    /// Let go of the hook connection: the hooks that follow open their own.
    pub fn close_hook_connection(&mut self) {
        if let Some(link) = self.hook_connection.take() {
            link.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::NullSink;
    use crate::github::GitHubAuth;
    use crate::version::Version;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// The head of the one request a server answered with `bytes`, as `status`.
    fn serve_once(
        status: &'static str,
        bytes: &'static [u8],
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/package.vip", listener.local_addr().unwrap());
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bytes.len()
            );
            stream.write_all(reply.as_bytes()).unwrap();
            stream.write_all(bytes).unwrap();
            String::from_utf8_lossy(&head).to_lowercase()
        });
        (url, thread)
    }

    fn entry(url: String, source: String) -> Entry {
        Entry {
            name: "pkg".into(),
            version: Version::parse("1.0.0"),
            url,
            md5: None,
            display_name: None,
            requires: Vec::new(),
            lv_min: None,
            released: None,
            source,
            index_pin: None,
            imported_from: None,
        }
    }

    #[test]
    fn the_github_token_is_sent_for_a_github_entry_and_for_no_other() {
        let cache = std::env::temp_dir().join(format!("lvpm-session-{}", std::process::id()));
        let mut env = OpEnv::new(
            &NullSink,
            crate::config::Config {
                log_dir: Default::default(),
                venv_title: Default::default(),
                cache: cache.clone(),
                hooks_run: Vec::new(),
                local_sources: Vec::new(),
                venv_dir: "venv".into(),
                ..Default::default()
            },
            Vec::new(),
            PathBuf::from("."),
        );
        env.github.auth = GitHubAuth::new(
            |name| (name == "GH_TOKEN").then(|| "tok".to_string()),
            || None,
        );
        let downloads = Downloads::open(&env).unwrap();

        for (source, sent) in [
            ("github:o/r", true),
            ("http://feed.example/index.json", false),
        ] {
            let (url, server) = serve_once("200 OK", b"bytes");
            downloads.fetch(&entry(url, source.into())).unwrap();
            let head = server.join().unwrap();
            assert_eq!(
                head.contains("authorization: bearer tok"),
                sent,
                "{source}: {head}"
            );
            assert_eq!(
                head.contains("accept: application/octet-stream"),
                sent,
                "{source}: {head}"
            );
        }
        std::fs::remove_dir_all(cache).ok();
    }

    #[test]
    fn gh_is_run_on_the_cached_archive_with_the_repo_and_the_token() {
        use crate::github::gh::GhRun;
        use crate::verify::NotChecked;
        use std::sync::{Arc, Mutex};

        let cache = std::env::temp_dir().join(format!("lvpm-session-gh-{}", std::process::id()));
        let mut env = OpEnv::new(
            &NullSink,
            crate::config::Config {
                log_dir: Default::default(),
                venv_title: Default::default(),
                cache: cache.clone(),
                hooks_run: Vec::new(),
                local_sources: Vec::new(),
                venv_dir: "venv".into(),
                ..Default::default()
            },
            Vec::new(),
            PathBuf::from("."),
        );
        let (url, server) = serve_once("200 OK", br#"{"attestations":[{"bundle":{}}]}"#);
        env.github.api = url.trim_end_matches("/package.vip").to_string();
        env.github.auth = GitHubAuth::new(
            |name| (name == "GH_TOKEN").then(|| "tok".to_string()),
            || None,
        );
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        env.github.runner = Arc::new(move |ask| {
            seen.lock().unwrap().push((
                ask.artifact.to_path_buf(),
                ask.repo.to_string(),
                ask.token.to_string(),
            ));
            GhRun::NotRunnable(NotChecked::GhTimedOut)
        });
        let downloads = Downloads::open(&env).unwrap();
        let sha = downloads.keep(b"archive").unwrap();

        assert_eq!(
            downloads.attestation("o/r", &sha.to_ascii_uppercase()),
            Outcome::Unchecked(NotChecked::GhTimedOut)
        );
        let head = server.join().unwrap();
        assert!(
            head.starts_with(&format!("get /repos/o/r/attestations/sha256:{sha} ")),
            "{head}"
        );
        let blob = downloads.cache.blob_path(&sha);
        assert!(blob.is_file());
        assert_eq!(
            *calls.lock().unwrap(),
            [(blob, "o/r".to_string(), "tok".to_string())]
        );
        std::fs::remove_dir_all(cache).ok();
    }

    #[test]
    fn a_github_file_that_cannot_be_downloaded_fails_in_githubs_words_and_a_feed_file_in_its_own() {
        let cache = std::env::temp_dir().join(format!("lvpm-session-fail-{}", std::process::id()));
        let config = crate::config::Config {
            log_dir: Default::default(),
            venv_title: Default::default(),
            cache: cache.clone(),
            hooks_run: Vec::new(),
            local_sources: Vec::new(),
            venv_dir: "venv".into(),
            ..Default::default()
        };
        let env = OpEnv::new(&NullSink, config, Vec::new(), PathBuf::from("."));
        let downloads = Downloads::open(&env).unwrap();
        let table = [
            (
                "404 Not Found",
                "not found. If it is private, run gh auth login or set GH_TOKEN",
            ),
            (
                "401 Unauthorized",
                "GitHub refused access (401 Unauthorized)",
            ),
            (
                "400 Bad Request",
                "cannot read the releases; check your network and try again: HTTP 400",
            ),
        ];
        for (status, said) in table {
            let (url, server) = serve_once(status, b"");
            let why = downloads
                .fetch(&entry(url.clone(), "github:o/r".into()))
                .unwrap_err();
            server.join().unwrap();
            assert_eq!(format!("{why:#}"), format!("pkg (github.com/o/r): {said}"));

            let (url, server) = serve_once(status, b"");
            let why = downloads
                .fetch(&entry(url, "http://feed.example/index.json".into()))
                .unwrap_err();
            server.join().unwrap();
            assert!(!format!("{why:#}").contains("github.com"), "{why:#}");
        }
        std::fs::remove_dir_all(cache).ok();
    }

    #[test]
    fn an_index_entry_is_fetched_only_from_its_publishers_releases_and_never_with_a_token() {
        use crate::errors::IndexUrlRefused;

        let cache = std::env::temp_dir().join(format!("lvpm-session-index-{}", std::process::id()));
        let local = cache.join("local.lvpkg");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(&local, b"bytes").unwrap();
        let config = crate::config::Config {
            log_dir: Default::default(),
            venv_title: Default::default(),
            cache: cache.clone(),
            hooks_run: Vec::new(),
            local_sources: Vec::new(),
            venv_dir: "venv".into(),
            ..Default::default()
        };
        let mut env = OpEnv::new(&NullSink, config, Vec::new(), PathBuf::from("."));
        let (url, server) = serve_once("200 OK", b"bytes");
        let web = url.trim_end_matches("/package.vip").to_string();
        env.github.api = web.clone();
        env.github.auth = GitHubAuth::new(
            |name| (name == "GH_TOKEN").then(|| "tok".to_string()),
            || None,
        );
        let downloads = Downloads::open(&env).unwrap();
        let listed = |url: String| {
            let mut listed = entry(url, "github-index:o/r".into());
            listed.index_pin = Some(index::IndexPin {
                sha256: crate::cache::sha256_hex(b"bytes"),
                publisher: "someone/Serializer".into(),
                host: crate::git_host::GitHostKind::GitHub,
            });
            listed
        };

        let local_path = local.to_string_lossy().into_owned();
        let elsewhere = format!("{web}/other/Serializer/releases/download/1/p.lvpkg");
        for url in [local_path, r"\attacker\share\p.lvpkg".into(), elsewhere] {
            let why = downloads.fetch(&listed(url.clone())).unwrap_err();
            assert!(why.is::<IndexUrlRefused>(), "{url}: {why:#}");
        }
        let oci = format!("oci://r:5000/team/alpha@sha256:{}", "ab".repeat(32));
        let why = downloads.fetch(&listed(oci)).unwrap_err();
        assert!(why.is::<IndexUrlRefused>(), "{why:#}");

        let own = format!("{web}/someone/Serializer/releases/download/1/p.lvpkg");
        assert_eq!(downloads.fetch(&listed(own)).unwrap(), b"bytes");
        let head = server.join().unwrap();
        assert!(!head.contains("authorization"), "{head}");
        std::fs::remove_dir_all(cache).ok();
    }
}
