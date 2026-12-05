//! Steps of the venv overlay scenarios (#57): a venv bound to `vipm.toml`,
//! and what a LabVIEW started on a venv sees — the venv's packages mounted,
//! VI Server on the venv's port, a caller linked into `<vilib>` running.

use crate::CliWorld;
use crate::steps::venv::venv_for_labview;
use crate::support::e2e_packages::{
    CALL_VI, CALLER_VI, RELINK_PACKAGES_VI, write_caller, write_vip,
};
use crate::support::process;
use crate::support::venv::read_port;
use cucumber::{given, then};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// The package name is part of the caller's link: `<vilib>/lvpm_linux_test`.
const CALLER_PACKAGE: &str = "lvpm_linux_test";

#[given(regex = r#"^a vipm\.toml for LabVIEW 2099 declaring "([^"]+)"$"#)]
async fn vipm_manifest(world: &mut CliWorld, name: String) {
    std::fs::write(
        world.sandbox.work_dir().join("vipm.toml"),
        format!(
            "[project]\nname = \"vipm-e2e\"\nlabview-version = \"2099\"\n\
             [dependencies]\n{name} = \"1.0\"\n"
        ),
    )
    .expect("write vipm.toml");
}

/// The caller's subVI comes from the venv's package only.
#[given("a venv for LabVIEW 2026, the e2e caller package and its caller VI in caller/caller.vi")]
async fn venv_and_caller(world: &mut CliWorld) {
    venv_for_labview(world).await;
    write_vip(
        &world.sandbox,
        CALLER_PACKAGE,
        "",
        &format!("<vi.lib>/{CALLER_PACKAGE}"),
        &[
            ("Relink Packages.vi", RELINK_PACKAGES_VI),
            ("Test - Relink Packages E2E.vi", CALLER_VI),
            ("E2E Call VI.vi", CALL_VI),
        ],
    );
    write_caller(&world.sandbox);
}

/// Quoted when the path has a space, as LabVIEW writes it.
#[then("the venv's labview.ini mounts its packages folder")]
async fn ini_mounts_packages(world: &mut CliWorld) {
    let ini = world.sandbox.venv_dir().join("labview.ini");
    let text = std::fs::read_to_string(&ini).unwrap_or_else(|e| panic!("{}: {e}", ini.display()));
    let location = world
        .sandbox
        .venv_dir()
        .join("packages")
        .display()
        .to_string();
    let location = match location.contains(' ') {
        true => format!("\"{location}\""),
        false => location,
    };
    let want = format!("LVAddons.AdditionalLocations={location}");
    assert!(
        text.lines().any(|l| l.trim_end() == want),
        "no `{want}` in {}:\n{text}",
        ini.display()
    );
}

/// How long the venv's VI Server port gets to answer, as the step says.
const PORT_DEADLINE: Duration = Duration::from_secs(120);
/// The pause between tries, as e2e's probes.
const RETRY_PAUSE: Duration = Duration::from_secs(2);
/// How long one try to connect to the port may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);

/// Read after the command: lvpm moves the venv to the next port when the last
/// LabVIEW's is still in TIME_WAIT, and says so in venv.json.
#[then("the venv's VI Server port answers within two minutes")]
async fn port_answers(world: &mut CliWorld) {
    let port = read_port(&world.sandbox.work_dir()).expect("a port in venv.json");
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let answered = process::poll_until(PORT_DEADLINE, RETRY_PAUSE, || {
        TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).is_ok()
    });
    assert!(
        answered,
        "nothing listening on port {port} two minutes on: {:?}",
        world.last_output
    );
}

#[then("the venv has no .lvpm folder")]
async fn no_dot_lvpm(world: &mut CliWorld) {
    let path = world.sandbox.venv_dir().join(".lvpm");
    assert!(!path.exists(), "{}", path.display());
}

/// How long the venv's LabVIEW gets to open a VI, as the step says.
const VI_PROBE_DEADLINE: Duration = Duration::from_secs(60);
/// How long one probe may wait for each reply, in seconds: a cold first load
/// of the VI takes seconds. The last try may end this much past the deadline.
const VI_PROBE_TRY_TIMEOUT: &str = "10";

/// A listening port is not yet a LabVIEW that opens VIs: e2e's overlay check
/// probes one of LabVIEW's own VIs first, 2 s apart. Here all the tries get a
/// minute, as the step says.
#[given("the venv's LabVIEW opens LabVIEW's General Error Handler.vi within a minute")]
async fn venv_labview_opens_vis(world: &mut CliWorld) {
    let probe = ["vi.lib", "Utility", "error.llb", "General Error Handler.vi"]
        .iter()
        .fold(world.sandbox.labview_dir(), |dir, part| dir.join(part));
    let probe = probe.to_string_lossy();
    let mut last = None;
    let opened = process::poll_until(VI_PROBE_DEADLINE, RETRY_PAUSE, || {
        let args = ["vi-probe", &probe, "--timeout", VI_PROBE_TRY_TIMEOUT];
        let out = world.sandbox.run_lvpm(&args, None);
        let ok = out.exit_code == 0;
        last = Some(out);
        ok
    });
    assert!(opened, "the venv's LabVIEW never opened {probe}: {last:?}");
}
