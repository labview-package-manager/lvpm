//! The wording of the venv events.

use super::{Renderer, Stream};
use lvpm_core::events::Event;
use lvpm_core::ops::venv_cmd::{ShortcutWritten, VenvStatus};
use lvpm_core::project;
use lvpm_core::shadow::Shadowed;
use lvpm_core::venv::Venv;
use std::path::Path;

/// The lines about what a venv is bound to, shared by `create` and `status`.
fn binding(v: &Venv) -> String {
    format!(
        "  bound to       {}  ({})\n  VI Server port {}\n",
        v.target.label(),
        v.target.path.display(),
        v.port
    )
}

/// What `lvpm venv create` prints.
/// `manifest` is the one `--manifest` named, if any.
pub fn created(v: &Venv, manifest: Option<&Path>) -> String {
    let not_lvpm_toml =
        manifest.is_some_and(|m| m.file_name() != Some(project::FILE_NAME.as_ref()));
    let next = match not_lvpm_toml {
        // shortcut: lock and sync read only lvpm.toml; say how once another manifest can be locked.
        true => format!(
            "`lvpm launch` starts LabVIEW on it (its packages cannot be installed yet: `lvpm install` reads only {})",
            project::FILE_NAME
        ),
        false => format!(
            "`lvpm install` puts {}'s [dependencies] into it, `lvpm launch` starts LabVIEW on it",
            project::FILE_NAME
        ),
    };
    format!(
        "created {}\n{}\nnext: {next}\n",
        v.dir.display(),
        binding(v)
    )
}

/// What `lvpm venv status` prints. `searched_from` is where it looked for a venv.
pub fn status(status: Option<&VenvStatus>, searched_from: &Path, log: &Path) -> String {
    let Some(status) = status else {
        return format!(
            "no venv at or above {} — `lvpm venv create` makes one\n",
            searched_from.display()
        );
    };
    let v = &status.venv;
    let running = match (status.running, status.starting) {
        (true, _) => "running on this venv",
        (false, true) => "starting on this venv",
        (false, false) => "not running on this venv",
    };
    let year = v.target.year();
    let shadowed = match status.shadowed.len() {
        0 => "none: LabVIEW has no copy of its own of any of them".to_string(),
        n => format!("{n} also in LabVIEW {year} (below)"),
    };
    format!(
        "{}\n  project        {}\n{}  packages       {} installed, {} not yet relinked\n  LabVIEW        {running}\n  shadowed       {shadowed}\n  log            {}\n{}",
        v.dir.display(),
        v.repo.display(),
        binding(v),
        status.installed,
        status.not_relinked,
        log.display(),
        shadow_warning(year, &status.shadowed),
    )
}

/// What `lvpm venv shortcut` prints.
pub fn shortcut(written: &ShortcutWritten) -> String {
    format!(
        "wrote {}\n  runs           lvpm {}\n",
        written.path.display(),
        written.arguments
    )
}

/// The warning for venv packages LabVIEW `year`'s installation has its own
/// copy of, with the fix for each; empty when there are none.
fn shadow_warning(year: u32, shadowed: &[Shadowed]) -> String {
    if shadowed.is_empty() {
        return String::new();
    }
    let s = if shadowed.len() == 1 { "" } else { "s" };
    let mut out = format!(
        "\nwarning: LabVIEW {year} has its own copy of {} package{s} in this venv, and loads that copy instead:\n",
        shadowed.len()
    );
    let width = shadowed.iter().map(|p| p.name.len()).max().unwrap_or(0);
    for p in shadowed {
        out += &format!("  {:<width$}  {}\n", p.name, p.version);
    }
    let by_lvpm: Vec<&Shadowed> = shadowed.iter().filter(|p| p.by_lvpm.is_some()).collect();
    if by_lvpm.len() < shadowed.len() {
        let which = if by_lvpm.is_empty() {
            "them"
        } else {
            "the others"
        };
        out += &format!(
            "  fix: uninstall {which} from LabVIEW {year} with the tool that installed them (VIPM)\n"
        );
    }
    for p in by_lvpm {
        out += &format!(
            "  fix: lvpm uninstall {} --global --labview-version {year}\n",
            lvpm_core::ops::env::shell_word(&p.name)
        );
    }
    out
}

pub(super) fn render(r: &mut Renderer, event: &Event) {
    match event {
        Event::VenvManifestWritten { path } => {
            r.line(Stream::Err, &format!("wrote {}", path.display()))
        }
        Event::VenvRemoved { dir } => r.line(Stream::Out, &format!("removed {}", dir.display())),
        Event::VenvPortMoved { from, to } => r.line(
            Stream::Err,
            &format!("VI Server port {from} is reserved by Windows now; this venv uses port {to}"),
        ),
        Event::VenvWindowsWarning { why } => r.line(Stream::Err, &format!("warning: {why}")),
        Event::VenvShadowed {
            labview_year,
            packages,
        } => r.line(
            Stream::Err,
            shadow_warning(*labview_year, packages).trim_end(),
        ),
        _ => unreachable!("routed here by Renderer::render: {event:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::renderer;
    use super::*;
    use lvpm_core::target::LvTarget;
    use std::path::PathBuf;

    fn venv() -> Venv {
        Venv {
            manifest: None,
            repo: PathBuf::from("proj"),
            dir: PathBuf::from("proj").join(".lv-venv"),
            target: LvTarget {
                version: 26.3,
                bitness: 64,
                path: PathBuf::from("LabVIEW 2026"),
            },
            port: 3412,
        }
    }

    #[test]
    fn a_created_venv_says_what_it_is_bound_to_and_what_to_do_next() {
        let v = venv();
        assert_eq!(
            created(&v, None),
            format!(
                "created {}\n  bound to       LabVIEW 2026 (64-bit)  v26.3  (LabVIEW 2026)\n  VI Server port 3412\n\nnext: `lvpm install` puts lvpm.toml's [dependencies] into it, `lvpm launch` starts LabVIEW on it\n",
                v.dir.display()
            )
        );
    }

    #[test]
    fn a_venv_made_from_a_vipm_toml_offers_no_install_step() {
        let text = created(&venv(), Some(Path::new("proj/vipm.toml")));
        assert!(text.contains("next: `lvpm launch` starts LabVIEW on it (its packages"));
        assert!(!text.contains("--manifest"));
    }

    #[test]
    fn a_status_counts_the_packages_and_says_whether_a_labview_runs_on_the_venv() {
        let v = venv();
        let found = VenvStatus {
            venv: v.clone(),
            installed: 3,
            not_relinked: 1,
            running: true,
            starting: false,
            shadowed: Vec::new(),
        };
        assert_eq!(
            status(Some(&found), Path::new("proj"), Path::new("logs/proj.log")),
            format!(
                "{}\n  project        proj\n  bound to       LabVIEW 2026 (64-bit)  v26.3  (LabVIEW 2026)\n  VI Server port 3412\n  packages       3 installed, 1 not yet relinked\n  LabVIEW        running on this venv\n  shadowed       none: LabVIEW has no copy of its own of any of them\n  log            logs/proj.log\n",
                v.dir.display()
            )
        );
        assert_eq!(
            status(None, Path::new("proj"), Path::new("")),
            "no venv at or above proj — `lvpm venv create` makes one\n"
        );
    }

    #[test]
    fn shadowed_packages_are_named_with_the_fix_for_each() {
        let pkg = |name: &str, by_lvpm: Option<Option<String>>| Shadowed {
            name: name.into(),
            version: "7.1".into(),
            found: 1,
            total: 2,
            example: "vi.lib/x.vi".into(),
            by_lvpm,
        };
        let (mut renderer, out, err) = renderer();
        renderer.render(&Event::VenvShadowed {
            labview_year: 2026,
            packages: vec![pkg("delacor_qmh", None), pkg("oglib", Some(None))],
        });
        assert_eq!(out.text(), "");
        assert_eq!(
            err.text(),
            "\nwarning: LabVIEW 2026 has its own copy of 2 packages in this venv, and loads that copy instead:\n\
             \x20 delacor_qmh  7.1\n\
             \x20 oglib        7.1\n\
             \x20 fix: uninstall the others from LabVIEW 2026 with the tool that installed them (VIPM)\n\
             \x20 fix: lvpm uninstall oglib --global --labview-version 2026\n"
        );
    }

    #[test]
    fn a_shortcut_says_where_it_went_and_what_it_runs() {
        let written = ShortcutWritten {
            path: PathBuf::from("proj").join("proj (LabVIEW 2026 64-bit).lnk"),
            arguments: "--project \"proj\" launch --pause-on-error".into(),
        };
        assert_eq!(
            shortcut(&written),
            format!(
                "wrote {}\n  runs           lvpm --project \"proj\" launch --pause-on-error\n",
                written.path.display()
            )
        );
    }

    #[test]
    fn a_written_manifest_is_reported_on_stderr_and_a_removal_on_stdout() {
        let (mut renderer, out, err) = renderer();
        let path = PathBuf::from("proj").join("lvpm.toml");
        renderer.render(&Event::VenvManifestWritten { path: path.clone() });
        assert_eq!(err.text(), format!("wrote {}\n", path.display()));
        assert_eq!(out.text(), "");

        let dir = PathBuf::from("proj").join(".lv-venv");
        renderer.render(&Event::VenvRemoved { dir: dir.clone() });
        assert_eq!(out.text(), format!("removed {}\n", dir.display()));

        renderer.render(&Event::VenvPortMoved {
            from: 3412,
            to: 3413,
        });
        assert!(err.text().ends_with(
            "VI Server port 3412 is reserved by Windows now; this venv uses port 3413\n"
        ));
    }
}
