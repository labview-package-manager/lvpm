//! Steps for the LabVIEW 2027 preferences-layout issue.

use cucumber::{given, then, when};
use crate::CliWorld;
use std::path::PathBuf;

fn fake_install(world: &mut CliWorld, year: u32) -> PathBuf {
    let labview = world.sandbox.root().join(format!("LabVIEW {year}"));
    std::fs::create_dir_all(labview.join("vi.lib")).unwrap();
    std::fs::write(labview.join(if cfg!(windows) { "LabVIEW.exe" } else { "labview" }), b"")
        .unwrap();
    let home = world.sandbox.root().join("LabVIEW-Data-Home");
    std::fs::create_dir_all(&home).unwrap();
    world.sandbox.set_child_env("HOME", &home.to_string_lossy());
    world.sandbox.set_child_env("USERPROFILE", &home.to_string_lossy());
    let fake = format!("{}.0,64,{}", year - 2000, labview.display());
    world.sandbox.set_child_env("LVPM_FAKE_LABVIEW", &fake);
    world.sandbox.use_local_project(Some(&year.to_string()));
    labview
}

#[given("a LabVIEW 2027 installation with an ini in LabVIEW Data setting custom=True")]
async fn labview2027_data_ini(world: &mut CliWorld) {
    let labview = fake_install(world, 2027);
    let home = world.sandbox.root().join("LabVIEW-Data-Home");
    if cfg!(windows) {
        let data = home.join("Documents").join("LabVIEW Data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("LabVIEW.ini"), "[LabVIEW]\r\ncustom=True\r\n").unwrap();
    } else {
        let config = home.join("natinst/.config/LabVIEW-2027");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("labview.conf"), "[LabVIEW]\ncustom=True\n").unwrap();
    }
    let _ = labview;
}

#[given("a LabVIEW 2027 installation with no ini anywhere")]
async fn labview2027_no_ini(world: &mut CliWorld) {
    let _ = fake_install(world, 2027);
}

#[given("a LabVIEW 2026 installation with LabVIEW.ini beside its executable")]
async fn labview2026_exe_ini(world: &mut CliWorld) {
    let labview = fake_install(world, 2026);
    if cfg!(windows) {
        std::fs::write(labview.join("LabVIEW.ini"), "[LabVIEW]\r\ncustom=True\r\n").unwrap();
    } else {
        let home = world.sandbox.root().join("LabVIEW-Data-Home");
        let config = home.join("natinst/.config/LabVIEW-2026");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("labview.conf"), "[LabVIEW]\ncustom=True\n").unwrap();
    }
}

#[given("a LabVIEW 2027 installation")]
async fn labview2027_installation(world: &mut CliWorld) {
    let _ = fake_install(world, 2027);
}

#[given("lvpm is not elevated")]
async fn lvpm_not_elevated(world: &mut CliWorld) {
    // A CI runner is elevated; a debug lvpm takes this in place of its token.
    world.sandbox.set_child_env("LVPM_FAKE_ELEVATED", "0");
}

#[when("I create and start its venv")]
async fn create_and_start(world: &mut CliWorld) {
    world.run("lvpm venv create", None);
    assert_eq!(world.last_output.as_ref().unwrap().exit_code, 0);
    world.run("lvpm launch", None);
}

#[then("the venv labview.ini contains custom=True")]
async fn ini_contains_custom(world: &mut CliWorld) {
    let ini = world.sandbox.work_dir().join(".lv-venv/labview.ini");
    let text = std::fs::read_to_string(ini).unwrap();
    assert!(text.to_ascii_lowercase().contains("custom=true"));
}

#[then("the venv labview.ini contains lvpm's LVAddons, VI Server, cache and data keys")]
#[then("the venv labview.ini contains lvpm's keys")]
async fn ini_contains_lvpm_keys(world: &mut CliWorld) {
    let ini = world.sandbox.work_dir().join(".lv-venv/labview.ini");
    let text = std::fs::read_to_string(ini).unwrap();
    for key in [
        "LVAddons.AdditionalLocations",
        "server.tcp.enabled",
        "server.tcp.port",
        "CompiledObjCacheRoot",
        "DefaultDataFileLocation",
    ] {
        assert!(text.contains(key), "missing {key} in {text}");
    }
}

#[then("the venv labview.ini is copied from that executable-directory ini")]
async fn ini_is_copied(world: &mut CliWorld) {
    ini_contains_custom(world).await;
}

#[then("the command fails before writing a file")]
async fn global_fails(world: &mut CliWorld) {
    assert_ne!(world.last_output.as_ref().unwrap().exit_code, 0);
    let vi_lib = world.sandbox.root().join("LabVIEW 2027").join("vi.lib");
    let written: Vec<_> = std::fs::read_dir(&vi_lib).unwrap().collect();
    assert!(written.is_empty(), "{} has {written:?}", vi_lib.display());
}

#[then("the error says to run lvpm as administrator")]
async fn global_error_names_admin(world: &mut CliWorld) {
    let output = world.last_output.as_ref().unwrap();
    let text = format!("{}{}", output.stdout, output.stderr);
    assert!(text.to_ascii_lowercase().contains("administrator"), "{text}");
}
