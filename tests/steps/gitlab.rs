//! Steps of the GitLab scenarios (#171): the fake GitLab instance, its
//! projects, releases and index, the tokens a scenario sets, and what the fake
//! was asked.
//!
//! A step's text may say `<gitlab>` for the fake (`http://127.0.0.1:port`),
//! `<other gitlab>` for the same server under another host name
//! (`http://localhost:port`), and `<id of group/project>` for a project's id;
//! [`CliWorld::expand`] writes them out, here and in the shared steps that
//! name what a command printed.

use super::github::package_bytes;
use super::lock::sha256_hex;
use crate::CliWorld;
use crate::support::project::MANIFEST_FILE;
use cucumber::{given, then, when};
use lvpm_testkit::gitlab::{
    FakeGitLabRelease, FakeLink, GitLabFake, GitLabRequest, JOB_TOKEN, PRIVATE_TOKEN,
};
use std::collections::BTreeMap;
use std::path::Path;

const PROJECT_LABVIEW: &str = "2024";
/// The project id the fake gave each project path, kept after it stops.
type Ids = BTreeMap<String, u64>;

/// What a GitLab scenario has set up.
#[derive(Debug, Default)]
pub struct GitLabState {
    fake: Option<GitLabFake>,
    /// `http://127.0.0.1:port` and `http://localhost:port`, kept after a stop.
    base: String,
    other: String,
    ids: Ids,
    /// What the fake serves under each file name.
    served: BTreeMap<String, Vec<u8>>,
}

impl CliWorld {
    /// The fake, started on first use, and the sandbox told to reach it.
    pub(super) fn gitlab_fake(&mut self) -> &GitLabFake {
        if self.gitlab.fake.is_none() {
            let fake = GitLabFake::start();
            self.gitlab.base = fake.base_url();
            self.gitlab.other = fake.other_base_url();
            self.gitlab.fake = Some(fake);
            self.sandbox.use_gitlab();
        }
        self.gitlab
            .fake
            .as_ref()
            .expect("the fake was just started")
    }

    /// `text` with the GitLab placeholders written out; as it is when the
    /// scenario has no fake.
    pub(super) fn expand(&self, text: &str) -> String {
        if self.gitlab.base.is_empty() {
            return text.to_string();
        }
        let mut text = text
            .replace("<other gitlab>", &self.gitlab.other)
            .replace("<gitlab>", &self.gitlab.base);
        for (path, id) in &self.gitlab.ids {
            text = text.replace(&format!("<id of {path}>"), &id.to_string());
        }
        text
    }

    fn gitlab_project(&mut self, path: &str) -> u64 {
        let id = self.gitlab_fake().add_project(path);
        self.gitlab.ids.insert(path.to_string(), id);
        id
    }

    fn gitlab_release(&mut self, path: &str, release: FakeGitLabRelease) {
        self.gitlab_project(path);
        self.gitlab_fake().add_release(path, release);
    }

    fn gitlab_package(&mut self, file: &str) -> Vec<u8> {
        let bytes = package_bytes(file, None, "pkg");
        self.gitlab.served.insert(file.to_string(), bytes.clone());
        bytes
    }

    fn gitlab_requests(&self) -> Vec<GitLabRequest> {
        match &self.gitlab.fake {
            Some(fake) => fake.requests(),
            None => Vec::new(),
        }
    }

    fn write_gitlab_dependencies(&mut self, lines: &str) {
        self.gitlab_fake();
        self.sandbox.use_local_project(Some(PROJECT_LABVIEW));
        let path = self.sandbox.work_dir().join(MANIFEST_FILE);
        let mut text = std::fs::read_to_string(&path).expect("read the manifest");
        text.push_str(&format!("\n[dependencies]\n{lines}\n"));
        std::fs::write(path, text).expect("write the manifest");
    }
}

/// `http://host:port` → `host:port`, as a request's `Host` header says it.
fn host_of(base: &str) -> &str {
    base.trim_start_matches("http://")
}

fn upload(file: &str, bytes: Vec<u8>) -> FakeLink {
    FakeLink::Upload {
        file: file.to_string(),
        bytes,
    }
}

fn generic(file: &str, bytes: Vec<u8>) -> FakeLink {
    let (name, version) = file
        .rsplit_once('.')
        .and_then(|(stem, _)| stem.rsplit_once('-'))
        .expect("a file named <name>-<version>.<ext>");
    FakeLink::Generic {
        package: name.to_string(),
        version: version.to_string(),
        file: file.to_string(),
        bytes,
    }
}

// ---- projects and releases ----

#[given(
    regex = r#"^the GitLab project "([^"]+)" has release "([^"]+)" with an upload "([^"]+)" labelled "([^"]+)"$"#
)]
async fn a_release_with_an_upload(
    world: &mut CliWorld,
    path: String,
    tag: String,
    file: String,
    label: String,
) {
    let bytes = world.gitlab_package(&file);
    world.gitlab_release(
        &path,
        FakeGitLabRelease::new(&tag).link(&label, upload(&file, bytes)),
    );
}

#[given(
    regex = r#"^the GitLab project "([^"]+)" is private and has release "([^"]+)" with an upload "([^"]+)" labelled "([^"]+)"$"#
)]
async fn a_private_release_with_an_upload(
    world: &mut CliWorld,
    path: String,
    tag: String,
    file: String,
    label: String,
) {
    a_release_with_an_upload(world, path.clone(), tag, file, label).await;
    world.gitlab_fake().make_private(&path);
}

#[given(
    regex = r#"^the GitLab project "([^"]+)" has upcoming release "([^"]+)" with an upload "([^"]+)" labelled "([^"]+)"$"#
)]
async fn an_upcoming_release(
    world: &mut CliWorld,
    path: String,
    tag: String,
    file: String,
    label: String,
) {
    let bytes = world.gitlab_package(&file);
    let release = FakeGitLabRelease::new(&tag)
        .link(&label, upload(&file, bytes))
        .upcoming();
    world.gitlab_release(&path, release);
}

#[given(
    regex = r#"^the GitLab project "([^"]+)" has release "([^"]+)" with the generic package file "([^"]+)" labelled "([^"]+)"$"#
)]
async fn a_release_with_a_generic_file(
    world: &mut CliWorld,
    path: String,
    tag: String,
    file: String,
    label: String,
) {
    let bytes = world.gitlab_package(&file);
    world.gitlab_release(
        &path,
        FakeGitLabRelease::new(&tag).link(&label, generic(&file, bytes)),
    );
}

#[given(
    regex = r#"^the GitLab project "([^"]+)" has release "([^"]+)" with the permalink "(/[^"]+)" to a generic package file$"#
)]
async fn a_release_with_a_permalink(
    world: &mut CliWorld,
    path: String,
    tag: String,
    filepath: String,
) {
    let file = filepath.trim_start_matches('/').to_string();
    let bytes = world.gitlab_package(&file);
    let release =
        FakeGitLabRelease::new(&tag).permalink("package", &filepath, generic(&file, bytes));
    world.gitlab_release(&path, release);
}

#[given(regex = r#"^the GitLab project "([^"]+)" was moved from "([^"]+)"$"#)]
async fn a_moved_project(world: &mut CliWorld, path: String, old: String) {
    world.gitlab_project(&path);
    world.gitlab_fake().moved_from(&path, &old);
}

#[given(
    regex = r#"^the GitLab project "([^"]+)" has release "([^"]+)" with an upload "([^"]+)" linked under "([^"]+)"$"#
)]
async fn a_release_linked_under_an_old_path(
    world: &mut CliWorld,
    path: String,
    tag: String,
    file: String,
    old: String,
) {
    let bytes = world.gitlab_package(&file);
    let link = FakeLink::LegacyUpload {
        path: old,
        file: file.clone(),
        bytes,
    };
    world.gitlab_release(&path, FakeGitLabRelease::new(&tag).link("package", link));
}

#[given(
    regex = r#"^the GitLab project "([^"]+)" has release "([^"]+)" whose description links "([^"]+)" and that has no links$"#
)]
async fn a_release_with_a_description_upload(
    world: &mut CliWorld,
    path: String,
    tag: String,
    target: String,
) {
    let file = target.rsplit('/').next().unwrap_or_default().to_string();
    world.gitlab_package(&file);
    let release = FakeGitLabRelease::new(&tag).description(&format!("[{file}]({target})"));
    world.gitlab_release(&path, release);
}

#[given(regex = r#"^the GitLab project "([^"]+)" has release "([^"]+)" with a link to "([^"]+)"$"#)]
async fn a_release_with_an_external_link(
    world: &mut CliWorld,
    path: String,
    tag: String,
    url: String,
) {
    world.gitlab_fake();
    let url = world.expand(&url);
    let release = FakeGitLabRelease::new(&tag).link("package", FakeLink::External { url });
    world.gitlab_release(&path, release);
}

#[given(regex = r#"^the GitLab project "([^"]+)" is private$"#)]
async fn a_private_project(world: &mut CliWorld, path: String) {
    world.gitlab_project(&path);
    world.gitlab_fake().make_private(&path);
}

#[given("the GitLab fake sends downloads to object storage on <other gitlab>")]
async fn downloads_go_to_object_storage(world: &mut CliWorld) {
    world.gitlab_fake().use_object_storage();
}

#[given("the GitLab fake is stopped")]
async fn the_fake_is_stopped(world: &mut CliWorld) {
    world.gitlab.fake = None;
}

#[given(regex = r#"^the GitLab fake has no requests left until "([^"]+)"$"#)]
async fn the_rate_limit_is_used_up(world: &mut CliWorld, until: String) {
    world.gitlab_fake().limit_rate(unix_seconds(&until));
}

/// `YYYY-MM-DDTHH:MM:SSZ` as Unix seconds.
fn unix_seconds(utc: &str) -> u64 {
    let digits = |range: std::ops::Range<usize>| -> i64 {
        utc[range].parse().expect("a time as YYYY-MM-DDTHH:MM:SSZ")
    };
    let (year, month, day) = (digits(0..4), digits(5..7), digits(8..10));
    // Days from 1970-01-01 to the date (Howard Hinnant's days_from_civil).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let seconds = days * 86_400 + digits(11..13) * 3600 + digits(14..16) * 60 + digits(17..19);
    seconds as u64
}

// ---- projects that depend on GitLab ----

#[given(
    regex = r#"^a project depending on "([^"]+)" with gitlab "([^"]+)" and version "([^"]+)"$"#
)]
async fn a_project_with_a_gitlab_dependency(
    world: &mut CliWorld,
    name: String,
    value: String,
    constraint: String,
) {
    world.gitlab_fake();
    let value = world.expand(&value);
    world.write_gitlab_dependencies(&format!(
        "{name} = {{ gitlab = \"{value}\", version = \"{constraint}\" }}"
    ));
}

#[given(
    regex = r#"^a project depending on "([^"]+)" with gitlab "([^"]+)" and version "([^"]+)" and a current lvpm\.lock$"#
)]
async fn a_project_with_a_gitlab_dependency_and_a_lock(
    world: &mut CliWorld,
    name: String,
    value: String,
    constraint: String,
) {
    a_project_with_a_gitlab_dependency(world, name, value, constraint).await;
    world.sandbox.setup_lvpm(&["lock"]);
}

#[given(
    regex = r#"^a project depending on "([^"]+)" with gitlab "([^"]+)" and "([^"]+)" with gitlab "([^"]+)"$"#
)]
async fn a_project_with_two_gitlab_dependencies(
    world: &mut CliWorld,
    first: String,
    first_value: String,
    second: String,
    second_value: String,
) {
    world.gitlab_fake();
    let (a, b) = (world.expand(&first_value), world.expand(&second_value));
    world.write_gitlab_dependencies(&format!(
        "{first} = {{ gitlab = \"{a}\", version = \"*\" }}\n{second} = {{ gitlab = \"{b}\", version = \"*\" }}"
    ));
}

#[when(regex = r#"^I change the gitlab of "([^"]+)" to "([^"]+)"$"#)]
async fn i_change_the_gitlab_value(world: &mut CliWorld, name: String, value: String) {
    let value = world.expand(&value);
    let path = world.sandbox.work_dir().join(MANIFEST_FILE);
    let text = std::fs::read_to_string(&path).expect("read the manifest");
    let changed: Vec<String> = text
        .lines()
        .map(|line| match line.starts_with(&format!("{name} =")) {
            true => format!("{name} = {{ gitlab = \"{value}\", version = \"*\" }}"),
            false => line.to_string(),
        })
        .collect();
    std::fs::write(path, changed.join("\n") + "\n").expect("write the manifest");
}

// ---- tokens ----

#[given("GITLAB_TOKEN is the fake's token and GITLAB_HOST names <gitlab>")]
async fn the_gitlab_token_is_set(world: &mut CliWorld) {
    let host = world.gitlab_fake().host();
    world.sandbox.set_child_env("GITLAB_TOKEN", PRIVATE_TOKEN);
    world.sandbox.set_child_env("GITLAB_HOST", &host);
}

/// As GitLab CI sets them: the host name, and the port apart from it.
#[given("CI_JOB_TOKEN is the fake's job token and CI_SERVER_HOST and CI_SERVER_PORT name <gitlab>")]
async fn the_job_token_is_set(world: &mut CliWorld) {
    let host = world.gitlab_fake().host();
    let (name, port) = host.rsplit_once(':').expect("the fake's host has a port");
    world.sandbox.set_child_env("CI_JOB_TOKEN", JOB_TOKEN);
    world.sandbox.set_child_env("CI_SERVER_HOST", name);
    world.sandbox.set_child_env("CI_SERVER_PORT", port);
}

#[given("a fake glab that has the fake's token for <gitlab>")]
async fn a_fake_glab(world: &mut CliWorld) {
    let host = world.gitlab_fake().host();
    lvpm_testkit::glab::install(&world.sandbox.glab_dir(), &[(&host, PRIVATE_TOKEN)])
        .expect("install the fake glab");
    world.sandbox.use_fake_glab();
}

// ---- a gitlab: index ----

/// The text of `packages/<name>.toml` in a GitLab index.
fn entry_file(name: &str, publisher: &str, version: &str, url: &str, sha256: &str) -> String {
    format!(
        "name = \"{name}\"\ngitlab = \"{publisher}\"\n\n[[version]]\nversion = \"{version}\"\nurl = \"{url}\"\nsha256 = \"{sha256}\"\n"
    )
}

impl CliWorld {
    /// The URL the fake lists for `path`'s only link: what a publisher puts in
    /// an index entry.
    fn listed_link(&mut self, path: &str) -> String {
        self.gitlab_project(path);
        self.gitlab_fake().first_link_url(path)
    }

    fn list_in_index(
        &mut self,
        index: &str,
        name: &str,
        version: &str,
        url: &str,
        sha256: &str,
        publisher: &str,
    ) {
        let text = entry_file(name, publisher, version, url, sha256);
        self.gitlab_project(index);
        self.gitlab_fake()
            .add_file(index, &format!("packages/{name}.toml"), text.as_bytes());
    }
}

#[given(
    regex = r#"^the GitLab index "([^"]+)" lists that file of "([^"]+)" (\S+)( with another sha256)?, published by "([^"]+)"$"#
)]
async fn the_index_lists_the_file(
    world: &mut CliWorld,
    index: String,
    name: String,
    version: String,
    another: String,
    publisher: String,
) {
    let url = world.listed_link(&publisher);
    let file = format!("{name}-{version}.vip");
    let sha256 = match another.is_empty() {
        true => sha256_hex(&world.gitlab.served[&file]),
        false => sha256_hex(b"another file"),
    };
    world.list_in_index(&index, &name, &version, &url, &sha256, &publisher);
}

#[given(
    regex = r#"^the GitLab index "([^"]+)" lists the file of "([^"]+)" as "([^"]+)" (\S+), published by "([^"]+)"$"#
)]
async fn the_index_lists_another_projects_file(
    world: &mut CliWorld,
    index: String,
    owner: String,
    name: String,
    version: String,
    publisher: String,
) {
    let url = world.listed_link(&owner);
    let sha256 = sha256_hex(&world.gitlab.served[&format!("{name}-{version}.vip")]);
    world.list_in_index(&index, &name, &version, &url, &sha256, &publisher);
    world.gitlab_fake().clear_requests();
}

#[given(
    regex = r#"^a project with company = "gitlab:([^"]+)" in \[sources\] and "([^"]+)" "([^"]+)" as a plain dependency$"#
)]
async fn a_project_with_a_gitlab_index(
    world: &mut CliWorld,
    index: String,
    name: String,
    constraint: String,
) {
    world.gitlab_fake();
    let index = world.expand(&index);
    world.sandbox.use_local_project(Some(PROJECT_LABVIEW));
    let path = world.sandbox.work_dir().join(MANIFEST_FILE);
    let text = std::fs::read_to_string(&path).expect("read the manifest");
    // `[sources]` comes first in the file use_local_project wrote, when it has one.
    let text = match text.contains("[sources]") {
        true => text.replacen(
            "[sources]\n",
            &format!("[sources]\ncompany = \"gitlab:{index}\"\n"),
            1,
        ),
        false => format!("{text}\n[sources]\ncompany = \"gitlab:{index}\"\n"),
    };
    let text = format!("{text}\n[dependencies]\n{name} = \"{constraint}\"\n");
    std::fs::write(path, text).expect("write the manifest");
    world.gitlab_fake().clear_requests();
}

// ---- what the lock and the fake say ----

#[then(regex = r#"^lvpm\.lock has gitlab "([^"]+)" for "([^"]+)" in \[inputs\.gitlab\]$"#)]
async fn the_lock_has_the_gitlab_input(world: &mut CliWorld, value: String, name: String) {
    let value = world.expand(&value);
    let lock = world.lock_table();
    let held = lock["inputs"]
        .get("gitlab")
        .and_then(|table| table.get(&name))
        .and_then(toml::Value::as_str);
    assert_eq!(held, Some(value.as_str()), "{lock:?}");
}

#[then(regex = r#"^lvpm\.lock has the SHA-256 of the GitLab file "([^"]+)"$"#)]
async fn the_lock_has_the_gitlab_files_sha(world: &mut CliWorld, file: String) {
    let want = sha256_hex(&world.gitlab.served[&file]);
    let shas: Vec<String> = world
        .lock_table()
        .get("package")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|package| package["sha256"].as_str().map(str::to_string))
        .collect();
    assert!(shas.contains(&want), "{want} is not in {shas:?}");
}

#[then(regex = r#"^the GitLab fake received a request for "([^"]+)" ending in "([^"]+)"$"#)]
async fn the_fake_received_a_request(world: &mut CliWorld, prefix: String, suffix: String) {
    let prefix = world.expand(&prefix);
    let requests = world.gitlab_requests();
    assert!(
        requests
            .iter()
            .any(|request| request.path.starts_with(&prefix) && request.path.ends_with(&suffix)),
        "no {prefix}…{suffix} in {requests:#?}"
    );
}

#[then(regex = r#"^the GitLab fake received no request starting with "([^"]+)"$"#)]
async fn the_fake_received_no_request_starting(world: &mut CliWorld, prefix: String) {
    let requests = world.gitlab_requests();
    let hit: Vec<_> = (requests.iter())
        .filter(|request| request.path.starts_with(&prefix))
        .collect();
    assert!(hit.is_empty(), "{hit:#?}");
}

#[then(regex = r#"^the GitLab fake received no request on host "([^"]+)"$"#)]
async fn the_fake_received_nothing_on_a_host(world: &mut CliWorld, host: String) {
    let host = world.expand(&host);
    let host = host_of(&host);
    let hit: Vec<_> = (world.gitlab_requests().into_iter())
        .filter(|request| request.host.as_deref() == Some(host))
        .collect();
    assert!(hit.is_empty(), "{hit:#?}");
}

#[then(
    regex = r#"^every request the GitLab fake received on host "([^"]+)" carried the (job )?token as "(Authorization: Bearer|JOB-TOKEN)"$"#
)]
async fn every_request_carried_the_token(
    world: &mut CliWorld,
    host: String,
    job: String,
    header: String,
) {
    world.assert_succeeded();
    let host = world.expand(&host);
    let host = host_of(&host).to_string();
    let requests: Vec<_> = (world.gitlab_requests().into_iter())
        .filter(|request| request.host.as_deref() == Some(host.as_str()))
        .collect();
    assert!(!requests.is_empty(), "no request on {host}");
    for request in requests {
        match (job.is_empty(), header.as_str()) {
            (true, "Authorization: Bearer") => assert_eq!(
                request.authorization.as_deref(),
                Some(format!("Bearer {PRIVATE_TOKEN}").as_str()),
                "{request:#?}"
            ),
            (false, "JOB-TOKEN") => {
                assert_eq!(
                    request.job_token.as_deref(),
                    Some(JOB_TOKEN),
                    "{request:#?}"
                )
            }
            other => panic!("no such check: {other:?}"),
        }
    }
}

#[then(regex = r#"^no request the GitLab fake received on host "([^"]+)" carried a token$"#)]
async fn no_request_carried_a_token(world: &mut CliWorld, host: String) {
    let host = world.expand(&host);
    let host = host_of(&host).to_string();
    let requests: Vec<_> = (world.gitlab_requests().into_iter())
        .filter(|request| request.host.as_deref() == Some(host.as_str()))
        .collect();
    assert!(!requests.is_empty(), "no request on {host}");
    let carried: Vec<_> = requests
        .iter()
        .filter(|request| request.has_token())
        .collect();
    assert!(carried.is_empty(), "{carried:#?}");
}

fn files_holding(dir: &Path, needle: &[u8], found: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_holding(&path, needle, found);
        } else if let Ok(bytes) = std::fs::read(&path)
            && bytes.windows(needle.len()).any(|window| window == needle)
        {
            found.push(path.display().to_string());
        }
    }
}

#[then("neither the output, lvpm.lock nor the cache holds the token")]
async fn the_token_is_nowhere(world: &mut CliWorld) {
    assert!(
        !world.printed().contains(PRIVATE_TOKEN),
        "{}",
        world.printed()
    );
    let lock = String::from_utf8(world.lock_bytes().unwrap_or_default()).unwrap_or_default();
    assert!(!lock.contains(PRIVATE_TOKEN), "{lock}");
    let mut found = Vec::new();
    files_holding(
        &world.sandbox.cache_dir(),
        PRIVATE_TOKEN.as_bytes(),
        &mut found,
    );
    assert!(found.is_empty(), "{found:?}");
}

#[then(regex = r#"^the GitLab fake read no file of "([^"]+)" but "([^"]+)"$"#)]
async fn the_fake_read_only_one_file(world: &mut CliWorld, index: String, file: String) {
    let id = world.gitlab.ids[&index];
    let encoded = index.replace('/', "%2F");
    let file = file.replace('/', "%2F");
    let read: Vec<String> = (world.gitlab_requests().into_iter())
        .map(|request| request.path)
        .filter(|path| {
            (path.contains(&format!("/projects/{id}/"))
                || path.contains(&format!("/projects/{encoded}/")))
                && path.contains("/repository/files/")
        })
        .collect();
    assert!(!read.is_empty(), "the index was not read");
    for path in &read {
        assert!(
            path.contains(&format!("/repository/files/{file}/")),
            "{read:#?}"
        );
    }
}

#[then(regex = r#"^the GitLab fake received no request for a file of "([^"]+)"$"#)]
async fn no_request_for_a_file_of(world: &mut CliWorld, path: String) {
    let id = world.gitlab.ids[&path];
    let hit: Vec<_> = (world.gitlab_requests().into_iter())
        .filter(|request| {
            request.path.contains(&format!("/project/{id}/uploads/"))
                || request.path.contains(&format!("/projects/{id}/uploads/"))
                || request.path.starts_with(&format!("/{path}/"))
        })
        .collect();
    assert!(hit.is_empty(), "{hit:#?}");
}
