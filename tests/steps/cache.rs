//! Steps of the `lvpm cache` scenarios of #98: what the cache holds, how it
//! got there, and what `cache list`, `cache remove` and `cache prune` say.
//! They match the raw output, which names the sandbox's real file paths.

use super::sources::{dir, fixture, import_fixture, list_text};
use crate::CliWorld;
use cucumber::{given, then, when};
use lvpm_core::cache::EntryKind;
use lvpm_core::manifest_edit::DependencyTable;
use regex::Regex;
use serde_json::Value;
use std::path::PathBuf;

fn raw(world: &CliWorld) -> String {
    let out = world.last_raw_output.as_ref().expect("a command was run");
    format!("{}\n{}", out.stdout, out.stderr)
}

/// The file `import_fixture` imports `name` `version` from.
fn imported_file(world: &CliWorld, name: &str, version: &str) -> PathBuf {
    world
        .sandbox
        .root()
        .join("imports")
        .join(fixture(name, version).file_name())
}

/// The lines of the output that are about `name`: its entries.
fn lines_naming<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let word = Regex::new(&format!(r"(^|\s){}\s", regex::escape(name))).expect("a pattern");
    text.lines().filter(|line| word.is_match(line)).collect()
}

// ---- how the cache got what it holds ----

#[given(regex = r#"^"([^"]+)" (\S+) was imported with "lvpm cache add"$"#)]
async fn was_imported(world: &mut CliWorld, name: String, version: String) {
    import_fixture(world, &name, &version);
}

/// Listed by `source`, depended on, locked and synced: the sync downloads it.
/// An import ranks first until #100, so a version imported already is not
/// downloaded: a scenario downloads before it imports.
#[given(regex = r#"^"([^"]+)" (\S+) was downloaded into the cache from "(first|second)"$"#)]
async fn was_downloaded(world: &mut CliWorld, name: String, version: String, source: String) {
    list_text(world, &source, &format!("\"{name}\" {version}"));
    world.depend(DependencyTable::Dependencies, &name, "*");
    world.lock_the_project();
    world.sync_into_dest();
}

/// The archive is stored by a sync that read it from a folder; the sync made
/// no entry for it.
#[given(regex = r#"^sync kept the archive of "([^"]+)" (\S+) from a local folder$"#)]
async fn sync_kept(world: &mut CliWorld, name: String, version: String) {
    world.sandbox.put_local_package(fixture(&name, &version));
    world.depend(DependencyTable::Dependencies, &name, "*");
    world.lock_the_project();
    world.sync_into_dest();
}

// ---- what cache list says ----

#[then(
    regex = r#"^the output has a line naming "([^"]+)", "([^"]+)", "(imported|downloaded)" and the file "([^"]+)" (\S+) was imported from$"#
)]
async fn line_naming_import(
    world: &mut CliWorld,
    name: String,
    version: String,
    kind: String,
    file_of: String,
    file_version: String,
) {
    let origin = imported_file(world, &file_of, &file_version);
    assert_line(world, &name, &version, &kind, &origin.to_string_lossy());
}

#[then(
    regex = r#"^the output has a line naming "([^"]+)", "([^"]+)", "(imported|downloaded)" and the URL of "([^"]+)" (\S+) on "(first|second)"$"#
)]
async fn line_naming_download(
    world: &mut CliWorld,
    name: String,
    version: String,
    kind: String,
    url_of: String,
    url_version: String,
    source: String,
) {
    let url = format!(
        "{}/packages/{}",
        world.sandbox.feed().source_url(dir(&source)),
        fixture(&url_of, &url_version).file_name()
    );
    assert_line(world, &name, &version, &kind, &url);
}

fn assert_line(world: &CliWorld, name: &str, version: &str, kind: &str, origin: &str) {
    let text = raw(world);
    let lines = lines_naming(&text, name);
    assert!(
        lines.iter().any(|line| {
            let words: Vec<&str> = line.split_whitespace().collect();
            words.get(1) == Some(&version) && words.get(2) == Some(&kind) && line.contains(origin)
        }),
        "no line for {name} {version} {kind} {origin} in:\n{text}"
    );
}

#[then(regex = r#"^the output has (\d+) entry lines$"#)]
async fn entry_lines(world: &mut CliWorld, count: usize) {
    let text = raw(world);
    let found = text
        .lines()
        .filter(|line| line.contains(" imported ") || line.contains(" downloaded "))
        .count();
    assert_eq!(found, count, "in:\n{text}");
}

#[then(regex = r#"^"([^"]+)" (\S+) is listed before "([^"]+)" (\S+)$"#)]
async fn listed_before(
    world: &mut CliWorld,
    a: String,
    a_version: String,
    b: String,
    b_version: String,
) {
    let text = raw(world);
    let at = |name: &str, version: &str| {
        text.lines()
            .position(|line| {
                let words: Vec<&str> = line.split_whitespace().collect();
                words.first() == Some(&name) && words.get(1) == Some(&version)
            })
            .unwrap_or_else(|| panic!("no line for {name} {version} in:\n{text}"))
    };
    assert!(at(&a, &a_version) < at(&b, &b_version), "in:\n{text}");
}

#[then(regex = r#"^the output names "([^"]+)" and not "([^"]+)"$"#)]
async fn names_and_not(world: &mut CliWorld, named: String, not_named: String) {
    let text = raw(world);
    assert!(!lines_naming(&text, &named).is_empty(), "in:\n{text}");
    assert!(lines_naming(&text, &not_named).is_empty(), "in:\n{text}");
}

#[then(regex = r#"^the output has no line for "([^"]+)"$"#)]
async fn no_line_for(world: &mut CliWorld, name: String) {
    let text = raw(world);
    assert!(lines_naming(&text, &name).is_empty(), "in:\n{text}");
}

#[then("the output says the cache holds no packages")]
async fn says_empty(world: &mut CliWorld) {
    let text = raw(world);
    assert!(text.contains("the cache holds no packages"), "in:\n{text}");
}

#[then(regex = r#"^the output says the cache holds no package "([^"]+)"$"#)]
async fn says_none_named(world: &mut CliWorld, name: String) {
    let text = raw(world);
    assert!(
        text.contains(&format!("the cache holds no package {name}")),
        "in:\n{text}"
    );
}

/// The last non-empty line of stdout.
fn last_line(world: &CliWorld) -> String {
    let out = world.last_raw_output.as_ref().expect("a command was run");
    out.stdout
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default()
        .to_string()
}

#[then(regex = r#"^the last line counts (\d+ entr(?:y|ies)) and (\d+ archives?)$"#)]
async fn last_line_counts(world: &mut CliWorld, entries: String, archives: String) {
    let line = last_line(world);
    assert!(
        line.starts_with(&format!("{entries}, {archives}")),
        "{line}"
    );
}

#[then(
    regex = r#"^the last line counts (\d+ entr(?:y|ies)), (\d+ archives?) and (\d+ archives?) held for sync$"#
)]
async fn last_line_counts_held(
    world: &mut CliWorld,
    entries: String,
    archives: String,
    held: String,
) {
    let line = last_line(world);
    assert!(
        line.starts_with(&format!("{entries}, {archives}")),
        "{line}"
    );
    assert!(
        line.contains(&format!("and {held} held for sync")),
        "{line}"
    );
}

// ---- --json ----

fn json_result(world: &CliWorld) -> Value {
    let out = world.last_raw_output.as_ref().expect("a command was run");
    out.stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|line| line.get("result").cloned())
        .unwrap_or_else(|| panic!("no result line in {out:?}"))
}

#[then(
    regex = r#"^the JSON result lists "([^"]+)" (\S+) as "(imported|downloaded)" with its SHA-256 and the file it was imported from$"#
)]
async fn json_lists(world: &mut CliWorld, name: String, version: String, kind: String) {
    let result = json_result(world);
    let entry = result["entries"]
        .as_array()
        .or_else(|| result["removed"].as_array())
        .expect("entries")
        .iter()
        .find(|entry| entry["name"] == name && entry["version"] == version)
        .unwrap_or_else(|| panic!("no entry for {name} {version} in {result}"));
    assert_eq!(entry["kind"], kind.as_str());
    let sha = entry["sha256"].as_str().expect("a SHA-256");
    assert_eq!(sha.len(), 64, "{entry}");
    let origin = imported_file(world, &name, &version);
    assert_eq!(entry["origin"], origin.to_string_lossy().as_ref());
}

#[then(regex = r#"^the JSON result counts (\d+) archives held for sync$"#)]
async fn json_counts_held(world: &mut CliWorld, count: u64) {
    assert_eq!(json_result(world)["held_for_sync"]["count"], count);
}

// ---- cache prune ----

#[then(regex = r#"^the JSON result counts (\d+) archives deleted$"#)]
async fn json_counts_deleted(world: &mut CliWorld, count: u64) {
    assert_eq!(json_result(world)["archives_deleted"]["count"], count);
}

// ---- cache remove ----

#[given(regex = r#"^"([^"]+)" (\S+) and "([^"]+)" (\S+) were imported with "lvpm cache add"$"#)]
async fn two_were_imported(
    world: &mut CliWorld,
    a: String,
    a_version: String,
    b: String,
    b_version: String,
) {
    import_fixture(world, &a, &a_version);
    import_fixture(world, &b, &b_version);
}

/// No source lists it: the Background's sources list nothing until a step says so.
#[given(regex = r#"^"([^"]+)" (\S+) was imported with "lvpm cache add" and no source lists it$"#)]
async fn was_imported_unlisted(world: &mut CliWorld, name: String, version: String) {
    import_fixture(world, &name, &version);
}

#[when("dest is emptied")]
async fn dest_is_emptied(world: &mut CliWorld) {
    std::fs::remove_dir_all(
        world
            .sandbox
            .work_dir()
            .join(crate::support::sandbox::DEST_DIR),
    )
    .expect("remove dest");
    world.sandbox.make_empty_dest();
}

fn contents(world: &CliWorld) -> lvpm_core::cache::Contents {
    lvpm_core::cache::Cache::open(&world.sandbox.cache_dir())
        .expect("open the cache")
        .contents(None)
        .expect("read the cache")
}

fn holds(world: &CliWorld, name: &str, version: &str) -> bool {
    contents(world)
        .entries
        .iter()
        .any(|e| e.name == name && e.version == version)
}

#[then(regex = r#"^the cache holds "([^"]+)" (\S+) and not "([^"]+)" (\S+)$"#)]
async fn holds_and_not(
    world: &mut CliWorld,
    a: String,
    a_version: String,
    b: String,
    b_version: String,
) {
    assert!(holds(world, &a, &a_version), "{a} {a_version} is gone");
    assert!(
        !holds(world, &b, &b_version),
        "{b} {b_version} is still there"
    );
}

#[then(regex = r#"^the cache holds "([^"]+)" (\S+)$"#)]
async fn holds_entry(world: &mut CliWorld, name: String, version: String) {
    assert!(holds(world, &name, &version), "{name} {version} is gone");
}

#[then(regex = r#"^the cache holds no entry for "([^"]+)"$"#)]
async fn holds_no_entry(world: &mut CliWorld, name: String) {
    let left: Vec<_> = contents(world)
        .entries
        .into_iter()
        .filter(|e| e.name == name)
        .collect();
    assert!(left.is_empty(), "still there: {left:?}");
}

#[given("lvpm.toml and lvpm.lock are noted")]
async fn project_noted(world: &mut CliWorld) {
    world.note_state();
}

#[given(regex = r#"^the cache holds an archive with the SHA-256 of "([^"]+)" (\S+)$"#)]
#[then(regex = r#"^the cache holds an archive with the SHA-256 of "([^"]+)" (\S+)$"#)]
async fn holds_archive(world: &mut CliWorld, name: String, version: String) {
    let sha = super::lock::sha256_hex(&fixture(&name, &version).build_vip());
    let blob = world.sandbox.cache_blob(&sha);
    assert!(blob.exists(), "{} is not there", blob.display());
}

#[then(regex = r#"^the cache holds no archive with the SHA-256 of "([^"]+)" (\S+)$"#)]
async fn holds_no_archive(world: &mut CliWorld, name: String, version: String) {
    let sha = super::lock::sha256_hex(&fixture(&name, &version).build_vip());
    let blob = world.sandbox.cache_blob(&sha);
    assert!(!blob.exists(), "{} is still there", blob.display());
}

#[then(regex = r#"^the cache holds "([^"]+)" (\S+) downloaded from "(first|second)"$"#)]
async fn holds_download(world: &mut CliWorld, name: String, version: String, source: String) {
    let url = format!(
        "{}/packages/{}",
        world.sandbox.feed().source_url(dir(&source)),
        fixture(&name, &version).file_name()
    );
    let found = contents(world).entries.iter().any(|e| {
        e.name == name && e.version == version && e.kind == EntryKind::Downloaded && e.origin == url
    });
    assert!(found, "no download of {name} {version} from {url}");
}

#[then(regex = r#"^the output counts "([^"]+)"$"#)]
async fn output_counts(world: &mut CliWorld, count: String) {
    let text = raw(world);
    assert!(text.contains(&count), "no {count:?} in:\n{text}");
}

#[then(regex = r#"^the output names "([^"]+) ([^"]+)" and the file it was imported from$"#)]
async fn names_import(world: &mut CliWorld, name: String, version: String) {
    let text = raw(world);
    let file = imported_file(world, &name, &version);
    let file = file.to_string_lossy();
    assert!(
        text.lines()
            .any(|l| l.contains(&format!("{name} {version}")) && l.contains(file.as_ref())),
        "in:\n{text}"
    );
}

#[then(regex = r#"^the output names "([^"]+) ([^"]+)" and the URL it was downloaded from$"#)]
async fn names_download(world: &mut CliWorld, name: String, version: String) {
    let text = raw(world);
    let url = format!(
        "{}/packages/{}",
        world.sandbox.feed().source_url(dir("first")),
        fixture(&name, &version).file_name()
    );
    assert!(
        text.lines()
            .any(|l| l.contains(&format!("{name} {version}")) && l.contains(&url)),
        "in:\n{text}"
    );
}
