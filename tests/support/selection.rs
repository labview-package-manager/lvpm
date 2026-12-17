//! Which scenarios the acceptance harness runs, from their tags and the
//! environment.

pub const LABVIEW_TAG: &str = "labview";
/// A scenario that needs a later slice, tagged `@pending-<slice>`. It is not
/// run until that slice removes the tag.
pub const PENDING_TAG_PREFIX: &str = "pending-";
/// A scenario that would change the user's own LabVIEW installation: a sync
/// takes out every package its lock does not list, so none may run against
/// one. The harness never runs these, whatever else is set.
pub const UNSAFE_TAG: &str = "unsafe";
/// A `@labview` scenario that needs a LabVIEW someone could click through, not
/// a headless one: it is not run where the LabVIEW is headless (a container),
/// and a headless copy of it runs there instead, where one exists.
pub const INTERACTIVE_TAG: &str = "interactive-labview";
/// A `@labview` scenario that drives the LabVIEW installation itself, the one
/// LabVIEW every worktree on the machine shares: one run at a time uses it.
pub const GLOBAL_TAG: &str = "global-labview";
/// A scenario that builds pilot A from its source. The source may not be
/// redistributed, so it is not in this repository: the scenario runs only
/// when `LVPM_TEST_PILOT_A` names a checkout of it.
pub const PILOT_SOURCE_TAG: &str = "pilot-source";
/// A checkout of pilot A at its pinned commit, for the `@pilot-source` scenarios.
pub const PILOT_A_ENV_VAR: &str = "LVPM_TEST_PILOT_A";
/// A scenario that checks pilot B's source. Its source is public, but a
/// checkout is a clone someone makes, so it runs only when
/// `LVPM_TEST_PILOT_B` names one.
pub const PILOT_B_SOURCE_TAG: &str = "pilot-b-source";
/// A checkout of pilot B at its pinned commit, for the `@pilot-b-source` scenarios.
pub const PILOT_B_ENV_VAR: &str = "LVPM_TEST_PILOT_B";
/// A scenario that depends on state outside this repository: the test repo
/// `labview-package-manager/lvpm-oci-test` on ghcr.io and a login in the runner's Docker
/// credential store. It runs only when `LVPM_TEST_GHCR=1`.
pub const GHCR_TAG: &str = "ghcr";
pub const GHCR_ENV_VAR: &str = "LVPM_TEST_GHCR";
/// A scenario that writes the user's registry (HKCU). It runs only on
/// Windows with `LVPM_TEST_REGISTRY=1`.
pub const REGISTRY_TAG: &str = "registry";
pub const REGISTRY_ENV_VAR: &str = "LVPM_TEST_REGISTRY";
/// A scenario that builds and installs the MSI. It needs the WiX Toolset v3,
/// so it runs only with `LVPM_TEST_MSI=1`.
pub const MSI_TAG: &str = "msi";
pub const MSI_ENV_VAR: &str = "LVPM_TEST_MSI";
/// A `@labview` scenario that changes the LabVIEW installation beyond the
/// guarded fixture (global installs, `uninstall --all`, a provider file): it
/// runs only where `LVPM_TEST_DISPOSABLE_LABVIEW=1` says the machine is
/// thrown away after the run, which only CI's container scripts set.
pub const DISPOSABLE_TAG: &str = "disposable-labview";
pub const DISPOSABLE_LABVIEW_ENV_VAR: &str = "LVPM_TEST_DISPOSABLE_LABVIEW";
/// A scenario about behaviour only Windows has (elevation, Program Files): it
/// is not run elsewhere.
pub const WINDOWS_TAG: &str = "windows";

/// Whether a scenario runs, and if not, why.
#[derive(Debug, PartialEq, Eq)]
pub enum Selection {
    Run,
    Unsafe,
    Pending,
    /// A `@labview` scenario without `LVPM_TEST_LABVIEW=1`.
    NeedsLabview,
    /// Any other scenario under `LVPM_TEST_ONLY_LABVIEW=1`.
    NotLabview,
    /// An `@interactive-labview` scenario under `LVPM_TEST_LABVIEW_HEADLESS=1`.
    Interactive,
    /// A `@global-labview` scenario while another run, or the user, has the
    /// global LabVIEW.
    GlobalBusy,
    /// A `@pilot-source` scenario without `LVPM_TEST_PILOT_A`.
    NeedsPilotSource,
    /// A `@pilot-b-source` scenario without `LVPM_TEST_PILOT_B`.
    NeedsPilotBSource,
    /// A `@ghcr` scenario without `LVPM_TEST_GHCR=1`.
    NeedsGhcr,
    /// A `@registry` scenario off Windows or without `LVPM_TEST_REGISTRY=1`.
    NeedsRegistry,
    /// A `@msi` scenario without `LVPM_TEST_MSI=1`.
    NeedsMsi,
    /// A `@disposable-labview` scenario without `LVPM_TEST_DISPOSABLE_LABVIEW=1`.
    NeedsDisposable,
    /// A `@windows` scenario off Windows.
    NeedsWindows,
}

/// What the environment of a run allows.
#[derive(Debug, Default)]
pub struct Env {
    /// `LVPM_TEST_LABVIEW=1`.
    pub test_labview: bool,
    /// `LVPM_TEST_ONLY_LABVIEW=1`.
    pub only_labview: bool,
    /// `LVPM_TEST_LABVIEW_HEADLESS=1`.
    pub headless_labview: bool,
    /// This run could not have the global LabVIEW.
    pub global_busy: bool,
    /// `LVPM_TEST_PILOT_A` is set.
    pub pilot_a: bool,
    /// `LVPM_TEST_PILOT_B` is set.
    pub pilot_b: bool,
    /// `LVPM_TEST_GHCR=1`.
    pub ghcr: bool,
    /// This run is on Windows, with `LVPM_TEST_REGISTRY=1`.
    pub registry: bool,
    /// `LVPM_TEST_MSI=1`.
    pub msi: bool,
    /// `LVPM_TEST_DISPOSABLE_LABVIEW=1`.
    pub disposable_labview: bool,
    /// This run is on Windows.
    pub windows: bool,
}

pub fn select(tags: &[String], env: &Env) -> Selection {
    let has = |wanted: &str| tags.iter().any(|tag| tag == wanted);
    match () {
        _ if has(UNSAFE_TAG) => Selection::Unsafe,
        _ if tags.iter().any(|tag| tag.starts_with(PENDING_TAG_PREFIX)) => Selection::Pending,
        _ if has(DISPOSABLE_TAG) && !env.disposable_labview => Selection::NeedsDisposable,
        _ if has(WINDOWS_TAG) && !env.windows => Selection::NeedsWindows,
        _ if has(LABVIEW_TAG) && !env.test_labview => Selection::NeedsLabview,
        _ if has(PILOT_SOURCE_TAG) && !env.pilot_a => Selection::NeedsPilotSource,
        _ if has(PILOT_B_SOURCE_TAG) && !env.pilot_b => Selection::NeedsPilotBSource,
        _ if has(GHCR_TAG) && !env.ghcr => Selection::NeedsGhcr,
        _ if has(REGISTRY_TAG) && !env.registry => Selection::NeedsRegistry,
        _ if has(MSI_TAG) && !env.msi => Selection::NeedsMsi,
        _ if has(INTERACTIVE_TAG) && env.headless_labview => Selection::Interactive,
        _ if has(GLOBAL_TAG) && env.global_busy => Selection::GlobalBusy,
        _ if !has(LABVIEW_TAG) && env.only_labview => Selection::NotLabview,
        _ => Selection::Run,
    }
}

/// The report line for `count` scenarios tagged `@<tag>` left out because
/// `env_var` names no checkout of pilot `pilot`.
pub fn pilot_not_run_line(count: usize, tag: &str, env_var: &str, pilot: &str) -> String {
    format!("{count} @{tag} scenarios not run (set {env_var} to a checkout of pilot {pilot})")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn a_windows_scenario_runs_only_on_windows() {
        let env = |windows| Env {
            windows,
            ..Env::default()
        };
        assert_eq!(select(&tags(&["windows"]), &env(false)), Selection::NeedsWindows);
        assert_eq!(select(&tags(&["windows"]), &env(true)), Selection::Run);
        assert_eq!(select(&tags(&[]), &env(false)), Selection::Run);
    }

    #[test]
    fn only_labview_keeps_the_labview_scenarios_and_never_the_unsafe_ones() {
        let env = Env {
            test_labview: true,
            only_labview: true,
            ..Env::default()
        };
        assert_eq!(select(&tags(&["labview"]), &env), Selection::Run);
        assert_eq!(select(&tags(&[]), &env), Selection::NotLabview);
        assert_eq!(
            select(&tags(&["labview", "unsafe"]), &env),
            Selection::Unsafe
        );
        assert_eq!(
            select(&tags(&["labview", "pending-9"]), &env),
            Selection::Pending
        );
    }

    #[test]
    fn without_only_labview_every_safe_scenario_runs_and_labview_ones_need_the_flag() {
        let without_flag = Env::default();
        let with_flag = Env {
            test_labview: true,
            ..Env::default()
        };
        assert_eq!(select(&tags(&[]), &without_flag), Selection::Run);
        assert_eq!(
            select(&tags(&["labview"]), &without_flag),
            Selection::NeedsLabview
        );
        assert_eq!(select(&tags(&["labview"]), &with_flag), Selection::Run);
        assert_eq!(select(&tags(&["unsafe"]), &with_flag), Selection::Unsafe);
    }

    #[test]
    fn a_headless_labview_skips_the_interactive_scenarios_and_runs_the_rest() {
        let interactive = tags(&["labview", "interactive-labview"]);
        let env = |headless_labview| Env {
            test_labview: true,
            only_labview: true,
            headless_labview,
            ..Env::default()
        };
        assert_eq!(select(&interactive, &env(true)), Selection::Interactive);
        assert_eq!(select(&interactive, &env(false)), Selection::Run);
        assert_eq!(select(&tags(&["labview"]), &env(true)), Selection::Run);
    }

    #[test]
    fn a_global_labview_scenario_waits_for_a_run_that_has_the_global_labview() {
        let global = tags(&["labview", "global-labview"]);
        let env = |test_labview, global_busy| Env {
            test_labview,
            global_busy,
            ..Env::default()
        };
        assert_eq!(select(&global, &env(true, true)), Selection::GlobalBusy);
        assert_eq!(select(&global, &env(true, false)), Selection::Run);
        assert_eq!(
            select(&tags(&["labview"]), &env(true, true)),
            Selection::Run
        );
        assert_eq!(select(&global, &env(false, true)), Selection::NeedsLabview);
    }

    #[test]
    fn a_pilot_source_scenario_needs_the_checkout() {
        let pilot = tags(&["pilot-source"]);
        assert_eq!(select(&pilot, &Env::default()), Selection::NeedsPilotSource);
        let env = Env {
            pilot_a: true,
            ..Env::default()
        };
        assert_eq!(select(&pilot, &env), Selection::Run);
    }

    #[test]
    fn a_pilot_b_scenario_needs_its_own_checkout() {
        let pilot = tags(&["pilot-b-source"]);
        assert_eq!(
            select(&pilot, &Env::default()),
            Selection::NeedsPilotBSource
        );
        let only_a = Env {
            pilot_a: true,
            ..Env::default()
        };
        assert_eq!(select(&pilot, &only_a), Selection::NeedsPilotBSource);
        let env = Env {
            pilot_b: true,
            ..Env::default()
        };
        assert_eq!(select(&pilot, &env), Selection::Run);
        // and pilot A's scenarios do not wait for B
        assert_eq!(
            select(&tags(&["pilot-source"]), &env),
            Selection::NeedsPilotSource
        );
    }

    #[test]
    fn a_disposable_scenario_needs_its_flag_even_with_labview() {
        let labview = Env {
            test_labview: true,
            ..Env::default()
        };
        let scenario = tags(&["labview", "disposable-labview"]);
        assert_eq!(select(&scenario, &labview), Selection::NeedsDisposable);
        let disposable = Env {
            disposable_labview: true,
            ..labview
        };
        assert_eq!(select(&scenario, &disposable), Selection::Run);
    }

    #[test]
    fn a_ghcr_scenario_needs_the_flag_and_nothing_else_does() {
        let ghcr = tags(&["ghcr"]);
        assert_eq!(select(&ghcr, &Env::default()), Selection::NeedsGhcr);
        let env = Env {
            ghcr: true,
            ..Env::default()
        };
        assert_eq!(select(&ghcr, &env), Selection::Run);
        assert_eq!(select(&tags(&[]), &Env::default()), Selection::Run);
    }

    #[test]
    fn a_registry_scenario_needs_its_flag_and_an_msi_one_also_the_msi_flag() {
        let msi = tags(&["registry", "msi"]);
        let env = |registry, msi| Env {
            registry,
            msi,
            ..Env::default()
        };
        assert_eq!(select(&msi, &env(false, true)), Selection::NeedsRegistry);
        assert_eq!(select(&msi, &env(true, false)), Selection::NeedsMsi);
        assert_eq!(select(&msi, &env(true, true)), Selection::Run);
        assert_eq!(
            select(&tags(&["registry"]), &env(true, false)),
            Selection::Run
        );
    }

    #[test]
    fn labview_is_asked_for_before_a_pilot_checkout() {
        let tagged = tags(&["labview", "pilot-source"]);
        assert_eq!(select(&tagged, &Env::default()), Selection::NeedsLabview);
        let labview = Env {
            test_labview: true,
            ..Env::default()
        };
        assert_eq!(select(&tagged, &labview), Selection::NeedsPilotSource);
    }

    #[test]
    fn the_not_run_line_text_names_the_variable_and_pilot() {
        assert_eq!(
            pilot_not_run_line(3, PILOT_SOURCE_TAG, PILOT_A_ENV_VAR, "A"),
            "3 @pilot-source scenarios not run (set LVPM_TEST_PILOT_A to a checkout of pilot A)"
        );
        assert_eq!(
            pilot_not_run_line(2, PILOT_B_SOURCE_TAG, PILOT_B_ENV_VAR, "B"),
            "2 @pilot-b-source scenarios not run (set LVPM_TEST_PILOT_B to a checkout of pilot B)"
        );
    }
}
