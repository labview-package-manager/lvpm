//! The wording of the linkfix events, as upstream's `lvpm linkfix` words them.

use super::{Renderer, Stream};
use lvpm_core::events::{Event, LinkfixReport};

pub(super) fn render(r: &mut Renderer, event: &Event) {
    match event {
        Event::LinkfixStarted {
            roots,
            methods,
            dry_run,
            bitness,
        } => {
            let names: Vec<&str> = methods.iter().map(|m| m.name()).collect();
            r.line(
                Stream::Out,
                &format!(
                    "{}fixing under {roots} root(s), methods: {}",
                    if *dry_run { "dry run: " } else { "" },
                    names.join(", ")
                ),
            );
            if bitness.is_none() && methods.contains(&lvpm_core::linkfix::Method::ClfnWildcard) {
                r.line(
                    Stream::Out,
                    "  clfn-wildcard: skipped, the tree's LabVIEW bitness is unknown (pass --bitness 32|64)",
                );
            }
        }
        Event::LinkfixPreparing => r.line(
            Stream::Out,
            "\nlinkfix: preparing installed files (repair links and separate compiled code; no LabVIEW needed)",
        ),
        Event::LinkfixPlanned { .. } => r.line(
            Stream::Out,
            "\nlinkfix: would prepare newly written LabVIEW-tree files (repair links and separate compiled code; no LabVIEW needed)",
        ),
        Event::LinkfixFailed { error } => r.line(
            Stream::Out,
            &format!(
                "  linkfix could not complete: {error}; package files remain installed. \
                 Retry with `lvpm linkfix --tree <DIR> --verbose`."
            ),
        ),
        Event::LinkfixReportWritten { path } => {
            r.line(Stream::Out, &format!("report: {}", path.display()))
        }
        Event::LinkfixFileChanged { path, changes: c } => r.line(
            Stream::Out,
            &format!(
                "  {:<60} owner {} rel {} abs {} qual {} vils {} sep {}",
                path.display(),
                c.owner,
                c.relative,
                c.absolute,
                c.qualifier,
                c.vils,
                c.separated
            ),
        ),
        Event::LinkfixFileSkipped { path, error } => r.line(
            Stream::Out,
            &format!("  SKIPPED {}: {error}", path.display()),
        ),
        Event::LinkfixDone { report } => done(r, report),
        Event::LoadCheckStarting { files } => r.line(
            Stream::Out,
            &format!(
                "\nload check: opening the {files} VIs linkfix made source-only in the venv's \
                 LabVIEW (nothing is saved)"
            ),
        ),
        Event::LoadCheckBroken {
            package,
            broken,
            checked,
        } => {
            let first = broken[0].file_name().unwrap_or_default().to_string_lossy();
            r.line(
                Stream::Err,
                &format!(
                    "warning: {} of {package}'s {checked} source-only VIs are broken in the \
                     venv's LabVIEW (first: {first}). Reinstall it with a resave: \
                     `lvpm uninstall {package}`, then `lvpm install {package} --resave`. If \
                     they are still broken after that, the package itself is broken. See \
                     https://github.com/labview-package-manager/lvpm/issues/77.",
                    broken.len()
                ),
            );
        }
        Event::LoadCheckDone { checked, broken } => r.line(
            Stream::Out,
            &match broken {
                0 => format!("load check: {checked} VIs, none broken"),
                n => format!("load check: {checked} VIs, {n} package(s) with broken VIs (see the warnings)"),
            },
        ),
        Event::LoadCheckIncomplete { error } => r.line(
            Stream::Err,
            &format!(
                "warning: the load check did not finish ({error}), so a VI linkfix left broken \
                 may have gone unseen. The install stands. To check by hand, run lvpm launch \
                 and open the packages' VIs."
            ),
        ),
        _ => unreachable!("routed here by Renderer::render: {event:?}"),
    }
}

fn done(r: &mut Renderer, report: &LinkfixReport) {
    // Always shown, not only verbose: the file keeps its embedded compiled
    // code, and LabVIEW may still ask to save it.
    for (path, why) in &report.not_separated {
        r.line(
            Stream::Out,
            &format!("  NOT SEPARATED {}: {why}", path.display()),
        );
    }
    let skipped = report.skipped;
    let t = &report.totals;
    r.line(
        Stream::Out,
        &format!(
            "\n{} LabVIEW files looked at in {}: {} {}, {} already clean, {skipped} skipped",
            report.looked_at,
            super::took(report.took),
            report.changed,
            if report.dry_run {
                "would change"
            } else {
                "changed"
            },
            report.clean
        ),
    );
    r.line(
        Stream::Out,
        &format!(
            "  edits: owner paths {}, relative paths {}, build-machine absolutes {}, qualifiers {}, \
             owner refs {}, compiled code separated {}",
            t.owner, t.relative, t.absolute, t.qualifier, t.vils, t.separated
        ),
    );
    if !report.not_separated.is_empty() {
        r.line(
            Stream::Out,
            &format!(
                "  compiled code left embedded in {} file(s), listed above with the reason; \
                 link repairs were still attempted",
                report.not_separated.len()
            ),
        );
    }
    if skipped > 0 && !r.verbose {
        r.line(Stream::Out, "  (--verbose names the skipped files and why)");
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::renderer;
    use super::*;
    use lvpm_core::linkfix::Changes;
    use std::path::PathBuf;

    fn report() -> LinkfixReport {
        LinkfixReport {
            dry_run: true,
            looked_at: 3,
            took: std::time::Duration::from_millis(1500),
            changed: 1,
            clean: 1,
            skipped: 1,
            totals: Changes {
                owner: 2,
                ..Changes::default()
            },
            not_separated: vec![(PathBuf::from("old.vi"), "LabVIEW 2015".into())],
        }
    }

    fn files() -> [Event; 2] {
        [
            Event::LinkfixFileChanged {
                path: PathBuf::from("a.vi"),
                changes: Changes::default(),
            },
            Event::LinkfixFileSkipped {
                path: PathBuf::from("bad.vi"),
                error: "truncated".into(),
            },
        ]
    }

    #[test]
    fn a_package_with_broken_vis_is_one_warning_naming_the_resave() {
        let (mut renderer, _out, err) = renderer();
        renderer.render(&Event::LoadCheckBroken {
            package: "ni_lib_rt_management".into(),
            broken: vec![PathBuf::from("x").join("Delete directory.vi")],
            checked: 117,
        });
        let err = err.text();
        assert!(
            err.starts_with("warning: 1 of ni_lib_rt_management's 117 source-only VIs are broken"),
            "{err}"
        );
        assert!(err.contains("(first: Delete directory.vi)"), "{err}");
        assert!(
            err.contains("`lvpm install ni_lib_rt_management --resave`"),
            "{err}"
        );
        assert!(err.contains("the package itself is broken"), "{err}");
    }

    #[test]
    fn a_quiet_report_gives_totals_names_unseparated_files_and_points_at_verbose() {
        let (mut renderer, out, _err) = renderer();
        for event in files() {
            renderer.render(&event);
        }
        renderer.render(&Event::LinkfixDone { report: report() });
        let out = out.text();
        assert!(out.contains("NOT SEPARATED old.vi: LabVIEW 2015"), "{out}");
        assert!(
            out.contains(
                "3 LabVIEW files looked at in 1.5s: 1 would change, 1 already clean, 1 skipped"
            ),
            "{out}"
        );
        assert!(out.contains("owner paths 2,"), "{out}");
        assert!(
            out.contains("(--verbose names the skipped files and why)"),
            "{out}"
        );
        assert!(!out.contains("a.vi"), "quiet names no changed file: {out}");
        assert!(
            !out.contains("bad.vi"),
            "quiet names no skipped file: {out}"
        );
    }

    #[test]
    fn a_verbose_run_names_each_changed_and_skipped_file() {
        let (renderer, out, _err) = renderer();
        let mut renderer = renderer.verbose(true);
        for event in files() {
            renderer.render(&event);
        }
        renderer.render(&Event::LinkfixDone { report: report() });
        let out = out.text();
        assert!(out.contains("a.vi"), "{out}");
        assert!(out.contains("SKIPPED bad.vi: truncated"), "{out}");
        assert!(!out.contains("(--verbose names"), "{out}");
    }
}
