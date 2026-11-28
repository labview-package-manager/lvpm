//! Steps of the global install scenario (#57): the e2e suite's packages
//! installed into, relinked in and removed from the LabVIEW installation
//! itself. Only on a `@disposable-labview` machine: nothing here undoes
//! what a failed step leaves behind.

use crate::CliWorld;
use crate::steps::direct_uninstall::write_vip_spec;
use crate::steps::venv::labview_project;
use crate::support::sandbox::HOME_DIR;
use crate::support::{global, process};
use cucumber::{given, then};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

/// The e2e suite's VIs (e2e/src/fixtures.rs ships the same files): the
/// caller calls `E2E Call VI.vi` from `<vilib>/lvpm_linux_test`.
pub(super) const CALLER_VI: &[u8] = include_bytes!("../../tools/Test - Relink Packages E2E.vi");
pub(super) const CALL_VI: &[u8] = include_bytes!("../../tools/E2E Call VI.vi");
pub(super) const RELINK_PACKAGES_VI: &[u8] = include_bytes!("../../tools/Relink Packages.vi");
/// A provider VI no package owns: every install and relink must leave it be.
const SENTINEL: &str = "resource/Framework/Providers/lvpm-e2e-unrelated.vi";
const PORT_QUIET_DEADLINE: Duration = Duration::from_secs(120);
/// How long a LabVIEW gets to exit, as e2e's `wait_for_labview_to_exit(30)`.
const EXIT_DEADLINE_SECS: u64 = 30;
/// How long LabVIEWCLI gets to ask LabVIEW to close.
const CLOSE_DEADLINE: Duration = Duration::from_secs(120);

fn in_labview(world: &CliWorld, relative: &str) -> PathBuf {
    relative
        .split('/')
        .fold(world.sandbox.labview_dir(), |dir, part| dir.join(part))
}

fn documents(world: &CliWorld) -> PathBuf {
    world.sandbox.root().join(HOME_DIR).join("Documents")
}

fn output_text(world: &CliWorld) -> String {
    let out = world.last_output.as_ref().expect("a command was run");
    format!("{}\n{}", out.stdout, out.stderr)
}

/// lvpm's store for installations: `%ProgramData%/lvpm`, `/var/lib/lvpm`.
pub(super) fn store() -> PathBuf {
    match cfg!(windows) {
        true => global::store_dir(&global::program_data()),
        false => PathBuf::from("/var/lib/lvpm"),
    }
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
        world,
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
        world,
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
    write_caller(world);
}

/// The caller in a folder of its own: LabVIEW searches a missing subVI below
/// the top-level VI's folder, and must not find one there.
pub(super) fn write_caller(world: &CliWorld) {
    let dir = world.sandbox.work_dir().join("caller");
    std::fs::create_dir_all(&dir).expect("create the caller folder");
    std::fs::write(dir.join("caller.vi"), CALLER_VI).expect("write the caller");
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

#[then("the unrelated provider VI is taken away again")]
async fn remove_sentinel(world: &mut CliWorld) {
    std::fs::remove_file(in_labview(world, SENTINEL)).expect("remove the provider VI");
}

#[then(regex = r#"^the command's output matches "(.+)"$"#)]
async fn output_matches(world: &mut CliWorld, pattern: String) {
    let text = output_text(world);
    let re = regex::Regex::new(&pattern).expect("a valid pattern");
    assert!(re.is_match(&text), "no match for /{pattern}/ in:\n{text}");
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
    let path = store()
        .join("LabVIEW-2026-64bit")
        .join("installed")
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
        "2026",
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

fn labview_running() -> bool {
    match cfg!(windows) {
        // tasklist exits 0 when nothing matches, and says so on stdout.
        true => Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq LabVIEW.exe", "/NH"])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("LabVIEW.exe")),
        false => Command::new("pgrep")
            .args(["-x", "labview"])
            .output()
            .is_ok_and(|o| o.status.success()),
    }
}

fn wait_for_labview_to_exit() -> bool {
    for _ in 0..EXIT_DEADLINE_SECS {
        if !labview_running() {
            return true;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    !labview_running()
}

/// The global LabVIEW's VI Server port: `LabVIEW.ini` beside the exe on
/// Windows, the `labview.conf` lvpm reads on Linux (docs/linux.md).
fn global_vi_server_port(world: &CliWorld) -> u16 {
    let prefs = match cfg!(windows) {
        true => world.sandbox.labview_dir().join("LabVIEW.ini"),
        false => world.sandbox.global_labview_conf(),
    };
    let text =
        std::fs::read_to_string(&prefs).unwrap_or_else(|e| panic!("{}: {e}", prefs.display()));
    global::vi_server_port(&text)
}

/// Every LabVIEW on the machine, killed, as e2e's `stop_labview` does. Only
/// on a disposable LabVIEW: it would kill a developer's own LabVIEW too.
pub(super) fn stop_labview(world: &CliWorld) {
    assert!(
        world.sandbox.is_disposable_labview(),
        "stopping every LabVIEW needs a disposable LabVIEW"
    );
    let (program, args): (&str, &[&str]) = match cfg!(windows) {
        true => ("taskkill", &["/F", "/IM", "LabVIEW.exe"]),
        false => ("pkill", &["-x", "labview"]),
    };
    Command::new(program).args(args).output().ok();
    assert!(
        wait_for_labview_to_exit(),
        "LabVIEW still running after {program}"
    );
    let port = global_vi_server_port(world);
    assert!(
        process::wait_until_port_is_quiet(port, PORT_QUIET_DEADLINE),
        "port {port} still busy after LabVIEW was stopped"
    );
    // A killed LabVIEW leaves autosaves in the user's own Documents (not the
    // sandbox's), which make the next one report a crash and wait on it.
    if let Some(profile) = std::env::var_os("USERPROFILE").filter(|_| cfg!(windows)) {
        let autosave = PathBuf::from(profile).join("Documents/LabVIEW Data/LVAutoSave");
        std::fs::remove_dir_all(autosave).ok();
    }
}

/// LabVIEWCLI by name, then where NI installs it on Windows, as e2e has it.
fn labview_cli() -> Vec<PathBuf> {
    let mut found = vec![PathBuf::from("LabVIEWCLI")];
    let vars = ["ProgramFiles(x86)", "ProgramFiles"];
    for p in vars
        .iter()
        .filter(|_| cfg!(windows))
        .filter_map(std::env::var_os)
    {
        found.push(PathBuf::from(p).join("National Instruments/Shared/LabVIEW CLI/LabVIEWCLI.exe"));
    }
    found
}

/// LabVIEW closed the way a user would, with LabVIEWCLI, so what it writes
/// as it closes happens; killed only if it has not gone after 30 s, as e2e's
/// `close_labview` does.
#[given("LabVIEW 2026 is closed")]
#[then("LabVIEW 2026 is closed")]
async fn close_labview(world: &mut CliWorld) {
    assert!(
        world.sandbox.is_disposable_labview(),
        "closing the global LabVIEW needs a disposable LabVIEW"
    );
    if labview_running() {
        let exe = world.sandbox.labview_dir().join(match cfg!(windows) {
            true => "LabVIEW.exe",
            false => "labview",
        });
        // The operation first and -Headless last: in between, the flag takes
        // the next argument with it, and the CLI prints its usage and exits 0.
        // Whether a CLI ran or not, a LabVIEW still up after 30 s is killed.
        labview_cli().into_iter().any(|cli| {
            let mut command = Command::new(cli);
            command
                .args(["-OperationName", "CloseLabVIEW", "-LabVIEWPath"])
                .arg(&exe)
                .arg("-Headless");
            process::run_within(command, None, CLOSE_DEADLINE).is_ok()
        });
        if !wait_for_labview_to_exit() {
            stop_labview(world);
        }
    }
    assert!(!labview_running(), "LabVIEW still running");
}

/// Stops every LabVIEW, then starts a fresh one. lvpm itself waits out a
/// port still in TIME_WAIT, where LabVIEW would never serve VI Server.
#[given("a fresh LabVIEW 2026 started with \"lvpm start --global --labview-version 2026\"")]
#[then("a fresh LabVIEW 2026 started with \"lvpm start --global --labview-version 2026\"")]
async fn fresh_labview(world: &mut CliWorld) {
    stop_labview(world);
    world.run("lvpm start --global --labview-version 2026", None);
    let out = world.last_output.as_ref().expect("a command was run");
    assert_eq!(out.exit_code, 0, "{out:?}");
}

#[then(regex = r#"^the command's output does not match "(.+)"$"#)]
async fn output_does_not_match(world: &mut CliWorld, pattern: String) {
    let text = output_text(world);
    let re = regex::Regex::new(&pattern).expect("a valid pattern");
    assert!(!re.is_match(&text), "/{pattern}/ matches in:\n{text}");
}
