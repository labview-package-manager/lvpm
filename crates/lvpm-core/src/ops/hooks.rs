//! Running a package's hook VIs in a LabVIEW over VI Server.

use super::env::OpEnv;
use super::refresh::{merge_palettes, refresh_palettes_and_menus};
use crate::events::{Event, HookKind};
use crate::install::{self, Manifest};
use crate::launch::{self, VenvLabview};
use crate::target::{LvTarget, Roots};
use crate::venv::Venv;
use crate::viserver::{self, Connection, LvValue};
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Uninstall has no relink timeout to borrow, and a hook is one VI run.
pub const HOOK_TIMEOUT_SECS: u64 = 300;

/// The VI Server connection hooks run over, and the LabVIEW lvpm started for a
/// venv's, which ends with it.
pub(crate) enum HookLink {
    Installation(Connection),
    Venv(VenvLabview),
}

impl HookLink {
    fn connection(&mut self) -> &mut Connection {
        match self {
            HookLink::Installation(c) => c,
            HookLink::Venv(lv) => lv.connection(),
        }
    }

    pub(crate) fn close(self) {
        match self {
            HookLink::Installation(c) => c.close(),
            HookLink::Venv(lv) => drop(lv),
        }
    }
}

/// A PostInstall hook extracted during an install, to run once the relink pass
/// has made it runnable.
#[derive(Debug, Clone)]
pub struct PostInstallHook {
    pub package: String,
    pub vi: PathBuf,
    /// The files the package installed, which the hook is told about.
    pub files: Vec<String>,
}

/// `lvpm run-hooks`: re-run the PostInstall hooks of packages that are already
/// installed, for retrying a hook that failed during install. The hook VI was
/// extracted at install time; the package's files are not touched.
///
/// A hook that fails does not stop the others; the call fails at the end when
/// any did. Hooks write palette files, so the palettes and menus are
/// refreshed afterwards, as an install does; a venv merges its palette addon
/// instead.
pub fn run_hooks(env: &OpEnv, package: Option<&str>, all: bool, timeout_secs: u64) -> Result<()> {
    // Unless --global, --prefix or --labview-version names an installation
    // (as `run-hooks` always has), a venv at or above here is where the hook
    // runs, in a LabVIEW started on it; otherwise the installation.
    let venv =
        match env.flags.global || env.flags.prefix.is_some() || env.flags.labview_version.is_some()
        {
            true => None,
            false => env.find_venv()?,
        };
    let roots = match &venv {
        Some(v) => v.store(),
        None => env.write_roots()?,
    };
    let Some(target) = roots.target.clone() else {
        bail!("run-hooks needs a real LabVIEW target, not --prefix");
    };

    let manifests = if all {
        install::list_installed(&roots)?
    } else {
        let Some(p) = package else {
            bail!("give a package name, or --all")
        };
        vec![install::read_manifest(&roots, p)?]
    };

    let work: Vec<(Manifest, PathBuf)> = manifests
        .into_iter()
        .filter_map(|m| {
            let vi = PathBuf::from(m.post_install_vi.as_ref()?);
            Some((m, vi))
        })
        .collect();
    if work.is_empty() {
        env.sink.emit(Event::RerunHooksNothingToDo);
        return Ok(());
    }

    let mut conn: Option<HookLink> = None;
    let mut failed = 0usize;
    for (m, vi) in &work {
        // The record is a file anyone could have written, and the VI it names
        // runs inside LabVIEW: it must be one lvpm extracted.
        if let Err(why) = install::check_record(&roots, m) {
            env.sink.emit(Event::RerunHookFailed {
                package: m.name.clone(),
                error: format!("{why:#}"),
            });
            failed += 1;
            continue;
        }
        if !vi.is_file() {
            env.sink.emit(Event::RerunHookViGone {
                package: m.name.clone(),
                vi: vi.clone(),
            });
            failed += 1;
            continue;
        }

        env.sink.emit(Event::RerunHookStarting {
            package: m.name.clone(),
        });
        let info = hook_action_info(&m.name, m.display_name.as_deref(), &target, &m.files);
        let ran = run_hook_vi(
            env,
            &mut conn,
            &target,
            venv.as_ref(),
            timeout_secs,
            vi,
            &info,
        );
        match settle_rerun(&roots, m, ran, venv.is_some()) {
            Ok(took) => env.sink.emit(Event::RerunHookRan {
                package: m.name.clone(),
                took,
            }),
            Err(e) => {
                env.sink.emit(Event::RerunHookFailed {
                    package: m.name.clone(),
                    error: format!("{e:#}"),
                });
                failed += 1;
            }
        }
    }
    if let Some(c) = conn {
        c.close();
    }
    // A hook that writes palette files needs the same refresh an install
    // gives it, otherwise re-running one by hand fixes nothing visible.
    let merged = match &venv {
        Some(v) => merge_palettes(env, v),
        None => {
            refresh_palettes_and_menus(env, &target, timeout_secs);
            Ok(())
        }
    };
    if failed > 0 {
        match merged {
            Err(why) => bail!("{failed} hook(s) failed (and merging the palettes: {why:#})"),
            Ok(()) => bail!("{failed} hook(s) failed"),
        }
    }
    merged
}

/// A hook run by hand that succeeded counts as run: the record stops listing
/// hooks as skipped, which lets uninstall run its hooks again. A venv never
/// runs the others, so there only PostInstall stops being listed. A failed run
/// leaves the hooks listed and marks the PostInstall failed. Returns `ran` unchanged, except that a record
/// that cannot be written turns the success into a failure.
pub(crate) fn settle_rerun(
    roots: &Roots,
    ran_for: &Manifest,
    ran: Result<Duration>,
    in_venv: bool,
) -> Result<Duration> {
    let took = match ran {
        Ok(took) => took,
        Err(why) => {
            // The hook's own failure is the news; a record that cannot say so is not.
            let _ = install::mark_post_install_failed(roots, &ran_for.name, Some(ran_for));
            return Err(why);
        }
    };
    match in_venv {
        true => install::mark_hook_ran_for(roots, ran_for, HookKind::PostInstall),
        false => install::clear_skipped_hooks(roots, ran_for),
    }
    .context("the hook ran, but its install record could not be updated")?;
    Ok(took)
}

/// One hook to run: whose it is, which one, the VI and what the VI is told.
pub struct HookCall<'a> {
    pub package: &'a str,
    pub hook: HookKind,
    pub vi: &'a Path,
    pub info: &'a LvValue,
    pub timeout_secs: u64,
}

/// Run one hook and report how it went. Whether it ran to the end: a hook that
/// fails is reported, and it is up to the caller whether that matters.
pub(crate) fn run_reported_hook(
    env: &OpEnv,
    conn: &mut Option<HookLink>,
    target: &LvTarget,
    venv: Option<&Venv>,
    call: &HookCall,
) -> bool {
    env.sink.emit(Event::HookStarting {
        package: call.package.to_string(),
        hook: call.hook,
    });
    match run_hook_vi(
        env,
        conn,
        target,
        venv,
        call.timeout_secs,
        call.vi,
        call.info,
    ) {
        Ok(took) => {
            env.sink.emit(Event::HookRan {
                package: call.package.to_string(),
                hook: call.hook,
                took,
            });
            true
        }
        Err(e) => {
            env.sink.emit(Event::HookFailed {
                package: call.package.to_string(),
                hook: call.hook,
                error: format!("{e:#}"),
            });
            false
        }
    }
}

/// The attribute names are the ones hook VIs read back with Get Variant Attribute
/// (observed in the DQMH hooks); `Quiet Mode` is the one that matters — FALSE
/// is what turns a hook error into a modal dialog parked over the install.
pub fn hook_action_info(
    package: &str,
    display_name: Option<&str>,
    target: &LvTarget,
    files: &[String],
) -> LvValue {
    let paths: Vec<LvValue> = files
        .iter()
        .map(|f| {
            LvValue::Path(if cfg!(windows) {
                f.replace('/', "\\")
            } else {
                f.clone()
            })
        })
        .collect();
    let files_installed =
        LvValue::array(paths).unwrap_or_else(|_| LvValue::empty_array(viserver::TD_PATH));
    LvValue::Variant {
        value: Box::new(LvValue::Str(String::new())),
        attrs: vec![
            ("Package Name".into(), LvValue::Str(package.into())),
            (
                "Package Display Name".into(),
                LvValue::Str(display_name.unwrap_or(package).into()),
            ),
            (
                "LabVIEW Target Version".into(),
                LvValue::Str(format!("{}", target.version)),
            ),
            (
                "VIPM Version".into(),
                LvValue::Str(format!("lvpm {}", env!("CARGO_PKG_VERSION"))),
            ),
            ("Quiet Mode".into(), LvValue::Bool(true)),
            ("Mass Compile On".into(), LvValue::Bool(false)),
            ("Files Installed".into(), files_installed),
            (
                "Folders Created".into(),
                LvValue::empty_array(viserver::TD_PATH),
            ),
        ],
    }
}

/// Run one hook VI to completion over a lazily opened, shared connection.
pub(crate) fn run_hook_vi(
    env: &OpEnv,
    conn: &mut Option<HookLink>,
    target: &LvTarget,
    venv: Option<&Venv>,
    timeout_secs: u64,
    vi: &Path,
    action_info: &LvValue,
) -> Result<Duration> {
    let timeout = Duration::from_secs(timeout_secs);
    if conn.is_none() {
        *conn = Some(match venv {
            // A fresh LabVIEW on the venv: it reads the addon's files at start.
            Some(v) => HookLink::Venv(launch::connect_venv_within(
                v,
                env.headless,
                env.sink,
                timeout,
            )?),
            None => {
                let port = viserver::ensure_vi_server(
                    target,
                    Duration::from_secs(120),
                    env.headless,
                    env.sink,
                )?;
                HookLink::Installation(Connection::connect("127.0.0.1", port, timeout)?)
            }
        });
    }
    let c = conn.as_mut().unwrap().connection();
    // Timed from the open: loading the hook's hierarchy is most of what a hook
    // costs (a DQMH pre-install reads as 0.0s otherwise), and it is work the
    // hook caused, not the connection.
    let t0 = Instant::now();
    let took = (|| {
        let r = c.open_vi_reference(vi)?;
        // Best-effort: the standard hook template has this control, but a hook
        // is free not to — running it matters more than parameterising it.
        if let Err(why) = c.ctrl_val_set(r, "Variant", action_info.clone())
            && why.downcast_ref::<viserver::ViError>().is_none()
        {
            return Err(why);
        }
        let run = c.run_vi(r);
        let _ = c.release(r);
        run.map(|()| t0.elapsed())
    })();
    // Anything but an error code LabVIEW replied with (a timeout, a broken or
    // out-of-step stream) may leave the hook running there: the next one gets a
    // fresh LabVIEW, which ends this one. An error code leaves it healthy.
    // (lvpm cannot end an installation's LabVIEW.)
    if let Err(why) = &took
        && why.downcast_ref::<viserver::ViError>().is_none()
        && matches!(conn, Some(HookLink::Venv(_)))
    {
        *conn = None;
    }
    took
}

#[cfg(test)]
mod tests {
    use super::super::testing;
    use super::*;

    /// An install record for `name` in `fake`'s store whose PostInstall hook is
    /// the VI `vi`.
    fn record_with_hook(fake: &testing::FakeInstallation, name: &str, vi: &Path) {
        let store = fake.roots().store_dir();
        std::fs::create_dir_all(&store).unwrap();
        let record = serde_json::json!({
            "name": name, "version": "1.0", "display_name": null, "installed_at": 0,
            "target": "fake", "files": [], "skipped_hooks": [],
            "post_install_vi": vi.to_string_lossy().replace('\\', "/"),
        });
        std::fs::write(store.join(format!("{name}.json")), record.to_string()).unwrap();
    }

    #[test]
    fn a_hook_vi_outside_the_hooks_directory_is_refused_and_not_run() {
        let dir = testing::scratch_dir("hooks-record");
        let fake = testing::FakeInstallation::new(&dir);
        // Both hooks exist on disk. Only `kept` is where lvpm extracts hook VIs.
        let kept = fake.roots().hooks_dir().join("kept").join("PostInstall.vi");
        let planted = dir.join("planted.vi");
        for vi in [&kept, &planted] {
            std::fs::create_dir_all(vi.parent().unwrap()).unwrap();
            std::fs::write(vi, "vi").unwrap();
        }
        record_with_hook(&fake, "kept", &kept);
        record_with_hook(&fake, "planted", &planted);

        let sink = testing::Recorded::default();
        let mut env = testing::env_on(&sink, &dir);
        fake.place(&mut env);
        env.flags.global = true;
        env.flags.labview_version = Some("2099".into());
        let why = run_hooks(&env, None, true, 1).unwrap_err().to_string();
        assert_eq!(why, "2 hook(s) failed");

        let events = sink.events();
        let started: Vec<&str> = events
            .iter()
            .filter_map(|event| match event {
                Event::RerunHookStarting { package } => Some(package.as_str()),
                _ => None,
            })
            .collect();
        // The one in place is tried, and fails only because the fake has no VI Server.
        assert_eq!(started, ["kept"], "{events:?}");
        let refused = events.iter().any(|event| {
            matches!(event, Event::RerunHookFailed { package, error }
                if package == "planted" && error.contains("outside this destination"))
        });
        assert!(refused, "{events:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An install record for `name` whose PostInstall hook is `vi` and which
    /// lists its install and one uninstall hook as not run. Returns the record's file.
    fn skipped_record(fake: &testing::FakeInstallation, name: &str, vi: &Path) -> PathBuf {
        let store = fake.roots().store_dir();
        std::fs::create_dir_all(&store).unwrap();
        let record = serde_json::json!({
            "name": name, "version": "1.0", "display_name": null, "installed_at": 0,
            "target": "fake", "files": [],
            "skipped_hooks": ["PreInstall=a.vi", "PostInstall=b.vi", "PreUninstall=c.vi"],
            "post_install": "pending",
            "post_install_vi": vi.to_string_lossy().replace('\\', "/"),
        });
        let file = store.join(format!("{name}.json"));
        std::fs::write(&file, serde_json::to_string_pretty(&record).unwrap()).unwrap();
        file
    }

    #[test]
    fn a_failed_hook_marks_post_install_failed_and_one_that_ran_clears_the_record() {
        let dir = testing::scratch_dir("hooks-settle");
        let fake = testing::FakeInstallation::new(&dir);
        let vi = fake
            .roots()
            .hooks_dir()
            .join("hooked")
            .join("PostInstall.vi");
        let file = skipped_record(&fake, "hooked", &vi);
        let roots = fake.roots();
        let record = install::read_manifest(&roots, "hooked").unwrap();
        assert!(file.is_file());

        let failed = settle_rerun(&roots, &record, Err(anyhow::anyhow!("boom")), false);
        assert_eq!(failed.unwrap_err().to_string(), "boom");
        let after = install::read_manifest(&roots, "hooked").unwrap();
        assert_eq!(after.skipped_hooks, record.skipped_hooks);
        assert_eq!(after.post_install, Some(install::PostInstallState::Failed));

        let took = Duration::from_secs(2);
        assert_eq!(
            settle_rerun(&roots, &record, Ok(took), false).unwrap(),
            took
        );
        let cleared = install::read_manifest(&roots, "hooked").unwrap();
        assert_eq!(cleared.skipped_hooks, Vec::<String>::new());
        assert_eq!(cleared.post_install, Some(install::PostInstallState::Ran));
        assert_eq!(cleared.post_install_vi, record.post_install_vi);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn in_a_venv_a_hook_that_ran_clears_only_post_install_and_a_reinstall_is_left_alone() {
        let dir = testing::scratch_dir("hooks-settle-venv");
        let fake = testing::FakeInstallation::new(&dir);
        let roots = fake.roots();
        let file = skipped_record(&fake, "hooked", Path::new("PostInstall.vi"));
        let record = install::read_manifest(&roots, "hooked").unwrap();
        assert!(file.is_file());

        let failed = settle_rerun(&roots, &record, Err(anyhow::anyhow!("boom")), true);
        assert_eq!(failed.unwrap_err().to_string(), "boom");
        let held = install::read_manifest(&roots, "hooked").unwrap();
        assert_eq!(held.skipped_hooks, record.skipped_hooks);
        assert_eq!(held.post_install, Some(install::PostInstallState::Failed));

        let took = Duration::from_secs(2);
        assert_eq!(settle_rerun(&roots, &record, Ok(took), true).unwrap(), took);
        let after = install::read_manifest(&roots, "hooked").unwrap();
        assert_eq!(
            after.skipped_hooks,
            ["PreInstall=a.vi", "PreUninstall=c.vi"]
        );
        assert_eq!(after.post_install, Some(install::PostInstallState::Ran));

        let mut newer = install::read_manifest(&roots, "hooked").unwrap();
        newer.installed_at += 1;
        newer.skipped_hooks = vec!["PostInstall=b.vi".into()];
        newer.post_install = Some(install::PostInstallState::Pending);
        install::write_manifest(&roots, &newer).unwrap();
        let why = settle_rerun(&roots, &record, Ok(took), true).unwrap_err();
        assert!(format!("{why:#}").ends_with("hooked was reinstalled while its hook ran"));
        let kept = install::read_manifest(&roots, "hooked").unwrap();
        assert_eq!(kept.skipped_hooks, ["PostInstall=b.vi"]);
        assert_eq!(kept.post_install, Some(install::PostInstallState::Pending));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hook_that_ran_but_whose_record_cannot_be_updated_is_a_failure_that_says_so() {
        let dir = testing::scratch_dir("hooks-settle-unwritable");
        let fake = testing::FakeInstallation::new(&dir);
        let roots = fake.roots();
        let file = skipped_record(&fake, "hooked", Path::new("PostInstall.vi"));
        let record = install::read_manifest(&roots, "hooked").unwrap();
        // A directory where the record should be: it can be neither read nor written.
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(&file).unwrap();

        let why = settle_rerun(&roots, &record, Ok(Duration::from_secs(2)), false).unwrap_err();
        assert_eq!(
            why.to_string(),
            "the hook ran, but its install record could not be updated"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hook_that_ran_while_its_package_was_reinstalled_leaves_the_new_record_alone() {
        let dir = testing::scratch_dir("hooks-settle-reinstalled");
        let fake = testing::FakeInstallation::new(&dir);
        let roots = fake.roots();
        let file = skipped_record(&fake, "hooked", Path::new("PostInstall.vi"));
        let ran_for = install::read_manifest(&roots, "hooked").unwrap();
        let mut newer = install::read_manifest(&roots, "hooked").unwrap();
        newer.installed_at += 1;
        install::write_manifest(&roots, &newer).unwrap();
        let before = std::fs::read(&file).unwrap();

        let why = settle_rerun(&roots, &ran_for, Ok(Duration::from_secs(2)), false).unwrap_err();
        assert_eq!(
            format!("{why:#}"),
            "the hook ran, but its install record could not be updated: hooked was reinstalled while its hook ran"
        );
        assert_eq!(std::fs::read(&file).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_hooks_that_finds_the_hook_vi_gone_leaves_the_record_byte_identical() {
        let dir = testing::scratch_dir("hooks-gone");
        let fake = testing::FakeInstallation::new(&dir);
        let vi = fake
            .roots()
            .hooks_dir()
            .join("hooked")
            .join("PostInstall.vi");
        let file = skipped_record(&fake, "hooked", &vi);
        let before = std::fs::read(&file).unwrap();

        let sink = testing::Recorded::default();
        let mut env = testing::env_on(&sink, &dir);
        fake.place(&mut env);
        env.flags.global = true;
        env.flags.labview_version = Some("2099".into());
        let why = run_hooks(&env, Some("hooked"), false, 1).unwrap_err();
        assert_eq!(why.to_string(), "1 hook(s) failed");

        let events = sink.events();
        assert!(
            events.iter().any(
                |e| matches!(e, Event::RerunHookViGone { package, .. } if package == "hooked")
            ),
            "{events:?}"
        );
        assert_eq!(std::fs::read(&file).unwrap(), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_run_hooks_at_a_labview_version_alone_is_refused_before_it_reads_anything() {
        let dir = testing::scratch_dir("hooks-needs-global");
        let fake = testing::FakeInstallation::new(&dir);
        let vi = fake
            .roots()
            .hooks_dir()
            .join("hooked")
            .join("PostInstall.vi");
        let file = skipped_record(&fake, "hooked", &vi);
        let before = std::fs::read(&file).unwrap();

        let sink = testing::Recorded::default();
        let mut env = testing::env_on(&sink, &dir);
        fake.place(&mut env);
        env.flags.labview_version = Some("2099".into());
        let why = format!(
            "{:#}",
            run_hooks(&env, Some("hooked"), false, 1).unwrap_err()
        );
        assert!(why.contains("--labview-version 2099 alone"), "{why}");
        assert!(why.contains("next: add --global"), "{why}");
        assert_eq!(sink.events(), [], "no record was read, no hook started");
        assert_eq!(std::fs::read(&file).unwrap(), before);

        // A headless machine consents: the run goes on to the record, whose VI is gone.
        env.headless = true;
        let why = run_hooks(&env, Some("hooked"), false, 1).unwrap_err();
        assert_eq!(why.to_string(), "1 hook(s) failed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_scratch_prefix_has_no_labview_to_run_hooks_in() {
        let mut env = testing::env(Path::new("."));
        env.flags.prefix = Some(PathBuf::from("dest"));
        let why = run_hooks(&env, None, true, 1).unwrap_err().to_string();
        assert_eq!(why, "run-hooks needs a real LabVIEW target, not --prefix");
    }
}
