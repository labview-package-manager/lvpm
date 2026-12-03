//! Linkfix as an operation: `lvpm linkfix` over a venv or a tree, and the
//! pass an install runs over the LabVIEW files it wrote. See
//! [`crate::linkfix`] for what it changes in a file.

use super::env::{Destination, OpEnv};
use super::install::{Applied, InstallOptions};
use super::session::InstallSession;
use crate::events::{Event, LinkfixReport, Phase, SkipReason};
use crate::linkfix::{self, Changes, Method, Methods, Outcome};
use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};

/// What `lvpm linkfix` is asked, without the flags a front end spells them as.
#[derive(Debug, Clone)]
pub struct LinkfixOptions {
    /// A venv store or LabVIEW-shaped tree to fix instead of the venv in effect.
    pub tree: Option<PathBuf>,
    pub dry_run: bool,
    pub methods: Vec<Method>,
    /// Write a JSON report of every changed or skipped file here.
    pub report: Option<PathBuf>,
    /// The bitness of the LabVIEW a `--tree` is for; a venv knows its own.
    pub bitness: Option<u8>,
}

impl Default for LinkfixOptions {
    fn default() -> Self {
        LinkfixOptions {
            tree: None,
            dry_run: false,
            methods: Method::ALL.to_vec(),
            report: None,
            bitness: None,
        }
    }
}

/// `lvpm linkfix`: fix every LabVIEW file under the venv in effect, or under
/// `--tree`. A venv store is a set of `<package>/1/` roots; anything else is
/// one LabVIEW-shaped root.
pub fn linkfix(env: &OpEnv, opts: &LinkfixOptions) -> Result<()> {
    ensure!(
        opts.bitness.is_none_or(|b| b == 32 || b == 64),
        "--bitness is 32 or 64"
    );
    let (roots, bitness) = match &opts.tree {
        Some(t) => {
            let store_like = linkfix::venv_roots(t)?;
            let roots = if store_like.is_empty() {
                vec![t.clone()]
            } else {
                store_like
            };
            (roots, opts.bitness)
        }
        None => match env.read_destination()? {
            Destination::Venv(v) => (
                linkfix::venv_roots(&v.dir)?,
                opts.bitness.or(Some(v.target.bitness)),
            ),
            Destination::Global(_) | Destination::Scratch(_) => bail!(
                "give --tree <DIR> for an explicit LabVIEW-shaped tree, or run linkfix inside a venv; \
                 install prepares newly written files automatically"
            ),
        },
    };
    ensure!(!roots.is_empty(), "nothing to fix: no package roots found");
    env.sink.emit(Event::LinkfixStarted {
        roots: roots.len(),
        methods: opts.methods.clone(),
        dry_run: opts.dry_run,
        bitness,
    });
    let started = std::time::Instant::now();
    let (_tree, outcomes) =
        linkfix::fix_tree(&roots, opts.dry_run, Methods::of(&opts.methods, bitness))?;
    let took = started.elapsed();
    if let Some(path) = &opts.report {
        write_report(path, &outcomes, opts.dry_run, &opts.methods)?;
        env.sink
            .emit(Event::LinkfixReportWritten { path: path.clone() });
    }
    emit_files(env, &outcomes);
    env.sink.emit(Event::LinkfixDone {
        report: report(&outcomes, opts.dry_run, took),
    });
    Ok(())
}

/// The install's linkfix pass, over every LabVIEW-tree file it wrote, after
/// the last package is on disk and before the PostInstall hooks. `--relink`
/// takes LabVIEW's load-and-save pass instead. A failure is reported, not
/// fatal: the files are installed as copied. The files it made source-only.
pub(super) fn after_install(
    env: &OpEnv,
    session: &InstallSession,
    applied: &Applied,
    opts: &InstallOptions,
) -> Vec<PathBuf> {
    let files = &session.linkfix_files;
    if files.is_empty() {
        return Vec::new();
    }
    let skipped = |reason| Event::PhaseSkipped {
        phase: Phase::Linkfix,
        reason,
        skipped: files.len(),
    };
    let emit = |event| {
        env.sink.emit(event);
        Vec::new()
    };
    if opts.no_linkfix {
        return emit(skipped(SkipReason::Declined));
    }
    if opts.force_relink {
        return emit(skipped(SkipReason::RelinkInstead));
    }
    if applied.dry_run {
        return emit(Event::LinkfixPlanned { files: files.len() });
    }
    env.sink.emit(Event::PhaseStarted {
        phase: Phase::Linkfix,
    });
    env.sink.emit(Event::LinkfixPreparing);
    let roots = match session.venv() {
        Some(v) => linkfix::venv_roots(&v.dir),
        None => Ok(vec![session.store().application.clone()]),
    };
    let started = std::time::Instant::now();
    match roots.and_then(|roots| {
        let bitness = session.target().map(|t| t.bitness);
        linkfix::fix_files(&roots, files, false, Methods::of(&Method::ALL, bitness))
    }) {
        Ok((_, outcomes)) => {
            emit_files(env, &outcomes);
            env.sink.emit(Event::LinkfixDone {
                report: report(&outcomes, false, started.elapsed()),
            });
            outcomes
                .into_iter()
                .filter(|o| o.result.as_ref().is_ok_and(|c| c.separated > 0))
                .map(|o| o.path)
                .collect()
        }
        Err(error) => emit(Event::LinkfixFailed {
            error: format!("{error:#}"),
        }),
    }
}

/// One event per changed file and per skipped file, in file order.
fn emit_files(env: &OpEnv, outcomes: &[Outcome]) {
    for o in outcomes {
        match &o.result {
            Ok(c) if c.total() > 0 => env.sink.emit(Event::LinkfixFileChanged {
                path: o.path.clone(),
                changes: c.clone(),
            }),
            Ok(_) => {}
            Err(e) => env.sink.emit(Event::LinkfixFileSkipped {
                path: o.path.clone(),
                error: format!("{e:#}"),
            }),
        }
    }
}

fn report(outcomes: &[Outcome], dry_run: bool, took: std::time::Duration) -> LinkfixReport {
    let mut r = LinkfixReport {
        dry_run,
        looked_at: outcomes.len(),
        took,
        changed: 0,
        clean: 0,
        skipped: 0,
        totals: Changes::default(),
        not_separated: Vec::new(),
    };
    for o in outcomes {
        match &o.result {
            Ok(c) => {
                if let Some(why) = &c.not_separated {
                    r.not_separated.push((o.path.clone(), why.clone()));
                }
                if c.total() == 0 {
                    r.clean += 1;
                    continue;
                }
                r.changed += 1;
                let t = &mut r.totals;
                t.owner += c.owner;
                t.relative += c.relative;
                t.absolute += c.absolute;
                t.qualifier += c.qualifier;
                t.vils += c.vils;
                t.separated += c.separated;
            }
            Err(_) => r.skipped += 1,
        }
    }
    r
}

/// The JSON `--report`: per changed, skipped or not-separated file, what each
/// method changed or why the file was skipped.
fn write_report(
    path: &Path,
    outcomes: &[Outcome],
    dry_run: bool,
    methods: &[Method],
) -> Result<()> {
    let r = report(outcomes, dry_run, std::time::Duration::ZERO);
    let mut files = Vec::new();
    for o in outcomes {
        match &o.result {
            Ok(c) if c.total() > 0 || c.not_separated.is_some() => files
                .push(serde_json::json!({ "path": o.path, "methods": c.methods(), "changes": c })),
            Ok(_) => {}
            Err(e) => {
                files.push(serde_json::json!({ "path": o.path, "skipped": format!("{e:#}") }))
            }
        }
    }
    let doc = serde_json::json!({
        "methods": methods,
        "dry_run": dry_run,
        "looked_at": r.looked_at,
        "changed": r.changed,
        "clean": r.clean,
        "skipped": r.skipped,
        "not_separated": r.not_separated.len(),
        "files": files,
    });
    std::fs::write(path, serde_json::to_string_pretty(&doc)?)
        .with_context(|| format!("writing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(path: &str, result: Result<Changes>) -> Outcome {
        Outcome {
            path: PathBuf::from(path),
            result,
        }
    }

    #[test]
    fn a_report_counts_changed_clean_and_skipped_files_and_names_the_unseparated() {
        let changed = Changes {
            owner: 1,
            relative: 2,
            separated: 1,
            ..Changes::default()
        };
        let kept_code = Changes {
            not_separated: Some("unknown tag layout".into()),
            ..Changes::default()
        };
        let outcomes = vec![
            outcome("a.vi", Ok(changed.clone())),
            outcome("b.vi", Ok(Changes::default())),
            outcome("c.vi", Ok(kept_code)),
            outcome("d.vi", Err(anyhow::anyhow!("truncated heap"))),
        ];
        let r = report(&outcomes, false, std::time::Duration::ZERO);
        assert_eq!((r.looked_at, r.changed, r.clean, r.skipped), (4, 1, 2, 1));
        assert_eq!(r.totals, changed);
        assert_eq!(
            r.not_separated,
            vec![(PathBuf::from("c.vi"), "unknown tag layout".into())]
        );
    }
}
