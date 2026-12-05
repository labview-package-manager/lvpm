//! Steps of the sync-creates-the-venv scenarios (#135).

use crate::CliWorld;
use crate::support::project::MANIFEST_FILE;
use cucumber::{given, then};

#[given(regex = r"^a project for LabVIEW (\d{4}) that reads only the local packages$")]
async fn local_project_for(world: &mut CliWorld, year: String) {
    world.sandbox.use_local_project(Some(&year));
}

#[then("a venv exists in the project")]
async fn a_venv_exists(world: &mut CliWorld) {
    let dir = world.sandbox.venv_dir();
    assert!(dir.is_dir(), "{} is missing", dir.display());
}

#[then("no venv exists in the project")]
async fn no_venv_exists(world: &mut CliWorld) {
    let dir = world.sandbox.venv_dir();
    assert!(!dir.exists(), "{} exists", dir.display());
}

#[then("lvpm.lock exists")]
async fn the_lock_exists(world: &mut CliWorld) {
    let lock = world.sandbox.work_dir().join("lvpm.lock");
    assert!(
        lock.is_file(),
        "no {} beside {MANIFEST_FILE}",
        lock.display()
    );
}
