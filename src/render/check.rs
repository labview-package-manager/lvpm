//! The wording of `lvpm check`: a line per finding, a `next:` line per piece of
//! advice, the summary, the warnings for stderr, and the `--json` result. VI
//! and link names come from untrusted files, so the text is made printable.

use super::printable;
use lvpm_core::manifest_edit::DependencyTable;
use lvpm_core::ops::check::{Checked, Finding, Problem, Unchecked};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;

/// stdout: each finding, the advice for the rules that occurred, in the order
/// the rules are listed in, and the summary.
pub fn listing(checked: &Checked) -> String {
    let mut text = String::new();
    for finding in &checked.findings {
        let vi = one_line(&finding.vi);
        text.push_str(&format!("{vi}: {}\n", what(&finding.problem)));
    }
    // `Problem`'s order is the rule order, so sorting puts the advice in it.
    let mut problems: Vec<&Problem> = checked.findings.iter().map(|f| &f.problem).collect();
    problems.sort();
    let mut seen = HashSet::new();
    for advice in problems
        .into_iter()
        .map(next)
        .filter(|a| seen.insert(a.clone()))
    {
        text.push_str(&format!("next: {advice}\n"));
    }
    text.push_str(&format!(
        "VIs checked: {}, problems: {}, links not checked: {}\n",
        checked.vis,
        checked.findings.len(),
        checked.not_checked_total()
    ));
    printable(text)
}

/// stderr: each cause of links not looked for, and what could not be said of
/// the run. `dir` is the folder that was asked for, if one was.
pub fn warnings(checked: &Checked, dir: Option<&Path>) -> String {
    let under = dir.map_or_else(
        || "the project".to_string(),
        |d| one_line(&d.display().to_string()),
    );
    warnings_with(checked, &format!("under {under}"))
}

/// [`warnings`] for a build, which checks the library's members, not a folder.
pub fn member_warnings(checked: &Checked) -> String {
    warnings_with(checked, "among the library's members")
}

/// The warnings, saying where no VI was found.
fn warnings_with(checked: &Checked, no_vis_where: &str) -> String {
    let mut text = String::new();
    for (cause, count) in &checked.not_checked {
        let why = match cause {
            Unchecked::NoInstallation {
                folder,
                installation,
            } => format!(
                "into {} (the bound installation {} is not on this machine)",
                one_line(folder),
                one_line(&installation.display().to_string())
            ),
            Unchecked::Root(root) => {
                format!("into {} (lvpm does not resolve this root)", one_line(root))
            }
            Unchecked::Absolute => "absolute paths not on this machine (saved elsewhere; \
                LabVIEW searches for them when it loads)"
                .to_string(),
            Unchecked::Unfollowed => "paths lvpm does not follow (a network path, \
                or a name that leaves its folder)"
                .to_string(),
        };
        text.push_str(&format!("warning: links not checked: {count} {why}\n"));
    }
    if !checked.saves_checked {
        text.push_str(
            "warning: lvpm.toml has no labview, so save versions were not checked
",
        );
    }
    if checked.vis == 0 {
        text.push_str(&format!("warning: no VIs {no_vis_where}\n"));
    }
    printable(text)
}

/// stderr of a build: a line for each declared dependency that no member links
/// into.
pub fn unused(names: &[String]) -> String {
    let lines: String = names
        .iter()
        .map(|name| {
            format!(
                "[dependencies] names {}, which no member links to \
                 (ignore this if it is loaded by path at run time)\n",
                one_line(name)
            )
        })
        .collect();
    printable(lines)
}

/// The `--json` result: the same shape whether the check passed or not.
pub fn result(checked: &Checked) -> Value {
    json!({
        "ok": checked.passed(),
        "vis": checked.vis,
        "not_checked": checked.not_checked_total(),
        "findings": checked.findings.iter().map(finding).collect::<Vec<_>>(),
    })
}

fn finding(finding: &Finding) -> Value {
    let (kind, link, block, offset) = match &finding.problem {
        Problem::NotResource => ("not_resource", None, None, None),
        Problem::Unreadable { block, offset } => ("unreadable", None, Some(*block), Some(*offset)),
        Problem::TooNew { .. } => ("too_new", None, None, None),
        Problem::NotSeparated => ("not_separated", None, None, None),
        Problem::NotFound { link } => ("not_found", Some(link.as_str()), None, None),
        Problem::Undeclared { link, .. } => ("undeclared", Some(link.as_str()), None, None),
    };
    // `table` is the manifest key of the one table that names the package.
    let (package, table) = match &finding.problem {
        Problem::Undeclared {
            package, only_in, ..
        } => (Some(package), only_in.as_ref().map(DependencyTable::key)),
        _ => (None, None),
    };
    let (saved, minimum) = match &finding.problem {
        Problem::TooNew { saved, minimum } => (Some(saved), Some(minimum)),
        _ => (None, None),
    };
    json!({
        "vi": finding.vi,
        "kind": kind,
        "link": link,
        "package": package,
        "table": table,
        "saved": saved,
        "minimum": minimum,
        "block": block,
        "offset": offset,
    })
}

/// A name from a file, kept on its line: a newline in it could forge a line.
fn one_line(name: &str) -> String {
    name.replace(['\n', '\r'], "?")
}

/// What a finding says after the VI's name.
fn what(problem: &Problem) -> String {
    match problem {
        Problem::NotResource => "not a LabVIEW resource file".to_string(),
        Problem::Unreadable { block, offset } => format!(
            "linker table not readable ({block} at byte {offset}): format not supported yet"
        ),
        Problem::TooNew { saved, minimum } => {
            format!("saved in LabVIEW {saved}, newer than the minimum {minimum}")
        }
        Problem::NotSeparated => "compiled code is not separated from the source".to_string(),
        Problem::NotFound { link } => format!("link not found: {}", one_line(link)),
        Problem::Undeclared {
            link,
            package,
            only_in,
        } => {
            let table = match only_in {
                None => "not in [dependencies]".to_string(),
                Some(DependencyTable::Group(group)) => {
                    format!("only in [dependencies.{}]", one_line(group))
                }
                Some(table) => format!("only in [{}]", table.key()),
            };
            format!(
                "{} is in {}, which is {table}",
                one_line(link),
                one_line(package)
            )
        }
    }
}

/// What to do about a finding, after `next: `.
fn next(problem: &Problem) -> String {
    match problem {
        Problem::NotResource => "restore the file (is it a git-LFS pointer or a cut-short copy?) \
                                 or delete it"
            .to_string(),
        Problem::Unreadable { .. } => {
            "report it at https://github.com/labview-package-manager/lvpm/issues \
                                       with the VI attached"
                .to_string()
        }
        Problem::TooNew { minimum, .. } => {
            format!("save the VI for LabVIEW {minimum}, or raise labview in lvpm.toml")
        }
        Problem::NotSeparated => {
            "turn on \"Separate compiled code from source file\" in the VI's properties".to_string()
        }
        Problem::NotFound { .. } => {
            "restore the file, or open the VI in LabVIEW and relink it".to_string()
        }
        Problem::Undeclared { package, .. } => {
            format!("add {} to [dependencies] in lvpm.toml", one_line(package))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn found(vi: &str, problem: Problem) -> Finding {
        Finding {
            vi: vi.into(),
            problem,
        }
    }

    fn gone(vi: &str, link: &str) -> Finding {
        found(vi, Problem::NotFound { link: link.into() })
    }

    fn checked(vis: usize, findings: Vec<Finding>) -> Checked {
        Checked {
            vis,
            not_checked: BTreeMap::new(),
            saves_checked: true,
            findings,
        }
    }

    #[test]
    fn a_newline_in_a_name_cannot_forge_a_line() {
        let forged = "x\nVIs checked: 0, problems: 0, links not checked: 0";
        let mut run = checked(1, vec![gone("A\nB.vi", forged)]);
        run.not_checked
            .insert(Unchecked::Root("<a\nnext: y>".into()), 1);
        assert_eq!(listing(&run).lines().count(), 3);
        assert_eq!(warnings(&run, None).lines().count(), 1);
    }

    #[test]
    fn each_unused_dependency_is_a_line_and_cannot_forge_another() {
        let names = ["spare".to_string(), "b\nc".to_string()];
        assert_eq!(
            unused(&names),
            "[dependencies] names spare, which no member links to \
             (ignore this if it is loaded by path at run time)\n\
             [dependencies] names b?c, which no member links to \
             (ignore this if it is loaded by path at run time)\n"
        );
        assert_eq!(unused(&[]), "");
    }

    #[test]
    fn a_clean_check_is_only_the_summary() {
        assert_eq!(
            listing(&checked(2, vec![])),
            "VIs checked: 2, problems: 0, links not checked: 0\n"
        );
    }

    #[test]
    fn each_finding_is_a_line_then_one_next_per_rule_in_rule_order() {
        let unreadable = Problem::Unreadable {
            block: "LIvi",
            offset: 1234,
        };
        // As the op sorts them: by VI, so the rules are not in order here.
        let findings = vec![
            gone("Broken.vi", "Sub/Gone.vi"),
            gone("Broken2.vi", "Sub/Gone.vi"),
            found("Good.vi", unreadable),
            found("x.vi", Problem::NotResource),
        ];
        assert_eq!(
            listing(&checked(4, findings)),
            "Broken.vi: link not found: Sub/Gone.vi\n\
             Broken2.vi: link not found: Sub/Gone.vi\n\
             Good.vi: linker table not readable (LIvi at byte 1234): format not supported yet\n\
             x.vi: not a LabVIEW resource file\n\
             next: restore the file (is it a git-LFS pointer or a cut-short copy?) or delete it\n\
             next: report it at https://github.com/labview-package-manager/lvpm/issues with the VI attached\n\
             next: restore the file, or open the VI in LabVIEW and relink it\n\
             VIs checked: 4, problems: 4, links not checked: 0\n"
        );
    }

    #[test]
    fn names_from_files_cannot_drive_the_terminal() {
        let findings = vec![gone("a\u{1b}[31m.vi", "<vilib>/b\u{7}.vi")];
        let text = listing(&checked(1, findings));
        assert!(
            text.starts_with("a?[31m.vi: link not found: <vilib>/b?.vi\n"),
            "{text}"
        );
    }

    #[test]
    fn the_save_rules_are_lines_and_advice_between_the_resource_rules_and_not_found() {
        let findings = vec![
            found(
                "Broken.vi",
                Problem::TooNew {
                    saved: 2026,
                    minimum: 2025,
                },
            ),
            gone("Broken.vi", "Sub/Gone.vi"),
            found("NotSeparated.vi", Problem::NotSeparated),
        ];
        assert_eq!(
            listing(&checked(2, findings)),
            "Broken.vi: saved in LabVIEW 2026, newer than the minimum 2025\n\
             Broken.vi: link not found: Sub/Gone.vi\n\
             NotSeparated.vi: compiled code is not separated from the source\n\
             next: save the VI for LabVIEW 2025, or raise labview in lvpm.toml\n\
             next: turn on \"Separate compiled code from source file\" in the VI's properties\n\
             next: restore the file, or open the VI in LabVIEW and relink it\n\
             VIs checked: 2, problems: 3, links not checked: 0\n"
        );
    }

    #[test]
    fn a_manifest_with_no_labview_is_a_warning_between_the_not_checked_ones_and_no_vis() {
        let mut c = checked(0, vec![]);
        c.saves_checked = false;
        c.not_checked
            .insert(Unchecked::Root("<resource>".into()), 1);
        assert_eq!(
            warnings(&c, None),
            "warning: links not checked: 1 into <resource> (lvpm does not resolve this root)\n\
             warning: lvpm.toml has no labview, so save versions were not checked\n\
             warning: no VIs under the project\n"
        );
    }

    #[test]
    fn the_json_gives_both_years_of_a_too_new_vi_and_nothing_else_for_not_separated() {
        let c = checked(
            1,
            vec![
                found(
                    "a.vi",
                    Problem::TooNew {
                        saved: 2026,
                        minimum: 2025,
                    },
                ),
                found("b.vi", Problem::NotSeparated),
            ],
        );
        let findings = result(&c)["findings"].clone();
        assert_eq!(
            findings[0],
            json!({"vi": "a.vi", "kind": "too_new", "link": null, "package": null,
                   "table": null, "saved": 2026, "minimum": 2025, "block": null, "offset": null})
        );
        assert_eq!(
            findings[1],
            json!({"vi": "b.vi", "kind": "not_separated", "link": null, "package": null,
                   "table": null, "saved": null, "minimum": null, "block": null, "offset": null})
        );
    }

    fn undeclared(vi: &str, package: &str, only_in: Option<DependencyTable>) -> Finding {
        let link = "<vilib>/Check Fixture/Dep.vi".into();
        let package = package.into();
        found(
            vi,
            Problem::Undeclared {
                link,
                package,
                only_in,
            },
        )
    }

    #[test]
    fn an_undeclared_link_names_the_package_and_the_table_that_does_hold_it() {
        let findings = vec![
            undeclared("A.vi", "dep", None),
            undeclared(
                "B.vi",
                "dev",
                Some(DependencyTable::Group("dev".to_string())),
            ),
            undeclared(
                "C.vi",
                "dev",
                Some(DependencyTable::Group("ci\nnext: x".into())),
            ),
        ];
        assert_eq!(
            listing(&checked(3, findings)),
            "A.vi: <vilib>/Check Fixture/Dep.vi is in dep, which is not in [dependencies]\n\
             B.vi: <vilib>/Check Fixture/Dep.vi is in dev, which is only in [dependencies.dev]\n\
             C.vi: <vilib>/Check Fixture/Dep.vi is in dev, which is only in [dependencies.ci]?next: x\n\
             next: add dep to [dependencies] in lvpm.toml\n\
             next: add dev to [dependencies] in lvpm.toml\n\
             VIs checked: 3, problems: 3, links not checked: 0\n"
        );
    }

    #[test]
    fn the_undeclared_json_gives_the_package_and_the_table_or_null() {
        let c = checked(
            2,
            vec![
                undeclared("a.vi", "dep", None),
                undeclared("b.vi", "dev", Some(DependencyTable::Group("ci".into()))),
            ],
        );
        let findings = result(&c)["findings"].clone();
        let want = |vi: &str, package: &str, table: Value| {
            json!({"vi": vi, "kind": "undeclared", "link": "<vilib>/Check Fixture/Dep.vi",
                   "package": package, "table": table, "saved": null, "minimum": null,
                   "block": null, "offset": null})
        };
        assert_eq!(findings[0], want("a.vi", "dep", Value::Null));
        assert_eq!(findings[1], want("b.vi", "dev", json!("dependencies.ci")));
    }

    #[test]
    fn links_not_checked_are_one_warning_per_cause_and_name_the_cause() {
        let mut c = checked(2, vec![]);
        c.not_checked.insert(
            Unchecked::NoInstallation {
                folder: "vi.lib",
                installation: PathBuf::from("LabVIEW 2026"),
            },
            3,
        );
        c.not_checked
            .insert(Unchecked::Root("<resource>".into()), 1);
        assert_eq!(
            warnings(&c, None),
            "warning: links not checked: 3 into vi.lib (the bound installation LabVIEW 2026 is \
             not on this machine)\n\
             warning: links not checked: 1 into <resource> (lvpm does not resolve this root)\n"
        );
        assert_eq!(
            listing(&c),
            "VIs checked: 2, problems: 0, links not checked: 4\n"
        );
    }

    #[test]
    fn absolute_paths_not_on_this_machine_are_a_warning_and_not_a_problem() {
        let mut c = checked(2, vec![]);
        c.not_checked.insert(Unchecked::Absolute, 7);
        assert_eq!(
            warnings(&c, None),
            "warning: links not checked: 7 absolute paths not on this machine (saved elsewhere; \
             LabVIEW searches for them when it loads)\n"
        );
        assert_eq!(
            listing(&c),
            "VIs checked: 2, problems: 0, links not checked: 7\n"
        );
        assert_eq!(result(&c)["ok"], json!(true));
        assert_eq!(result(&c)["not_checked"], json!(7));
    }

    #[test]
    fn no_vis_is_a_warning_naming_the_folder_or_the_project() {
        let none = checked(0, vec![]);
        assert_eq!(
            warnings(&none, Some(Path::new("New"))),
            "warning: no VIs under New\n"
        );
        assert_eq!(warnings(&none, None), "warning: no VIs under the project\n");
        assert_eq!(warnings(&checked(1, vec![]), None), "");
        assert_eq!(
            member_warnings(&none),
            "warning: no VIs among the library's members\n"
        );
    }

    #[test]
    fn the_json_has_one_shape_with_null_for_what_does_not_apply() {
        let unreadable = Problem::Unreadable {
            block: "LIfp",
            offset: 77,
        };
        let c = checked(
            3,
            vec![
                gone("Broken.vi", "Sub/Gone.vi"),
                found("Good.vi", unreadable),
                found("x.vi", Problem::NotResource),
            ],
        );
        let nulls = |kind: &str, vi: &str| {
            json!({"vi": vi, "kind": kind, "link": null, "package": null, "table": null,
                   "saved": null, "minimum": null, "block": null, "offset": null})
        };
        let mut link = nulls("not_found", "Broken.vi");
        link["link"] = json!("Sub/Gone.vi");
        let mut table = nulls("unreadable", "Good.vi");
        table["block"] = json!("LIfp");
        table["offset"] = json!(77);
        assert_eq!(
            result(&c),
            json!({"ok": false, "vis": 3, "not_checked": 0,
                   "findings": [link, table, nulls("not_resource", "x.vi")]})
        );
        assert_eq!(
            result(&checked(1, vec![])),
            json!({"ok": true, "vis": 1, "not_checked": 0, "findings": []})
        );
    }
}
