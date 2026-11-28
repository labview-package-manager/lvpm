//! Steps that close, stop and start the global LabVIEW, as e2e's
//! `close_labview` and `stop_labview` do. Only on a `@disposable-labview`
//! machine: they stop every LabVIEW on it.

use crate::CliWorld;
use crate::support::pilots::labviewcli;
use crate::support::{global, process};
use cucumber::{given, when};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

const PORT_QUIET_DEADLINE: Duration = Duration::from_secs(120);
/// How long a LabVIEW gets to exit, as e2e's `wait_for_labview_to_exit(30)`.
const EXIT_DEADLINE: Duration = Duration::from_secs(30);
/// How long LabVIEWCLI gets to ask LabVIEW to close.
const CLOSE_DEADLINE: Duration = Duration::from_secs(120);

/// Fails rather than answers "not running" when the check itself cannot run:
/// a wrong "gone" would pass every step that waits for LabVIEW to exit.
fn labview_running() -> bool {
    match cfg!(windows) {
        // tasklist exits 0 when nothing matches, and says so on stdout.
        true => {
            let out = Command::new("tasklist")
                .args([
                    "/FI",
                    &format!("IMAGENAME eq {}", global::LABVIEW_EXE),
                    "/NH",
                ])
                .output()
                .expect("run tasklist");
            assert!(out.status.success(), "tasklist: {out:?}");
            String::from_utf8_lossy(&out.stdout).contains(global::LABVIEW_EXE)
        }
        // pgrep exits 0 on a match, 1 on none, and above 1 on an error.
        false => {
            let out = (Command::new("pgrep")
                .args(["-x", global::LABVIEW_EXE])
                .output())
            .expect("run pgrep");
            match out.status.code() {
                Some(0) => true,
                Some(1) => false,
                _ => panic!("pgrep: {out:?}"),
            }
        }
    }
}

fn wait_for_labview_to_exit() -> bool {
    process::poll_until(EXIT_DEADLINE, Duration::from_secs(1), || !labview_running())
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
        true => ("taskkill", &["/F", "/IM", global::LABVIEW_EXE]),
        false => ("pkill", &["-x", global::LABVIEW_EXE]),
    };
    // Its exit code is ignored: both exit non-zero when nothing was running.
    // The wait below is what checks that LabVIEW is gone.
    (Command::new(program).args(args).output()).unwrap_or_else(|e| panic!("{program}: {e}"));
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

/// LabVIEW closed the way a user would, with LabVIEWCLI, so what it writes
/// as it closes happens; killed only if it has not gone after 30 s, as e2e's
/// `close_labview` does.
#[given("LabVIEW 2026 is closed")]
#[when("I close LabVIEW 2026")]
async fn close_labview(world: &mut CliWorld) {
    assert!(
        world.sandbox.is_disposable_labview(),
        "closing the global LabVIEW needs a disposable LabVIEW"
    );
    if labview_running() {
        let exe = world.sandbox.labview_dir().join(global::LABVIEW_EXE);
        // The operation first and -Headless last: in between, the flag takes
        // the next argument with it, and the CLI prints its usage and exits 0.
        // A CLI that cannot start fails the step: else every close would be a
        // kill, and the clean close never tested. A LabVIEW still up after
        // 30 s is killed, whatever the CLI said.
        let cli = labviewcli();
        let mut command = Command::new(&cli);
        command
            .args(["-OperationName", "CloseLabVIEW", "-LabVIEWPath"])
            .arg(&exe)
            .arg("-Headless");
        if let Err(failed) = process::run_capturing(command, None, CLOSE_DEADLINE) {
            assert!(failed.timed_out, "{}: {}", cli.display(), failed.message);
        }
        if !wait_for_labview_to_exit() {
            stop_labview(world);
        }
    }
    assert!(!labview_running(), "LabVIEW still running");
}

/// Stops every LabVIEW, then starts a fresh one. lvpm itself waits out a
/// port still in TIME_WAIT, where LabVIEW would never serve VI Server.
#[given("a fresh LabVIEW 2026 started with \"lvpm start --global --labview-version 2026\"")]
async fn fresh_labview(world: &mut CliWorld) {
    stop_labview(world);
    world.run("lvpm start --global --labview-version 2026", None);
    let out = world.last_output.as_ref().expect("a command was run");
    assert_eq!(out.exit_code, 0, "{out:?}");
}
