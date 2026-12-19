//! Steps of the `.lvpkg` file-type scenarios: the MSI and install.ps1
//! register `.lvpkg` under `HKCU\Software\Classes`.
//!
//! These write the user's real registry, so they run only with
//! `LVPM_TEST_REGISTRY=1`. The first step of a scenario exports the user's own
//! `.lvpkg` and `lvpm.lvpkg` keys and deletes them, and [`clean_up`] uninstalls
//! what the scenario installed and puts those keys back, whether it passed or
//! not. The registry is read and written with `reg.exe`, so no crate is needed.
//!
//! Two runs at once would restore each other's keys wrongly, so a scenario
//! claims the registry in %TEMP% first, the way `support::global` claims
//! LabVIEW. A run killed mid-scenario (Ctrl-C) leaves the user's keys deleted;
//! they are in `saved-*.reg` in its scratch folder, a randomly named folder
//! under %TEMP%.

use crate::CliWorld;
use crate::support::{global, process};
use cucumber::{given, then, when};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;
use std::time::Duration;

const EXT_KEY: &str = r"HKCU\Software\Classes\.lvpkg";
const TYPE_KEY: &str = r"HKCU\Software\Classes\lvpm.lvpkg";
const ICON_KEY: &str = r"HKCU\Software\Classes\lvpm.lvpkg\DefaultIcon";
/// Where the MSI keeps its components' key paths: present while an lvpm MSI
/// is installed for this user.
const MSI_KEY: &str = r"HKCU\Software\lvpm";
const ICON: &str = "docs/assets/lvpkg.ico";
const VIS: [&str; 2] = [
    "crates/lvpm-core/src/lv-src/relink-package.vi",
    "crates/lvpm-core/src/lv-src/build-app.vi",
];

#[derive(Debug, Default)]
pub struct FileTypeState {
    /// The scenario's scratch folder: the zip, the install, the logs and the
    /// exported keys.
    scratch: Option<tempfile::TempDir>,
    /// The user's own keys, each with the file it was exported to, if it existed.
    saved: Vec<(&'static str, Option<PathBuf>)>,
    /// The MSI this scenario installed, or tried to, and has not uninstalled.
    installed_msi: Option<PathBuf>,
    /// The `pid start` text of this run's registry claim.
    claim: String,
    /// Where lvpm.exe was installed.
    install_dir: Option<PathBuf>,
    /// What install.ps1 printed.
    output: String,
    /// What dist packs beside the executable.
    include: Vec<String>,
}

fn registry_claim() -> PathBuf {
    std::env::temp_dir().join("lvpm-tests-registry.lock")
}

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn checked(what: &str, output: Output) -> Output {
    assert!(
        output.status.success(),
        "{what} failed ({}):\n{}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn reg(args: &[&str]) -> Output {
    Command::new("reg")
        .args(args)
        .output()
        .expect("run reg.exe")
}

fn key_exists(key: &str) -> bool {
    reg(&["query", key]).status.success()
}

/// A key's default value, if it has one.
fn default_value(key: &str) -> Option<String> {
    let output = reg(&["query", key, "/ve"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    output.status.success().then_some(())?;
    // `    (Default)    REG_SZ    lvpm.lvpkg`; the label is localised.
    stdout
        .lines()
        .find_map(|line| line.split_once("REG_SZ"))
        .map(|(_, value)| value.trim().to_string())
}

/// The scenario's scratch folder. The first call also claims the registry,
/// exports the user's own keys into the folder and deletes them from the
/// registry; [`clean_up`] imports them back.
fn claim_registry_and_save_keys(world: &mut CliWorld) -> PathBuf {
    let state = &mut world.file_type;
    if state.scratch.is_none() {
        let scratch = tempfile::tempdir().expect("make a scratch folder");
        let me = std::process::id();
        // Without it a claim looks stale to every other run, as in global.rs.
        let start = global::process_start(me).expect("read this run's start time for its claim");
        if let Err(why) = global::claim(&registry_claim(), (me, &start), &global::process_start) {
            panic!("another test run is using the registry: {why}");
        }
        state.claim = format!("{me} {start}");
        // Stored before any export, so a failed one still leaves clean_up the
        // folder and the claim to release.
        let dir = state.scratch.insert(scratch).path().to_path_buf();
        for (n, key) in [EXT_KEY, TYPE_KEY].into_iter().enumerate() {
            let file = key_exists(key).then(|| {
                let file = dir.join(format!("saved-{n}.reg"));
                checked(
                    &format!("reg export {key}"),
                    reg(&["export", key, &file.to_string_lossy(), "/y"]),
                );
                file
            });
            state.saved.push((key, file));
        }
        // Only once every key is saved. Gone, so a registration the user
        // already has cannot pass for the scenario's own.
        for (key, file) in &state.saved {
            if file.is_some() {
                checked(&format!("reg delete {key}"), reg(&["delete", key, "/f"]));
            }
        }
    }
    state.scratch.as_ref().unwrap().path().to_path_buf()
}

/// Uninstall what the scenario installed and put the user's keys back. Every
/// step is tried, and the failures are reported together at the end.
pub fn clean_up(world: &mut CliWorld) {
    let state = std::mem::take(&mut world.file_type);
    // Kept until the end: it holds the exported keys.
    let Some(scratch) = &state.scratch else {
        return;
    };
    let mut failures = Vec::new();
    if let Some(msi) = &state.installed_msi
        && let Err(why) = msiexec(
            "/x",
            msi,
            &[],
            &scratch.path().join("cleanup.log"),
            &[ERROR_UNKNOWN_PRODUCT],
        )
    {
        failures.push(why);
    }
    // MSI_KEY was absent before the install, so one left now is this
    // scenario's: a failed install that /x (1605) did not remove.
    if state.installed_msi.is_some() && key_exists(MSI_KEY) {
        failures.push(format!(
            "{MSI_KEY} is left from this scenario's MSI; delete it by hand"
        ));
    }
    for (key, file) in &state.saved {
        let _ = reg(&["delete", key, "/f"]);
        if key_exists(key) {
            failures.push(format!(
                "reg delete {key} failed; the scenario's keys may remain"
            ));
        }
        if let Some(file) = file {
            let output = reg(&["import", &file.to_string_lossy()]);
            if !output.status.success() {
                failures.push(format!(
                    "reg import {} failed; import it by hand: {}",
                    file.display(),
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
        }
    }
    if !failures.is_empty() {
        let kept = state.scratch.unwrap().keep();
        panic!(
            "restoring the registry failed (the saved keys stay in {}):\n{}",
            kept.display(),
            failures.join("\n")
        );
    }
    // Held above while the user's keys are missing; removed only if still ours.
    if std::fs::read_to_string(registry_claim()).is_ok_and(|text| text == state.claim) {
        let _ = std::fs::remove_file(registry_claim());
    }
}

// ---- the MSI ----

/// wix/main.wxs built the way cargo-wix builds it, once per test run.
fn msi() -> &'static Path {
    static MSI: OnceLock<PathBuf> = OnceLock::new();
    MSI.get_or_init(|| {
        let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join("lvpm-83-msi");
        std::fs::create_dir_all(&out).expect("make the MSI folder");
        // release.yml generates THIRD-PARTY-LICENSES.txt; light finds this
        // stand-in through -b when the checkout has none.
        std::fs::write(out.join("THIRD-PARTY-LICENSES.txt"), "stand-in\n").unwrap();
        let wix_bin = std::env::var_os("WIX")
            .map(|wix| PathBuf::from(wix).join("bin"))
            .unwrap_or_default();
        let bin_dir = Path::new(env!("CARGO_BIN_EXE_lvpm")).parent().unwrap();
        let obj = out.join("main.wixobj");
        let msi = out.join("lvpm.msi");
        let tool = |name: &str| {
            let mut command = Command::new(wix_bin.join(name));
            command.current_dir(root()).arg("-nologo");
            command
        };
        checked(
            "candle (the WiX Toolset v3; set WIX to its folder)",
            tool("candle.exe")
                .args(["-arch", "x64", "-dVersion=0.0.1"])
                .arg(format!("-dCargoTargetBinDir={}", bin_dir.display()))
                .arg("-out")
                .arg(&obj)
                .arg(root().join("wix/main.wxs"))
                .output()
                .expect("run candle.exe from the WiX Toolset v3"),
        );
        checked(
            "light",
            tool("light.exe")
                .args(["-ext", "WixUIExtension", "-b"])
                .arg(&out)
                .arg("-out")
                .arg(&msi)
                .arg(&obj)
                .output()
                .expect("run light.exe"),
        );
        msi
    })
}

/// How long an install or uninstall may take before it counts as hung.
const MSIEXEC_TIMEOUT: Duration = Duration::from_secs(300);

/// msiexec's exit code for "this product is not installed".
const ERROR_UNKNOWN_PRODUCT: i32 = 1605;

/// The package goes right after `/i` or `/x`: msiexec takes the next argument
/// as the package and, on a property there, waits on its usage dialog.
fn msiexec(
    action: &str,
    msi: &Path,
    properties: &[&str],
    log: &Path,
    ok: &[i32],
) -> Result<(), String> {
    let mut command = Command::new("msiexec");
    command
        .arg(action)
        .arg(msi)
        .args(properties)
        .args(["/qn", "/norestart", "/l*v"])
        .arg(log);
    let output = process::run_within(command, None, MSIEXEC_TIMEOUT)
        .map_err(|why| format!("msiexec {action:?}: {why}"))?;
    (output.exit_code == 0 || ok.contains(&output.exit_code))
        .then_some(())
        .ok_or_else(|| {
            format!(
                "msiexec {action:?} failed (exit code {}); see {}",
                output.exit_code,
                log.display()
            )
        })
}

#[given(regex = r"^lvpm (?:is|was) installed from the MSI$")]
#[when("lvpm is installed from the MSI")]
async fn installed_from_the_msi(world: &mut CliWorld) {
    let scratch = claim_registry_and_save_keys(world);
    assert!(
        !key_exists(MSI_KEY),
        "an lvpm MSI is installed for this user ({MSI_KEY}); this scenario's MSI \
         would upgrade it away. Uninstall it, or run the @msi scenarios elsewhere."
    );
    let msi = msi();
    let app = scratch.join("app");
    // Into the scratch folder, and without the PATH feature: the user's own
    // install and PATH stay as they are.
    // Set first: a failed or timed-out install is still uninstalled.
    world.file_type.installed_msi = Some(msi.to_path_buf());
    msiexec(
        "/i",
        msi,
        &[
            "ADDLOCAL=Binaries",
            &format!("APPLICATIONFOLDER={}", app.display()),
        ],
        &scratch.join("install.log"),
        &[],
    )
    .unwrap();
    world.file_type.install_dir = Some(app.join("bin"));
}

#[when("it is uninstalled")]
async fn uninstalled(world: &mut CliWorld) {
    let scratch = claim_registry_and_save_keys(world);
    let msi = world
        .file_type
        .installed_msi
        .clone()
        .expect("an installed MSI");
    msiexec("/x", &msi, &[], &scratch.join("uninstall.log"), &[]).unwrap();
    world.file_type.installed_msi = None;
    // clean_up checks this only while installed_msi is set.
    assert!(
        !key_exists(MSI_KEY),
        "{MSI_KEY} is left after the uninstall"
    );
}

// ---- install.ps1 ----

/// `install.ps1 <args>` with `<zip>`, `<hash>` and `<dir>` filled in: a zip
/// laid out as the release's, its SHA-256, and a scratch install folder.
pub fn run_install_ps1(world: &mut CliWorld, args: &str) {
    let scratch = claim_registry_and_save_keys(world);
    let payload = scratch.join("payload");
    std::fs::create_dir_all(&payload).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_lvpm"), payload.join("lvpm.exe")).unwrap();
    for file in VIS.iter().chain([&ICON]) {
        let name = Path::new(file).file_name().unwrap();
        std::fs::copy(root().join(file), payload.join(name)).unwrap();
    }
    let zip = scratch.join("lvpm-x86_64-pc-windows-msvc.zip");
    checked(
        "Compress-Archive",
        Command::new("powershell")
            // The paths go in as data, so a quote in one cannot end the script.
            .env("LVPM_PAYLOAD", &payload)
            .env("LVPM_ZIP", &zip)
            .args(["-NoProfile", "-Command"])
            .arg("Compress-Archive -Path (Join-Path $env:LVPM_PAYLOAD '*') -DestinationPath $env:LVPM_ZIP")
            .output()
            .expect("run powershell"),
    );
    let hash = super::lock::sha256_hex(&std::fs::read(&zip).unwrap());
    let dir = scratch.join("install");
    let (zip, dir_text) = (zip.display().to_string(), dir.display().to_string());
    let args = args.split_whitespace().map(|word| match word {
        "<zip>" => zip.as_str(),
        "<hash>" => hash.as_str(),
        "<dir>" => dir_text.as_str(),
        other => other,
    });
    let output = checked(
        "install.ps1",
        Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(root().join("scripts/install.ps1"))
            .args(args)
            .output()
            .expect("run powershell"),
    );
    world.file_type.output = String::from_utf8_lossy(&output.stdout).into_owned();
    world.file_type.install_dir = Some(dir);
}

#[then("Explorer is told the associations changed")]
async fn explorer_is_told(world: &mut CliWorld) {
    // install.ps1 prints this once SHChangeNotify has returned.
    assert!(
        world.file_type.output.contains("told Explorer"),
        "install.ps1 did not say it told Explorer:\n{}",
        world.file_type.output
    );
}

// ---- the registration ----

// Also a Given: the uninstall scenario checks the install registered it.
#[given(r"HKCU\Software\Classes\.lvpkg names the lvpm.lvpkg type")]
#[then(r"HKCU\Software\Classes\.lvpkg names the lvpm.lvpkg type")]
async fn ext_names_the_type(_world: &mut CliWorld) {
    assert_eq!(default_value(EXT_KEY).as_deref(), Some("lvpm.lvpkg"));
}

#[then(expr = "that type is called {string}")]
async fn type_is_called(_world: &mut CliWorld, name: String) {
    assert_eq!(default_value(TYPE_KEY), Some(name));
}

#[then(regex = r"^its DefaultIcon is (?:lvpkg\.ico beside lvpm\.exe|<dir>\\lvpkg\.ico)$")]
async fn default_icon_is_beside_lvpm(world: &mut CliWorld) {
    let dir = world.file_type.install_dir.clone().expect("an install");
    assert!(
        dir.join("lvpm.exe").is_file(),
        "no lvpm.exe in {}",
        dir.display()
    );
    let icon = default_value(ICON_KEY).expect("a DefaultIcon");
    // The same file, however the path is spelt (8.3 names in %TEMP%).
    let canonical = |path: &Path| {
        std::fs::canonicalize(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    };
    assert_eq!(
        canonical(Path::new(&icon)),
        canonical(&dir.join("lvpkg.ico"))
    );
}

#[then("the type has no open verb")]
async fn no_open_verb(_world: &mut CliWorld) {
    let shell = format!(r"{TYPE_KEY}\shell");
    assert!(!key_exists(&shell), "{shell} exists");
}

#[then(r"HKCU\Software\Classes has neither .lvpkg nor lvpm.lvpkg")]
async fn neither_key(_world: &mut CliWorld) {
    for key in [EXT_KEY, TYPE_KEY] {
        assert!(!key_exists(key), "{key} is still there");
    }
}

// ---- the release zip ----

#[when("dist-workspace.toml's include list is read")]
async fn read_include_list(world: &mut CliWorld) {
    let dist: toml::Table = std::fs::read_to_string(root().join("dist-workspace.toml"))
        .unwrap()
        .parse()
        .unwrap();
    world.file_type.include = dist["dist"]["include"]
        .as_array()
        .expect("dist.include")
        .iter()
        .map(|entry| entry.as_str().unwrap().to_string())
        .collect();
}

#[then("it lists lvpkg.ico")]
async fn include_lists_the_icon(world: &mut CliWorld) {
    let include = &world.file_type.include;
    assert!(
        include.iter().any(|entry| entry == ICON),
        "dist-workspace.toml's include lacks {ICON}: {include:?}"
    );
}

#[then("lvpkg.ico has a 16 px and a 256 px image")]
async fn icon_has_16_and_256_px_images(_world: &mut CliWorld) {
    // ICONDIR: 6 bytes, then one 16-byte entry per image whose first byte is
    // its width (0 for 256).
    let ico = std::fs::read(root().join(ICON)).unwrap();
    assert!(
        ico.len() >= 6 && ico[..4] == [0, 0, 1, 0],
        "{ICON} is not an icon"
    );
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    assert!(ico.len() >= 6 + 16 * count, "{ICON} is truncated");
    let widths: Vec<u8> = (0..count).map(|i| ico[6 + 16 * i]).collect();
    assert!(
        widths.contains(&16) && widths.contains(&0),
        "{ICON} sizes: {widths:?}"
    );
}
