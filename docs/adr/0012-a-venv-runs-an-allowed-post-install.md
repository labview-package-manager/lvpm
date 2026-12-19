# 12. A venv runs an allowed PostInstall, and nothing else

Date: 2026-12-03

## Status

Proposed 2026-12-03. Amends [ADR 3](0003-install-hooks-off-by-default.md)
decisions 1 and 4 ("Venvs never run them"; uninstall hooks follow the install
hook, which a venv breaks on purpose). Settles labview-package-manager/lvpm#115.

## Context

ADR 3 made install hooks off by default and let a project allow a package with
`hooks = "run"`, but kept venvs out: nothing could allow a hook there. So the
same package got its hooks in a global install and not in a venv. Some
packages need their PostInstall to work at all (AsciiDoc for LabVIEW), and a
venv is where a project's packages live.

## Decision

1. **One default everywhere.** Hooks are off in a venv, in a LabVIEW
   installation and on a headless machine. The same allowlist opts a package
   in: `hooks = "run"` in the root `lvpm.toml`, `hooks.run` in the user config
   outside a project, or `--hooks` for one command. A dependency's own
   manifest never counts (ADR 3, decision 3).
2. **A venv runs PostInstall only.** PreInstall needs the files not yet
   landed, and the uninstall hooks act on a LabVIEW installation, not on an
   overlay. They are recorded as not run and named at install.
3. **It runs in a LabVIEW lvpm starts on the venv,** after the relink pass, so
   the hook sees the package's files. `lvpm run-hooks <package>` does the
   same for a hook that was skipped or failed.
4. **A skipped hook always warns,** naming `lvpm run-hooks <package>`. A venv
   install also ends with one hint and a count of the PostInstall hooks
   nothing allowed (a headless hold and a dry run are not counted).

5. **The install record keeps whether the PostInstall ran** (`post_install`:
   `pending`, `ran` or `failed`). `lvpm launch` refuses a venv holding a package
   the root `lvpm.toml` allows whose PostInstall is pending or failed, and
   names `lvpm run-hooks <package>`. A package nothing allows does not block,
   and `lvpm launch --no-check` starts anyway.

## Consequences

- A global install no longer runs hooks by default. This is a change from
  0.3.1 and goes in the 0.4.0 notes.
- `lvpm run-hooks` in a venv needs the venv's LabVIEW closed: the hook runs in
  one lvpm starts after the files landed.
- A venv's `installed/` and `hooks/` are trusted local state: `run-hooks`
  checks that a hook VI sits in the venv's hooks folder, not where it came from.
- Uninstall hooks still never run in a venv, so a venv package whose
  PostInstall ran still has its uninstall hooks held back.
