# Known limitations

- `Replace Mode = If Newer` only writes when the file is absent; doing it
  properly means comparing archive timestamps against disk.
- Installing a package that is already at that version does nothing, so a
  package VI edited or resaved by mistake cannot be repaired that way;
  `lvpm uninstall` and then `lvpm install` does it.
- Dependency conflicts are solved only when a project is locked. A named
  install outside a project resolves greedily, with no backtracking: each name
  takes the newest version satisfying the highest floor asked of it, so a
  conflict the solver would settle can still fail.
- No mass compile; LabVIEW recompiles installed VIs on first load.
- Install hooks are off by default and the allowlist is by package name, not
  by VI: allowing a package allows every hook VI it ships, and a hook runs
  with your rights. The rules are in [Hooks](labview-integration.md#hooks).
- A hook VI's own `error out` is not read back. A hook that fails internally
  but runs to completion reports as ok.
- A failure part-way through unpacking leaves files behind with no record,
  and one failed download aborts the rest of the plan.
- In a venv, only a PostInstall hook runs, and only for a package its
  allowlist names: the root `lvpm.toml` in a project, the user config
  `hooks.run` with `--no-project` or outside one, or `--hooks`. PreInstall and the uninstall hooks
  never run there: they act on the LabVIEW installation, not on an overlay.
  File groups aimed at machine locations (`<OS ...>`, `<temp>`) are skipped.
  Both are recorded and shown by `lvpm list`.
- Some packages don't work in a venv yet (Panther Dashboard for DQMH), and
  some need a hook run by hand (AsciiDoc for LabVIEW).
  [Package notes](package-notes.md) lists them.
- G-CLI is not currently supported with lvpm. As a workaround, launch with
  `lvpm launch --no-multiple-instances` (CI mode does this too), which sets
  `AllowMultipleInstances=False`; G-CLI then uses the currently open LabVIEW
  instance instead of launching a new, empty one. This remains a workaround,
  not full G-CLI support.
- `lvpm launch` checks install records, not file contents: a package VI
  edited or resaved since install is not detected.
- In NI's 2025 LabVIEW Linux image CI runs only the smoke flow and the install.sh check
  ([Continuous integration](https://github.com/labview-package-manager/lvpm/blob/main/CONTRIBUTING.md#continuous-integration));
  the `@labview` acceptance scenarios run in the 2026 Windows and Linux
  images. Linux does not yet honour a package's `Exclusive_OS` ([Linux](https://github.com/labview-package-manager/lvpm/blob/main/docs/linux.md)).
- `lvpm build` packages one library's members as a `.lvpkg`, lvpm's own
  format: no build hooks, no probes or templates from outside the library.
  VIPM cannot read it, so don't hand it to VIPM users
  ([ADR 6](adr/0006-lvpkg-only-vip-read-only.md)).

The [roadmap](https://github.com/labview-package-manager/lvpm/blob/main/docs/roadmap.md)
has what is planned.
