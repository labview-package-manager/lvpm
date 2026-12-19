//! Git hosts as a source of packages: GitHub and GitLab, behind one
//! [`GitHost`] trait.
//!
//! A [`RepoRef`] names one repo on one host. A dependency line's `github` or
//! `gitlab` value, and a `github:` or `gitlab:` index in `[sources]`, become
//! one; an [`Entry::source`](crate::index::Entry::source) spells it with a
//! scheme (see [`RepoRef::source`]).
//!
//! The trait is what the lock's release walk, the index reader and the
//! download need of a host: list a repo's release files, read one file of a
//! repo, say whether a URL is one of a publisher's release files, and give the
//! credential a download sends. What only GitHub has (attestations, org
//! membership, `gh`) stays on [`GitHub`](crate::github::GitHub).

use crate::cache::Cache;
use crate::errors::GitHostFault;
use anyhow::Result;
use reqwest::Url;
use reqwest::blocking::{Client, Response};
use reqwest::header::{HeaderMap, LOCATION};
use std::fmt;
use std::sync::OnceLock;
use std::time::Duration;

pub use crate::github::{Listing, ReleaseFile};

/// Where gitlab.com answers.
pub const GITLAB_COM: &str = "https://gitlab.com";

/// Which host a repo is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GitHostKind {
    GitHub,
    GitLab,
}

impl GitHostKind {
    /// The host's name, as a message says it.
    pub fn label(self) -> &'static str {
        match self {
            GitHostKind::GitHub => "GitHub",
            GitHostKind::GitLab => "GitLab",
        }
    }

    /// What a message says to do when the host does not know who is asking.
    pub fn sign_in(self) -> &'static str {
        match self {
            GitHostKind::GitHub => "run gh auth login or set GH_TOKEN",
            GitHostKind::GitLab => "set GITLAB_TOKEN or run glab auth login",
        }
    }

    /// The scheme of an [`Entry::source`](crate::index::Entry::source) a
    /// release of this host listed.
    fn release_scheme(self) -> &'static str {
        match self {
            GitHostKind::GitHub => "github:",
            GitHostKind::GitLab => "gitlab:",
        }
    }

    /// The scheme of an entry source an index repo on this host listed.
    fn index_scheme(self) -> &'static str {
        match self {
            GitHostKind::GitHub => "github-index:",
            GitHostKind::GitLab => "gitlab-index:",
        }
    }
}

/// One repo on one host.
///
/// For GitHub, `repo` is `owner/repo` and the host is the one the API
/// variable names. For GitLab, `repo` is the project's URL, its host's
/// address and the project path: `https://gitlab.com/group/sub/project`.
#[derive(Debug, Clone)]
pub struct RepoRef {
    pub kind: GitHostKind,
    pub repo: String,
}

impl PartialEq for RepoRef {
    /// Hosts compare names without case.
    fn eq(&self, other: &RepoRef) -> bool {
        self.kind == other.kind && self.repo.eq_ignore_ascii_case(&other.repo)
    }
}

impl Eq for RepoRef {}

impl fmt::Display for RepoRef {
    /// `github.com/owner/repo`, or the GitLab project's URL.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            GitHostKind::GitHub => write!(f, "github.com/{}", self.repo),
            GitHostKind::GitLab => f.write_str(&self.repo),
        }
    }
}

impl RepoRef {
    pub fn github(repo: &str) -> RepoRef {
        RepoRef {
            kind: GitHostKind::GitHub,
            repo: repo.to_string(),
        }
    }

    /// A GitLab project from its URL (`https://host/path`), as
    /// [`parse_gitlab`] makes it.
    pub fn gitlab(url: &str) -> RepoRef {
        RepoRef {
            kind: GitHostKind::GitLab,
            repo: url.trim_end_matches('/').to_string(),
        }
    }

    /// The [`Entry::source`](crate::index::Entry::source) of a file of this
    /// repo's releases: `github:owner/repo`, `gitlab:https://host/path`.
    pub fn source(&self) -> String {
        format!("{}{}", self.kind.release_scheme(), self.repo)
    }

    /// The entry source of what this index repo lists.
    pub fn index_source(&self) -> String {
        format!("{}{}", self.kind.index_scheme(), self.repo)
    }

    /// The repo a release entry's source names.
    pub fn from_source(source: &str) -> Option<RepoRef> {
        [GitHostKind::GitHub, GitHostKind::GitLab]
            .into_iter()
            .find_map(|kind| {
                let repo = source.strip_prefix(kind.release_scheme())?;
                Some(RepoRef {
                    kind,
                    repo: repo.to_string(),
                })
            })
    }

    /// The index repo an index entry's source names.
    pub fn from_index_source(source: &str) -> Option<RepoRef> {
        [GitHostKind::GitHub, GitHostKind::GitLab]
            .into_iter()
            .find_map(|kind| {
                let repo = source.strip_prefix(kind.index_scheme())?;
                Some(RepoRef {
                    kind,
                    repo: repo.to_string(),
                })
            })
    }

    /// A GitLab project's host address, `https://host[:port]`.
    pub fn base(&self) -> &str {
        let after = self.repo.find("://").map_or(0, |at| at + 3);
        let end = self.repo[after..]
            .find('/')
            .map_or(self.repo.len(), |slash| after + slash);
        &self.repo[..end]
    }

    /// A GitLab project's path: `group/sub/project`.
    pub fn path(&self) -> &str {
        self.repo[self.base().len()..].trim_start_matches('/')
    }

    /// A GitLab project's host, `host[:port]`, as `GITLAB_HOST` names it.
    pub fn host(&self) -> &str {
        host_of(self.base())
    }
}

/// `host[:port]` of `https://host[:port]/...`.
pub fn host_of(url: &str) -> &str {
    let after = url.find("://").map_or(url, |at| &url[at + 3..]);
    after.split(['/', '?', '#']).next().unwrap_or_default()
}

/// Why a `gitlab` value is not a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitLabValueError {
    /// Not `group/project` or `https://host/group/project`.
    NotAProject,
    /// `http://` to a host that is not this machine.
    NotHttps,
    /// A `user:password@` in the URL.
    Credentials,
}

/// Whether `host` (`name[:port]`) is this machine.
pub fn is_loopback(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.chars().all(|c| c.is_ascii_digit()) => name,
        _ => host,
    };
    matches!(name, "localhost" | "127.0.0.1" | "[::1]")
}

/// A `gitlab` value as a project: `group/…/project` on gitlab.com, or
/// `https://host[:port]/group/…/project`. Plain `http` is taken only for this
/// machine (a test's instance), as for an `oci://` source.
pub fn parse_gitlab(value: &str) -> Result<RepoRef, GitLabValueError> {
    let (base, path) = match value.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
            if authority.contains('@') {
                return Err(GitLabValueError::Credentials);
            }
            let fine_host = !authority.is_empty()
                && authority
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | ':' | '[' | ']'));
            if !fine_host {
                return Err(GitLabValueError::NotAProject);
            }
            match scheme {
                "https" => {}
                "http" if is_loopback(authority) => {}
                "http" => return Err(GitLabValueError::NotHttps),
                _ => return Err(GitLabValueError::NotAProject),
            }
            (format!("{scheme}://{authority}"), path)
        }
        None => (GITLAB_COM.to_string(), value),
    };
    let path = path.trim_end_matches('/');
    let segment = |s: &str| {
        !s.is_empty()
            && !s.chars().all(|c| c == '.')
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    let segments: Vec<&str> = path.split('/').collect();
    if segments.len() < 2 || !segments.iter().all(|s| segment(s)) {
        return Err(GitLabValueError::NotAProject);
    }
    Ok(RepoRef::gitlab(&format!("{base}/{path}")))
}

/// The header and value a download sends to prove who is asking.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential {
    pub header: &'static str,
    pub value: String,
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ***", self.header)
    }
}

/// How many redirects a GET with a credential follows.
const MAX_REDIRECTS: usize = 10;

/// A GET of `url` with `headers` and `credential`, following redirects here
/// instead of in reqwest, which drops only `Authorization` when a redirect
/// leaves the host: a `JOB-TOKEN` would go on to it. The credential goes only
/// to `url`'s own scheme, host and port; `headers` go on every hop. Past
/// [`MAX_REDIRECTS`], or on a redirect with no usable `Location`, the
/// redirect itself is the answer.
pub(crate) fn get_with_credential(
    url: &str,
    headers: &HeaderMap,
    credential: &Credential,
    timeout: Duration,
) -> reqwest::Result<Response> {
    let client = unredirected()?;
    let origin = Url::parse(url).ok();
    let mut next = url.to_string();
    let mut hops = 0;
    loop {
        let own = (origin.as_ref())
            .zip(Url::parse(&next).ok())
            .is_some_and(|(origin, here)| same_origin(origin, &here));
        let mut request = client.get(&next).headers(headers.clone()).timeout(timeout);
        if own {
            request = request.header(credential.header, &credential.value);
        }
        let response = request.send()?;
        if !response.status().is_redirection() || hops == MAX_REDIRECTS {
            return Ok(response);
        }
        let target = (response.headers().get(LOCATION))
            .and_then(|location| location.to_str().ok())
            .and_then(|location| response.url().join(location).ok())
            .filter(|target| matches!(target.scheme(), "http" | "https"));
        let Some(target) = target else {
            return Ok(response);
        };
        next = target.to_string();
        hops += 1;
    }
}

/// The client [`get_with_credential`] sends with: it follows no redirect.
fn unredirected() -> reqwest::Result<Client> {
    static CLIENT: OnceLock<Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = Client::builder()
        .user_agent(concat!("lvpm/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    Ok(CLIENT.get_or_init(|| client).clone())
}

/// Whether `a` and `b` have one scheme, host and port.
fn same_origin(a: &Url, b: &Url) -> bool {
    let host = |url: &Url| url.host_str().map(str::to_ascii_lowercase);
    a.scheme() == b.scheme()
        && host(a) == host(b)
        && a.port_or_known_default() == b.port_or_known_default()
}

/// What the lock, the index reader and a download need of a git host.
pub trait GitHost {
    /// The files of `name` in `repo`'s releases, from the cache unless
    /// `refresh`. The error is a [`GitHostError`](crate::errors::GitHostError)
    /// when the host or the releases are at fault.
    fn releases(
        &self,
        cache: &Cache,
        client: &Client,
        repo: &RepoRef,
        name: &str,
        refresh: bool,
    ) -> Result<Listing>;

    /// The text of `path` on `repo`'s default branch: `None` when it has no
    /// such file. At most `limit` bytes.
    fn read_file(
        &self,
        cache: &Cache,
        client: &Client,
        repo: &RepoRef,
        path: &str,
        refresh: bool,
        limit: u64,
    ) -> Result<Option<String>>;

    /// Whether `repo` is there and the caller can see it.
    fn repo_visible(&self, client: &Client, repo: &RepoRef) -> Result<(), GitHostFault>;

    /// Whether `url` is a release file of `publisher`: what an index entry's
    /// `url` must be before anything is read from it.
    fn is_release_file(&self, client: &Client, url: &str, publisher: &RepoRef) -> bool;

    /// The URL to download `url` (a release file of this host) from, and the
    /// credential to send with it, which only this host's own address gets:
    /// send it with [`get_with_credential`].
    fn download(&self, url: &str) -> (String, Option<Credential>);

    /// `error`, the failure of a download of `name` from `repo`, in the words
    /// the user reads; any other error as it is.
    fn download_error(&self, error: anyhow::Error, name: &str, repo: &RepoRef) -> anyhow::Error;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_origin_is_one_scheme_host_and_port() {
        let url = |text: &str| Url::parse(text).unwrap();
        let origin = url("https://GitLab.example.com/api/v4/projects/1");
        assert!(same_origin(
            &origin,
            &url("https://gitlab.example.com:443/x")
        ));
        for other in [
            "http://gitlab.example.com/x",
            "https://gitlab.example.com:8443/x",
            "https://storage.example.com/x",
            "https://gitlab.example.com.evil.example/x",
        ] {
            assert!(!same_origin(&origin, &url(other)), "{other}");
        }
    }

    #[test]
    fn a_bare_path_is_a_project_on_gitlab_dot_com() {
        let repo = parse_gitlab("acme/lv/motion").unwrap();
        assert_eq!(repo.repo, "https://gitlab.com/acme/lv/motion");
        assert_eq!(repo.base(), "https://gitlab.com");
        assert_eq!(repo.path(), "acme/lv/motion");
        assert_eq!(repo.host(), "gitlab.com");
        assert_eq!(repo.to_string(), "https://gitlab.com/acme/lv/motion");
    }

    #[test]
    fn a_url_names_a_self_hosted_project() {
        let repo = parse_gitlab("https://gitlab.example.com:8443/lv/daq/").unwrap();
        assert_eq!(repo.base(), "https://gitlab.example.com:8443");
        assert_eq!(repo.path(), "lv/daq");
        assert_eq!(repo.host(), "gitlab.example.com:8443");
    }

    #[test]
    fn plain_http_is_for_this_machine_only() {
        assert!(parse_gitlab("http://127.0.0.1:9/a/b").is_ok());
        assert!(parse_gitlab("http://localhost:9/a/b").is_ok());
        assert_eq!(
            parse_gitlab("http://gitlab.example.com/a/b"),
            Err(GitLabValueError::NotHttps)
        );
    }

    #[test]
    fn what_is_no_project_is_refused() {
        for value in [
            "motion",
            "acme//motion",
            "acme/../motion",
            "acme/./motion",
            "https://gitlab.example.com/lv/daq?x=1",
            "https://gitlab.example.com/daq",
            "ftp://gitlab.example.com/a/b",
            "acme/mo tion",
        ] {
            assert_eq!(
                parse_gitlab(value),
                Err(GitLabValueError::NotAProject),
                "{value}"
            );
        }
        assert_eq!(
            parse_gitlab("https://u:p@gitlab.example.com/a/b"),
            Err(GitLabValueError::Credentials)
        );
    }

    #[test]
    fn a_source_round_trips_and_keeps_the_kinds_apart() {
        let lab = parse_gitlab("acme/x").unwrap();
        assert_eq!(lab.source(), "gitlab:https://gitlab.com/acme/x");
        assert_eq!(RepoRef::from_source(&lab.source()), Some(lab.clone()));
        assert_eq!(RepoRef::from_index_source(&lab.source()), None);
        assert_eq!(RepoRef::from_index_source(&lab.index_source()), Some(lab));
        let hub = RepoRef::github("o/r");
        assert_eq!(hub.source(), "github:o/r");
        assert_eq!(hub.to_string(), "github.com/o/r");
        assert_eq!(RepoRef::from_source("github:O/R"), Some(hub));
        assert_eq!(RepoRef::from_source("https://feed/index.vipr"), None);
    }
}
