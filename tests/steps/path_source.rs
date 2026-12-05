//! Steps of the path-source scenarios of #101: a `[sources]` entry that is a
//! folder inside the project, each folder holding the fixture archives the
//! scenario says. The sandbox's local package folder stays empty unless a
//! step fills it.

use super::sources::fixture;
use crate::CliWorld;
use crate::support::project::{MANIFEST_FILE, ProjectManifest};
use cucumber::{given, then, when};
use std::path::{Path, PathBuf};

impl CliWorld {
    fn project_file(&self, relative: &str) -> PathBuf {
        self.sandbox.work_dir().join(relative)
    }

    /// Adds `line` to `[sources]`, after the entries already there.
    fn add_source_line(&self, line: &str) {
        let path = self.project_file(MANIFEST_FILE);
        let text = std::fs::read_to_string(&path).expect("read lvpm.toml");
        let at = text.find("defaults = false").expect("the defaults line");
        let edited = format!("{}{line}\n{}", &text[..at], &text[at..]);
        std::fs::write(&path, edited).expect("write lvpm.toml");
    }
}

#[given(regex = r#"^a project with labview "(\d{4})" and no source$"#)]
async fn project_without_sources(world: &mut CliWorld, year: String) {
    world.sandbox.clear_local_packages();
    let manifest = ProjectManifest::new().labview(&year).render();
    std::fs::write(world.project_file(MANIFEST_FILE), manifest).expect("write lvpm.toml");
    world.sandbox.make_empty_dest();
}

#[given(regex = r#"^the project folder "([^"]+)" holds "([^"]+)" (\S+)$"#)]
async fn folder_holds(world: &mut CliWorld, folder: String, name: String, version: String) {
    let package = fixture(&name, &version);
    let folder = world.project_file(&folder);
    std::fs::create_dir_all(&folder).expect("create the folder");
    std::fs::write(folder.join(package.file_name()), package.build_vip()).expect("write archive");
}

#[given(regex = r#"^lvpm\.toml has the path source "([^"]+)" for "([^"]+)"$"#)]
async fn has_path_source(world: &mut CliWorld, name: String, path: String) {
    world.add_source_line(&format!("{name} = {{ path = \"{path}\" }}"));
}

#[when(regex = r#"^lvpm\.toml names the path source "([^"]+)" for "([^"]+)"$"#)]
async fn names_path_source(world: &mut CliWorld, name: String, path: String) {
    let file = world.project_file(MANIFEST_FILE);
    let text = std::fs::read_to_string(&file).expect("read lvpm.toml");
    let start = text.find(&format!("{name} = {{")).expect("the source line");
    let end = start + text[start..].find('\n').expect("a line end");
    let line = format!("{name} = {{ path = \"{path}\" }}");
    std::fs::write(&file, format!("{}{line}{}", &text[..start], &text[end..])).expect("write");
}

#[given(regex = r#"^"([^"]+)" is replaced by other bytes$"#)]
async fn replaced(world: &mut CliWorld, file: String) {
    let path = world.project_file(&file);
    let mut bytes = std::fs::read(&path).expect("read the archive");
    bytes.extend_from_slice(b"other");
    std::fs::write(path, bytes).expect("write the archive");
}

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create the folder");
    for entry in std::fs::read_dir(from).expect("read the folder") {
        let entry = entry.expect("an entry");
        let target = to.join(entry.file_name());
        match entry.path().is_dir() {
            true => copy_tree(&entry.path(), &target),
            false => drop(std::fs::copy(entry.path(), target).expect("copy a file")),
        }
    }
}

#[given(
    regex = r#"^the project is cloned to "([^"]+)" with an empty cache and no sources\.local$"#
)]
async fn cloned(world: &mut CliWorld, clone: String) {
    let (work, clone) = (world.sandbox.work_dir(), world.sandbox.root().join(clone));
    copy_tree(&work, &clone);
    // The clone has no destination yet, as a fresh checkout has none.
    let _ = std::fs::remove_dir_all(clone.join(crate::support::sandbox::DEST_DIR));
    world.sandbox.clear_local_packages();
    world.sandbox.empty_cache();
}

#[when(regex = r#"^I run "lvpm ([^"]+)" in the clone$"#)]
async fn run_in_clone(world: &mut CliWorld, args: String) {
    let args: Vec<&str> = args.split_whitespace().collect();
    let output = world
        .sandbox
        .run_lvpm_in(&world.sandbox.root().join("clone"), &args, None);
    world.last_output = Some(world.sandbox.normalised(&output));
    world.last_raw_output = Some(output);
}

#[then(regex = r#"^"([^"]+)" (\S+) is installed in the clone$"#)]
async fn installed_in_clone(world: &mut CliWorld, name: String, version: String) {
    let dest = world
        .sandbox
        .root()
        .join("clone")
        .join(crate::support::sandbox::DEST_DIR);
    assert!(
        world.installed_at(&dest).contains(&(name.clone(), version)),
        "{}",
        world.printed()
    );
}

#[then("the command fails")]
async fn the_command_fails(world: &mut CliWorld) {
    world.assert_failed();
}

#[given(regex = r#"^the project folder "([^"]+)" holds a file "([^"]+)"$"#)]
async fn folder_holds_a_file(world: &mut CliWorld, folder: String, file: String) {
    let folder = world.project_file(&folder);
    std::fs::create_dir_all(&folder).expect("create the folder");
    std::fs::write(folder.join(file), b"not a package").expect("write the file");
}

#[then("dest holds no installed package")]
async fn nothing_installed(world: &mut CliWorld) {
    assert!(world.installed().is_empty(), "{:?}", world.installed());
}
