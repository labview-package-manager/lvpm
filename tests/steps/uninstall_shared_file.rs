//! Steps of the shared-file uninstall scenarios (#139): two local packages
//! that record one file, installed into a prefix tree.

use crate::CliWorld;
use crate::steps::run::run_ok;
use crate::support::e2e_packages::write_vip;
use cucumber::{given, then};
use std::path::{Path, PathBuf};

const SHARED: &str = "dir.mnu";
const SHARED_DIR: &str = "<menus>/Categories/OpenG";

fn tree(world: &CliWorld, dest: &str) -> PathBuf {
    world.sandbox.work_dir().join(dest)
}

/// The files `name`'s install record lists in `dest`.
fn recorded(world: &CliWorld, dest: &str, name: &str) -> Vec<String> {
    let path = tree(world, dest)
        .join(".lvpm/installed")
        .join(format!("{name}.json"));
    let text = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let record: serde_json::Value = serde_json::from_slice(&text).expect("a record is JSON");
    (record["files"].as_array().expect("files"))
        .iter()
        .map(|f| f.as_str().expect("a path").replace('\\', "/"))
        .collect()
}

/// Every file below `dir`, `.lvpm` excluded, as `/` paths.
fn files_below(dir: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = entry.path();
            if p.is_dir() && entry.file_name() != ".lvpm" {
                todo.push(p);
            } else if p.is_file() && !p.starts_with(dir.join(".lvpm")) {
                found.push(p.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    found
}

#[given(regex = r#"^two local packages "(\w+)" and "(\w+)" that both record "([^"]+)"$"#)]
async fn two_packages(world: &mut CliWorld, a: String, b: String, shared: String) {
    assert!(shared.ends_with(&format!("OpenG/{SHARED}")), "{shared}");
    for name in [a, b] {
        let own = format!("{name}.mnu");
        write_vip(
            &world.sandbox,
            &name,
            "",
            SHARED_DIR,
            &[(SHARED, b"palette"), (own.as_str(), b"own")],
        );
    }
}

#[given(regex = r#"^both are installed into the prefix tree "([^"]+)"$"#)]
async fn both_installed(world: &mut CliWorld, dest: String) {
    for name in ["alpha", "beta"] {
        run_ok(
            world,
            &format!("lvpm install {name} --no-project --prefix {dest}"),
        );
    }
}

#[then(regex = r#"^"([^"]+)" (holds|does not hold) "([^"]+)"$"#)]
async fn tree_holds(world: &mut CliWorld, dest: String, verb: String, file: String) {
    let present = files_below(&tree(world, &dest))
        .iter()
        .any(|f| f.ends_with(&file));
    assert_eq!(present, verb == "holds", "{file}: {:?}", world.last_output);
}

#[then(regex = r#"^the install record of "([^"]+)" in "([^"]+)" lists "([^"]+)"$"#)]
async fn record_lists(world: &mut CliWorld, name: String, dest: String, file: String) {
    assert!(
        recorded(world, &dest, &name)
            .iter()
            .any(|f| f.ends_with(&file))
    );
}

#[then(regex = r#"^"([^"]+)" holds no files of either package$"#)]
async fn holds_none(world: &mut CliWorld, dest: String) {
    let left = files_below(&tree(world, &dest));
    assert!(left.is_empty(), "{left:?}");
}

#[then(regex = r#"^"([^"]+)" still holds all of "(\w+)"'s own files$"#)]
async fn holds_its_own(world: &mut CliWorld, dest: String, name: String) {
    let held = files_below(&tree(world, &dest));
    for f in recorded(world, &dest, &name) {
        let held_it = held.iter().any(|h| h.ends_with(&f));
        assert!(held_it, "{f} is gone, held: {held:?}");
    }
}

/// alpha goes first and loses only its own file; beta, the last to record the
/// shared one, loses both.
#[then(regex = r#"^the printed file counts are the files each package alone recorded$"#)]
async fn counts_add_up(world: &mut CliWorld) {
    let out = world.last_output.as_ref().expect("a command was run");
    let counts: Vec<usize> = out
        .stdout
        .lines()
        .chain(out.stderr.lines())
        .filter_map(|l| l.strip_suffix(" files)")?.rsplit_once('(')?.1.parse().ok())
        .collect();
    assert_eq!(counts.len(), 2, "{out:?}");
    assert_eq!(counts, [1, 2], "{out:?}");
}
