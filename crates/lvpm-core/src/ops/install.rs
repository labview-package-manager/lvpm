//! Installing packages, in three steps a caller can take apart.
//!
//! [`resolve_greedy`] turns what was asked for into an [`InstallPlan`];
//! [`apply`] puts the plan's packages on disk, whoever wrote the plan; and
//! [`finish`] does what waits for the last package: one linkfix pass (or,
//! with `--relink`, LabVIEW's relink pass), the PostInstall hooks and one
//! palette refresh. The steps share an
//! [`InstallSession`], and [`install`] runs them in that order.

use super::env::{Destination, OpEnv};
use super::hook_policy::{HookAllow, HookContext, HookSkip, Verdict, venv_runs};
use super::hooks::{HOOK_TIMEOUT_SECS, HookCall, PostInstallHook, hook_action_info};
use super::linkfix;
use super::refresh::refresh_palettes_and_menus;
use super::relink::{RelinkOptions, relink_in_destination};
use super::resave;
use super::session::InstallSession;
use super::staging::{self, Staging};
use super::uninstall::uninstall_one;
use crate::cache::sha256_hex;
use crate::events::{Event, HookKind, PackageFolders, PackageRef, Phase, PlannedFile, SkipReason};
use crate::index::{Entry, Floor, Index};
use crate::project::{self, Constraint, PackageArg};
use crate::spec::Spec;
use crate::target::Roots;
use crate::version::Version;
use crate::{install, relink};
use anyhow::{Context, Result, bail, ensure};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

type Zip = zip::ZipArchive<std::io::Cursor<Vec<u8>>>;

/// What an install is asked, without the flags a front end spells them as.
#[derive(Debug, Clone, Default)]
pub struct InstallOptions {
    /// Show what would be written, then stop.
    pub dry_run: bool,
    /// Do not install dependencies.
    pub no_deps: bool,
    /// Leave the files as copied: no linkfix pass.
    pub no_linkfix: bool,
    /// Accepted for old callers; LabVIEW's relink pass is off unless
    /// `force_relink` asks for it.
    pub no_relink: bool,
    /// Run LabVIEW's load-and-save relink pass instead of linkfix (`--relink`).
    /// Not the resave, which is `resave`.
    pub force_relink: bool,
    /// Resave each venv package in the venv's LabVIEW before it lands
    /// (`--resave`). Off by default: linkfix prepares the files on its own.
    pub resave: bool,
    /// Venv installs: open the VIs linkfix made source-only in the venv's
    /// LabVIEW, save nothing, and warn of the broken ones (`--load-check`).
    /// Off by default: it starts a LabVIEW and opens every such VI.
    pub load_check: bool,
    /// The packages the manifest marks `relink = true`: without
    /// `force_relink`, LabVIEW's relink pass runs for these alone, after
    /// linkfix. For VIs only LabVIEW can re-resolve, such as .NET invoke
    /// nodes storing a member index from another build of the assembly.
    pub relink_marked: Vec<String>,
    /// Run every package's install hooks in this command, whether or not
    /// anything allowed them, and even where LabVIEW runs headless, where they
    /// are otherwise skipped: most hooks add palettes, menus or markers for an
    /// IDE nobody opens there.
    pub run_hooks: bool,
    /// The packages whose install hooks may run. Set by the command that
    /// knows who allowed what (`HookAllow::for_command`); the default allows
    /// none, so a caller that never set it runs no hook.
    pub hook_allow: HookAllow,
    /// Replace an installed package with an older version. Without this,
    /// resolving to something older than what is installed is refused.
    pub allow_downgrade: bool,
    pub relink: RelinkOptions,
}

/// The packages to install, dependencies before dependents. [`apply`] takes
/// the entries as they are, so a plan can come from anywhere: the greedy
/// resolution here, a sync from `lvpm.lock`, or a front end that built one by
/// hand.
#[derive(Debug, Clone, Default)]
pub struct InstallPlan {
    pub entries: Vec<PlannedPackage>,
}

/// One package of a plan: where to get it, and what its archive must be.
#[derive(Debug, Clone)]
pub struct PlannedPackage {
    pub entry: Entry,
    /// The SHA-256 the archive must have. [`apply`] checks it when it has the
    /// bytes, and installs nothing from an archive that differs. A plan from a
    /// lock sets it; a greedy resolution has none to give.
    pub expected_sha256: Option<String>,
}

impl PlannedPackage {
    /// A package whose archive is taken as the source gives it.
    pub fn unchecked(entry: Entry) -> PlannedPackage {
        PlannedPackage {
            entry,
            expected_sha256: None,
        }
    }
}

/// `items` with each one after the items it requires, by `key`; otherwise in
/// their own order. A requirement that names no item is ignored.
pub(super) fn order_dependencies_first<T>(
    items: Vec<T>,
    key: impl Fn(&T) -> String,
    requires: impl Fn(&T) -> Vec<String>,
) -> Vec<T> {
    fn visit<T>(
        i: usize,
        items: &[T],
        at: &HashMap<String, usize>,
        requires: &dyn Fn(&T) -> Vec<String>,
        seen: &mut [bool],
        order: &mut Vec<usize>,
    ) {
        if std::mem::replace(&mut seen[i], true) {
            return;
        }
        for r in requires(&items[i]) {
            if let Some(&j) = at.get(&r) {
                visit(j, items, at, requires, seen, order);
            }
        }
        order.push(i);
    }
    let at: HashMap<String, usize> = items.iter().enumerate().map(|(i, t)| (key(t), i)).collect();
    let mut seen = vec![false; items.len()];
    let mut order = Vec::with_capacity(items.len());
    for i in 0..items.len() {
        visit(i, &items, &at, &requires, &mut seen, &mut order);
    }
    let mut slots: Vec<Option<T>> = items.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}

/// What [`apply`] did, as [`finish`] needs to know it.
#[derive(Debug, Clone, Default)]
pub struct Applied {
    /// Files written; on a dry run, files that would be.
    pub files: usize,
    /// Files taken off disk by a removal run. An upgrade's removal of the old
    /// version is not counted: its replacement is.
    pub removed: usize,
    pub dry_run: bool,
}

impl Applied {
    /// What an uninstall hands [`finish`]: files gone, none written.
    pub fn removals(files: usize) -> Applied {
        Applied {
            files: 0,
            removed: files,
            dry_run: false,
        }
    }
}

/// What one resolution step asks of the index.
enum Req {
    /// This version and no other — a root written as an exact pin.
    Exact(Version),
    /// The newest version the floor admits; no floor means the newest.
    Floor(Option<Floor>),
}

impl From<&Constraint> for Req {
    fn from(c: &Constraint) -> Req {
        match c {
            Constraint::Exact(v) => Req::Exact(v.clone()),
            Constraint::AtLeast(v) => Req::Floor(Some(Floor::at_least(v.clone()))),
            Constraint::Any => Req::Floor(None),
        }
    }
}

impl std::fmt::Display for Req {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Req::Exact(v) => write!(f, "@{}", v.raw),
            Req::Floor(Some(floor)) => {
                let op = if floor.exclusive { ">" } else { ">=" };
                write!(f, " {op}{}", floor.version.raw)
            }
            Req::Floor(None) => Ok(()),
        }
    }
}

/// Install a package by name, or name@version, where the destination flags say,
/// with what it needs. Naming no package is not an install: in a project it is
/// a sync (see [`super::route`]), and outside one it is an error.
pub fn install(env: &OpEnv, package: Option<&str>, opts: &InstallOptions) -> Result<()> {
    let dest = env.destination()?;
    let store = dest.store();
    let bound = match &dest {
        Destination::Venv(v) => Some(v.manifest_path()),
        _ => None,
    };

    // The project this install belongs to, if any: its `[sources]` count even
    // when a single package is named.
    let found = env.manifest_for(None, bound.as_deref())?;
    let Some(package) = package else {
        bail!("give a package name");
    };
    let wanted = vec![named(package)?];

    announce_target(env, &store);

    // Resolving is loading the indexes and choosing from them.
    env.sink.emit(Event::PhaseStarted {
        phase: Phase::Resolve,
    });
    env.sink.emit(Event::IndexesLoading);
    let names: Vec<String> = wanted.iter().map(|(name, _)| name.clone()).collect();
    let asked = super::env::wanted_names(found.as_ref().map(|(_, project)| project), &names);
    let idx = env.load_index(found.as_ref(), &asked)?;
    env.sink.emit(Event::IndexesLoaded {
        versions: idx.entries.len(),
    });
    let plan = resolve_greedy(env, &store, &idx, &wanted, opts.no_deps)?;

    // A named install has no project to allow hooks, even inside one: only the
    // user's config does.
    let opts = &InstallOptions {
        hook_allow: HookAllow::for_command(&env.config, None),
        ..opts.clone()
    };
    let mut session = InstallSession::new(dest);
    let applied = apply(env, &mut session, &plan, opts)?;
    finish(env, &mut session, &applied, opts)
}

/// Say where the packages go: a LabVIEW installation, or a scratch tree.
pub(super) fn announce_target(env: &OpEnv, store: &Roots) {
    env.sink.emit(match &store.target {
        Some(t) => Event::InstallTarget {
            labview: Some(t.label()),
            path: t.path.clone(),
        },
        None => Event::InstallTarget {
            labview: None,
            path: store.application.clone(),
        },
    });
}

/// `name` or `name@version`, as a root of the resolution.
fn named(package: &str) -> Result<(String, Constraint)> {
    let arg = PackageArg::parse(package)?;
    let constraint = arg.read_constraint()?;
    Ok((arg.name, constraint))
}

/// Depth-first over the dependency graph, from every root at once. No
/// conflict resolution: every name resolves once, a floor to the newest
/// version satisfying it. A dependency's floor is the highest any package in
/// the plan asks of that name: a pass takes the first request for a name, so
/// when a later one asks for more the walk starts again with the higher floor,
/// until no pass finds a higher one. Roots are seeded in reverse so the plan
/// comes out in the order they were written.
///
/// A root asks for what its constraint says; a dependency carried by a
/// package is always a floor. A dependency the installed version already
/// satisfies stays as it is; an install record that cannot be read fails the
/// resolution. A root that nothing lists fails the whole resolution, with
/// every such root named.
pub fn resolve_greedy(
    env: &OpEnv,
    store: &Roots,
    idx: &Index,
    wanted: &[(String, Constraint)],
    no_deps: bool,
) -> Result<InstallPlan> {
    let GreedyPass {
        entries,
        unresolved,
        events,
        ..
    } = settle_floors(store, idx, wanted, no_deps)?;
    // Only the last pass's events: an earlier one may have kept a version
    // a higher floor then replaced.
    for e in events {
        env.sink.emit(e);
    }

    if !unresolved.is_empty() {
        bail!(
            "not found in the configured indexes:\n  {}\n\
             hint: `lvpm search <name>` to see what is available; a [sources] entry \
             in {} adds a repository",
            unresolved.join("\n  "),
            project::FILE_NAME
        );
    }

    // The worklist's reversed pre-order is not topological: top -> [b, c]
    // with b -> c would put b first.
    let entries = order_dependencies_first(
        entries,
        |p| project::name_key(&p.entry.name),
        |p| {
            p.entry
                .requires
                .iter()
                .map(|r| project::name_key(&r.name))
                .collect()
        },
    );

    env.sink.emit(Event::Resolved {
        packages: entries
            .iter()
            .map(|planned| PackageRef {
                name: planned.entry.name.clone(),
                version: planned.entry.version.to_string(),
            })
            .collect(),
    });
    Ok(InstallPlan { entries })
}

/// Passes [`settle_floors`] makes before it gives up. Floors only rise and the
/// index is finite, so the walk settles; this is a guard, not a limit
/// expected to be reached.
const MAX_GREEDY_PASSES: usize = 32;

/// Walk until no pass asks any name for a higher floor than the last one did.
///
/// shortcut: floors only rise, so a floor asked by a package a later pass
/// drops (it went unresolved) still holds; upstream does the same. Rebuild
/// the floors from the last pass alone if that ever matters.
fn settle_floors(
    store: &Roots,
    idx: &Index,
    wanted: &[(String, Constraint)],
    no_deps: bool,
) -> Result<GreedyPass> {
    let mut floors: HashMap<String, Floor> = HashMap::new();
    for _ in 0..MAX_GREEDY_PASSES {
        let pass = greedy_pass(store, idx, wanted, no_deps, &floors)?;
        let mut any_raised = false;
        for (key, floor) in &pass.asked {
            any_raised |= raise(&mut floors, key, floor);
        }
        if !any_raised {
            return Ok(pass);
        }
    }
    bail!("dependency floors did not settle after {MAX_GREEDY_PASSES} passes")
}

/// What one walk of [`resolve_greedy`] planned and said, and the highest
/// floor it saw asked of each name.
struct GreedyPass {
    entries: Vec<PlannedPackage>,
    unresolved: Vec<String>,
    events: Vec<Event>,
    asked: HashMap<String, Floor>,
}

/// Keep `floor` for `key` if it asks for more than the one held; say whether it did.
fn raise(floors: &mut HashMap<String, Floor>, key: &str, floor: &Floor) -> bool {
    if floors.get(key).is_some_and(|held| !floor.exceeds(held)) {
        return false;
    }
    floors.insert(key.to_string(), floor.clone());
    true
}

/// One walk, with every dependency's floor raised to `floors`'s entry for its name.
fn greedy_pass(
    store: &Roots,
    idx: &Index,
    wanted: &[(String, Constraint)],
    no_deps: bool,
    floors: &HashMap<String, Floor>,
) -> Result<GreedyPass> {
    let lv_gate = store.target.as_ref().map(|t| t.version);
    let mut queue: Vec<(String, Req, bool)> = wanted
        .iter()
        .rev()
        .map(|(n, c)| (n.clone(), Req::from(c), true))
        .collect();
    let mut done: HashSet<String> = HashSet::new();
    let mut pass = GreedyPass {
        entries: Vec::new(),
        unresolved: Vec::new(),
        events: Vec::new(),
        asked: HashMap::new(),
    };

    while let Some((n, mut req, is_root)) = queue.pop() {
        let key = project::name_key(&n);
        // Before the `done` check: a later, higher request for a name already
        // planned is what the next pass must see.
        if let Req::Floor(Some(f)) = &req {
            raise(&mut pass.asked, &key, f);
        }
        if !done.insert(key.clone()) {
            continue;
        }
        // A root keeps its own constraint; only a dependency is raised.
        if !is_root
            && let Req::Floor(floor) = &mut req
            && let Some(highest) = floors.get(&key)
            && floor.as_ref().is_none_or(|f| highest.exceeds(f))
        {
            *floor = Some(highest.clone());
        }
        // A dependency the installed version already satisfies stays as it
        // is: `install foo` upgrades foo, not everything foo happens to need.
        // Roots go through — asking for a package means asking for the
        // version the index resolves, and the install loop decides whether
        // that is a no-op, an upgrade, or a refused downgrade.
        if !is_root
            && let Req::Floor(floor) = &req
            && let Some(have) = install::read_manifest_if_present(store, &n)?
            && floor
                .as_ref()
                .is_none_or(|f| f.admits(&Version::parse(&have.version)))
        {
            pass.events.push(Event::DependencySatisfied {
                name: have.name,
                version: have.version,
            });
            continue;
        }
        let entry = match &req {
            Req::Exact(v) => idx
                .versions_of(&n)
                .into_iter()
                .find(|e| &e.version == v)
                .cloned(),
            Req::Floor(floor) => idx.best(&n, floor.as_ref(), lv_gate).cloned(),
        };

        let Some(entry) = entry else {
            if is_root {
                // One missing root must not throw away fifty good ones:
                // collect them all and fail once, with the whole list.
                pass.unresolved.push(format!("{n}{req}"));
            } else {
                pass.events.push(Event::DependencyUnresolved { name: n });
            }
            continue;
        };
        if !no_deps {
            for r in &entry.requires {
                queue.push((r.name.clone(), Req::Floor(r.floor()), false));
            }
        }
        pass.entries.push(PlannedPackage::unchecked(entry));
    }
    Ok(pass)
}

/// Put every package of the plan on disk, in order.
///
/// A package already installed is judged by version: the same one is left
/// alone; an older one is upgraded, its recorded footprint removed first so
/// files the new version no longer ships do not linger; a newer one is never
/// silently downgraded. Every archive is fetched before the first file is
/// written, so a download failure leaves the target unchanged; each is refused
/// when the plan says what its SHA-256 must be and it is not.
pub fn apply(
    env: &OpEnv,
    session: &mut InstallSession,
    plan: &InstallPlan,
    opts: &InstallOptions,
) -> Result<Applied> {
    if !opts.dry_run
        && let Some(v) = session.venv()
    {
        staging::clear_leftover(env, v)?;
    }
    let mut files = 0usize;
    // How many packages of a scratch tree declared a hook that headless kept
    // from running — decides whether the headless note below is owed. Each
    // package already said which. A LabVIEW installation says it per package,
    // in `skipped`.
    let mut hooks_headless = 0usize;
    // The packages whose install hooks did not run, told after the summary.
    let mut skipped: Vec<HookSkip> = Vec::new();
    let total = plan.entries.len();
    let mut writing = std::time::Instant::now();
    let mut each = || -> Result<()> {
        // Into the cache first; install_one's own fetch then reads it back.
        if !plan.entries.is_empty() {
            env.sink.emit(Event::PhaseStarted {
                phase: Phase::Download,
            });
        }
        for planned in &plan.entries {
            // What settle_installed leaves alone (the same version, or a newer
            // one without --allow-downgrade) is not downloaded, so a no-op
            // install works offline.
            let entry = &planned.entry;
            let roots = session.roots_for(&entry.name)?;
            let left_alone = install::is_installed(&roots, &entry.name)
                && install::read_manifest(&roots, &entry.name).is_ok_and(|old| {
                    let old = Version::parse(&old.version);
                    old == entry.version || (old > entry.version && !opts.allow_downgrade)
                });
            if !left_alone {
                session.fetch(env, entry)?;
            }
        }
        writing = std::time::Instant::now();
        for (i, planned) in plan.entries.iter().enumerate() {
            session.resaver.position = (i + 1, total);
            if let Some(done) = install_one(env, session, planned, opts, &mut skipped)? {
                files += done.files;
                hooks_headless += usize::from(done.headless_hooks);
            }
        }
        Ok(())
    };
    let outcome = each();
    // On the error path too: the LabVIEW closes and the failures are told.
    let resave_failed = session.resaver.finish(env.sink);
    // A later failure must not hide an earlier skip.
    let warn = |skipped| {
        for event in opts.hook_allow.warnings(opts.dry_run, skipped) {
            env.sink.emit(event);
        }
    };
    if let Err(why) = outcome {
        warn(skipped);
        // `finish` does not run after a failure, so the count is told here.
        if !session.venv_hooks_not_run.is_empty() {
            env.sink.emit(Event::VenvHooksNotRun {
                packages: std::mem::take(&mut session.venv_hooks_not_run),
            });
        }
        return Err(why);
    }
    if hooks_headless > 0 {
        env.sink.emit(Event::PhaseSkipped {
            phase: Phase::Hooks,
            reason: SkipReason::Headless,
            skipped: hooks_headless,
        });
    }
    env.sink.emit(Event::InstallDone {
        files,
        took: writing.elapsed(),
        dry_run: opts.dry_run,
        resave_failed,
    });
    warn(skipped);
    Ok(Applied {
        files,
        removed: 0,
        dry_run: opts.dry_run,
    })
}

/// What one package amounted to, when it was not left alone.
struct Installed {
    /// Files it would write; the total [`Applied`] reports.
    files: usize,
    /// It went to a scratch tree and declared a hook that headless kept from
    /// running.
    headless_hooks: bool,
}

/// One package's archive, open for planning and unpacking.
struct Unpacking<'e> {
    entry: &'e Entry,
    roots: Roots,
    spec: Spec,
    plan: install::Plan,
    zip: Zip,
    archive_sha256: String,
}

fn install_one(
    env: &OpEnv,
    session: &mut InstallSession,
    planned: &PlannedPackage,
    opts: &InstallOptions,
    skipped: &mut Vec<HookSkip>,
) -> Result<Option<Installed>> {
    let entry = &planned.entry;
    let roots = session.roots_for(&entry.name)?;
    if !settle_installed(env, session, &roots, entry, opts, skipped)? {
        return Ok(None);
    }
    env.sink.emit(Event::PackageStart {
        name: entry.name.clone(),
        version: entry.version.to_string(),
        dry_run: opts.dry_run,
    });

    // Fetched by apply before the first package, so a cache read.
    let bytes = session.fetch(env, entry)?;
    let archive_sha256 = sha256_hex(&bytes);
    if let Some(expected) = &planned.expected_sha256 {
        ensure!(
            archive_sha256.eq_ignore_ascii_case(expected),
            "the archive of {} {} has SHA-256 {archive_sha256}, not the expected {expected}: \
             it was not installed",
            entry.name,
            entry.version
        );
    }
    let mut zip = match install::open_archive(bytes) {
        Ok(zip) => zip,
        // A sync, which knows what the archive must hash to, says which
        // package it could not open; the install of a name keeps its own text.
        Err(why) if planned.expected_sha256.is_some() => {
            return Err(why.context(format!(
                "the archive of {} {} could not be unpacked",
                entry.name, entry.version
            )));
        }
        Err(why) => return Err(why),
    };
    let spec = install::read_spec(&mut zip).with_context(|| {
        format!(
            "the archive of {} {} could not be read",
            entry.name, entry.version
        )
    })?;
    // The feed's name becomes hook and record paths: the archive must agree with it.
    anyhow::ensure!(
        crate::project::same_name(&spec.name, &entry.name),
        "the archive of {} {} names the package {:?}",
        entry.name,
        entry.version,
        spec.name
    );
    let mut plan = install::plan(&roots, &spec, &mut zip)?;
    // The old version goes only once the new archive has been read and
    // planned: a refused archive leaves it installed.
    if remove_old(env, session, &roots, entry, opts)? {
        // What is on disk changed, and the plan's overwrites with it.
        plan = install::plan(&roots, &spec, &mut zip)?;
    }
    let mut pkg = Unpacking {
        entry,
        roots,
        spec,
        plan,
        zip,
        archive_sha256,
    };

    let verdict = hook_verdict(env, session, opts, &entry.name);
    let files = pkg.plan.writes.len();
    match opts.dry_run {
        true => preview(env, session, &pkg, opts)?,
        false => unpack(env, session, &mut pkg, opts, verdict)?,
    }
    report_leftovers(env, &pkg.plan);
    let headless_hooks = match verdict {
        // A LabVIEW installation or a venv warns per package, once the install
        // is done.
        Verdict::Skip(reason) if session.target().is_some() => {
            let in_venv = session.venv().is_some();
            let skip = hook_skip_for(&pkg, in_venv, reason, opts);
            if in_venv {
                // A venv counts what nothing allowed once, at the end; a
                // preview held nothing back. The hooks it never runs are named
                // here. A headless hold is not counted: only `--hooks` lifts it.
                if skip.is_some() && !opts.dry_run && reason == SkipReason::NotAllowed {
                    session.venv_hooks_not_run.push(pkg.entry.name.clone());
                }
                report_hooks_a_venv_never_runs(env, &pkg);
            }
            skipped.extend(skip);
            false
        }
        _ => {
            report_unrun_hooks(env, session, &pkg, verdict)
                && verdict == Verdict::Skip(SkipReason::Headless)
        }
    };
    Ok(Some(Installed {
        files,
        headless_hooks,
    }))
}

/// What the install does about the install hooks of `name`. A scratch tree has
/// no LabVIEW, so no hook can run there whoever is allowed (`post_install_hooks`
/// says so): the allowlist is bypassed. Headless still skips, as it did before
/// the allowlist existed.
fn hook_verdict(
    env: &OpEnv,
    session: &InstallSession,
    opts: &InstallOptions,
    name: &str,
) -> Verdict {
    match session.target() {
        None if !env.headless || opts.run_hooks => Verdict::Run,
        _ => opts.hook_allow.verdict(
            HookContext {
                headless: env.headless,
                forced: opts.run_hooks,
            },
            name,
        ),
    }
}

/// The install hooks `pkg` declares, which a skipped package is warned about.
/// None when it declares none: an uninstall hook is told at its uninstall.
fn hook_skip_for(
    pkg: &Unpacking,
    in_venv: bool,
    reason: SkipReason,
    opts: &InstallOptions,
) -> Option<HookSkip> {
    let declared = |hook: HookKind| pkg.spec.script_vis.iter().any(|(h, _)| h == hook.name());
    // A venv runs PostInstall only, so only that one is held back.
    let hooks: Vec<HookKind> = [HookKind::PreInstall, HookKind::PostInstall]
        .into_iter()
        .filter(|h| !in_venv || venv_runs(h.name()))
        .filter(|h| declared(*h))
        .collect();
    (!hooks.is_empty()).then(|| HookSkip {
        package: pkg.entry.name.clone(),
        run_now: !opts.dry_run
            && reason == SkipReason::NotAllowed
            && hooks.contains(&HookKind::PostInstall),
        hooks,
        reason,
    })
}

/// Decide what an installed version of `entry` means. False: leave the package
/// alone. True: install it, replacing any installed version ([`remove_old`]).
fn settle_installed(
    env: &OpEnv,
    session: &InstallSession,
    roots: &Roots,
    entry: &Entry,
    opts: &InstallOptions,
    skipped: &mut Vec<HookSkip>,
) -> Result<bool> {
    if !install::is_installed(roots, &entry.name) {
        return Ok(true);
    }
    use std::cmp::Ordering::*;
    let old = install::read_manifest(roots, &entry.name)?;
    let order = Version::parse(&old.version).cmp(&entry.version);
    match order {
        Equal => {
            // The allowlist applies from the next install or upgrade: say that
            // the hook this version skipped can be run now.
            if session.target().is_some()
                && old.hook_skipped(HookKind::PostInstall)
                && hook_verdict(env, session, opts, &entry.name) == Verdict::Run
            {
                skipped.push(HookSkip {
                    package: entry.name.clone(),
                    hooks: vec![HookKind::PostInstall],
                    reason: SkipReason::AlreadyInstalled,
                    run_now: !opts.dry_run,
                });
            }
            env.sink.emit(Event::PackageAlreadyInstalled {
                name: entry.name.clone(),
                version: old.version,
            });
            return Ok(false);
        }
        Greater if !opts.allow_downgrade => {
            env.sink.emit(Event::PackageNotDowngraded {
                name: entry.name.clone(),
                installed: old.version,
                wanted: entry.version.to_string(),
            });
            return Ok(false);
        }
        Greater | Less => {}
    }
    env.sink.emit(Event::PackageReplacing {
        name: entry.name.clone(),
        installed: old.version.clone(),
        wanted: entry.version.to_string(),
        upgrade: order == Less,
        old_files: old.files.len(),
        dry_run: opts.dry_run,
    });
    Ok(true)
}

/// Take out the installed version `entry` replaces, if any. True: it is gone.
/// A venv removes it only once the new one is staged (`staging::land`).
fn remove_old(
    env: &OpEnv,
    session: &mut InstallSession,
    roots: &Roots,
    entry: &Entry,
    opts: &InstallOptions,
) -> Result<bool> {
    if opts.dry_run || session.venv().is_some() || !install::is_installed(roots, &entry.name) {
        return Ok(false);
    }
    // Taking out the old version is the first file write of a replacement.
    env.cancel.begin_unpack()?;
    uninstall_one(env, session, &entry.name)?;
    Ok(true)
}

/// A dry run: say what would be written, and note the folders a relink pass
/// would walk.
fn preview(
    env: &OpEnv,
    session: &mut InstallSession,
    pkg: &Unpacking,
    opts: &InstallOptions,
) -> Result<()> {
    env.sink.emit(Event::PackageDone {
        files: pkg.plan.writes.len(),
        dry_run: true,
    });
    env.sink.emit(Event::PlannedWrites {
        files: pkg
            .plan
            .writes
            .iter()
            .map(|w| PlannedFile {
                path: w.dest.clone(),
                overwrites: w.overwrites,
            })
            .collect(),
    });
    session.relink_work.push((
        pkg.entry.name.clone(),
        relink::folders_for_spec(&pkg.roots, &pkg.spec)?,
    ));
    session.linkfix_files.extend(lv_tree_writes(pkg));
    // shortcut: lists packages the version skip may pass over, since a dry run
    // unpacks nothing to read; read the archive members if that misleads.
    if opts.resave
        && session.venv().is_some()
        && pkg.plan.writes.iter().any(|w| resave::is_lv_file(&w.dest))
    {
        session.resaver.planned.push(pkg.entry.name.clone());
    }
    Ok(())
}

/// The files the plan writes into the LabVIEW tree: what linkfix prepares.
fn lv_tree_writes(pkg: &Unpacking) -> Vec<PathBuf> {
    pkg.plan
        .writes
        .iter()
        .filter(|w| w.dest.starts_with(&pkg.roots.application))
        .map(|w| w.dest.clone())
        .collect()
}

/// Write the package's files, with its PreInstall hook run just before and its
/// PostInstall hook queued for [`finish`].
fn unpack(
    env: &OpEnv,
    session: &mut InstallSession,
    pkg: &mut Unpacking,
    opts: &InstallOptions,
    verdict: Verdict,
) -> Result<()> {
    let name = &pkg.entry.name;
    let run = verdict == Verdict::Run;
    // The point of no return: nothing is written before this, and what
    // follows cannot be taken back. It comes ahead of the first file written,
    // which is the PreInstall hook's extraction below, and ahead of the
    // event, so whoever hears of the phase finds cancelling refused.
    env.cancel.begin_unpack()?;
    env.sink.emit(Event::PhaseStarted {
        phase: Phase::Unpack,
    });

    // PreInstall hooks run before their package's files are copied — that is
    // the contract their PostInstall counterparts rely on (DQMH's pair passes
    // a marker file between them).
    let pre = match pkg
        .spec
        .script_vis
        .iter()
        .any(|(h, v)| h == "PreInstall" && !v.is_empty())
    {
        true => install::extract_hook(&pkg.roots, name, &mut pkg.zip, "PreInstall.vi")?,
        false => None,
    };
    // A venv runs PostInstall only: PreInstall needs the files not yet landed.
    if run
        && (session.venv().is_none() || venv_runs(HookKind::PreInstall.name()))
        && let (Some(vi), Some(t)) = (&pre, &pkg.roots.target)
    {
        let planned: Vec<String> = pkg
            .plan
            .writes
            .iter()
            .map(|w| w.dest.to_string_lossy().into_owned())
            .collect();
        let info = hook_action_info(name, pkg.entry.display_name.as_deref(), t, &planned);
        session.run_hook(
            env,
            t,
            &HookCall {
                package: name,
                hook: HookKind::PreInstall,
                vi,
                info: &info,
                timeout_secs: opts.relink.timeout,
            },
        );
    }

    let m = match session.venv().map(|v| Staging::for_package(v, name)) {
        None => install::apply(
            &pkg.roots,
            &pkg.spec,
            &mut pkg.zip,
            &pkg.plan,
            pre.as_deref(),
            &pkg.archive_sha256,
            matches!(verdict, Verdict::Skip(_)),
        )?,
        Some(staging) => {
            if staging::clear_unrecorded(env, session, &staging, name)? {
                // The plan took that folder's files for ones to overwrite or keep.
                pkg.plan = install::plan(&pkg.roots, &pkg.spec, &mut pkg.zip)?;
            }
            let staged = staging.create().and_then(|()| {
                install::unpack_to(
                    &pkg.roots,
                    &pkg.spec,
                    &mut pkg.zip,
                    &pkg.plan,
                    pre.as_deref(),
                    &pkg.archive_sha256,
                    Some(&staging),
                )
            });
            let m = staged.inspect_err(|_| staging.discard())?;
            if opts.resave {
                session.resave(env, &staging, name);
            }
            staging::land(env, session, &staging, &m)?;
            m
        }
    };
    env.sink.emit(Event::PackageDone {
        files: m.files.len(),
        dry_run: false,
    });
    session.relink_work.push((
        name.clone(),
        m.relink_folders.iter().map(PathBuf::from).collect(),
    ));
    session.linkfix_files.extend(lv_tree_writes(pkg));
    if run && let Some(hook) = &m.post_install_vi {
        session.post_install_hooks.push(PostInstallHook {
            package: name.clone(),
            vi: PathBuf::from(hook),
            files: m.files.clone(),
        });
    }
    Ok(())
}

/// What the plan left out or could not find, one note each.
fn report_leftovers(env: &OpEnv, plan: &install::Plan) {
    if !plan.kept.is_empty() {
        env.sink.emit(Event::FilesKept {
            count: plan.kept.len(),
        });
    }
    for (dir, n) in &plan.skipped_groups {
        env.sink.emit(Event::GroupSkipped {
            target_dir: dir.clone(),
            files: *n,
        });
    }
    for miss in &plan.missing_from_archive {
        env.sink.emit(Event::MissingFromArchive {
            entry: miss.clone(),
        });
    }
}

/// Name the hooks `pkg` declares that a venv never runs, as one line.
fn report_hooks_a_venv_never_runs(env: &OpEnv, pkg: &Unpacking) {
    let never: Vec<String> = (pkg.spec.script_vis.iter())
        .filter(|(h, _)| !venv_runs(h))
        .map(|(h, v)| format!("{h}={v}"))
        .collect();
    if !never.is_empty() {
        env.sink.emit(Event::HooksNotRun { hooks: never });
    }
}

/// Warn only about hooks this install owes and will not run. Where they run,
/// PreInstall has run, PostInstall runs after the relink pass, and the
/// uninstall hooks are extracted for `lvpm uninstall` to run — nothing to say.
/// Where the verdict is anything else, no hook runs at all, so every declared
/// one is reported, except on a LabVIEW installation or a venv, whose skipped
/// install hooks are warned about by [`Event::HooksSkipped`] once the install
/// is done. Whether there was any.
fn report_unrun_hooks(
    env: &OpEnv,
    session: &InstallSession,
    pkg: &Unpacking,
    verdict: Verdict,
) -> bool {
    let unrun: Vec<String> = pkg
        .spec
        .script_vis
        .iter()
        .filter(|(h, _)| {
            verdict != Verdict::Run
                // A venv never runs PreInstall or an uninstall hook.
                || (session.venv().is_some() && !venv_runs(h))
                || (h == "PostInstall"
                    && !session
                        .post_install_hooks
                        .iter()
                        .any(|r| r.package == pkg.entry.name))
        })
        .map(|(h, v)| format!("{h}={v}"))
        .collect();
    if unrun.is_empty() {
        return false;
    }
    env.sink.emit(Event::HooksNotRun { hooks: unrun });
    true
}

/// What waits for the last package: the relink pass over everything that
/// landed, then the PostInstall hooks that need it, then one palette refresh.
/// An uninstall hands over what it removed instead of what it wrote.
pub fn finish(
    env: &OpEnv,
    session: &mut InstallSession,
    applied: &Applied,
    opts: &InstallOptions,
) -> Result<()> {
    session.close_hook_connection();
    let separated = linkfix::after_install(env, session, applied, opts);
    if opts.load_check {
        super::load_check::after_linkfix(env, session, &separated);
    }
    // A failing relink or refresh is returned, but only after the closing
    // notes: a LabVIEW that does not start must not take the shadowing warning
    // and the launch hint with it.
    let result = relink_pass(env, session, applied, opts).and_then(|()| {
        post_install_hooks(env, session, opts);
        refresh_palettes(env, session, applied)
    });
    if !session.venv_hooks_not_run.is_empty() {
        env.sink.emit(Event::VenvHooksNotRun {
            packages: std::mem::take(&mut session.venv_hooks_not_run),
        });
    }
    if let Some(v) = session.venv()
        && !applied.dry_run
    {
        // Every venv package, not only this install's: any of them may be the
        // one LabVIEW loads from the installation instead.
        let records = install::list_installed(&v.store()).unwrap_or_default();
        crate::shadow::emit(env.sink, v, &records);
    }
    if session.venv().is_some() && applied.files > 0 && !applied.dry_run {
        env.sink.emit(Event::LaunchHint);
    }
    result
}

/// Relink is the second phase, and only a real LabVIEW installation has a
/// LabVIEW to do it: a scratch tree has no VI Server to talk to.
fn relink_pass(
    env: &OpEnv,
    session: &InstallSession,
    applied: &Applied,
    opts: &InstallOptions,
) -> Result<()> {
    // Linkfix does the link repair without LabVIEW, so this pass runs only
    // when `--relink` asks for it, headless or not, or for the packages the
    // manifest marks `relink = true`.
    let marked: Vec<(String, Vec<PathBuf>)>;
    let work = match opts.force_relink {
        true => &session.relink_work,
        false => {
            marked = (session.relink_work.iter())
                .filter(|(pkg, _)| {
                    opts.relink_marked
                        .iter()
                        .any(|m| crate::project::same_name(m, pkg))
                })
                .cloned()
                .collect();
            &marked
        }
    };
    let installed: usize = session.relink_work.iter().map(|(_, f)| f.len()).sum();
    let folders: usize = work.iter().map(|(_, f)| f.len()).sum();
    let skipped = |reason| Event::PhaseSkipped {
        phase: Phase::Relink,
        reason,
        skipped: installed,
    };
    let Some(target) = session.target() else {
        env.sink.emit(skipped(SkipReason::ScratchDestination));
        return Ok(());
    };
    // Nothing with linker tables was installed — palettes and docs only.
    if installed == 0 {
        return Ok(());
    }
    if work.is_empty() || opts.no_relink {
        env.sink.emit(skipped(SkipReason::Declined));
    } else if applied.dry_run {
        env.sink.emit(Event::RelinkPlanned {
            folders,
            packages: work
                .iter()
                .map(|(package, folders)| PackageFolders {
                    package: package.clone(),
                    folders: folders.clone(),
                })
                .collect(),
        });
    } else {
        env.sink.emit(Event::PhaseStarted {
            phase: Phase::Relink,
        });
        relink_in_destination(
            env,
            session.venv(),
            target,
            session.store(),
            &opts.relink,
            work,
        )?;
    }
    Ok(())
}

/// PostInstall hooks, after relinking so the hook VI and whatever it loads
/// are runnable. Failures are reported, not fatal: the files are installed.
fn post_install_hooks(env: &OpEnv, session: &mut InstallSession, opts: &InstallOptions) {
    let hooks = std::mem::take(&mut session.post_install_hooks);
    let Some(target) = session.target().cloned() else {
        env.sink.emit(Event::PhaseSkipped {
            phase: Phase::Hooks,
            reason: SkipReason::ScratchDestination,
            skipped: hooks.len(),
        });
        return;
    };
    if hooks.is_empty() {
        return;
    }
    env.sink.emit(Event::PhaseStarted {
        phase: Phase::Hooks,
    });
    env.sink
        .emit(Event::PostInstallHooksStarted { count: hooks.len() });
    for hook in &hooks {
        let info = hook_action_info(&hook.package, None, &target, &hook.files);
        let ran = session.run_hook(
            env,
            &target,
            &HookCall {
                package: &hook.package,
                hook: HookKind::PostInstall,
                vi: &hook.vi,
                info: &info,
                timeout_secs: opts.relink.timeout,
            },
        );
        // The copy listed it as owed; one that failed stays listed.
        if ran
            && let Err(e) =
                install::mark_hook_ran(session.store(), &hook.package, HookKind::PostInstall)
        {
            env.sink.emit(Event::HookRecordNotUpdated {
                package: hook.package.clone(),
                error: format!("{e:#}"),
            });
        }
    }
    session.close_hook_connection();
}

/// Rebuild a venv's merged palette addon, and say so when it changed.
pub(crate) fn merge_palettes(env: &OpEnv, v: &crate::venv::Venv) -> Result<()> {
    let merged = crate::palette::reconcile(&v.store()).context("merging the venv's palettes")?;
    if let Some(m) = merged {
        env.sink.emit(Event::PalettesMerged {
            files: m.files,
            packages: m.packages,
            moved: m.moved,
            dir_mnu: m.dir_mnu,
            restart: crate::launch::is_running(v),
        });
    }
    Ok(())
}

/// Palettes and menus last, after the hooks: a hook is free to write more
/// palette files of its own. Not for a venv: its LabVIEW is started fresh on
/// launch and builds them from the overlay then.
fn refresh_palettes(env: &OpEnv, session: &InstallSession, applied: &Applied) -> Result<()> {
    // A venv's LabVIEW rebuilds its palettes at launch; what is owed here is
    // the one merged menu addon its packages share.
    if let Some(v) = session.venv() {
        if !applied.dry_run {
            merge_palettes(env, v)?;
        }
        return Ok(());
    }
    let written = if applied.dry_run { 0 } else { applied.files };
    let skipped = |reason, skipped| Event::PhaseSkipped {
        phase: Phase::Refresh,
        reason,
        skipped,
    };
    match session.target() {
        // A scratch tree's palettes belong to no IDE.
        None => env.sink.emit(skipped(
            SkipReason::ScratchDestination,
            written + applied.removed,
        )),
        // A headless LabVIEW (containers, CI) shows no palette to anyone, and
        // rebuilding one would start LabVIEW for nothing when the install had
        // no hooks to run. An uninstall's removals count the same.
        Some(_) if env.headless && (written > 0 || applied.removed > 0) => env
            .sink
            .emit(skipped(SkipReason::Headless, written + applied.removed)),
        Some(t) if written > 0 || applied.removed > 0 => {
            env.sink.emit(Event::PhaseStarted {
                phase: Phase::Refresh,
            });
            refresh_palettes_and_menus(env, t, HOOK_TIMEOUT_SECS);
        }
        Some(_) => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::errors::Cancelled;
    use crate::events::NullSink;
    use std::io::Write;

    #[test]
    fn dependencies_come_before_dependents_for_a_chain_a_diamond_and_a_shortcut() {
        let order = |graph: &[(&'static str, &[&'static str])]| {
            let items: Vec<(&str, &[&str])> = graph.to_vec();
            order_dependencies_first(
                items,
                |(n, _)| n.to_string(),
                |(_, r)| r.iter().map(|s| s.to_string()).collect(),
            )
            .into_iter()
            .map(|(n, _)| n)
            .collect::<Vec<_>>()
        };
        assert_eq!(
            order(&[("top", &["mid"]), ("mid", &["base"]), ("base", &[])]),
            ["base", "mid", "top"]
        );
        assert_eq!(
            order(&[
                ("top", &["left", "right"]),
                ("left", &["base"]),
                ("right", &["base"]),
                ("base", &[])
            ]),
            ["base", "left", "right", "top"]
        );
        // The order resolve_greedy's worklist produced before: b, c, top.
        assert_eq!(
            order(&[("b", &["c"]), ("c", &[]), ("top", &["b", "c"])]),
            ["c", "b", "top"]
        );
    }

    #[test]
    fn a_named_package_with_no_name_or_an_empty_constraint_is_refused_not_read_as_any_version() {
        let (name, constraint) = named("foo@>=1.0").unwrap();
        assert_eq!(name, "foo");
        assert!(matches!(constraint, Constraint::AtLeast(_)));
        assert!(matches!(named("foo").unwrap().1, Constraint::Any));
        for refused in ["foo@", "foo@ ", "@1.0", ""] {
            assert!(named(refused).is_err(), "{refused:?}");
        }
    }

    /// A scratch destination and a one-package archive, removed with it.
    struct Scratch {
        root: PathBuf,
        archive: PathBuf,
        sha256: String,
    }

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let root = std::env::temp_dir()
                .join(format!("lvpm-install-test-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            writer
                .start_file("spec", zip::write::SimpleFileOptions::default())
                .unwrap();
            writer
                .write_all(b"[Package]\nName=alpha\nVersion=2.0\n")
                .unwrap();
            let bytes = writer.finish().unwrap().into_inner();
            let archive = root.join("alpha-2.0.vip");
            std::fs::write(&archive, &bytes).unwrap();
            Scratch {
                root,
                archive,
                sha256: sha256_hex(&bytes),
            }
        }

        fn env<'a>(&self, sink: &'a NullSink) -> OpEnv<'a> {
            let config = Config {
                log_dir: Default::default(),
                venv_title: Default::default(),
                cache: self.root.join("cache"),
                hooks_run: Vec::new(),
                local_sources: Vec::new(),
                venv_dir: PathBuf::from(".lv-venv"),
            };
            let mut env = OpEnv::new(sink, config, Vec::new(), self.root.clone());
            env.flags.prefix = Some(self.root.join("dest"));
            env
        }

        fn plan(&self, expected_sha256: Option<&str>) -> InstallPlan {
            InstallPlan {
                entries: vec![PlannedPackage {
                    entry: Entry {
                        name: "alpha".to_string(),
                        version: Version::parse("2.0"),
                        url: self.archive.to_string_lossy().into_owned(),
                        md5: None,
                        display_name: None,
                        requires: Vec::new(),
                        lv_min: None,
                        source: String::new(),
                        released: None,
                        index_pin: None,
                    },
                    expected_sha256: expected_sha256.map(str::to_string),
                }],
            }
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn apply_plan(scratch: &Scratch, plan: &InstallPlan) -> Result<Applied> {
        let env = scratch.env(&NullSink);
        let mut session = InstallSession::new(env.destination().unwrap());
        apply(&env, &mut session, plan, &InstallOptions::default())
    }

    #[test]
    fn apply_refuses_an_archive_whose_hash_differs_from_the_plans_and_installs_nothing() {
        let scratch = Scratch::new("refuses");
        let plan = scratch.plan(Some(&"0".repeat(64)));
        let why = apply_plan(&scratch, &plan).unwrap_err().to_string();
        assert!(why.contains("alpha 2.0"), "{why}");
        assert!(why.contains(&scratch.sha256), "{why}");
        let roots = Roots::scratch(&scratch.root.join("dest"));
        assert!(!install::is_installed(&roots, "alpha"));
    }

    #[test]
    fn a_cancelled_token_leaves_an_installed_version_in_place_instead_of_replacing_it() {
        let scratch = Scratch::new("cancelled-replace");
        apply_plan(&scratch, &scratch.plan(None)).unwrap();
        // The archive says 2.0; the plan asks for 3.0, which replaces it.
        let mut newer = scratch.plan(None);
        newer.entries[0].entry.version = Version::parse("3.0");

        let env = scratch.env(&NullSink);
        assert!(env.cancel.cancel());
        let mut session = InstallSession::new(env.destination().unwrap());
        let why = apply(&env, &mut session, &newer, &InstallOptions::default()).unwrap_err();

        assert!(why.is::<Cancelled>(), "{why:#}");
        let roots = Roots::scratch(&scratch.root.join("dest"));
        assert_eq!(
            install::read_manifest(&roots, "alpha").unwrap().version,
            "2.0"
        );
    }

    #[test]
    fn apply_installs_an_archive_that_hashes_as_the_plan_says() {
        let scratch = Scratch::new("accepts");
        // The case of the hex digits does not matter.
        let plan = scratch.plan(Some(&scratch.sha256.to_uppercase()));
        apply_plan(&scratch, &plan).unwrap();
        let roots = Roots::scratch(&scratch.root.join("dest"));
        let manifest = install::read_manifest(&roots, "alpha").unwrap();
        assert_eq!(
            manifest.archive_sha256.as_deref(),
            Some(scratch.sha256.as_str())
        );
    }

    #[test]
    fn an_archive_that_names_another_package_than_the_feed_is_refused() {
        let scratch = Scratch::new("feed-name-mismatch");
        let mut plan = scratch.plan(None);
        plan.entries[0].entry.name = "../../escape".into();
        let why = apply_plan(&scratch, &plan).unwrap_err();
        assert!(format!("{why:#}").contains("names the package"), "{why:#}");
        assert!(!scratch.root.join("escape-PreInstall.vi").exists());
    }

    #[test]
    fn an_upgrade_to_an_archive_that_disagrees_with_its_record_leaves_the_old_version_installed() {
        use std::io::Read;
        let scratch = Scratch::new("tampered-upgrade");
        let old = crate::ops::testing::vip_in(&scratch.root, "alpha", "1.0", "", &["a.txt"], false);
        let mut one = scratch.plan(None);
        one.entries[0].entry.url = old.to_string_lossy().into_owned();
        one.entries[0].entry.version = Version::parse("1.0");
        apply_plan(&scratch, &one).unwrap();
        let roots = Roots::scratch(&scratch.root.join("dest"));
        let kept = install::read_manifest(&roots, "alpha").unwrap();

        // A built 2.0 with one member changed after the build.
        let meta = crate::lvpkg::Meta {
            name: "alpha".into(),
            version: "2.0.0".into(),
            labview: ">=2016".into(),
            vendor: "Vendor".into(),
            display_name: "Alpha".into(),
            install_dir: "vi.lib/Vendor/Alpha".into(),
            dependencies: Vec::new(),
        };
        let built = crate::lvpkg::write(&meta, &[("a.vi".into(), b"vi".to_vec())], None).unwrap();
        let mut src = zip::ZipArchive::new(std::io::Cursor::new(built)).unwrap();
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for i in 0..src.len() {
            let mut member = src.by_index(i).unwrap();
            let mut bytes = Vec::new();
            member.read_to_end(&mut bytes).unwrap();
            if member.name().unwrap().ends_with("a.vi") {
                bytes = b"altered".to_vec();
            }
            writer
                .start_file(
                    member.name().unwrap(),
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
            writer.write_all(&bytes).unwrap();
        }
        let tampered = scratch.root.join("alpha-2.0.0.lvpkg");
        std::fs::write(&tampered, writer.finish().unwrap().into_inner()).unwrap();
        let mut two = scratch.plan(None);
        two.entries[0].entry.url = tampered.to_string_lossy().into_owned();

        let why = format!("{:#}", apply_plan(&scratch, &two).unwrap_err());
        assert!(why.contains("differs from RECORD"), "{why}");
        let after = install::read_manifest(&roots, "alpha").unwrap();
        assert_eq!(after.version, "1.0");
        assert!(!kept.files.is_empty());
        for file in &kept.files {
            assert!(std::path::Path::new(file).is_file(), "{file} is gone");
        }
    }

    #[test]
    fn a_plan_that_names_no_hash_takes_the_archive_as_the_source_gives_it() {
        let scratch = Scratch::new("unchecked");
        apply_plan(&scratch, &scratch.plan(None)).unwrap();
        let roots = Roots::scratch(&scratch.root.join("dest"));
        assert!(install::is_installed(&roots, "alpha"));
    }

    #[test]
    fn an_install_at_a_labview_version_alone_is_refused_and_changes_nothing() {
        use crate::ops::testing::{FakeInstallation, Recorded, env_on, scratch_dir, snapshot};
        let dir = scratch_dir("install-needs-global");
        let fake = FakeInstallation::new(&dir);
        let before = snapshot(&dir);

        let sink = Recorded::default();
        let mut env = env_on(&sink, &dir);
        fake.place(&mut env);
        env.flags.labview_version = Some("2099".into());
        let why = format!(
            "{:#}",
            install(&env, Some("alpha"), &InstallOptions::default()).unwrap_err()
        );
        assert!(why.contains("alone does not write"), "{why}");
        assert_eq!(snapshot(&dir), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- resolve_greedy, ported from upstream's resolve.rs ----

    fn listed(
        name: &str,
        version: &str,
        requires: &[(&str, Option<&str>)],
        lv_min: Option<f64>,
    ) -> Entry {
        Entry {
            name: name.into(),
            version: Version::parse(version),
            url: String::new(),
            md5: None,
            display_name: None,
            requires: requires
                .iter()
                .map(|(name, min)| crate::index::Requirement {
                    name: (*name).into(),
                    min: min.map(Version::parse),
                    min_exclusive: false,
                })
                .collect(),
            lv_min,
            source: String::new(),
            released: None,
            index_pin: None,
        }
    }

    fn wanted(name: &str, constraint: &str) -> (String, Constraint) {
        (name.into(), Constraint::parse(constraint).unwrap())
    }

    /// A scratch store gated at `lv`, with `installed` as (name, version) records.
    fn greedy_store(tag: &str, lv: Option<f64>, installed: &[(&str, &str)]) -> (PathBuf, Roots) {
        let dir = crate::ops::testing::scratch_dir(tag);
        let mut store = Roots::scratch(&dir);
        store.target = lv.map(|version| crate::target::LvTarget {
            version,
            bitness: 64,
            path: dir.join("LabVIEW"),
        });
        std::fs::create_dir_all(store.store_dir()).unwrap();
        for (name, version) in installed {
            let record = serde_json::json!({
                "name": name, "version": version, "display_name": null, "installed_at": 0,
                "target": "", "files": [], "skipped_hooks": []
            });
            std::fs::write(
                store.store_dir().join(format!("{name}.json")),
                record.to_string(),
            )
            .unwrap();
        }
        (dir, store)
    }

    /// The plan's names and versions, and the dependency events it raised.
    type Greedy = (Vec<(String, String)>, Vec<Event>);

    fn greedy(
        store: &Roots,
        dir: &std::path::Path,
        index: Vec<Entry>,
        roots: &[(String, Constraint)],
        no_deps: bool,
    ) -> Result<Greedy> {
        let sink = crate::ops::testing::Recorded::default();
        let env = crate::ops::testing::env_on(&sink, dir);
        let plan = resolve_greedy(&env, store, &Index { entries: index }, roots, no_deps)?;
        let names = plan
            .entries
            .iter()
            .map(|p| (p.entry.name.clone(), p.entry.version.raw.clone()))
            .collect();
        let events = sink
            .events()
            .into_iter()
            .filter(|e| {
                matches!(
                    e,
                    Event::DependencySatisfied { .. } | Event::DependencyUnresolved { .. }
                )
            })
            .collect();
        Ok((names, events))
    }

    fn names(plan: &[(String, String)]) -> Vec<&str> {
        plan.iter().map(|(n, _)| n.as_str()).collect()
    }

    #[test]
    fn resolves_transitive_dependencies_before_dependents_and_deduplicates_names() {
        let (dir, store) = greedy_store("greedy-transitive", None, &[]);
        let index = vec![
            listed("root", "1", &[("a", None), ("b", None)], None),
            listed("a", "1", &[("shared", None)], None),
            listed("b", "1", &[("SHARED", None)], None),
            listed("shared", "1", &[], None),
        ];
        let (plan, _) = greedy(&store, &dir, index, &[wanted("root", "*")], false).unwrap();
        assert_eq!(names(&plan), ["shared", "a", "b", "root"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn honors_exact_roots_floors_and_labview_gates() {
        let (dir, store) = greedy_store("greedy-gates", Some(26.0), &[]);
        let index = || {
            vec![
                listed("root", "1", &[("dep", Some("2"))], None),
                listed("root", "2", &[], Some(30.0)),
                listed("dep", "1", &[], None),
                listed("dep", "2", &[], None),
                listed("dep", "3", &[], Some(30.0)),
            ]
        };
        let (plan, _) = greedy(&store, &dir, index(), &[wanted("root", "1")], false).unwrap();
        assert_eq!(names(&plan), ["dep", "root"]);
        assert_eq!(plan[0].1, "2");
        let (exact, _) = greedy(&store, &dir, index(), &[wanted("root", "2")], false).unwrap();
        assert_eq!(exact[0].1, "2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn retains_satisfying_installed_dependencies_but_resolves_explicit_roots() {
        let (dir, store) = greedy_store(
            "greedy-retains",
            None,
            &[("root", "2"), ("dep", "2"), ("child", "2")],
        );
        let index = || {
            vec![
                listed("root", "2", &[("dep", Some("2"))], None),
                listed("dep", "3", &[("child", None)], None),
            ]
        };
        let (plan, events) = greedy(&store, &dir, index(), &[wanted("root", "*")], false).unwrap();
        assert_eq!(names(&plan), ["root"]);
        assert_eq!(
            events,
            [Event::DependencySatisfied {
                name: "dep".into(),
                version: "2".into()
            }]
        );
        // A root is resolved, never kept as installed.
        let (plan, _) = greedy(&store, &dir, index(), &[wanted("dep", "*")], true).unwrap();
        assert_eq!(plan[0].1, "3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reports_all_missing_roots_and_unresolved_transitives() {
        let (dir, store) = greedy_store("greedy-missing", None, &[]);
        let sink = crate::ops::testing::Recorded::default();
        let env = crate::ops::testing::env_on(&sink, &dir);
        let index = Index {
            entries: vec![listed("root", "1", &[("missing_dep", None)], None)],
        };
        let why = resolve_greedy(
            &env,
            &store,
            &index,
            &[
                wanted("root", "*"),
                wanted("missing", ">=2"),
                wanted("absent", "1"),
            ],
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(why.contains("missing >=2\n  absent@1"), "{why}");
        assert!(sink.events().contains(&Event::DependencyUnresolved {
            name: "missing_dep".into()
        }));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_dependencies_when_requested_and_propagates_read_errors() {
        // The read-error half is in
        // an_unreadable_install_record_of_a_dependency_fails_the_resolution.
        let (dir, store) = greedy_store("greedy-no-deps", None, &[]);
        let index = vec![listed("root", "1", &[("dep", None)], None)];
        let (plan, events) = greedy(&store, &dir, index, &[wanted("root", "*")], true).unwrap();
        assert_eq!(names(&plan), ["root"]);
        assert!(events.is_empty(), "{events:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_unreadable_install_record_of_a_dependency_fails_the_resolution() {
        // Upstream's skips_dependencies_when_requested_and_propagates_read_errors, second half.
        let (dir, store) = greedy_store("greedy-read-error", None, &[]);
        std::fs::write(store.store_dir().join("dep.json"), "corrupt install record").unwrap();
        let index = vec![
            listed("root", "1", &[("dep", None)], None),
            listed("dep", "1", &[], None),
        ];
        let got = greedy(&store, &dir, index, &[wanted("root", "*")], false);
        let _ = std::fs::remove_dir_all(&dir);
        let why = format!("{:#}", got.expect_err("resolved past a corrupt record"));
        assert!(
            why.contains("dep.json") && why.contains("not a valid install record"),
            "{why}"
        );
    }

    #[test]
    fn a_raised_floor_that_raises_another_settles_over_more_passes() {
        // b's x >= 2 replaces the installed x 1; x 2 then asks y >= 5, which
        // the installed y 1 does not meet. That takes a third pass.
        let (dir, store) = greedy_store("greedy-cascade", None, &[("x", "1"), ("y", "1")]);
        let index = vec![
            listed("a", "1", &[("x", Some("1"))], None),
            listed("b", "1", &[("x", Some("2"))], None),
            listed("x", "1", &[("y", Some("1"))], None),
            listed("x", "2", &[("y", Some("5"))], None),
            listed("y", "1", &[], None),
            listed("y", "5", &[], None),
        ];
        let roots = [wanted("a", "*"), wanted("b", "*")];
        let (plan, events) = greedy(&store, &dir, index, &roots, false).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            plan,
            [("y", "5"), ("x", "2"), ("a", "1"), ("b", "1")].map(|(n, v)| (n.into(), v.into()))
        );
        assert!(events.is_empty(), "{events:?}");
    }

    #[test]
    fn a_root_keeps_its_own_floor_over_a_dependency_s_higher_one() {
        // a asks shared >= 4, which this LabVIEW cannot take; the root asked
        // for shared >= 1 and still gets the newest it can.
        let (dir, store) = greedy_store("greedy-root-floor", Some(26.0), &[]);
        let index = vec![
            listed("a", "1", &[("shared", Some("4"))], None),
            listed("shared", "3", &[], None),
            listed("shared", "4", &[], Some(30.0)),
        ];
        let roots = [wanted("shared", ">=1"), wanted("a", "*")];
        let (plan, _) = greedy(&store, &dir, index, &roots, false).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(names(&plan), ["shared", "a"]);
        assert_eq!(plan[0].1, "3");
    }

    #[test]
    fn the_highest_floor_wins_over_an_earlier_satisfied_one() {
        // `a` asks for shared >= 1, which installed 2 satisfies; `b`, met
        // later, asks for shared >= 3. The installed 2 must not stand.
        let (dir, store) = greedy_store("greedy-highest-floor", Some(26.0), &[("shared", "2")]);
        let index = vec![
            listed("a", "1", &[("shared", Some("1"))], None),
            listed("b", "1", &[("shared", Some("3"))], None),
            listed("shared", "2", &[], None),
            listed("shared", "3", &[], None),
            listed("shared", "4", &[], Some(30.0)),
        ];
        let roots = [wanted("a", "*"), wanted("b", "*")];
        let (plan, events) = greedy(&store, &dir, index, &roots, false).unwrap();
        assert_eq!(names(&plan), ["shared", "a", "b"]);
        assert_eq!(plan[0].1, "3");
        assert!(events.is_empty(), "{events:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_version_at_the_highest_floor_is_reported_unresolved() {
        // Second half of upstream's the_highest_floor_wins_over_an_earlier_satisfied_one.
        // Nothing at or above the highest floor for this LabVIEW: say so.
        // Upstream names the floor ("shared >=4"); the fork's event names the package.
        let (dir, store) = greedy_store("greedy-highest-floor-none", Some(26.0), &[]);
        let index = vec![
            listed("a", "1", &[("shared", Some("1"))], None),
            listed("b", "1", &[("shared", Some("4"))], None),
            listed("shared", "3", &[], None),
            listed("shared", "4", &[], Some(30.0)),
        ];
        let roots = [wanted("a", "*"), wanted("b", "*")];
        let (plan, events) = greedy(&store, &dir, index, &roots, false).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(names(&plan), ["a", "b"]);
        assert_eq!(
            events,
            [Event::DependencyUnresolved {
                name: "shared".into()
            }]
        );
    }

    #[test]
    fn a_root_that_is_also_a_dependency_installs_first() {
        let (dir, store) = greedy_store("greedy-root-dep", None, &[]);
        let index = || {
            vec![
                listed("app", "1", &[("lib", None)], None),
                listed("lib", "1", &[], None),
            ]
        };
        for roots in [
            [wanted("lib", "*"), wanted("app", "*")],
            [wanted("app", "*"), wanted("lib", "*")],
        ] {
            let (plan, _) = greedy(&store, &dir, index(), &roots, false).unwrap();
            assert_eq!(names(&plan), ["lib", "app"]);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_an_installed_dependency_below_the_floor_and_handles_cycles() {
        let (dir, store) = greedy_store("greedy-cycle", None, &[("root", "1"), ("dep", "1")]);
        let index = vec![
            listed("root", "1", &[("dep", Some("2"))], None),
            listed("dep", "2", &[("root", None)], None),
        ];
        let (plan, events) = greedy(&store, &dir, index, &[wanted("root", "*")], false).unwrap();
        assert_eq!(names(&plan), ["dep", "root"]);
        assert!(events.is_empty(), "{events:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
