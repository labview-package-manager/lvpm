//! Steps of the sync-restores-missing-files scenarios (#134): damage a venv
//! package's recorded files, and check that they are back.

use crate::CliWorld;
use cucumber::{given, then};
use std::path::PathBuf;

/// The files `name`'s install record lists, as paths from where lvpm ran.
fn recorded_files(world: &CliWorld, name: &str) -> Vec<PathBuf> {
    let record = world
        .sandbox
        .venv_dir()
        .join("installed")
        .join(format!("{name}.json"));
    let text = std::fs::read(&record).unwrap_or_else(|e| panic!("{}: {e}", record.display()));
    let data: serde_json::Value = serde_json::from_slice(&text).expect("a record is JSON");
    let files: Vec<PathBuf> = (data["files"].as_array().expect("files"))
        .iter()
        .map(|f| world.sandbox.work_dir().join(f.as_str().expect("a path")))
        .collect();
    assert!(!files.is_empty(), "{name}'s record lists no files");
    files
}

#[given(regex = r"^one of (\w+)'s files in the venv is deleted$")]
async fn one_file_deleted(world: &mut CliWorld, name: String) {
    let file = recorded_files(world, &name).remove(0);
    std::fs::remove_file(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
}

#[given(regex = r"^all of (\w+)'s files in the venv are deleted$")]
async fn all_files_deleted(world: &mut CliWorld, name: String) {
    for file in recorded_files(world, &name) {
        std::fs::remove_file(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    }
}

#[then(regex = r"^all of (\w+)'s files exist in the venv$")]
async fn all_files_exist(world: &mut CliWorld, name: String) {
    for file in recorded_files(world, &name) {
        assert!(file.is_file(), "{} is missing", file.display());
    }
}

#[given(regex = r#"^"(lvpm [^"]+)" has failed$"#)]
async fn has_failed(world: &mut CliWorld, command_line: String) {
    world.run(&command_line, None);
    let out = world.last_output.as_ref().expect("a command was run");
    assert_ne!(out.exit_code, 0, "{out:?}");
}

#[then(regex = r#"^"(lvpm [^"]+)" succeeds$"#)]
async fn command_succeeds(world: &mut CliWorld, command_line: String) {
    super::run::run_ok(world, &command_line);
}
