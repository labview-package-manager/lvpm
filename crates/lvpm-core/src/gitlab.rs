//! GitLab as a git host: a project's releases, one file of its repository,
//! and the token for each instance.
//!
//! A release's package files are its asset links, never files dropped into its
//! description. A link counts only when it is on the project's own host and is
//! one of the forms GitLab writes (see [`parse_link`]); the file name comes from
//! the URL, because a link's `name` is a label. An upload is downloaded
//! through the API (`/api/v4/projects/<project>/uploads/...`), so a token
//! reaches it the way it reaches every other call.
//!
//! The token is looked for per host: `GITLAB_TOKEN` for the host `GITLAB_HOST`
//! names (gitlab.com without it), `CI_JOB_TOKEN` for `CI_SERVER_HOST`, then what
//! `glab config get token --host <host>` prints. Core reads no environment
//! variable: the front end hands [`GitLab::from_lookup`] the lookup and the
//! `glab` runner. A token goes only to its own host.

use crate::cache::{Cache, SourceState};
use crate::errors::{GitHostError, GitHostFault};
use crate::fetch::Rejected;
use crate::git_host::{
    Credential, GitHost, GitHostKind, Listing, ReleaseFile, RepoRef, get_with_credential, host_of,
};
use crate::github::TokenSource;
use crate::github::release_file;
use crate::version::Version;
use anyhow::{Result, anyhow};
use reqwest::StatusCode;
use reqwest::blocking::{Client, Response};
use reqwest::header::{HeaderMap, HeaderValue, USER_AGENT};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::Read;
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

const PER_PAGE: usize = 100;
const MAX_PAGES: usize = 50;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// The most an API answer may be.
const MAX_BODY_BYTES: u64 = 32 * 1024 * 1024;
/// How long `glab config get token` may take.
const GLAB_TIMEOUT: Duration = Duration::from_secs(10);
/// The cache's `kind` for a project's listing and files.
const CACHE_KIND: &str = "gitlab";
/// What the cache records for a file the project does not have.
const NOT_LISTED: &str = "not listed";
/// The host a bare `GITLAB_TOKEN` is for.
const GITLAB_COM_HOST: &str = "gitlab.com";

type Lookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
type GlabRunner = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
/// The token found for each host, and where it came from: looked for once.
type Found = Arc<Mutex<HashMap<String, Option<(Credential, TokenSource)>>>>;

/// GitLab instances, and who calls them.
#[derive(Clone)]
pub struct GitLab {
    lookup: Lookup,
    glab: GlabRunner,
    found: Found,
}

impl fmt::Debug for GitLab {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("GitLab { *** }")
    }
}

impl Default for GitLab {
    /// Anonymous, with no `glab`: what a test gets.
    fn default() -> GitLab {
        GitLab::from_lookup(|_| None, |_| None)
    }
}

impl GitLab {
    /// `lookup` gives an environment variable's value; `glab` what
    /// `glab config get token --host <host>` printed, or `None` (see
    /// [`glab_token`]).
    pub fn from_lookup(
        lookup: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
        glab: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) -> GitLab {
        GitLab {
            lookup: Arc::new(lookup),
            glab: Arc::new(glab),
            found: Arc::default(),
        }
    }

    /// The credential for `host` (`name[:port]`), and where it came from.
    fn token(&self, host: &str) -> Option<(Credential, TokenSource)> {
        let host = host.to_ascii_lowercase();
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        found
            .entry(host.clone())
            .or_insert_with(|| self.look_for(&host))
            .clone()
    }

    fn look_for(&self, host: &str) -> Option<(Credential, TokenSource)> {
        let var = |name: &str| filled((self.lookup)(name));
        let names = |value: Option<String>| value.is_some_and(|value| same_host(&value, host));
        let gitlab_host = var("GITLAB_HOST").or_else(|| Some(GITLAB_COM_HOST.to_string()));
        if names(gitlab_host)
            && let Some(token) = var("GITLAB_TOKEN")
        {
            return Some((bearer(&token), TokenSource::GitLabToken));
        }
        // The bare host name is the CI's instance only on the default port:
        // `gitlab.example.com` is not `gitlab.example.com:8443`.
        let ci_host = var("CI_SERVER_HOST");
        let ci_port = var("CI_SERVER_PORT");
        let ci_with_port = (ci_host.clone())
            .zip(ci_port.clone())
            .map(|(h, p)| format!("{h}:{p}"));
        let bare = ci_host.filter(|_| ci_port.as_deref().is_none_or(|port| port == "443"));
        if (names(bare) || names(ci_with_port))
            && let Some(token) = var("CI_JOB_TOKEN")
        {
            let credential = Credential {
                header: "JOB-TOKEN",
                value: token,
            };
            return Some((credential, TokenSource::CiJobToken));
        }
        let token = filled((self.glab)(host))?;
        Some((bearer(&token), TokenSource::GlabToken))
    }

    /// A GET of `url`, with the token of its host; a redirect off that host
    /// does not take the token along (see [`get_with_credential`]).
    fn send(&self, client: &Client, url: &str) -> reqwest::Result<Response> {
        let mut headers = HeaderMap::new();
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static(concat!("lvpm/", env!("CARGO_PKG_VERSION"))),
        );
        match self.token(host_of(url)) {
            Some((credential, _)) => {
                get_with_credential(url, &headers, &credential, REQUEST_TIMEOUT)
            }
            None => (client.get(url).headers(headers))
                .timeout(REQUEST_TIMEOUT)
                .send(),
        }
    }

    /// One API call: the body and the headers, or the fault its status is.
    fn get(&self, client: &Client, url: &str) -> Result<(Vec<u8>, HeaderMap), GitHostFault> {
        let response = self
            .send(client, url)
            .map_err(|error| unreadable(error.to_string()))?;
        let (status, headers) = (response.status(), response.headers().clone());
        let mut body = Vec::new();
        response
            .take(MAX_BODY_BYTES + 1)
            .read_to_end(&mut body)
            .map_err(|error| unreadable(error.to_string()))?;
        if body.len() as u64 > MAX_BODY_BYTES {
            return Err(unreadable(format!(
                "a response of more than {MAX_BODY_BYTES} bytes"
            )));
        }
        if !status.is_success() {
            let source = self.token(host_of(url)).map(|(_, source)| source);
            return Err(failure(status, &headers, &body, source, unix_now()));
        }
        Ok((body, headers))
    }

    /// The project `key` (its id, or its path, encoded) names on `base`.
    fn project(&self, client: &Client, base: &str, key: &str) -> Result<Project, GitHostFault> {
        let (body, _) = self.get(client, &format!("{base}/api/v4/projects/{key}"))?;
        serde_json::from_slice(&body).map_err(|error| unreadable(error.to_string()))
    }

    /// Every release of `repo`, page after page.
    fn fetch_releases(
        &self,
        client: &Client,
        repo: &RepoRef,
    ) -> Result<Vec<Release>, GitHostFault> {
        let mut all = Vec::new();
        let mut page = 1;
        for _ in 0..MAX_PAGES {
            let url = format!("{}?per_page={PER_PAGE}&page={page}", releases_url(repo));
            let (body, headers) = self.get(client, &url)?;
            let releases: Vec<Release> =
                serde_json::from_slice(&body).map_err(|error| unreadable(error.to_string()))?;
            all.extend(releases);
            let next = headers
                .get("x-next-page")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<usize>().ok());
            match next {
                Some(next) if next > page => page = next,
                _ => return Ok(all),
            }
        }
        Err(unreadable(format!(
            "more than {MAX_PAGES} pages of releases"
        )))
    }
}

/// What `glab config get token --host <host>` prints: `None` when `glab` is not
/// installed, fails, prints nothing or takes longer than [`GLAB_TIMEOUT`].
pub fn glab_token(host: &str) -> Option<String> {
    crate::github::run_for_token(
        Command::new("glab").args(["config", "get", "token", "--host", host]),
        GLAB_TIMEOUT,
    )
}

fn bearer(token: &str) -> Credential {
    Credential {
        header: "Authorization",
        value: format!("Bearer {token}"),
    }
}

/// `value` trimmed, unless nothing is left.
fn filled(value: Option<String>) -> Option<String> {
    let value = value?.trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// Whether `named` (a host, or a URL as `GITLAB_HOST` may be written) is `host`.
fn same_host(named: &str, host: &str) -> bool {
    host_of(named.trim().trim_end_matches('/')).eq_ignore_ascii_case(host)
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

fn unreadable(cause: impl Into<String>) -> GitHostFault {
    GitHostFault::Unreadable {
        cause: cause.into(),
    }
}

/// The fault for a status that is not a success, at `now` (Unix seconds).
fn failure(
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
    token_source: Option<TokenSource>,
    now: i64,
) -> GitHostFault {
    let header = |name: &str| headers.get(name)?.to_str().ok();
    let host = GitHostKind::GitLab;
    match status.as_u16() {
        429 => {
            let reset =
                (header("ratelimit-reset").and_then(|value| value.parse().ok())).or_else(|| {
                    header("retry-after")
                        .and_then(|value| value.parse::<i64>().ok())
                        .map(|wait| now.saturating_add(wait))
                });
            GitHostFault::RateLimited {
                host,
                token_source,
                reset,
                now,
            }
        }
        401 if token_source.is_some() => GitHostFault::TokenRejected {
            host,
            token_source: token_source.expect("checked"),
        },
        401 | 403 => GitHostFault::Refused {
            host,
            message: (serde_json::from_slice::<serde_json::Value>(body).ok())
                .and_then(|value| value["message"].as_str().map(str::to_string))
                .unwrap_or_else(|| status.to_string()),
        },
        404 => GitHostFault::NotFound { host, token_source },
        other => unreadable(format!("HTTP {other}")),
    }
}

/// A project as the API answers it.
#[derive(Debug, Deserialize)]
struct Project {
    id: u64,
    path_with_namespace: String,
}

/// A release as the API sends it, and as the cache keeps it.
#[derive(Debug, Serialize, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    upcoming_release: bool,
    #[serde(default)]
    assets: Assets,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Assets {
    #[serde(default)]
    links: Vec<AssetLink>,
}

#[derive(Debug, Serialize, Deserialize)]
struct AssetLink {
    url: String,
}

/// `group/sub/project` as the API takes it in a path.
fn encoded(path: &str) -> String {
    path.replace('/', "%2F")
}

/// The first page of `repo`'s releases; also the cache key.
fn releases_url(repo: &RepoRef) -> String {
    format!(
        "{}/api/v4/projects/{}/releases",
        repo.base(),
        encoded(repo.path())
    )
}

/// How a link names its project.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ProjectKey {
    Id(u64),
    Path(String),
}

/// A release link lvpm reads: the file it is, where to download it, and the
/// project it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Link {
    file: String,
    download: String,
    project: ProjectKey,
}

/// `url` as a release file on `base` (`https://host[:port]`): an upload, by its
/// web or API route, a file of the generic package registry, or a release
/// permalink. `None` for anything else, a link to another host included.
fn parse_link(base: &str, url: &str) -> Option<Link> {
    let head = url.get(..base.len() + 1)?;
    if !head.eq_ignore_ascii_case(&format!("{base}/")) {
        return None;
    }
    let rest = &url[base.len() + 1..];
    if rest.contains(['%', '?', '#', '@', '\\']) || rest.chars().any(char::is_control) {
        return None;
    }
    // GitLab wrote some links with a doubled slash, and answers them.
    let parts: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
    if parts.iter().any(|part| matches!(*part, "." | "..")) {
        return None;
    }
    let api = |tail: &str| format!("{base}/api/v4/projects/{tail}");
    let id = |text: &str| text.parse::<u64>().ok();
    match parts.as_slice() {
        ["-", "project", project, "uploads", secret, file] => Some(Link {
            file: (*file).to_string(),
            download: api(&format!("{project}/uploads/{secret}/{file}")),
            project: ProjectKey::Id(id(project)?),
        }),
        ["api", "v4", "projects", project, "uploads", secret, file] => Some(Link {
            file: (*file).to_string(),
            download: api(&format!("{project}/uploads/{secret}/{file}")),
            project: key_of(project),
        }),
        [
            "api",
            "v4",
            "projects",
            project,
            "packages",
            "generic",
            package,
            version,
            file,
        ] => Some(Link {
            file: (*file).to_string(),
            download: api(&format!(
                "{project}/packages/generic/{package}/{version}/{file}"
            )),
            project: key_of(project),
        }),
        ["-", ..] | ["api", ..] => None,
        _ => {
            // A project path has no `-` segment: `-/releases/.../uploads/...`
            // is a permalink's file path, not an upload.
            if let Some(at) = parts.iter().position(|part| *part == "uploads")
                && at >= 2
                && parts.len() == at + 3
                && !parts[..at].contains(&"-")
            {
                let path = parts[..at].join("/");
                let (secret, file) = (parts[at + 1], parts[at + 2]);
                return Some(Link {
                    file: file.to_string(),
                    download: api(&format!("{}/uploads/{secret}/{file}", encoded(&path))),
                    project: ProjectKey::Path(path),
                });
            }
            let at = parts
                .windows(2)
                .position(|pair| pair == ["-", "releases"])?;
            let path = parts[..at].join("/");
            let after = &parts[at + 2..];
            // `<tag>/downloads/<filepath…>`
            if at < 2 || after.len() < 3 || after[1] != "downloads" {
                return None;
            }
            Some(Link {
                file: after.last()?.to_string(),
                download: format!("{base}/{}", parts.join("/")),
                project: ProjectKey::Path(path),
            })
        }
    }
}

/// A project key as an API path writes it: an id, or an encoded path.
fn key_of(text: &str) -> ProjectKey {
    match text.parse::<u64>() {
        Ok(id) => ProjectKey::Id(id),
        Err(_) => ProjectKey::Path(text.replace("%2F", "/").replace("%2f", "/")),
    }
}

/// What the cache holds under `key`; an answer that cannot be read is a miss.
fn cached_body(cache: &Cache, key: &str) -> Result<Option<Option<Vec<u8>>>> {
    let Some(state) = cache.state(key)? else {
        return Ok(None);
    };
    let Some(sha256) = state.sha256 else {
        return Ok((state.resolved_url.as_deref() == Some(NOT_LISTED)).then_some(None));
    };
    Ok(cache.load(&sha256)?.map(Some))
}

fn record(cache: &Cache, key: &str, base: &str, body: Option<&[u8]>) -> Result<()> {
    let state = match body {
        Some(body) => SourceState {
            sha256: Some(cache.store(body)?),
            ..SourceState::default()
        },
        None => SourceState {
            resolved_url: Some(NOT_LISTED.to_string()),
            ..SourceState::default()
        },
    };
    cache.record(key, CACHE_KIND, base, &state)
}

/// The files of `name` in `releases` of `repo`.
fn package_files(
    name: &str,
    repo: &RepoRef,
    releases: &[Release],
    from_cache: bool,
) -> Result<Listing, GitHostError> {
    let fail = |fault| GitHostError {
        name: name.to_string(),
        repo: Box::new(repo.clone()),
        fault,
    };
    let (mut files, mut skipped, mut foreign) = (Vec::new(), 0, 0);
    for release in releases {
        if release.upcoming_release {
            skipped += 1;
            continue;
        }
        let mut links = Vec::new();
        for link in &release.assets.links {
            match parse_link(repo.base(), &link.url) {
                Some(link) => links.push(link),
                // A same-host link in a form lvpm does not read is no other host's.
                None if !host_of(&link.url).eq_ignore_ascii_case(repo.host()) => foreign += 1,
                None => {}
            }
        }
        let names: Vec<&str> = links.iter().map(|link| link.file.as_str()).collect();
        if let Some((at, version)) = release_file::choose(&names, name) {
            files.push(ReleaseFile {
                version: Version::parse(version),
                url: links[at].download.clone(),
                tag: release.tag_name.clone(),
                file: links[at].file.clone(),
            });
        }
    }
    let mut seen: BTreeMap<&Version, &str> = BTreeMap::new();
    for file in &files {
        if let Some(first_tag) = seen.insert(&file.version, &file.tag) {
            return Err(fail(GitHostFault::TwoReleases {
                version: file.version.raw.clone(),
                first_tag: first_tag.to_string(),
                second_tag: file.tag.clone(),
            }));
        }
    }
    // Links elsewhere are named only when nothing here was read.
    let foreign = if files.is_empty() { foreign } else { 0 };
    Ok(Listing {
        files,
        skipped,
        foreign,
        from_cache,
    })
}

impl GitHost for GitLab {
    fn releases(
        &self,
        cache: &Cache,
        client: &Client,
        repo: &RepoRef,
        name: &str,
        refresh: bool,
    ) -> Result<Listing> {
        let key = releases_url(repo);
        if !refresh
            && let Some(Some(body)) = cached_body(cache, &key)?
            && let Ok(cached) = serde_json::from_slice::<Vec<Release>>(&body)
            && let Ok(found) = package_files(name, repo, &cached, true)
        {
            return Ok(found);
        }
        let all = self
            .fetch_releases(client, repo)
            .map_err(|fault| GitHostError {
                name: name.to_string(),
                repo: Box::new(repo.clone()),
                fault,
            })?;
        record(cache, &key, repo.base(), Some(&serde_json::to_vec(&all)?))?;
        Ok(package_files(name, repo, &all, false)?)
    }

    fn read_file(
        &self,
        cache: &Cache,
        client: &Client,
        repo: &RepoRef,
        path: &str,
        refresh: bool,
        limit: u64,
    ) -> Result<Option<String>> {
        let url = format!(
            "{}/api/v4/projects/{}/repository/files/{}/raw?ref=HEAD",
            repo.base(),
            encoded(repo.path()),
            encoded(path)
        );
        let body = match (refresh, cached_body(cache, &url)?) {
            (false, Some(answer)) => answer,
            _ => {
                let answer = match self.get(client, &url) {
                    Ok((body, _)) => Some(body),
                    Err(GitHostFault::NotFound { .. }) => None,
                    Err(GitHostFault::Unreadable { cause }) => return Err(anyhow!(cause)),
                    Err(fault) => return Err(fault.into()),
                };
                record(cache, &url, repo.base(), answer.as_deref())?;
                answer
            }
        };
        let Some(body) = body else {
            return Ok(None);
        };
        if body.len() as u64 > limit {
            return Err(anyhow!("{path} is more than {limit} bytes"));
        }
        Ok(Some(
            String::from_utf8(body).map_err(|_| anyhow!("{path} is not text"))?,
        ))
    }

    fn repo_visible(&self, client: &Client, repo: &RepoRef) -> Result<(), GitHostFault> {
        self.project(client, repo.base(), &encoded(repo.path()))
            .map(|_| ())
    }

    fn is_release_file(&self, client: &Client, url: &str, publisher: &RepoRef) -> bool {
        let Some(link) = parse_link(publisher.base(), url) else {
            return false;
        };
        if link.project == ProjectKey::Path(publisher.path().to_string()) {
            return true;
        }
        // Another spelling of the project: its id, or a path it had before a move.
        let base = publisher.base();
        let Ok(owner) = self.project(client, base, &encoded(publisher.path())) else {
            return false;
        };
        match link.project {
            ProjectKey::Id(id) => id == owner.id,
            ProjectKey::Path(path) if path.eq_ignore_ascii_case(&owner.path_with_namespace) => true,
            ProjectKey::Path(path) => (self.project(client, base, &encoded(&path)))
                .is_ok_and(|linked| linked.id == owner.id),
        }
    }

    fn download(&self, url: &str) -> (String, Option<Credential>) {
        let base_end = url
            .find("://")
            .and_then(|at| url[at + 3..].find('/').map(|slash| at + 3 + slash))
            .unwrap_or(url.len());
        let download =
            parse_link(&url[..base_end], url).map_or(url.to_string(), |link| link.download);
        let credential = self
            .token(host_of(&download))
            .map(|(credential, _)| credential);
        (download, credential)
    }

    fn download_error(&self, error: anyhow::Error, name: &str, repo: &RepoRef) -> anyhow::Error {
        let fault = if let Some(rejected) = error.downcast_ref::<Rejected>() {
            let source = self.token(repo.host()).map(|(_, source)| source);
            failure(rejected.status, &rejected.headers, b"", source, unix_now())
        } else if let Some(sent) = error.downcast_ref::<reqwest::Error>() {
            // A redirect's signed storage URL is a grant: keep its query out.
            unreadable(crate::github::without_query(format!("{error:#}"), sent))
        } else {
            return error;
        };
        GitHostError {
            name: name.to_string(),
            repo: Box::new(repo.clone()),
            fault,
        }
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "https://gitlab.com";

    #[test]
    fn the_link_forms_gitlab_writes_are_release_files() {
        let upload = parse_link(
            BASE,
            "https://gitlab.com/-/project/64291770/uploads/aab8/pkg-1.0.vip",
        )
        .unwrap();
        assert_eq!(upload.file, "pkg-1.0.vip");
        assert_eq!(
            upload.download,
            "https://gitlab.com/api/v4/projects/64291770/uploads/aab8/pkg-1.0.vip"
        );
        assert_eq!(upload.project, ProjectKey::Id(64291770));

        let legacy = parse_link(
            BASE,
            "https://gitlab.com/felipe_public/qd-vian-git//uploads/925d/pkg-0.1.vip",
        )
        .unwrap();
        assert_eq!(
            legacy.download,
            "https://gitlab.com/api/v4/projects/felipe_public%2Fqd-vian-git/uploads/925d/pkg-0.1.vip"
        );
        assert_eq!(
            legacy.project,
            ProjectKey::Path("felipe_public/qd-vian-git".into())
        );

        let generic = parse_link(BASE, "https://gitlab.com/api/v4/projects/25392883/packages/generic/cli/1.0.0/cli-1.0.0.nipkg").unwrap();
        assert_eq!(generic.file, "cli-1.0.0.nipkg");
        assert_eq!(generic.project, ProjectKey::Id(25392883));

        let permalink = parse_link(
            BASE,
            "https://gitlab.com/a/b/-/releases/v1/downloads/bin/pkg-1.vip",
        )
        .unwrap();
        assert_eq!(permalink.file, "pkg-1.vip");
        assert_eq!(permalink.project, ProjectKey::Path("a/b".into()));

        // A permalink whose file path starts `uploads/` is still a permalink.
        let under_uploads = parse_link(
            BASE,
            "https://gitlab.com/a/b/-/releases/v1/downloads/uploads/s/pkg-1.vip",
        )
        .unwrap();
        assert_eq!(under_uploads.project, ProjectKey::Path("a/b".into()));
        assert!(under_uploads.download.contains("/-/releases/v1/downloads/"));
    }

    #[test]
    fn other_links_are_not_release_files() {
        for url in [
            "https://files.example.com/pkg-1.vip",
            "http://gitlab.com/-/project/1/uploads/s/pkg-1.vip",
            "https://gitlab.com.evil.example/-/project/1/uploads/s/pkg-1.vip",
            "https://gitlab.com/a/b/-/package_files/29218825/download",
            "https://gitlab.com/-/project/1/uploads/s/pkg-1.vip?x=1",
            "https://gitlab.com/-/project/1/uploads/s/pkg%2F1.vip",
            "https://gitlab.com/a/../b/uploads/s/pkg-1.vip",
            "https://gitlab.com/b/uploads/s/pkg-1.vip",
        ] {
            assert_eq!(parse_link(BASE, url), None, "{url}");
        }
    }

    #[test]
    fn a_token_goes_to_its_own_host() {
        let vars = |name: &str| match name {
            "GITLAB_TOKEN" => Some("t1".to_string()),
            "GITLAB_HOST" => Some("https://gitlab.example.com/".to_string()),
            "CI_JOB_TOKEN" => Some("job".to_string()),
            "CI_SERVER_HOST" => Some("ci.example.com".to_string()),
            _ => None,
        };
        let lab = GitLab::from_lookup(vars, |host| {
            (host == "glab.example.com").then(|| "g".to_string())
        });
        let header = |host: &str| lab.token(host).map(|(c, s)| (c.header, c.value, s));
        assert_eq!(
            header("gitlab.example.com"),
            Some((
                "Authorization",
                "Bearer t1".into(),
                TokenSource::GitLabToken
            ))
        );
        assert_eq!(
            header("ci.example.com"),
            Some(("JOB-TOKEN", "job".into(), TokenSource::CiJobToken))
        );
        assert_eq!(
            header("glab.example.com"),
            Some(("Authorization", "Bearer g".into(), TokenSource::GlabToken))
        );
        assert_eq!(header("gitlab.com"), None);
    }

    #[test]
    fn the_job_token_on_another_port_is_not_the_bare_hosts() {
        let vars = |name: &str| match name {
            "CI_JOB_TOKEN" => Some("job".to_string()),
            "CI_SERVER_HOST" => Some("ci.example.com".to_string()),
            "CI_SERVER_PORT" => Some("8443".to_string()),
            _ => None,
        };
        let lab = GitLab::from_lookup(vars, |_| None);
        assert_eq!(lab.token("ci.example.com"), None);
        let (credential, source) = lab.token("ci.example.com:8443").unwrap();
        assert_eq!(
            (credential.header, source),
            ("JOB-TOKEN", TokenSource::CiJobToken)
        );
    }

    #[test]
    fn gitlab_token_without_gitlab_host_is_for_gitlab_dot_com() {
        let lab = GitLab::from_lookup(
            |name| (name == "GITLAB_TOKEN").then(|| "t".to_string()),
            |_| None,
        );
        assert!(lab.token("gitlab.com").is_some());
        assert!(lab.token("gitlab.example.com").is_none());
    }
}
