//! The `local` suite: lvpm's LabVIEW-facing paths with the packages made from
//! tools/ (fixtures::local), in order.

use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use libtest_mimic::Trial;

use crate::checks::*;
use crate::fixtures::CALLER_VI;

/// What the global install printed: the hooks check reads it.
static INSTALL_LOG: Mutex<String> = Mutex::new(String::new());
/// An unrelated VI in the shared Providers tree, which lvpm must not touch.
static PROVIDER_HASH: Mutex<Option<String>> = Mutex::new(None);

pub fn trials() -> Vec<Trial> {
    crate::checks::trials(&[
        (
            "targets: detects LabVIEW 2026 with its minor version",
            targets,
        ),
        (
            "headless global install with --relink --hooks",
            global_install,
        ),
        (
            "provider file installed without relinking unrelated providers",
            provider_installed,
        ),
        ("files in vi.lib and in <OS User Documents>", files_placed),
        ("both hooks ran", hooks_ran),
        ("install records kept in the machine store", install_records),
        (
            "a backslashed Target Dir lands in real subfolders",
            backslashed_target_dir,
        ),
        ("list shows both relinked", list_relinked),
        ("run-hooks reruns a PostInstall", run_hooks),
        (
            "relink VI walks a folder (finds caller and subVI)",
            relink_vi_walks,
        ),
        ("refresh: both LabVIEW refresh VIs found and run", refresh),
        ("relink --all", relink_all),
        (
            "relink --all leaves unrelated providers unchanged",
            provider_untouched,
        ),
        ("vi-save of a caller relinks it to <vilib>", vi_save_caller),
        ("uninstall --all leaves vi.lib clean", uninstall_all),
        (
            "control: the caller is broken on a fresh plain LabVIEW",
            control_broken,
        ),
        ("venv create", venv_create),
        (
            "uninstall: install dependency graph in venv",
            uninstall_setup,
        ),
        (
            "uninstall: non-interactive choice and keep-deps",
            uninstall_keep_dependencies,
        ),
        (
            "uninstall: remove unshared and warn about shared",
            uninstall_shared_dependencies,
        ),
        (
            "uninstall: refuse a required package unless forced",
            uninstall_required_package,
        ),
        (
            "uninstall: old records fail explicitly",
            uninstall_legacy_records,
        ),
        (
            "uninstall: --all removes remaining venv packages",
            uninstall_venv_all,
        ),
        (
            "uninstall: project dependencies and their dependencies are kept",
            uninstall_project_dependencies,
        ),
        (
            "install and uninstall by name edit lvpm.toml",
            install_saves_to_manifest,
        ),
        (
            "uninstall: a venv bound to vipm.toml protects its dependencies",
            uninstall_vipm_manifest,
        ),
        (
            "venv install with relink in a LabVIEW started with -pref",
            venv_install,
        ),
        ("venv ini mounts the venv", venv_ini),
        (
            "launch straight after install still gets VI Server (TIME_WAIT)",
            venv_launch,
        ),
        (
            "overlay: caller linked into <vilib> runs on the venv's LabVIEW",
            overlay_runs,
        ),
    ])
}

fn caller() -> String {
    env()
        .work
        .join("caller")
        .join("caller.vi")
        .to_string_lossy()
        .into_owned()
}

fn provider_sentinel() -> PathBuf {
    lv("resource/Framework/Providers/lvpm-e2e-unrelated.vi")
}

// scenario: slice-1-characterization-harness-and-recorded-cli-output.feature: lvpm targets lists the LabVIEW 2026 installation
fn targets() -> Check {
    #[cfg(windows)]
    let dir = r"\\LabVIEW 2026";
    #[cfg(not(windows))]
    let dir = "/usr/local/natinst/LabVIEW-2026-64";
    contains(
        &ok(&global(), &["targets"])?,
        &format!(r"(?m)LabVIEW 2026 \(64-bit\) +v26\.[0-9].* .*{dir}\s*$"),
    )
}

// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn global_install() -> Check {
    // Planted first, so the install and every relink after it can be held to
    // leaving it alone.
    let sentinel = provider_sentinel();
    std::fs::create_dir_all(sentinel.parent().unwrap()).map_err(fail)?;
    std::fs::write(&sentinel, CALLER_VI).map_err(fail)?;
    *PROVIDER_HASH.lock().unwrap() = Some(hash(&sentinel)?);

    let a = ok(
        &global(),
        &["install", "--relink", "--hooks", "--no-locked"],
    )?;
    *INSTALL_LOG.lock().unwrap() = text(&a);
    Ok(())
}

// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn provider_installed() -> Check {
    exists(&lv(
        "resource/Framework/Providers/lvpm_linux_provider_test.vi",
    ))?;
    provider_untouched()
}

// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn provider_untouched() -> Check {
    let before = PROVIDER_HASH
        .lock()
        .unwrap()
        .clone()
        .ok_or("no sentinel was planted")?;
    ensure(hash(&provider_sentinel())? == before, || {
        "the unrelated provider VI was rewritten".into()
    })
}

// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn files_placed() -> Check {
    exists(&lv("vi.lib/lvpm_linux_test/E2E Call VI.vi"))?;
    exists(&documents().join("lvpm_linux_test").join("readme.txt"))
}

// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn hooks_ran() -> Check {
    let log = INSTALL_LOG.lock().unwrap().clone();
    let post = regex(r"lvpm_linux_test \.\.\. ok");
    ensure(
        log.contains("pre-install ok") && post.is_match(&log),
        || {
            format!(
                "no `pre-install ok` and `lvpm_linux_test ... ok` in the install's output:\n{log}"
            )
        },
    )
}

// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn install_records() -> Check {
    exists(
        &store()
            .join("LabVIEW-2026-64bit")
            .join("installed")
            .join("lvpm_linux_test.json"),
    )
}

// scenario: 57-direct-uninstall.feature: a backslashed Target Dir lands in real subfolders
// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn backslashed_target_dir() -> Check {
    ok(
        &global(),
        &[
            "install",
            "lvpm_linux_relink_test",
            "--relink",
            "--no-project",
        ],
    )?;
    exists(&lv("vi.lib/lvpm_linux_relink_test/sub/Relink Packages.vi"))
}

// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn list_relinked() -> Check {
    let out = stdout(&ok(&global(), &["list"])?);
    let n = out
        .lines()
        .filter(|l| l.contains("relinked") && !l.contains("NOT relinked"))
        .count();
    ensure(n == 2, || format!("{n} package(s) relinked, not 2:\n{out}"))
}

// scenario: slice-1-characterization-harness-and-recorded-cli-output.feature: a package is installed into, run against and removed from the LabVIEW installation
// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn run_hooks() -> Check {
    ok(
        &global(),
        &["run-hooks", "lvpm_linux_test", "--labview-version", "2026"],
    )
    .map(drop)
}

fn relink_vi_from_log(log: &str) -> Option<PathBuf> {
    let pattern =
        regex(r"^relinking \d+ folder\(s\) with (.+?)(?:  \(\d+ covered by a parent\))?$");
    log.lines().find_map(|line| {
        pattern
            .captures(line)
            .map(|capture| PathBuf::from(&capture[1]))
    })
}

// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn relink_vi_walks() -> Check {
    let log = INSTALL_LOG.lock().unwrap().clone();
    let vi = relink_vi_from_log(&log)
        .ok_or_else(|| format!("no relink VI in install output:\n{log}"))?;
    let folder = format!(
        "Folder to relink=str:{}",
        lv("vi.lib/lvpm_linux_relink_test").display()
    );
    let a = lvpm(
        &global(),
        &[
            "vi-run",
            &vi.to_string_lossy(),
            "--labview-version",
            "2026",
            "--set",
            &folder,
            "--get",
            "all lv items",
        ],
    );
    contains(&a, r"sub[\\/]Relink Packages\.vi")
}

// scenario: slice-1-characterization-harness-and-recorded-cli-output.feature: a package is installed into, run against and removed from the LabVIEW installation
// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn refresh() -> Check {
    let a = lvpm(&global(), &["refresh", "--labview-version", "2026"]);
    contains(&a, r"palettes +ok")?;
    contains(&a, r"menus +ok")
}

// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn relink_all() -> Check {
    ok(&global(), &["relink", "--all"]).map(drop)
}

// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn vi_save_caller() -> Check {
    ok(
        &global(),
        &["vi-save", &caller(), "--labview-version", "2026"],
    )
    .map(drop)
}

// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn uninstall_all() -> Check {
    let result = (|| {
        ok(&global(), &["uninstall", "--all"])?;
        let left: Vec<String> = std::fs::read_dir(lv("vi.lib"))
            .map_err(fail)?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("lvpm_"))
            .collect();
        ensure(left.is_empty(), || format!("left in vi.lib: {left:?}"))?;
        absent(&documents().join("lvpm_linux_test"))
    })();
    let _ = std::fs::remove_file(provider_sentinel());
    result
}

// scenario: 57-global-install.feature: packages are installed into, relinked in and removed from the LabVIEW installation
fn control_broken() -> Check {
    // The plain LabVIEW has had the package's VIs in memory, and the caller
    // links a subVI of the same name that would still be loaded; only a fresh
    // one is a fair control. Done before the venv, and stopped after, so only
    // one LabVIEW is ever running: on Windows a second LabVIEW.exe without
    // AllowMultipleInstances hands itself to the first.
    stop_labview();
    let result = (|| {
        ok(
            &global(),
            &["start", "--global", "--labview-version", "2026"],
        )?;
        let a = lvpm(
            &global(),
            &[
                "vi-run",
                &caller(),
                "--global",
                "--labview-version",
                "2026",
                "--timeout",
                "60",
            ],
        );
        contains(&a, "error 1003")
    })();
    stop_labview();
    result
}

// scenario: slice-1-characterization-harness-and-recorded-cli-output.feature: LabVIEW-bound command output matches its recording
fn venv_create() -> Check {
    ok(&venv(), &["venv", "create"]).map(drop)
}

// scenario: slice-1-characterization-harness-and-recorded-cli-output.feature: LabVIEW-bound command output on a headless venv LabVIEW matches its recording
// scenario: 57-venv-overlay.feature: an install that relinks in the venv's LabVIEW leaves the venv's packages mounted in its ini
fn venv_install() -> Check {
    ok(&venv(), &["install", "--relink", "--no-locked"])?;
    let dir = venv_dir()?;
    exists(
        &dir.join("packages")
            .join("lvpm_linux_test")
            .join("1")
            .join("lvaddoninfo.json"),
    )?;
    exists(
        &dir.join("packages")
            .join("lvpm_linux_test")
            .join("1")
            .join("vi.lib")
            .join("lvpm_linux_test")
            .join("E2E Call VI.vi"),
    )?;
    exists(&dir.join("installed").join("lvpm_linux_test.json"))?;
    absent(&dir.join(".lvpm"))
}

// scenario: 57-venv-overlay.feature: an install that relinks in the venv's LabVIEW leaves the venv's packages mounted in its ini
fn venv_ini() -> Check {
    let dir = venv_dir()?;
    let ini = dir.join("labview.ini");
    let text = std::fs::read_to_string(&ini).map_err(|e| format!("{}: {e}", ini.display()))?;
    let location = dir.join("packages").display().to_string();
    let location = if location.contains(' ') {
        format!("\"{location}\"")
    } else {
        location
    };
    let want = format!("LVAddons.AdditionalLocations={location}");
    ensure(text.lines().any(|l| l.trim_end() == want), || {
        format!("no `{want}` in {}:\n{text}", ini.display())
    })
}

// scenario: 57-venv-overlay.feature: a LabVIEW launched on the venv straight after an install answers on the venv's VI Server port
fn venv_launch() -> Check {
    let launched = lvpm(&venv(), &["launch"]);
    // Read after launch: the fork moves the venv to the next port when the
    // last LabVIEW's port is still in TIME_WAIT, and says so in venv.json.
    let json = venv_dir()?.join("venv.json");
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json).map_err(fail)?).map_err(fail)?;
    let port = v["port"].as_u64().ok_or("no port in venv.json")? as u16;
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    for _ in 0..60 {
        if TcpStream::connect_timeout(&addr, Duration::from_secs(2)).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    Err(format!(
        "nothing listening on port {port} two minutes after `lvpm launch`, which said:\n{}",
        text(&launched)
    )
    .into())
}

// scenario: 57-venv-overlay.feature: a caller linked into <vilib> runs on the venv's LabVIEW, which finds the subVI in the venv
fn overlay_runs() -> Check {
    let probe = lv("vi.lib/Utility/error.llb/General Error Handler.vi");
    for _ in 0..30 {
        if lvpm(&venv(), &["vi-probe", &probe.to_string_lossy()])
            .try_success()
            .is_ok()
        {
            break;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    ok(&venv(), &["vi-run", &caller(), "--timeout", "60"]).map(drop)
}

fn record(name: &str) -> Result<PathBuf, libtest_mimic::Failed> {
    Ok(venv_dir()?.join("installed").join(format!("{name}.json")))
}

fn addon(name: &str) -> Result<PathBuf, libtest_mimic::Failed> {
    Ok(venv_dir()?.join("packages").join(name))
}

// scenario: 57-direct-uninstall.feature: the install records hold the dependency graph
fn uninstall_setup() -> Check {
    contains(
        &ok(&venv(), &["venv", "status"])?,
        "not running on this venv",
    )?;
    ok(
        &venv(),
        &["install", "lvpm_e2e_root", "--no-relink", "--no-project"],
    )?;
    ok(
        &venv(),
        &["install", "lvpm_e2e_other", "--no-relink", "--no-project"],
    )?;
    for (name, dependency) in [
        ("lvpm_e2e_root", Some("lvpm_e2e_private")),
        ("lvpm_e2e_private", Some("lvpm_e2e_shared")),
        ("lvpm_e2e_other", Some("lvpm_e2e_shared")),
        ("lvpm_e2e_shared", None),
    ] {
        let path = record(name)?;
        let data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).map_err(fail)?).map_err(fail)?;
        let want = dependency.map(|d| vec![d]).unwrap_or_default();
        ensure(data["dependencies"] == serde_json::json!(want), || {
            format!("unexpected dependencies in {}: {data}", path.display())
        })?;
        exists(
            &addon(name)?
                .join("1")
                .join("vi.lib")
                .join(name)
                .join("fixture.txt"),
        )?;
    }
    Ok(())
}

// scenario: 57-direct-uninstall.feature: without a terminal, an uninstall with dependencies asks for --with-deps or --keep-deps
// scenario: 57-direct-uninstall.feature: --keep-deps removes the package alone
fn uninstall_keep_dependencies() -> Check {
    let failed = lvpm(&venv(), &["uninstall", "lvpm_e2e_root", "--no-project"])
        .try_failure()
        .map_err(fail)?;
    contains(&failed, "--with-deps or --keep-deps")?;
    exists(&record("lvpm_e2e_root")?)?;
    ok(
        &venv(),
        &["uninstall", "lvpm_e2e_root", "--keep-deps", "--no-project"],
    )?;
    absent(&record("lvpm_e2e_root")?)?;
    absent(&addon("lvpm_e2e_root")?)?;
    exists(&record("lvpm_e2e_private")?)?;
    exists(&record("lvpm_e2e_shared")?)?;
    ok(
        &venv(),
        &["install", "lvpm_e2e_root", "--no-relink", "--no-project"],
    )
    .map(drop)
}

// scenario: 57-direct-uninstall.feature: --with-deps removes what only the package needed and keeps a shared dependency
fn uninstall_shared_dependencies() -> Check {
    let result = ok(
        &venv(),
        &["uninstall", "lvpm_e2e_root", "--with-deps", "--no-project"],
    )?;
    contains(
        &result,
        "keeping lvpm_e2e_shared: still required by lvpm_e2e_other",
    )?;
    for name in ["lvpm_e2e_root", "lvpm_e2e_private"] {
        absent(&record(name)?)?;
        absent(&addon(name)?)?;
    }
    exists(&record("lvpm_e2e_shared")?)?;
    exists(&addon("lvpm_e2e_shared")?)?;
    exists(&record("lvpm_e2e_other")?)
}

// scenario: 57-direct-uninstall.feature: a package another one requires is refused, naming --force
// scenario: 57-direct-uninstall.feature: --force removes a required package and says it was required
fn uninstall_required_package() -> Check {
    // A package another one requires is refused, naming how to force it; only
    // --force removes it, and says it did.
    let refused = lvpm(
        &venv(),
        &[
            "uninstall",
            "lvpm_e2e_shared",
            "--keep-deps",
            "--no-project",
        ],
    )
    .try_failure()
    .map_err(fail)?;
    contains(&refused, "required by installed packages: lvpm_e2e_other")?;
    contains(&refused, "--force")?;
    exists(&record("lvpm_e2e_shared")?)?;
    let forced = ok(
        &venv(),
        &[
            "uninstall",
            "lvpm_e2e_shared",
            "--keep-deps",
            "--no-project",
            "--force",
        ],
    )?;
    contains(&forced, "required by installed packages: lvpm_e2e_other")?;
    absent(&record("lvpm_e2e_shared")?)?;
    exists(&record("lvpm_e2e_other")?)
}

// scenario: 57-direct-uninstall.feature: an old record without a dependency list refuses a removal that needs it, and list still reads it
fn uninstall_legacy_records() -> Check {
    ok(
        &venv(),
        &["install", "lvpm_e2e_root", "--no-relink", "--no-project"],
    )?;
    let path = record("lvpm_e2e_other")?;
    let original = std::fs::read(&path).map_err(fail)?;
    let result = (|| {
        let mut data: serde_json::Value = serde_json::from_slice(&original).map_err(fail)?;
        data.as_object_mut()
            .ok_or("installation record is not an object")?
            .remove("dependencies");
        std::fs::write(&path, serde_json::to_vec_pretty(&data).map_err(fail)?).map_err(fail)?;
        // This fork reads old records; only a removal that needs their
        // dependency list refuses them.
        let failed = lvpm(
            &venv(),
            &["uninstall", "lvpm_e2e_root", "--with-deps", "--no-project"],
        )
        .try_failure()
        .map_err(fail)?;
        contains(&failed, "dependency list required")?;
        ok(&venv(), &["list"])?;
        exists(&record("lvpm_e2e_root")?)?;
        exists(&record("lvpm_e2e_private")?)?;
        exists(&record("lvpm_e2e_shared")?)
    })();
    std::fs::write(&path, original).map_err(fail)?;
    result
}

// scenario: 54-install-uninstall.feature: --no-project and --all keep uninstall direct
// scenario: 57-direct-uninstall.feature: uninstall --all leaves the venv with nothing installed
fn uninstall_venv_all() -> Check {
    ok(&venv(), &["uninstall", "--all"])?;
    for name in [
        "lvpm_e2e_root",
        "lvpm_e2e_private",
        "lvpm_e2e_shared",
        "lvpm_e2e_other",
    ] {
        absent(&record(name)?)?;
        absent(&addon(name)?)?;
    }
    contains(
        &ok(&venv(), &["list"])?,
        "lvpm has installed nothing into this target",
    )
}

// scenario: 57-direct-uninstall.feature: a direct uninstall keeps what the venv's lvpm.toml declares, in <table>
fn uninstall_project_dependencies() -> Check {
    let path = venv().join("lvpm.toml");
    let original = std::fs::read_to_string(&path).map_err(fail)?;
    let result = (|| {
        for table in ["dependencies", "dependency-groups.test"] {
            let manifest = if table == "dependencies" {
                original.replace("[dependencies]", "[dependencies]\nlvpm_e2e_private = \"*\"")
            } else {
                format!("{original}\n[dependency-groups.test]\nlvpm_e2e_private = \"*\"\n")
            };
            std::fs::write(&path, manifest).map_err(fail)?;
            ok(
                &venv(),
                &["install", "lvpm_e2e_root", "--no-relink", "--no-project"],
            )?;
            let result = ok(
                &venv(),
                &["uninstall", "lvpm_e2e_root", "--with-deps", "--no-project"],
            )?;
            contains(&result, "keeping lvpm_e2e_private: declared in lvpm.toml")?;
            contains(
                &result,
                "keeping lvpm_e2e_shared: required by a package declared in lvpm.toml",
            )?;
            absent(&record("lvpm_e2e_root")?)?;
            exists(&record("lvpm_e2e_private")?)?;
            exists(&record("lvpm_e2e_shared")?)?;
            let result = ok(
                &venv(),
                &[
                    "uninstall",
                    "lvpm_e2e_private",
                    "--keep-deps",
                    "--no-project",
                ],
            )?;
            contains(&result, "lvpm_e2e_private is declared in lvpm.toml")?;
            exists(&record("lvpm_e2e_shared")?)?;
            ok(&venv(), &["uninstall", "--all"])?;
        }
        Ok(())
    })();
    std::fs::write(&path, original).map_err(fail)?;
    result
}

/// A named install and uninstall in a project edit lvpm.toml, lock and sync
/// (#54); `--group` writes [dependency-groups.<name>] (#45).
// scenario: 54-install-uninstall.feature: a named install edits the project
// scenario: 54-install-uninstall.feature: uninstall takes the package out of the project
fn install_saves_to_manifest() -> Check {
    let path = venv().join("lvpm.toml");
    let lock = venv().join("lvpm.lock");
    let original = std::fs::read_to_string(&path).map_err(fail)?;
    let original_lock = std::fs::read(&lock).ok();
    let result = (|| {
        let saved = ok(&venv(), &["install", "lvpm_e2e_root", "--no-relink"])?;
        contains(&saved, "lvpm.toml: added lvpm_e2e_root = ")?;
        let manifest = std::fs::read_to_string(&path).map_err(fail)?;
        ensure(manifest.contains("lvpm_e2e_root = "), || {
            format!("not saved:\n{manifest}")
        })?;
        ensure(
            manifest.starts_with(original.lines().next().unwrap_or_default()),
            || format!("the manifest's first line changed:\n{manifest}"),
        )?;
        exists(&record("lvpm_e2e_root")?)?;
        ok(
            &venv(),
            &[
                "install",
                "lvpm_e2e_other",
                "--no-relink",
                "--group",
                "test",
            ],
        )?;
        let manifest = std::fs::read_to_string(&path).map_err(fail)?;
        ensure(manifest.contains("[dependency-groups.test]"), || {
            format!("no test group:\n{manifest}")
        })?;
        let removed = ok(&venv(), &["uninstall", "lvpm_e2e_root", "--no-relink"])?;
        contains(&removed, "lvpm.toml: removed lvpm_e2e_root = ")?;
        let manifest = std::fs::read_to_string(&path).map_err(fail)?;
        ensure(!manifest.contains("lvpm_e2e_root"), || {
            format!("still declared:\n{manifest}")
        })?;
        absent(&record("lvpm_e2e_root")?)?;
        absent(&record("lvpm_e2e_private")?)?;
        let removed = ok(
            &venv(),
            &[
                "uninstall",
                "lvpm_e2e_other",
                "--group",
                "test",
                "--no-relink",
            ],
        )?;
        contains(
            &removed,
            r#"lvpm\.toml: removed lvpm_e2e_other = ".*" \[dependency-groups\.test\]"#,
        )?;
        let manifest = std::fs::read_to_string(&path).map_err(fail)?;
        ensure(!manifest.contains("lvpm_e2e_other"), || {
            format!("still declared:\n{manifest}")
        })?;
        absent(&record("lvpm_e2e_other")?)
    })();
    let cleanup = (|| {
        std::fs::write(&path, original).map_err(fail)?;
        match original_lock {
            Some(bytes) => std::fs::write(&lock, bytes).map_err(fail)?,
            None => drop(std::fs::remove_file(&lock)),
        }
        // The syncs installed the project's own package too; the next checks
        // start from an empty venv.
        ok(&venv(), &["uninstall", "--all"]).map(drop)
    })();
    result.and(cleanup)
}

// scenario: 57-venv-overlay.feature: a venv bound to vipm.toml keeps what vipm.toml declares
fn uninstall_vipm_manifest() -> Check {
    let dir = env().work.join("vipm-venv");
    std::fs::create_dir_all(&dir).map_err(fail)?;
    std::fs::write(
        dir.join("vipm.toml"),
        "[project]\nname = \"vipm-e2e\"\nlabview-version = \"2026\"\n\
         [dependencies]\nlvpm_e2e_private = \"1.0.0.1\"\n",
    )
    .map_err(fail)?;
    ok(&dir, &["venv", "create", "--manifest", "vipm.toml"])?;
    // This fork's install has no --manifest: the venv bound to vipm.toml is the destination.
    ok(
        &dir,
        &["install", "lvpm_e2e_root", "--no-relink", "--no-project"],
    )?;
    let result = ok(
        &dir,
        &["uninstall", "lvpm_e2e_root", "--with-deps", "--no-project"],
    )?;
    contains(&result, "keeping lvpm_e2e_private: declared in vipm.toml")?;
    contains(
        &result,
        "keeping lvpm_e2e_shared: required by a package declared in vipm.toml",
    )?;
    let location = stdout(&ok(&dir, &["config", "get", "venv.dir"])?);
    let records = dir.join(location.trim()).join("installed");
    absent(&records.join("lvpm_e2e_root.json"))?;
    exists(&records.join("lvpm_e2e_private.json"))?;
    exists(&records.join("lvpm_e2e_shared.json"))?;
    ok(&dir, &["uninstall", "--all"]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::relink_vi_from_log;
    use std::path::PathBuf;

    #[test]
    fn finds_relink_vi_in_install_output() {
        for (log, expected) in [
            (
                "relinking 1 folder(s) with /root/.cache/lvpm/cache/lvpm/tools/abc/Relink Package.vi\n",
                "/root/.cache/lvpm/cache/lvpm/tools/abc/Relink Package.vi",
            ),
            (
                r"relinking 2 folder(s) with C:\Users\Test User\lvpm\tools\abc\Relink Package.vi  (1 covered by a parent)",
                r"C:\Users\Test User\lvpm\tools\abc\Relink Package.vi",
            ),
        ] {
            assert_eq!(relink_vi_from_log(log), Some(PathBuf::from(expected)));
        }
        assert_eq!(relink_vi_from_log("install completed"), None);
    }
}
