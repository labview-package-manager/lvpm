//! Steps of the direct uninstall scenarios (#57): a venv on a stand-in
//! LabVIEW (`LVPM_FAKE_LABVIEW`, read by debug builds only), packages written
//! as raw `.vip` files, so a spec can say what the fixture model cannot (a
//! backslashed Target Dir), and the venv's install records.

use crate::CliWorld;
use crate::support::project::MANIFEST_FILE;
use crate::support::sandbox::LOCAL_PACKAGES_DIR;
use cucumber::{given, then};
use std::io::Write;
use std::path::PathBuf;

/// What every package of these scenarios installs, beside its spec.
const PAYLOAD: &str = "fixture.txt";
/// The stand-in installation, below the sandbox root.
const STAND_IN_DIR: &str = "stand-in-labview";
#[cfg(windows)]
const STAND_IN_EXE: &str = "LabVIEW.exe";
#[cfg(not(windows))]
const STAND_IN_EXE: &str = "labview";

/// Write `<name>-1.0.vip` into the local package folder: one file group,
/// `fixture.txt`, placed under `target_dir`.
pub(super) fn write_package(world: &CliWorld, name: &str, requires: &str, target_dir: &str) {
    write_vip(world, name, requires, target_dir, &[(PAYLOAD, b"fixture")]);
}

/// Write `<name>-1.0.vip` into the local package folder: one file group,
/// `files`, placed under `target_dir`.
pub(super) fn write_vip(
    world: &CliWorld,
    name: &str,
    requires: &str,
    target_dir: &str,
    files: &[(&str, &[u8])],
) {
    let list: String = (files.iter().enumerate())
        .map(|(i, (file, _))| format!("File {i}=\"{file}\"\n"))
        .collect();
    let spec = format!(
        "[Dependencies]\nRequires=\"{requires}\"\n\
         [File Group 0]\nTarget Dir=\"{target_dir}\"\nNum Files={}\n{list}",
        files.len()
    );
    let members: Vec<(String, &[u8])> = (files.iter())
        .map(|(file, bytes)| (format!("File Group 0/{file}"), *bytes))
        .collect();
    let members: Vec<(&str, &[u8])> = (members.iter())
        .map(|(path, bytes)| (path.as_str(), *bytes))
        .collect();
    write_vip_spec(world, name, &spec, &members);
}

/// Write `<name>-1.0.vip` into the local package folder: `spec` after its
/// `[Package]` section, and `members` at their paths in the archive.
pub(super) fn write_vip_spec(world: &CliWorld, name: &str, spec: &str, members: &[(&str, &[u8])]) {
    let path = world
        .sandbox
        .root()
        .join(LOCAL_PACKAGES_DIR)
        .join(format!("{name}-1.0.vip"));
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).expect("create the package"));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file("spec", options).expect("start the spec");
    write!(zip, "[Package]\nName=\"{name}\"\nVersion=\"1.0\"\n{spec}").expect("write the spec");
    for (member, bytes) in members {
        zip.start_file(*member, options).expect("start a member");
        zip.write_all(bytes).expect("write a member");
    }
    zip.finish().expect("finish the package");
}

fn record(world: &CliWorld, name: &str) -> PathBuf {
    world
        .sandbox
        .venv_dir()
        .join("installed")
        .join(format!("{name}.json"))
}

fn read_record(world: &CliWorld, name: &str) -> serde_json::Value {
    let path = record(world, name);
    let text = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_slice(&text).expect("an install record is JSON")
}

pub(super) fn run_ok(world: &mut CliWorld, command_line: &str) {
    world.run(command_line, None);
    let out = world.last_output.as_ref().expect("a command was run");
    assert_eq!(out.exit_code, 0, "{out:?}");
}

/// An empty LabVIEW 2099 folder (its executable present, so nothing starts)
/// that lvpm takes for the only installation.
#[given("a stand-in LabVIEW 2099")]
pub(super) async fn stand_in_labview(world: &mut CliWorld) {
    let labview = world.sandbox.root().join(STAND_IN_DIR);
    std::fs::create_dir_all(labview.join("vi.lib")).expect("create the stand-in");
    std::fs::write(labview.join(STAND_IN_EXE), b"").expect("write the stand-in executable");
    std::fs::write(
        labview.join("LabVIEW.ini"),
        "[LabVIEW]\r\nserver.tcp.port=3363\r\n",
    )
    .expect("write the stand-in ini");
    let fake = format!("99.0,64,{}", labview.display());
    world.sandbox.set_child_env("LVPM_FAKE_LABVIEW", &fake);
}

/// The stand-in, a project for it reading only the local packages, and its venv.
#[given("a venv on a stand-in LabVIEW, for a project that reads only the local packages")]
async fn venv_on_a_stand_in(world: &mut CliWorld) {
    stand_in_labview(world).await;
    world.sandbox.use_local_project(Some("2099"));
    run_ok(world, "lvpm venv create");
}

#[given("these local packages, each placing fixture.txt in its own vi.lib folder:")]
async fn local_packages(world: &mut CliWorld, step: &cucumber::gherkin::Step) {
    let table = step.table.as_ref().expect("a table of packages");
    for row in table.rows.iter().skip(1) {
        let name = &row[0];
        write_package(world, name, &row[1], &format!("<vi.lib>/{name}"));
    }
}

#[given(regex = r#"^a local package "([^"]+)" whose Target Dir is "([^"]+)"$"#)]
async fn local_package_with_target_dir(world: &mut CliWorld, name: String, target_dir: String) {
    write_package(world, &name, "", &target_dir);
}

#[given(regex = r#"^lvpm\.toml declares "([^"]+)" in \[(dependencies|dependency-groups\.test)\]$"#)]
async fn manifest_declares(world: &mut CliWorld, name: String, table: String) {
    let path = world.sandbox.work_dir().join(MANIFEST_FILE);
    let text = std::fs::read_to_string(&path).expect("read lvpm.toml");
    let mut manifest: toml::Table = text.parse().expect("lvpm.toml is TOML");
    let mut entries = &mut manifest;
    for key in table.split('.') {
        entries = entries
            .entry(key)
            .or_insert_with(|| toml::Table::new().into())
            .as_table_mut()
            .expect("a table");
    }
    entries.insert(name, "*".into());
    std::fs::write(&path, toml::to_string(&manifest).expect("render lvpm.toml"))
        .expect("write lvpm.toml");
}

#[given(regex = r#"^"(lvpm [^"]+)" has succeeded$"#)]
async fn has_succeeded(world: &mut CliWorld, command_line: String) {
    run_ok(world, &command_line);
}

#[given(regex = r#"^the install record of "([^"]+)" has no dependency list$"#)]
async fn record_without_dependencies(world: &mut CliWorld, name: String) {
    let mut data = read_record(world, &name);
    data.as_object_mut()
        .expect("an install record is an object")
        .remove("dependencies")
        .expect("the record had a dependency list");
    std::fs::write(
        record(world, &name),
        serde_json::to_vec_pretty(&data).expect("render the record"),
    )
    .expect("write the record");
}

#[then("the install records list these dependencies:")]
async fn records_list_dependencies(world: &mut CliWorld, step: &cucumber::gherkin::Step) {
    let table = step.table.as_ref().expect("a table of records");
    for row in table.rows.iter().skip(1) {
        let want: Vec<&str> = row[1].split(", ").filter(|d| !d.is_empty()).collect();
        let data = read_record(world, &row[0]);
        assert_eq!(data["dependencies"], serde_json::json!(want), "{}", row[0]);
    }
}

#[then(regex = r#"^the venv has install records for exactly (.+)$"#)]
async fn records_exactly(world: &mut CliWorld, names: String) {
    let mut want: Vec<String> = names.split(", ").map(str::to_owned).collect();
    want.sort();
    assert_eq!(record_names(world), want, "{:?}", world.last_output);
}

#[then("the venv has no install records")]
async fn no_records(world: &mut CliWorld) {
    let have = record_names(world);
    assert!(have.is_empty(), "{have:?}: {:?}", world.last_output);
}

/// The packages the venv has install records for, sorted.
fn record_names(world: &CliWorld) -> Vec<String> {
    let dir = world.sandbox.venv_dir().join("installed");
    let mut have: Vec<String> = std::fs::read_dir(&dir)
        .map(|entries| {
            entries
                .map(|e| e.expect("a directory entry").file_name())
                .filter_map(|n| n.to_str()?.strip_suffix(".json").map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    have.sort();
    have
}

/// The path after the package name is below the venv's `packages/<name>/1`.
#[then(regex = r#"^the venv holds "([^"/]+)/([^"]+)"$"#)]
async fn venv_holds(world: &mut CliWorld, package: String, relative: String) {
    let path = world
        .sandbox
        .venv_dir()
        .join("packages")
        .join(&package)
        .join("1")
        .join(&relative);
    assert!(
        path.is_file(),
        "{}: {:?}",
        path.display(),
        world.last_output
    );
}

#[then(regex = r#"^the venv holds no files of "([^"]+)"$"#)]
async fn venv_holds_none_of(world: &mut CliWorld, package: String) {
    let path = world.sandbox.venv_dir().join("packages").join(&package);
    assert!(
        !path.exists(),
        "{}: {:?}",
        path.display(),
        world.last_output
    );
}
