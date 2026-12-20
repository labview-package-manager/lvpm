//! A loopback HTTP server standing in for a GitLab instance: its REST API
//! (`/api/v4`) and the web routes a release's links point at.
//!
//! It serves, for the projects a test registers:
//!
//! - `GET /api/v4/projects/{id or encoded path}`: the project, by its id, its
//!   path or one of its old paths (GitLab keeps answering a moved project's old
//!   path);
//! - `GET /api/v4/projects/{project}/releases`, paged by `per_page` and `page`
//!   with `X-Next-Page`, each release with its `assets.links`;
//! - `GET /api/v4/projects/{project}/repository/files/{encoded path}/raw?ref=`;
//! - `GET /api/v4/projects/{id}/uploads/{secret}/{file}` and the web routes of
//!   an upload, `/-/project/{id}/uploads/{secret}/{file}` and
//!   `/{path}/uploads/{secret}/{file}`, the latter answering 301 from an old path;
//! - `GET /api/v4/projects/{id}/packages/generic/{package}/{version}/{file}`;
//! - `GET /{path}/-/releases/{tag}/downloads/{filepath}`, a 302 to the link's
//!   own URL, as GitLab answers a release permalink.
//!
//! A link's URL is written with the host the listing was asked on (the
//! request's `Host`), so a test that reaches the fake as `127.0.0.1:port` and
//! as `localhost:port` sees two hosts.
//!
//! A private project answers only a caller with [`PRIVATE_TOKEN`] (as
//! `Authorization: Bearer` or `PRIVATE-TOKEN`) or [`JOB_TOKEN`] (as
//! `JOB-TOKEN`), on its API routes; without one it is a 404, as on GitLab, and
//! with another token a 401. Its web routes answer 404 to everyone: what lvpm
//! downloads of a private project goes through the API.
//!
//! Every request is logged with the headers that carry a token, so a test can
//! say which host got which token.

use crate::http::{Request, accept, accept_loop, response, shut_down};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

/// The one personal token a private project accepts.
pub const PRIVATE_TOKEN: &str = "glpat-s3cret";
/// The one CI job token a private project accepts.
pub const JOB_TOKEN: &str = "glcbt-job";
/// The second name the fake answers on: `localhost`, beside `127.0.0.1`.
pub const OTHER_HOST: &str = "localhost";
const API: &str = "/api/v4/projects/";
const DEFAULT_PER_PAGE: usize = 20;
const MAX_PER_PAGE: usize = 100;
const FIRST_PROJECT_ID: u64 = 100;

/// Where a link of a release points, as a test describes it.
#[derive(Debug, Clone)]
pub enum FakeLink {
    /// A project upload, linked by its newer web route
    /// `/-/project/{id}/uploads/{secret}/{file}`.
    Upload { file: String, bytes: Vec<u8> },
    /// A project upload, linked by its older web route
    /// `/{path}/uploads/{secret}/{file}`; `path` is the project path the link
    /// was written with, which may be an old one.
    LegacyUpload {
        path: String,
        file: String,
        bytes: Vec<u8>,
    },
    /// A file of the project's generic package registry.
    Generic {
        package: String,
        version: String,
        file: String,
        bytes: Vec<u8>,
    },
    /// A URL the fake does not serve, on any host.
    External { url: String },
}

/// One link of a release: its label (`name`), where it points, and the
/// `filepath` that makes it a release permalink.
#[derive(Debug, Clone)]
pub struct FakeAssetLink {
    pub name: String,
    pub target: FakeLink,
    pub filepath: Option<String>,
}

/// A release as a test describes it.
#[derive(Debug, Clone)]
pub struct FakeGitLabRelease {
    tag: String,
    description: String,
    upcoming: bool,
    links: Vec<FakeAssetLink>,
}

impl FakeGitLabRelease {
    pub fn new(tag: &str) -> FakeGitLabRelease {
        FakeGitLabRelease {
            tag: tag.to_string(),
            description: String::new(),
            upcoming: false,
            links: Vec::new(),
        }
    }

    /// A link labelled `name` to `target`.
    pub fn link(mut self, name: &str, target: FakeLink) -> FakeGitLabRelease {
        self.links.push(FakeAssetLink {
            name: name.to_string(),
            target,
            filepath: None,
        });
        self
    }

    /// A link with a `filepath`: its `direct_asset_url` is the permalink.
    pub fn permalink(mut self, name: &str, filepath: &str, target: FakeLink) -> FakeGitLabRelease {
        self.links.push(FakeAssetLink {
            name: name.to_string(),
            target,
            filepath: Some(filepath.to_string()),
        });
        self
    }

    /// The release notes: markdown, which may link uploads as text.
    pub fn description(mut self, text: &str) -> FakeGitLabRelease {
        self.description = text.to_string();
        self
    }

    /// A release whose `released_at` is in the future.
    pub fn upcoming(mut self) -> FakeGitLabRelease {
        self.upcoming = true;
        self
    }
}

/// One request the fake received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitLabRequest {
    /// The path as sent, without its query.
    pub path: String,
    pub host: Option<String>,
    pub authorization: Option<String>,
    pub private_token: Option<String>,
    pub job_token: Option<String>,
}

impl GitLabRequest {
    /// Whether any header of the request carries a token.
    pub fn has_token(&self) -> bool {
        self.authorization.is_some() || self.private_token.is_some() || self.job_token.is_some()
    }

    /// Whether `token` is in any header of the request.
    pub fn carries(&self, token: &str) -> bool {
        [&self.authorization, &self.private_token, &self.job_token]
            .into_iter()
            .flatten()
            .any(|value| value.contains(token))
    }
}

#[derive(Debug)]
struct Release {
    tag: String,
    description: String,
    upcoming: bool,
    links: Vec<FakeAssetLink>,
}

#[derive(Debug)]
struct Project {
    id: u64,
    path: String,
    old_paths: Vec<String>,
    private: bool,
    releases: Vec<Release>,
    files: BTreeMap<String, Vec<u8>>,
    /// Upload bytes by `(secret, file)`.
    uploads: BTreeMap<(String, String), Vec<u8>>,
    /// Generic package bytes by `(package, version, file)`.
    generic: BTreeMap<(String, String, String), Vec<u8>>,
}

#[derive(Debug, Default)]
struct State {
    projects: Vec<Project>,
    /// Unix seconds: from now on every API request answers 429 until then.
    rate_limited_until: Option<u64>,
    /// Whether API downloads answer 302 to the other host name, as an
    /// instance with object storage sends them to the storage host.
    object_storage: bool,
    uploads_issued: u64,
    log: Vec<GitLabRequest>,
}

impl State {
    fn project_mut(&mut self, path: &str) -> &mut Project {
        if let Some(index) = self.find(path) {
            return &mut self.projects[index];
        }
        let id = FIRST_PROJECT_ID + self.projects.len() as u64;
        self.projects.push(Project {
            id,
            path: path.to_string(),
            old_paths: Vec::new(),
            private: false,
            releases: Vec::new(),
            files: BTreeMap::new(),
            uploads: BTreeMap::new(),
            generic: BTreeMap::new(),
        });
        self.projects.last_mut().expect("just pushed")
    }

    /// The project a path, an old path or an id names, matched without case.
    fn find(&self, key: &str) -> Option<usize> {
        let by_id = key.parse::<u64>().ok();
        self.projects.iter().position(|p| {
            Some(p.id) == by_id
                || p.path.eq_ignore_ascii_case(key)
                || p.old_paths.iter().any(|old| old.eq_ignore_ascii_case(key))
        })
    }

    fn add_release(&mut self, path: &str, release: FakeGitLabRelease) {
        let mut secrets = Vec::new();
        for link in &release.links {
            let secret = match &link.target {
                FakeLink::Upload { .. } | FakeLink::LegacyUpload { .. } => {
                    self.uploads_issued += 1;
                    format!("{:032x}", self.uploads_issued)
                }
                _ => String::new(),
            };
            secrets.push(secret);
        }
        let project = self.project_mut(path);
        let mut links = Vec::new();
        for (mut link, secret) in release.links.into_iter().zip(secrets) {
            match &mut link.target {
                FakeLink::Upload { file, bytes } | FakeLink::LegacyUpload { file, bytes, .. } => {
                    project
                        .uploads
                        .insert((secret.clone(), file.clone()), bytes.clone());
                    // The secret rides in the file name's place until the link
                    // is written out: `secret/file`.
                    *file = format!("{secret}/{file}");
                }
                FakeLink::Generic {
                    package,
                    version,
                    file,
                    bytes,
                } => {
                    project.generic.insert(
                        (package.clone(), version.clone(), file.clone()),
                        bytes.clone(),
                    );
                }
                FakeLink::External { .. } => {}
            }
            links.push(link);
        }
        project.releases.push(Release {
            tag: release.tag,
            description: release.description,
            upcoming: release.upcoming,
            links,
        });
    }
}

#[derive(Debug)]
pub struct GitLabFake {
    addr: SocketAddr,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl GitLabFake {
    /// Start an empty instance on an ephemeral loopback port.
    pub fn start() -> GitLabFake {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a loopback port");
        let addr = listener.local_addr().expect("bound address");
        let state = Arc::new(Mutex::new(State::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (state, stop) = (state.clone(), stop.clone());
            std::thread::spawn(move || {
                accept_loop(listener, &stop, |stream| {
                    handle(stream, &state).ok();
                })
            })
        };
        GitLabFake {
            addr,
            state,
            stop,
            thread: Some(thread),
        }
    }

    /// `http://127.0.0.1:port`: the instance's address, as a manifest names it.
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// `http://localhost:port`: the same server under another host name.
    pub fn other_base_url(&self) -> String {
        format!("http://{OTHER_HOST}:{}", self.addr.port())
    }

    /// `127.0.0.1:port`, as `GITLAB_HOST` or `CI_SERVER_HOST` names it.
    pub fn host(&self) -> String {
        self.addr.to_string()
    }

    /// `localhost:port`.
    pub fn other_host(&self) -> String {
        format!("{OTHER_HOST}:{}", self.addr.port())
    }

    /// Make sure `path` exists, with no releases, and give its id.
    pub fn add_project(&self, path: &str) -> u64 {
        lock(&self.state).project_mut(path).id
    }

    /// Add `release` to the project at `path`, after the ones it has (newest first).
    pub fn add_release(&self, path: &str, release: FakeGitLabRelease) {
        lock(&self.state).add_release(path, release);
    }

    /// Serve `body` as the file `file` of the project's default branch.
    pub fn add_file(&self, path: &str, file: &str, body: &[u8]) {
        let mut state = lock(&self.state);
        state
            .project_mut(path)
            .files
            .insert(file.to_string(), body.to_vec());
    }

    /// From now on the project answers only the test tokens.
    pub fn make_private(&self, path: &str) {
        lock(&self.state).project_mut(path).private = true;
    }

    /// The project moved from `old`: `old` still names it, and its web routes
    /// answer 301 to the new path.
    pub fn moved_from(&self, path: &str, old: &str) {
        let mut state = lock(&self.state);
        state.project_mut(path).old_paths.push(old.to_string());
    }

    /// From now on the API's upload and generic package downloads answer 302
    /// to `/storage/...` on the other host name, as an instance with object
    /// storage sends them to a storage host.
    pub fn use_object_storage(&self) {
        lock(&self.state).object_storage = true;
    }

    /// From now on every API request answers 429 until `reset`, Unix seconds.
    pub fn limit_rate(&self, reset: u64) {
        lock(&self.state).rate_limited_until = Some(reset);
    }

    /// The URL the listing gives for the first link of `path`'s first
    /// release, asked on `127.0.0.1`.
    pub fn first_link_url(&self, path: &str) -> String {
        let state = lock(&self.state);
        let index = state.find(path).expect("a known project");
        let project = &state.projects[index];
        let link = (project.releases.first())
            .and_then(|release| release.links.first())
            .expect("a release with a link");
        link_url(project, link, &self.base_url())
    }

    pub fn requests(&self) -> Vec<GitLabRequest> {
        lock(&self.state).log.clone()
    }

    pub fn clear_requests(&self) {
        lock(&self.state).log.clear();
    }
}

impl Drop for GitLabFake {
    fn drop(&mut self) {
        shut_down(self.addr, &self.stop, self.thread.take());
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Who a request says it is.
enum Caller {
    Anonymous,
    Accepted,
    Rejected,
}

fn caller(request: &Request) -> Caller {
    let bearer = request
        .header("authorization")
        .map(|value| value.strip_prefix("Bearer ").unwrap_or(value).to_string());
    let tokens: Vec<String> = [
        bearer,
        request.header("private-token").map(str::to_string),
        request.header("job-token").map(str::to_string),
    ]
    .into_iter()
    .flatten()
    .collect();
    if tokens.is_empty() {
        Caller::Anonymous
    } else if tokens
        .iter()
        .any(|token| token == PRIVATE_TOKEN || token == JOB_TOKEN)
    {
        Caller::Accepted
    } else {
        Caller::Rejected
    }
}

fn handle(mut stream: TcpStream, state: &Mutex<State>) -> std::io::Result<()> {
    let request = accept(&mut stream)?;
    let (path, query) = match request.path.split_once('?') {
        Some((path, query)) => (path.to_string(), query.to_string()),
        None => (request.path.clone(), String::new()),
    };
    let host = request
        .header("host")
        .map(str::to_string)
        .unwrap_or_default();
    let mut state = lock(state);
    state.log.push(GitLabRequest {
        path: path.clone(),
        host: request.header("host").map(str::to_string),
        authorization: request.header("authorization").map(str::to_string),
        private_token: request.header("private-token").map(str::to_string),
        job_token: request.header("job-token").map(str::to_string),
    });
    let reply = if request.method != "GET" {
        json_reply(
            "405 Method Not Allowed",
            &[],
            &message("405 Method Not Allowed"),
        )
    } else if let Some(rest) = path.strip_prefix(API) {
        match state.rate_limited_until {
            Some(reset) => {
                let reset = reset.to_string();
                json_reply(
                    "429 Too Many Requests",
                    &[
                        ("RateLimit-Remaining", "0"),
                        ("RateLimit-Reset", &reset),
                        ("Retry-After", "60"),
                    ],
                    &message("Retry later"),
                )
            }
            None => api(&state, &request, &host, rest, &query),
        }
    } else {
        web(&state, &path)
    };
    drop(state);
    stream.write_all(&reply)
}

/// An API route: `rest` is what follows `/api/v4/projects/`.
fn api(state: &State, request: &Request, host: &str, rest: &str, query: &str) -> Vec<u8> {
    let (key, tail) = rest.split_once('/').unwrap_or((rest, ""));
    let key = percent_decode(key);
    let Some(index) = state.find(&key) else {
        return not_found("404 Project Not Found");
    };
    let project = &state.projects[index];
    if project.private {
        match caller(request) {
            Caller::Anonymous => return not_found("404 Project Not Found"),
            Caller::Rejected => {
                return json_reply("401 Unauthorized", &[], &message("401 Unauthorized"));
            }
            Caller::Accepted => {}
        }
    }
    let web = format!("http://{host}");
    let segments: Vec<&str> = tail.split('/').collect();
    match segments.as_slice() {
        [""] => json_reply("200 OK", &[], &project_json(project, &web)),
        ["releases"] => releases(project, &web, query),
        ["repository", "files", file, "raw"] => match project.files.get(&percent_decode(file)) {
            Some(body) => response("200 OK", &[("Content-Type", "text/plain")], body),
            None => not_found("404 File Not Found"),
        },
        ["uploads", secret, file] if state.object_storage => {
            to_storage(host, &format!("{}/uploads/{secret}/{file}", project.id))
        }
        ["packages", "generic", package, version, file] if state.object_storage => to_storage(
            host,
            &format!("{}/generic/{package}/{version}/{file}", project.id),
        ),
        ["uploads", secret, file] => {
            match project
                .uploads
                .get(&((*secret).to_string(), percent_decode(file)))
            {
                Some(bytes) => octets(bytes),
                None => not_found("404 Not found"),
            }
        }
        ["packages", "generic", package, version, file] => {
            let key = (
                (*package).to_string(),
                (*version).to_string(),
                percent_decode(file),
            );
            match project.generic.get(&key) {
                Some(bytes) => octets(bytes),
                None => not_found("404 Not found"),
            }
        }
        _ => not_found("404 Not Found"),
    }
}

/// A 302 from `host` to `/storage/{rest}` on the other host name.
fn to_storage(host: &str, rest: &str) -> Vec<u8> {
    let port = host.rsplit_once(':').map_or("", |(_, port)| port);
    let other = match host.starts_with("127.0.0.1") {
        true => format!("localhost:{port}"),
        false => format!("127.0.0.1:{port}"),
    };
    let location = format!("http://{other}/storage/{rest}");
    response("302 Found", &[("Location", &location)], b"")
}

/// A file object storage serves: `{id}/uploads/{secret}/{file}` or
/// `{id}/generic/{package}/{version}/{file}`. It asks for no token.
fn storage(state: &State, rest: &str) -> Vec<u8> {
    let parts: Vec<&str> = rest.split('/').collect();
    let found = match parts.as_slice() {
        [id, "uploads", secret, file] => (state.find(id)).and_then(|index| {
            state.projects[index]
                .uploads
                .get(&((*secret).to_string(), percent_decode(file)))
        }),
        [id, "generic", package, version, file] => (state.find(id)).and_then(|index| {
            state.projects[index].generic.get(&(
                (*package).to_string(),
                (*version).to_string(),
                percent_decode(file),
            ))
        }),
        _ => None,
    };
    found.map_or_else(|| not_found("404 Not found"), |bytes| octets(bytes))
}

/// A web route: an upload by either of its paths, or a release permalink.
fn web(state: &State, path: &str) -> Vec<u8> {
    if let Some(rest) = path.strip_prefix("/storage/") {
        return storage(state, rest);
    }
    if let Some(rest) = path.strip_prefix("/-/project/") {
        let parts: Vec<&str> = rest.split('/').collect();
        if let [id, "uploads", secret, file] = parts.as_slice()
            && let Some(index) = state.find(id)
        {
            let project = &state.projects[index];
            if !project.private
                && let Some(bytes) = project
                    .uploads
                    .get(&((*secret).to_string(), percent_decode(file)))
            {
                return octets(bytes);
            }
        }
        return not_found("404 Not Found");
    }
    if let Some((project_path, rest)) = path.trim_start_matches('/').split_once("/uploads/")
        && let Some(index) = state.find(project_path)
    {
        let project = &state.projects[index];
        if !project.path.eq_ignore_ascii_case(project_path) {
            let location = format!("/{}/uploads/{rest}", project.path);
            return response("301 Moved Permanently", &[("Location", &location)], b"");
        }
        if let Some((secret, file)) = rest.split_once('/')
            && !project.private
            && let Some(bytes) = project
                .uploads
                .get(&(secret.to_string(), percent_decode(file)))
        {
            return octets(bytes);
        }
        return not_found("404 Not Found");
    }
    if let Some((project_path, rest)) = path.trim_start_matches('/').split_once("/-/releases/")
        && let Some((tag, filepath)) = rest.split_once("/downloads")
        && let Some(index) = state.find(project_path)
    {
        let project = &state.projects[index];
        let link = (project.releases.iter())
            .filter(|release| release.tag == tag)
            .flat_map(|release| &release.links)
            .find(|link| link.filepath.as_deref() == Some(filepath));
        if let Some(link) = link
            && !project.private
        {
            // The permalink redirects to the link's own URL, on the same host
            // the fake was asked on: a relative Location keeps it.
            let location = link_url(project, link, "");
            return response("302 Found", &[("Location", &location)], b"");
        }
        return not_found("404 Not Found");
    }
    not_found("404 Not Found")
}

fn project_json(project: &Project, web: &str) -> Value {
    json!({
        "id": project.id,
        "path_with_namespace": project.path,
        "default_branch": "main",
        "web_url": format!("{web}/{}", project.path),
        "visibility": if project.private { "private" } else { "public" },
    })
}

fn releases(project: &Project, web: &str, query: &str) -> Vec<u8> {
    let param = |name: &str| {
        query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value.parse::<usize>().ok())
    };
    let per_page = param("per_page")
        .unwrap_or(DEFAULT_PER_PAGE)
        .clamp(1, MAX_PER_PAGE);
    let page = param("page").unwrap_or(1).max(1);
    let all: Vec<Value> = (project.releases.iter())
        .map(|release| release_json(project, release, web))
        .collect();
    let shown: Vec<Value> = all
        .iter()
        .skip((page - 1) * per_page)
        .take(per_page)
        .cloned()
        .collect();
    let next = if page * per_page < all.len() {
        (page + 1).to_string()
    } else {
        String::new()
    };
    json_reply(
        "200 OK",
        &[("X-Next-Page", &next), ("X-Page", &page.to_string())],
        &Value::Array(shown),
    )
}

fn release_json(project: &Project, release: &Release, web: &str) -> Value {
    let links: Vec<Value> = (release.links.iter().enumerate())
        .map(|(index, link)| {
            let url = link_url(project, link, web);
            let direct = match &link.filepath {
                Some(filepath) => format!(
                    "{web}/{}/-/releases/{}/downloads{filepath}",
                    project.path, release.tag
                ),
                None => url.clone(),
            };
            json!({
                "id": index + 1,
                "name": link.name,
                "url": url,
                "direct_asset_url": direct,
                "link_type": "package",
            })
        })
        .collect();
    json!({
        "tag_name": release.tag,
        "name": release.tag,
        "description": release.description,
        "upcoming_release": release.upcoming,
        "assets": {
            "count": links.len() + 1,
            "sources": [{
                "format": "zip",
                "url": format!("{web}/{}/-/archive/{tag}/{tag}.zip", project.path, tag = release.tag),
            }],
            "links": links,
        },
    })
}

/// The URL a link points at, on `web` (`http://host:port`, or empty for a
/// path the server's own host serves).
fn link_url(project: &Project, link: &FakeAssetLink, web: &str) -> String {
    match &link.target {
        FakeLink::Upload { file, .. } => format!("{web}/-/project/{}/uploads/{file}", project.id),
        FakeLink::LegacyUpload { path, file, .. } => format!("{web}/{path}/uploads/{file}"),
        FakeLink::Generic {
            package,
            version,
            file,
            ..
        } => format!(
            "{web}{API}{}/packages/generic/{package}/{version}/{file}",
            project.id
        ),
        FakeLink::External { url } => url.clone(),
    }
}

fn octets(bytes: &[u8]) -> Vec<u8> {
    response(
        "200 OK",
        &[("Content-Type", "application/octet-stream")],
        bytes,
    )
}

fn message(text: &str) -> Value {
    json!({ "message": text })
}

fn not_found(text: &str) -> Vec<u8> {
    json_reply("404 Not Found", &[], &message(text))
}

fn json_reply(status: &str, headers: &[(&str, &str)], body: &Value) -> Vec<u8> {
    let mut all = vec![("Content-Type", "application/json")];
    all.extend_from_slice(headers);
    response(status, &all, body.to_string().as_bytes())
}

/// `%XX` escapes decoded; anything else as it is.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&text[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::get_from;

    fn release_with_upload() -> FakeGitLabRelease {
        FakeGitLabRelease::new("v1.0").link(
            "VIPM Package (.vip)",
            FakeLink::Upload {
                file: "pkg-1.0.vip".into(),
                bytes: b"vip bytes".to_vec(),
            },
        )
    }

    #[test]
    fn a_release_lists_its_links_on_the_host_it_was_asked_on() {
        let fake = GitLabFake::start();
        let id = fake.add_project("acme/lv/motion");
        fake.add_release("acme/lv/motion", release_with_upload());
        let reply = get_from(
            fake.addr,
            "/api/v4/projects/acme%2Flv%2Fmotion/releases",
            "",
        );
        assert!(reply.status_line.contains("200"), "{}", reply.status_line);
        let body: Value = serde_json::from_slice(&reply.body).unwrap();
        let url = body[0]["assets"]["links"][0]["url"].as_str().unwrap();
        assert!(
            url.starts_with(&format!("http://test/-/project/{id}/uploads/")),
            "{url}"
        );
        assert!(url.ends_with("/pkg-1.0.vip"), "{url}");
    }

    #[test]
    fn an_upload_is_served_by_its_web_and_api_routes() {
        let fake = GitLabFake::start();
        let id = fake.add_project("acme/motion");
        fake.add_release("acme/motion", release_with_upload());
        let listing = get_from(fake.addr, &format!("/api/v4/projects/{id}/releases"), "");
        let body: Value = serde_json::from_slice(&listing.body).unwrap();
        let url = body[0]["assets"]["links"][0]["url"].as_str().unwrap();
        let web_path = url.strip_prefix("http://test").unwrap();
        assert_eq!(get_from(fake.addr, web_path, "").body, b"vip bytes");
        let api_path = web_path.replace("/-/project/", "/api/v4/projects/");
        assert_eq!(get_from(fake.addr, &api_path, "").body, b"vip bytes");
    }

    #[test]
    fn a_private_project_is_a_404_without_a_token_and_a_401_with_another() {
        let fake = GitLabFake::start();
        fake.add_project("acme/secret");
        fake.make_private("acme/secret");
        let path = "/api/v4/projects/acme%2Fsecret/releases";
        assert!(get_from(fake.addr, path, "").status_line.contains("404"));
        let wrong = "Authorization: Bearer nope\r\n";
        assert!(get_from(fake.addr, path, wrong).status_line.contains("401"));
        let right = format!("Authorization: Bearer {PRIVATE_TOKEN}\r\n");
        assert!(
            get_from(fake.addr, path, &right)
                .status_line
                .contains("200")
        );
        let job = format!("JOB-TOKEN: {JOB_TOKEN}\r\n");
        assert!(get_from(fake.addr, path, &job).status_line.contains("200"));
        assert!(fake.requests()[1].carries("nope"));
    }

    #[test]
    fn an_old_path_names_the_project_and_its_web_upload_moves() {
        let fake = GitLabFake::start();
        fake.add_project("acme/lv/motion");
        fake.moved_from("acme/lv/motion", "acme/motion");
        let release = FakeGitLabRelease::new("v1").link(
            "pkg",
            FakeLink::LegacyUpload {
                path: "acme/motion".into(),
                file: "pkg-1.vip".into(),
                bytes: b"x".to_vec(),
            },
        );
        fake.add_release("acme/lv/motion", release);
        let project = get_from(fake.addr, "/api/v4/projects/acme%2Fmotion", "");
        let body: Value = serde_json::from_slice(&project.body).unwrap();
        assert_eq!(body["path_with_namespace"], "acme/lv/motion");
        let listing = get_from(
            fake.addr,
            "/api/v4/projects/acme%2Flv%2Fmotion/releases",
            "",
        );
        let body: Value = serde_json::from_slice(&listing.body).unwrap();
        let url = body[0]["assets"]["links"][0]["url"].as_str().unwrap();
        let reply = get_from(fake.addr, url.strip_prefix("http://test").unwrap(), "");
        assert!(reply.status_line.contains("301"), "{}", reply.status_line);
        assert!(
            reply.head.contains("Location: /acme/lv/motion/uploads/"),
            "{}",
            reply.head
        );
    }

    #[test]
    fn a_rate_limit_answers_429_with_the_reset() {
        let fake = GitLabFake::start();
        fake.add_project("a/b");
        fake.limit_rate(1_800_000_000);
        let reply = get_from(fake.addr, "/api/v4/projects/a%2Fb/releases", "");
        assert!(reply.status_line.contains("429"));
        assert!(
            reply.head.contains("RateLimit-Reset: 1800000000"),
            "{}",
            reply.head
        );
    }

    #[test]
    fn a_permalink_redirects_to_the_link() {
        let fake = GitLabFake::start();
        fake.add_project("a/b");
        let release = FakeGitLabRelease::new("v1").permalink(
            "pkg",
            "/pkg-1.vip",
            FakeLink::Generic {
                package: "pkg".into(),
                version: "1".into(),
                file: "pkg-1.vip".into(),
                bytes: b"g".to_vec(),
            },
        );
        fake.add_release("a/b", release);
        let reply = get_from(fake.addr, "/a/b/-/releases/v1/downloads/pkg-1.vip", "");
        assert!(reply.status_line.contains("302"), "{}", reply.status_line);
        assert!(
            reply.head.contains("/packages/generic/pkg/1/pkg-1.vip"),
            "{}",
            reply.head
        );
    }

    #[test]
    fn a_file_of_the_repository_is_served_raw() {
        let fake = GitLabFake::start();
        fake.add_file("acme/index", "packages/foo.toml", b"name = \"foo\"");
        let reply = get_from(
            fake.addr,
            "/api/v4/projects/acme%2Findex/repository/files/packages%2Ffoo.toml/raw?ref=main",
            "",
        );
        assert_eq!(reply.body, b"name = \"foo\"");
    }
}
