//! Steps of the global install scenario (#57): the e2e suite's packages
//! installed into, relinked in and removed from the LabVIEW installation
//! itself. Only on a `@disposable-labview` machine: nothing here undoes
//! what a failed step leaves behind.

use crate::CliWorld;
use crate::steps::venv::labview_project;
use crate::support::e2e_packages::{
    CALL_VI, CALLER_VI, RELINK_PACKAGES_VI, write_caller, write_vip_spec,
};
use crate::support::global;
use crate::support::sandbox::{HOME_DIR, LABVIEW_YEAR};
use cucumber::{given, then, when};
use std::path::PathBuf;

/// A provider VI no package owns: every install and relink must leave it be.
const SENTINEL: &str = "resource/Framework/Providers/lvpm-e2e-unrelated.vi";

/// A path in the LabVIEW installation. Only a disposable one: these steps
/// write and delete there.
fn in_labview(world: &CliWorld, relative: &str) -> PathBuf {
    assert!(
        world.sandbox.is_disposable_labview(),
        "writing into the LabVIEW installation needs a disposable LabVIEW"
    );
    relative
        .split('/')
        .fold(world.sandbox.labview_dir(), |dir, part| dir.join(part))
}

fn documents(world: &CliWorld) -> PathBuf {
    world.sandbox.root().join(HOME_DIR).join("Documents")
}

#[given("a disposable LabVIEW 2026 and a project for it")]
async fn disposable_labview(world: &mut CliWorld) {
    world.sandbox.use_disposable_labview();
    labview_project(world).await;
}

/// The e2e suite's two packages, as e2e/src/fixtures.rs writes them: files
/// into `<vi.lib>`, `<OS User Documents>` and `<resource>`, both install
/// hooks, and a second group whose Target Dir is spelled with backslashes.
#[given(
    "the e2e packages lvpm_linux_test and lvpm_linux_relink_test, and the caller VI in caller/caller.vi"
)]
async fn e2e_packages(world: &mut CliWorld) {
    write_vip_spec(
        &world.sandbox,
        "lvpm_linux_test",
        r#"[Script VIs]
PreInstall="PreInstall.vi"
PostInstall="PostInstall.vi"

[File Group 0]
Target Dir="<vi.lib>/lvpm_linux_test"
Replace Mode="Always"
Num Files=3
File 0="Relink Packages.vi"
File 1="Test - Relink Packages E2E.vi"
File 2="E2E Call VI.vi"

[File Group 1]
Target Dir="<OS User Documents>/lvpm_linux_test"
Replace Mode="Always"
Num Files=1
File 0="readme.txt"

[File Group 2]
Target Dir="<resource>/Framework/Providers"
Replace Mode="Always"
Num Files=1
File 0="lvpm_linux_provider_test.vi"
"#,
        &[
            ("File Group 0/Relink Packages.vi", RELINK_PACKAGES_VI),
            ("File Group 0/Test - Relink Packages E2E.vi", CALLER_VI),
            ("File Group 0/E2E Call VI.vi", CALL_VI),
            ("File Group 1/readme.txt", b"lvpm e2e test\n"),
            ("File Group 2/lvpm_linux_provider_test.vi", CALL_VI),
            ("PreInstall.vi", CALL_VI),
            ("PostInstall.vi", CALL_VI),
        ],
    );
    write_vip_spec(
        &world.sandbox,
        "lvpm_linux_relink_test",
        r#"[File Group 0]
Target Dir="<vi.lib>/lvpm_linux_relink_test"
Replace Mode="Always"
Num Files=1
File 0="Test - Relink Packages E2E.vi"

[File Group 1]
Target Dir="<vi.lib>\lvpm_linux_relink_test\sub"
Replace Mode="Always"
Num Files=1
File 0="Relink Packages.vi"
"#,
        &[
            ("File Group 0/Test - Relink Packages E2E.vi", CALLER_VI),
            ("File Group 1/Relink Packages.vi", RELINK_PACKAGES_VI),
        ],
    );
    write_caller(&world.sandbox);
}

#[given("an unrelated provider VI in LabVIEW's Framework/Providers folder")]
async fn plant_sentinel(world: &mut CliWorld) {
    let sentinel = in_labview(world, SENTINEL);
    std::fs::create_dir_all(sentinel.parent().unwrap()).expect("create the providers folder");
    std::fs::write(&sentinel, CALLER_VI).expect("plant the provider VI");
}

#[then("the unrelated provider VI is unchanged")]
async fn sentinel_unchanged(world: &mut CliWorld) {
    let sentinel = in_labview(world, SENTINEL);
    let bytes = std::fs::read(&sentinel).unwrap_or_else(|e| panic!("{}: {e}", sentinel.display()));
    assert!(
        bytes == CALLER_VI,
        "the unrelated provider VI was rewritten"
    );
}

#[when("I take the unrelated provider VI away again")]
async fn remove_sentinel(world: &mut CliWorld) {
    std::fs::remove_file(in_labview(world, SENTINEL)).expect("remove the provider VI");
}

#[then(regex = r#"^LabVIEW holds "([^"]+)"$"#)]
async fn labview_holds(world: &mut CliWorld, relative: String) {
    let path = in_labview(world, &relative);
    assert!(
        path.is_file(),
        "{}: {:?}",
        path.display(),
        world.last_output
    );
}

#[then(regex = r#"^the home's Documents (holds|holds no) "([^"]+)"$"#)]
async fn documents_hold(world: &mut CliWorld, holds: String, relative: String) {
    let path = documents(world).join(relative);
    assert_eq!(path.exists(), holds == "holds", "{}", path.display());
}

#[then(regex = r#"^lvpm's store has an install record of "([^"]+)" for LabVIEW 2026$"#)]
async fn store_record(_world: &mut CliWorld, name: String) {
    let path = global::store()
        .join(format!("LabVIEW-{LABVIEW_YEAR}-64bit"))
        .join(global::INSTALLED_DIR)
        .join(format!("{name}.json"));
    assert!(path.is_file(), "{}", path.display());
}

#[then(regex = r"^stdout lists (\d+) packages? as relinked$")]
async fn relinked_count(world: &mut CliWorld, want: usize) {
    let out = &world
        .last_output
        .as_ref()
        .expect("a command was run")
        .stdout;
    let n = (out.lines())
        .filter(|l| l.contains("relinked") && !l.contains("NOT relinked"))
        .count();
    assert_eq!(n, want, "{out}");
}

/// The VI the install named in `relinking N folder(s) with <vi>`, run on one
/// folder: its walk must reach the subfolder a backslashed Target Dir made.
#[then(regex = r#"^the relink VI it named lists "([^"]+)" below "([^"]+)"$"#)]
async fn relink_vi_walks(world: &mut CliWorld, file: String, folder: String) {
    let pattern = regex::Regex::new(
        r"(?m)^relinking \d+ folder\(s\) with (.+?)(?:  \(\d+ covered by a parent\))?\r?$",
    )
    .unwrap();
    let raw = world.last_raw_output.as_ref().expect("a command was run");
    let text = format!("{}\n{}", raw.stdout, raw.stderr);
    let vi = pattern
        .captures(&text)
        .unwrap_or_else(|| panic!("no relink VI in:\n{text}"))[1]
        .to_string();
    let set = format!(
        "Folder to relink=str:{}",
        in_labview(world, &folder).display()
    );
    let args = [
        "vi-run",
        &vi,
        "--labview-version",
        LABVIEW_YEAR,
        "--set",
        &set,
        "--get",
        "all lv items",
    ];
    let out = world.sandbox.run_lvpm(&args, None);
    let listed = format!("{}\n{}", out.stdout, out.stderr);
    let file = regex::Regex::new(&regex::escape(&file).replace('/', r"[\\/]")).unwrap();
    assert!(file.is_match(&listed), "{listed}");
}

#[then(regex = r#"^LabVIEW's vi\.lib holds no folder starting "([^"]+)"$"#)]
async fn vi_lib_clean(world: &mut CliWorld, prefix: String) {
    let left: Vec<String> = std::fs::read_dir(in_labview(world, "vi.lib"))
        .expect("read vi.lib")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(&prefix))
        .collect();
    assert!(left.is_empty(), "left in vi.lib: {left:?}");
}
