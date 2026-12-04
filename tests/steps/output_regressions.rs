//! Steps of the output scenarios of #99: what a venv install, `venv status`
//! and `list` print, against what 0.3.1 printed. They match the raw output,
//! because the normalised one has no durations left to check.

use crate::CliWorld;
use crate::steps::direct_uninstall::{stand_in_labview, write_package};
use crate::steps::run::run_ok;
use crate::support::e2e_packages::{write_vip, write_vip_spec};
use crate::support::feed::PROJECT_FEED_DIR;
use cucumber::{given, then, when};
use regex::Regex;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// What linkfix changes in a `.lvlib`: it adds the source-only marker.
const LIBRARY: &[u8] = b"<Library LVVersion=\"24008000\"></Library>";
const LIBRARIES: [&str; 3] = ["One.lvlib", "Two.lvlib", "Three.lvlib"];
/// The stand-in installation's year, as `a stand-in LabVIEW 2099` says.
const STAND_IN_YEAR: &str = "2099";
/// How long the install gets to ask for the archive the first time.
const FIRST_REQUEST_DEADLINE: Duration = Duration::from_secs(60);

fn raw(world: &CliWorld) -> String {
    let out = world.last_raw_output.as_ref().expect("a command was run");
    format!("{}\n{}", out.stdout, out.stderr)
}

fn assert_matches(world: &CliWorld, pattern: &str, want: bool) {
    let text = raw(world);
    let found = Regex::new(pattern)
        .expect("a valid pattern")
        .is_match(&text);
    assert_eq!(
        found, want,
        "/{pattern}/ (wanted a match: {want}) in:\n{text}"
    );
}

#[then(regex = r#"^the output has a line matching "(.+)"$"#)]
async fn output_has_line(world: &mut CliWorld, pattern: String) {
    assert_matches(world, &format!("(?m){pattern}"), true);
}

#[then(regex = r#"^the output has no line matching "(.+)"$"#)]
async fn output_has_no_line(world: &mut CliWorld, pattern: String) {
    assert_matches(world, &format!("(?m){pattern}"), false);
}

/// Three libraries, so a per-file listing would be three lines.
#[given(regex = r#"^a local package "([^"]+)" with three libraries that linkfix changes$"#)]
async fn package_with_libraries(world: &mut CliWorld, name: String) {
    let files: Vec<(&str, &[u8])> = LIBRARIES.iter().map(|f| (*f, LIBRARY)).collect();
    write_vip(
        &world.sandbox,
        &name,
        "",
        &format!("<vi.lib>/{name}"),
        &files,
    );
}

#[given(regex = r#"^a tree of three libraries that linkfix changes in "([^"]+)"$"#)]
async fn tree_with_libraries(world: &mut CliWorld, folder: String) {
    let dir = world.sandbox.work_dir().join(&folder);
    std::fs::create_dir_all(&dir).expect("create the tree");
    for file in LIBRARIES {
        std::fs::write(dir.join(file), LIBRARY).expect("write a library");
    }
}

/// The package declares a PostInstall hook and nothing allows it.
#[given(
    regex = r#"^a local package "([^"]+)" that declares a PostInstall hook and requires "([^"]*)"$"#
)]
async fn package_with_hook(world: &mut CliWorld, name: String, requires: String) {
    let spec = format!(
        "[Dependencies]
Requires=\"{requires}\"

[Script VIs]\nPostInstall=\"PostInstall.vi\"\n\n[File Group 0]\n\
         Target Dir=\"<vi.lib>/{name}\"\nNum Files=1\nFile 0=\"fixture.txt\"\n"
    );
    write_vip_spec(
        &world.sandbox,
        &name,
        &spec,
        &[
            ("File Group 0/fixture.txt", b"fixture"),
            ("PostInstall.vi", b"vi"),
        ],
    );
}

/// LabVIEW's own copy of the package's VI, which it would load instead. Only
/// LabVIEW files count as shadowed.
#[given(regex = r#"^the stand-in LabVIEW has its own copy of "([^"]+)"'s Fixture\.vi$"#)]
async fn stand_in_has_copy(world: &mut CliWorld, name: String) {
    let dir = (world.sandbox.root().join("stand-in-labview"))
        .join("vi.lib")
        .join(&name);
    std::fs::create_dir_all(&dir).expect("create the copy's folder");
    std::fs::write(dir.join("Fixture.vi"), b"theirs").expect("write the copy");
}

#[given(regex = r#"^a local package "([^"]+)" placing fixture\.txt in its vi\.lib folder$"#)]
async fn package_with_fixture(world: &mut CliWorld, name: String) {
    write_package(world, &name, "", &format!("<vi.lib>/{name}"));
}

/// A VI, so that a relink has something to do.
#[given(
    regex = r#"^a local package "([^"]+)" placing fixture\.txt and a VI in its vi\.lib folder$"#
)]
async fn package_with_a_vi(world: &mut CliWorld, name: String) {
    let files: [(&str, &[u8]); 2] = [("fixture.txt", b"fixture"), ("Fixture.vi", b"vi")];
    write_vip(
        &world.sandbox,
        &name,
        "",
        &format!("<vi.lib>/{name}"),
        &files,
    );
}

fn record(world: &CliWorld, name: &str) -> PathBuf {
    (world.sandbox.venv_dir())
        .join("installed")
        .join(format!("{name}.json"))
}

#[given(regex = r#"^the install record of "([^"]+)" says LabVIEW relinked it$"#)]
async fn record_relinked(world: &mut CliWorld, name: String) {
    let path = record(world, &name);
    let text = std::fs::read(&path).expect("read the record");
    let mut data: serde_json::Value = serde_json::from_slice(&text).expect("a JSON record");
    data["relinked"] = true.into();
    std::fs::write(&path, serde_json::to_vec_pretty(&data).expect("render")).expect("write");
}

#[then(regex = r#"^the install record of "([^"]+)" says post_install "([^"]+)"$"#)]
async fn record_post_install(world: &mut CliWorld, name: String, state: String) {
    let text = std::fs::read(record(world, &name)).expect("read the record");
    let data: serde_json::Value = serde_json::from_slice(&text).expect("a JSON record");
    assert_eq!(data["post_install"], state.as_str(), "{data}");
}

/// The project's `lvpm.toml` depends on the package and allows its hooks.
#[given(regex = r#"^lvpm\.toml allows "([^"]+)" to run its hooks$"#)]
async fn manifest_allows_hooks(world: &mut CliWorld, name: String) {
    let path = world.sandbox.work_dir().join("lvpm.toml");
    let text = std::fs::read_to_string(&path).expect("read lvpm.toml");
    let mut manifest: toml::Table = text.parse().expect("lvpm.toml is TOML");
    let line: toml::Table = "version = \"*\"
hooks = \"run\""
        .parse()
        .expect("an inline table");
    manifest
        .entry("dependencies")
        .or_insert_with(|| toml::Table::new().into())
        .as_table_mut()
        .expect("a table")
        .insert(name, line.into());
    std::fs::write(&path, toml::to_string(&manifest).expect("render lvpm.toml"))
        .expect("write lvpm.toml");
}

#[given(regex = r#"^the install record of "([^"]+)" is not valid JSON$"#)]
async fn record_broken(world: &mut CliWorld, name: String) {
    std::fs::write(record(world, &name), b"{ not json").expect("write the record");
}

/// A venv whose project reads the loopback feed of fixture packages.
#[given("a venv on a stand-in LabVIEW, for a project that reads the loopback feed")]
async fn venv_on_feed(world: &mut CliWorld) {
    stand_in_labview(world).await;
    (world.sandbox).use_project_sources(STAND_IN_YEAR, &[PROJECT_FEED_DIR]);
    run_ok(world, "lvpm venv create");
}

/// The feed answers 503 until the install has asked for the archive once; the
/// install waits and asks again.
#[when(
    regex = r#"^I run "(lvpm install [^"]+)" while the feed refuses the first archive request$"#
)]
async fn run_with_a_refused_first_request(world: &mut CliWorld, command_line: String) {
    let archive = crate::support::feed::archive_path(PROJECT_FEED_DIR, "alpha-2.0.vip");
    let feed = world.sandbox.feed();
    feed.refuse_archives();
    let args: Vec<&str> = command_line.split_whitespace().skip(1).collect();
    let sandbox = &world.sandbox;
    let output = std::thread::scope(|scope| {
        let running = scope.spawn(|| sandbox.run_lvpm(&args, None));
        let deadline = Instant::now() + FIRST_REQUEST_DEADLINE;
        while feed.hits(&archive) == 0 && !running.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        // The feed counts a request before it reads the refusal flag: give it
        // time to refuse this one. The install retries only after two seconds.
        std::thread::sleep(Duration::from_millis(300));
        feed.accept_archives();
        running.join().expect("the install thread")
    });
    world.last_output = Some(world.sandbox.normalised(&output));
    world.last_raw_output = Some(output);
}

/// The log file `venv status` names, read whole.
fn venv_log(world: &CliWorld) -> String {
    let status = world.sandbox.run_lvpm(&["venv", "status"], None);
    let path = (status.stdout.lines())
        .find_map(|l| l.strip_prefix("  log            "))
        .expect("a log line in venv status");
    std::fs::read_to_string(path.trim()).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[then(
    regex = r#"^the venv's log has a linkfix_file_changed event for each of "([^"]+)", "([^"]+)" and "([^"]+)"$"#
)]
async fn log_lists_files(world: &mut CliWorld, a: String, b: String, c: String) {
    let log = venv_log(world);
    for file in [a, b, c] {
        let logged = (log.lines()).any(|l| l.contains("linkfix_file_changed") && l.contains(&file));
        assert!(logged, "no linkfix_file_changed for {file} in:\n{log}");
    }
}

#[then(regex = r#"^the venv's log names "([^"]+)" and "([^"]+)" in its venv_hooks_not_run event$"#)]
async fn log_names_hooks(world: &mut CliWorld, a: String, b: String) {
    let log = venv_log(world);
    let event = (log.lines())
        .find(|l| l.contains("venv_hooks_not_run"))
        .unwrap_or_else(|| panic!("no venv_hooks_not_run in:\n{log}"));
    for name in [a, b] {
        assert!(event.contains(&name), "{name} is not in {event}");
    }
}

#[then("the log line names an existing file")]
async fn status_log_exists(world: &mut CliWorld) {
    let out = raw(world);
    let line = (out.lines())
        .find_map(|l| l.strip_prefix("  log            "))
        .unwrap_or_else(|| panic!("no log line in:\n{out}"));
    assert!(PathBuf::from(line.trim()).is_file(), "{line} is not a file");
}

#[then(regex = r#"^the "([^"]+)" line says "relinked" and the "([^"]+)" line does not$"#)]
async fn relinked_marks(world: &mut CliWorld, marked: String, plain: String) {
    let out = raw(world);
    let line = |name: &str| {
        (out.lines())
            .find(|l| l.starts_with(name))
            .unwrap_or_else(|| panic!("no {name} line in:\n{out}"))
            .to_string()
    };
    assert!(line(&marked).contains("relinked"), "{out}");
    assert!(!line(&plain).contains("relinked"), "{out}");
}
