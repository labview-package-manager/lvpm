//! Steps of the public index scenario (#57): real packages from the public
//! indexes, as e2e/src/public.rs installs them. `@disposable-labview` only,
//! which also keeps it off the network on a plain `cargo test`.

use crate::CliWorld;
use crate::support::project::MANIFEST_FILE;
use crate::support::sandbox::{NO_PROXY_ENV_VARS, PROXY_ENV_VARS};
use crate::support::snapshot::{self, Snapshot};
use cucumber::{given, then, when};
use std::path::{Path, PathBuf};

/// LUnit, a test framework with its own dependencies; G-Image, which ships
/// the Call Library links VI Package Builder breaks (e2e's PACKAGES).
const PACKAGES: [&str; 2] = ["astemes_lib_lunit", "dataflow_g_lib_g_image"];

#[given(
    "a disposable LabVIEW 2026 and a project for it asking the public indexes for LUnit and G-Image"
)]
async fn public_project(world: &mut CliWorld) {
    world.sandbox.use_disposable_labview();
    world.sandbox.detect_labview();
    let dependencies: String = PACKAGES.iter().map(|p| format!("{p} = \"*\"\n")).collect();
    std::fs::write(
        world.sandbox.work_dir().join(MANIFEST_FILE),
        format!(
            "[project]\nname = \"e2e-public\"\nversion = \"0.1.0\"\nlabview = \">=2026\"\n\n\
             [dependencies]\n{dependencies}"
        ),
    )
    .expect("write lvpm.toml");
    // Past the sandbox's loopback proxy, which keeps every other scenario
    // off the network.
    for name in PROXY_ENV_VARS {
        world.sandbox.set_child_env(name, "");
    }
    for name in NO_PROXY_ENV_VARS {
        world.sandbox.set_child_env(name, "*");
    }
}

/// The LabVIEW folder, without LabVIEW's own writes: its compile cache, and on
/// Windows the preferences it saves as it closes.
fn tree(root: &Path) -> Snapshot {
    let mut tree = snapshot::scan(root, None, &[]).unwrap_or_else(|e| panic!("{e}"));
    tree.retain(|path, _| {
        !path.starts_with("VIObjCache") && !(cfg!(windows) && path == Path::new("LabVIEW.ini"))
    });
    tree
}

#[given("a snapshot of the LabVIEW tree")]
#[when("I take a snapshot of the LabVIEW tree")]
async fn snapshot(world: &mut CliWorld) {
    world.labview_tree = Some(tree(&world.sandbox.labview_dir()));
}

/// How many changes or missing files a failed check lists; the rest are
/// counted.
const LISTED_MAX: usize = 20;

#[then("the LabVIEW tree is as in the snapshot: no file added, gone or changed")]
async fn tree_unchanged(world: &mut CliWorld) {
    let root = world.sandbox.labview_dir();
    let before = world.labview_tree.as_ref().expect("a snapshot was taken");
    let changes = snapshot::diff(&root, before, &tree(&root));
    let mut report: String = (changes.iter().take(LISTED_MAX))
        .map(|c| format!("  {}\n", c.describe()))
        .collect();
    if changes.len() > LISTED_MAX {
        report += &format!("  ... and {} more\n", changes.len() - LISTED_MAX);
    }
    assert!(changes.is_empty(), "{} changes:\n{report}", changes.len());
}

#[then("stdout lists every package lvpm.toml declares")]
async fn list_complete(world: &mut CliWorld) {
    let out = &world
        .last_output
        .as_ref()
        .expect("a command was run")
        .stdout;
    let lines: Vec<String> = out.lines().map(str::to_lowercase).collect();
    let missing: Vec<&str> = (PACKAGES.iter().copied())
        .filter(|p| !lines.iter().any(|l| l.starts_with(&format!("{p} "))))
        .collect();
    assert!(
        missing.is_empty(),
        "missing from `lvpm list`: {missing:?}\n{out}"
    );
}

#[then("every file in lvpm's install records is on disk")]
async fn records_on_disk(_world: &mut CliWorld) {
    let mut files = Vec::new();
    for target in std::fs::read_dir(crate::support::global::store()).expect("read lvpm's store") {
        let installed = target.expect("a store entry").path().join("installed");
        let Ok(entries) = std::fs::read_dir(&installed) else {
            continue;
        };
        for record in entries {
            let path = record.expect("a record").path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("read a record");
            let m: serde_json::Value = serde_json::from_str(&text).expect("a record is JSON");
            let name = m["name"].as_str().unwrap_or("?").to_string();
            for f in m["files"].as_array().into_iter().flatten() {
                files.push((name.clone(), PathBuf::from(f.as_str().unwrap_or_default())));
            }
        }
    }
    assert!(!files.is_empty(), "no files in the install records");
    // A link counts as on disk even if what it points to is not.
    let missing: Vec<String> = (files.iter())
        .filter(|(_, f)| std::fs::symlink_metadata(f).is_err())
        .map(|(name, f)| format!("{name}: {}", f.display()))
        .collect();
    assert!(
        missing.is_empty(),
        "{} of {} recorded file(s) not on disk:\n{}",
        missing.len(),
        files.len(),
        missing[..missing.len().min(LISTED_MAX)].join("\n")
    );
}
