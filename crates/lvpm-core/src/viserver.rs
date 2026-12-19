//! Finding a target's VI Server and starting its LabVIEW.
//!
//! The wire protocol itself is the `lv-viserver` crate
//! (<https://github.com/labview-package-manager/lv-viserver>), re-exported here so
//! callers keep writing `viserver::Connection`. What stays in the core is what
//! needs a LabVIEW installation: which port its `LabVIEW.ini` names, whether
//! VI Server is on, and launching the IDE when nothing answers.

pub use lv_viserver::*;

use crate::events::{Event, EventSink};
use crate::target::LvTarget;
use anyhow::{Context, Result, bail};
use std::net::Ipv4Addr;
use std::time::Duration;

/// Read a `key=value` token out of a target's `LabVIEW.ini` (`labview.conf`
/// on Linux — see [`LvTarget::ini`]).
fn ini_token(target: &LvTarget, key: &str) -> Option<String> {
    let text = crate::launch::read_ini_file(&target.ini()).ok()?;
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix(key)
            && let Some(v) = rest.trim_start().strip_prefix('=')
        {
            return Some(v.trim().trim_matches('"').to_string());
        }
    }
    None
}

/// The VI Server port a target listens on, read from its own `LabVIEW.ini`.
///
/// Not a constant: LabVIEW 2025 defaults to 3363 and 2026 to 3364, and both can
/// be installed side by side.
pub(crate) fn vi_server_port(target: &LvTarget) -> u16 {
    ini_token(target, "server.tcp.port")
        .and_then(|v| v.parse().ok())
        .unwrap_or(3363)
}

/// Whether LabVIEW serves VI Server over TCP when its ini says nothing: on for
/// Windows; off on Linux, where a 2026 Q3 started on an ini without the key
/// never listens (NI's Linux container image sets it for that reason).
#[cfg(windows)]
const VI_SERVER_DEFAULT: bool = true;
#[cfg(target_os = "linux")]
const VI_SERVER_DEFAULT: bool = false;

/// Fail early, and legibly, when a target cannot accept a VI Server client.
pub fn check_vi_server(target: &LvTarget) -> Result<u16> {
    let enabled = ini_token(target, "server.tcp.enabled")
        .map(|v| v.eq_ignore_ascii_case("true"))
        // Absent means LabVIEW's own default.
        .unwrap_or(VI_SERVER_DEFAULT);
    if !enabled {
        bail!(
            "VI Server is disabled for {} (server.tcp.enabled is not True in {}).\n\
             Enable it in Tools >> Options >> VI Server, or add server.tcp.enabled=True there.",
            target.label(),
            target.ini().display()
        );
    }
    Ok(vi_server_port(target))
}

/// Is anything answering on the target's VI Server port right now?
pub fn is_listening(target: &LvTarget) -> bool {
    let port = vi_server_port(target);
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        Duration::from_millis(500),
    )
    .is_ok()
}

/// Make sure the target's LabVIEW is running and its VI Server answers,
/// starting the IDE when it is not, and return the port.
///
/// Starting an IDE is visible to whoever is at the machine — exactly what a
/// package install needs, and never done silently: the start is reported with
/// a `LabviewStarting` event. The wait is generous because a cold LabVIEW
/// start loads vi.lib before it listens — and listening is not yet serving:
/// the socket binds first and every handshake until initialisation is done
/// fails with error 63. An interactive IDE closes that gap in well under two
/// seconds; a headless LabVIEW 2026 in a container was measured at six to
/// eight. So a completed handshake is what ends the wait, whether the LabVIEW
/// found listening is ours or one something else started a moment ago.
pub fn ensure_vi_server(
    target: &LvTarget,
    wait: Duration,
    headless: bool,
    sink: &dyn EventSink,
) -> Result<u16> {
    let port = check_vi_server(target)?;
    if is_listening(target) {
        crate::launch::wait_ready(port, wait, headless)?;
        return Ok(port);
    }

    let exe = target.exe();
    if !exe.is_file() {
        bail!(
            "no {} in {}",
            exe.file_name().unwrap_or_default().to_string_lossy(),
            target.path.display()
        );
    }
    crate::launch::wait_port_released(port, sink);
    sink.emit(Event::LabviewStarting {
        labview: target.label(),
        port,
    });
    // Detached child: LabVIEW outlives lvpm by design — and must not keep
    // lvpm's own pipes open while it does (see `launch::spawn_detached`).
    crate::launch::spawn_detached(&mut std::process::Command::new(&exe))
        .with_context(|| format!("launching {}", exe.display()))?;

    crate::launch::wait_ready(port, wait, headless)
        .with_context(|| format!("started {} but could not reach it", target.label()))?;
    Ok(port)
}
