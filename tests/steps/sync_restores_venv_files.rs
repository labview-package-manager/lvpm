//! Steps of the sync-restores-missing-files scenarios (#134): damage a venv
//! package's recorded files, and check that they are back.

use super::direct_uninstall::read_record;
use crate::CliWorld;
use crate::support::e2e_packages::write_vip;
use cucumber::{given, then};
use std::path::PathBuf;

/// The files `name`'s install record lists, as paths from where lvpm ran.
fn recorded_files(world: &CliWorld, name: &str) -> Vec<PathBuf> {
    let record = read_record(world, name);
    let files: Vec<PathBuf> = (record["files"].as_array().expect("files"))
        .iter()
        .map(|f| world.sandbox.work_dir().join(f.as_str().expect("a path")))
        .collect();
    assert!(!files.is_empty(), "{name}'s record lists no files");
    files
}

#[given(
    regex = r#"^a local package "([^"]+)" placing two files, a\.txt and b\.txt, in its own vi\.lib folder$"#
)]
async fn two_file_package(world: &mut CliWorld, name: String) {
    let target = format!("<vi.lib>/{name}");
    write_vip(
        &world.sandbox,
        &name,
        "",
        &target,
        &[("a.txt", b"a"), ("b.txt", b"b")],
    );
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
