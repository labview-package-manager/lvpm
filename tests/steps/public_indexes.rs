//! Steps of the public index scenario (#57): real packages from the public
//! indexes, as e2e/src/public.rs installs them. `@disposable-labview` only,
//! which also keeps it off the network on a plain `cargo test`.

use crate::CliWorld;
use crate::steps::global_install::store;
use crate::support::project::MANIFEST_FILE;
use crate::support::sandbox::{NO_PROXY_ENV_VARS, PROXY_ENV_VARS};
use cucumber::{given, then};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Every name under the LabVIEW folder, with a file's modification time; a
/// folder has none.
pub type Tree = BTreeMap<PathBuf, Option<SystemTime>>;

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
fn tree(root: &Path) -> Tree {
    fn walk(root: &Path, dir: &Path, tree: &mut Tree) {
        let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        for entry in entries {
            let path = entry.expect("a directory entry").path();
            let rel = path.strip_prefix(root).unwrap().to_path_buf();
            if rel == Path::new("VIObjCache") || (cfg!(windows) && rel == Path::new("LabVIEW.ini"))
            {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path).expect("a file's metadata");
            if meta.is_dir() {
                tree.insert(rel, None);
                walk(root, &path, tree);
            } else {
                tree.insert(rel, Some(meta.modified().expect("a modification time")));
            }
        }
    }
    let mut tree = Tree::new();
    walk(root, root, &mut tree);
    tree
}

#[given("a snapshot of the LabVIEW tree")]
#[then("a snapshot of the LabVIEW tree")]
async fn snapshot(world: &mut CliWorld) {
    world.labview_tree = Some(tree(&world.sandbox.labview_dir()));
}

/// The first twenty of a list, one per line.
fn first(list: &[String]) -> String {
    let mut s: String = list.iter().take(20).map(|l| format!("  {l}\n")).collect();
    if list.len() > 20 {
        s += &format!("  ... and {} more\n", list.len() - 20);
    }
    s
}

#[then("the LabVIEW tree is as in the snapshot: no file added, gone or changed")]
async fn tree_unchanged(world: &mut CliWorld) {
    let before = world.labview_tree.as_ref().expect("a snapshot was taken");
    let after = tree(&world.sandbox.labview_dir());
    let added: Vec<String> = (after.keys())
        .filter(|k| !before.contains_key(*k))
        .map(|k| k.display().to_string())
        .collect();
    let gone: Vec<String> = (before.keys())
        .filter(|k| !after.contains_key(*k))
        .map(|k| k.display().to_string())
        .collect();
    let changed: Vec<String> = (before.iter())
        .filter(|(k, t)| matches!((t, after.get(*k)), (Some(a), Some(Some(b))) if a != b))
        .map(|(k, _)| k.display().to_string())
        .collect();
    let mut report = String::new();
    for (what, list) in [("added", &added), ("gone", &gone), ("changed", &changed)] {
        if !list.is_empty() {
            report += &format!("{} {what}:\n{}\n", list.len(), first(list));
        }
    }
    assert!(report.is_empty(), "{report}");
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
    for target in std::fs::read_dir(store()).expect("read lvpm's store") {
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
        first(&missing)
    );
}
