//! Steps of the `lvpm import` scenarios of #101: a `.vipc` whose archives are
//! extracted into a folder of the project, and the `[sources]` entry for it.

use super::init::vipc_with_archives;
use super::sources::fixture;
use crate::CliWorld;
use cucumber::{given, then, when};
use std::path::PathBuf;

impl CliWorld {
    fn project_path(&self, relative: &str) -> PathBuf {
        self.sandbox.work_dir().join(relative)
    }

    fn write_vipc(&self, path: &std::path::Path, name: &str, version: &str, held: bool) {
        let archive = fixture(name, version).build_vip();
        let entry = format!("Packages/{name}-{version}.vip");
        let archives: Vec<(&str, &[u8])> = match held {
            true => vec![(entry.as_str(), archive.as_slice())],
            false => Vec::new(),
        };
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("create the folder");
        std::fs::write(path, vipc_with_archives(name, version, &archives)).expect("write .vipc");
    }

    /// The `path` of every `[sources]` entry that has one.
    fn path_sources(&self) -> Vec<String> {
        let manifest: toml::Table = self.manifest_text().parse().expect("lvpm.toml is TOML");
        let Some(sources) = manifest.get("sources").and_then(toml::Value::as_table) else {
            return Vec::new();
        };
        sources
            .values()
            .filter_map(|entry| entry.get("path")?.as_str().map(String::from))
            .collect()
    }
}

#[given(regex = r#"^the project file "([^"]+)" holds "([^"]+)" (\S+)$"#)]
async fn vipc_holds(world: &mut CliWorld, file: String, name: String, version: String) {
    world.write_vipc(&world.project_path(&file), &name, &version, true);
}

#[given(regex = r#"^the project file "([^"]+)" names "([^"]+)" (\S+) without holding it$"#)]
async fn vipc_names(world: &mut CliWorld, file: String, name: String, version: String) {
    world.write_vipc(&world.project_path(&file), &name, &version, false);
}

fn outside(world: &CliWorld, file: &str) -> PathBuf {
    world.sandbox.root().join("elsewhere").join(file)
}

#[given(regex = r#"^the \.vipc "([^"]+)" kept outside the project holds "([^"]+)" (\S+)$"#)]
async fn outside_vipc_holds(world: &mut CliWorld, file: String, name: String, version: String) {
    world.write_vipc(&outside(world, &file), &name, &version, true);
}

#[when("I import the .vipc kept outside the project")]
async fn import_outside(world: &mut CliWorld) {
    let file = outside(world, "p.vipc");
    let output = world.sandbox.run_lvpm_in(
        &world.sandbox.work_dir(),
        &["import", &file.display().to_string()],
        None,
    );
    world.last_output = Some(world.sandbox.normalised(&output));
    world.last_raw_output = Some(output);
}

#[given(regex = r#"^the project folder "([^"]+)" holds "([^"]+)" with other bytes$"#)]
async fn folder_holds_other_bytes(world: &mut CliWorld, folder: String, file: String) {
    let folder = world.project_path(&folder);
    std::fs::create_dir_all(&folder).expect("create the folder");
    std::fs::write(folder.join(file), b"other bytes").expect("write the file");
}

#[then(regex = r#"^the project folder "([^"]+)" holds "([^"]+)"$"#)]
async fn folder_holds_file(world: &mut CliWorld, folder: String, file: String) {
    let path = world.project_path(&folder).join(&file);
    assert!(path.is_file(), "{} is not there", path.display());
}

#[then(regex = r#"^the project folder "([^"]+)" holds no "([^"]+)"$"#)]
async fn folder_holds_no_file(world: &mut CliWorld, folder: String, file: String) {
    let path = world.project_path(&folder).join(&file);
    assert!(!path.exists(), "{} is there", path.display());
}

#[then(regex = r#"^lvpm\.toml has a path source for "([^"]+)"$"#)]
async fn has_a_path_source(world: &mut CliWorld, folder: String) {
    let found = world.path_sources();
    assert!(found.contains(&folder), "path sources: {found:?}");
}

#[then(regex = r#"^lvpm\.toml has one path source for "([^"]+)"$"#)]
async fn has_one_path_source(world: &mut CliWorld, folder: String) {
    assert_eq!(world.path_sources(), [folder]);
}

#[then("lvpm.toml has no path source")]
async fn has_no_path_source(world: &mut CliWorld) {
    assert_eq!(world.path_sources(), Vec::<String>::new());
}

#[then(regex = r#"^the project depends on "([^"]+)"$"#)]
async fn depends_on(world: &mut CliWorld, name: String) {
    let manifest: toml::Table = world.manifest_text().parse().expect("lvpm.toml is TOML");
    let dependencies = manifest.get("dependencies").and_then(toml::Value::as_table);
    assert!(
        dependencies.is_some_and(|table| table.contains_key(&name)),
        "{name} is not in [dependencies]: {manifest:?}"
    );
}

#[given(regex = r#"^the folder "([^"]+)" outside the project holds "([^"]+)" (\S+)$"#)]
async fn outside_folder_holds(world: &mut CliWorld, folder: String, name: String, version: String) {
    let package = fixture(&name, &version);
    let folder = outside(world, &folder);
    std::fs::create_dir_all(&folder).expect("create the folder");
    std::fs::write(folder.join(package.file_name()), package.build_vip()).expect("write archive");
}

#[when(regex = r#"^I import the folder "([^"]+)" outside the project with "lvpm cache add"$"#)]
async fn cache_add_outside(world: &mut CliWorld, folder: String) {
    let folder = outside(world, &folder);
    let output = world.sandbox.run_lvpm_in(
        &world.sandbox.work_dir(),
        &["cache", "add", &folder.display().to_string()],
        None,
    );
    world.last_output = Some(world.sandbox.normalised(&output));
    world.last_raw_output = Some(output);
}

#[then("nothing suggests a [sources] line")]
async fn no_suggestion(world: &mut CliWorld) {
    let printed = world.printed();
    assert!(!printed.contains("[sources]"), "in:\n{printed}");
}
