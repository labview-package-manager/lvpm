# 1. `lvpm.toml`: one `[project]`, a `[distribution]` table, LabVIEW builds stay in the `.lvproj`

Date: 2026-10-26

## Status

Accepted 2026-10-26, ahead of the upstream alignment meeting on 2026-10-30, so
the slices can be built now. If the meeting changes it, a new ADR supersedes
this one.

Amended by [ADR 6](0006-lvpkg-only-vip-read-only.md) on 2026-10-29: `formats`
and `[distribution.vip]` (decisions 2 and 4, and the example) went away when
S7a landed; lvpm writes `.lvpkg` only. The example below is the current one.

Amended on 2026-11-23 (labview-package-manager/lvpm#44): a bare
`labview = "2025"` in `lvpm.toml` is read as `">=2025"`, with a warning that
names that form, instead of being an error, so a 0.3 manifest keeps working.
`package.toml` in a `.lvpkg` still refuses it.

Amended on 2026-11-24 (labview-package-manager/lvpm#45): lvpm 0.3's
`[dependencies.<name>]` (a table with none of a line's keys) is read as that
group, with a warning that names the header to write. An edit to a group in
the old form is refused until the header is renamed.

Amended on 2026-11-26 (labview-package-manager/lvpm#68): a group may take in
others with `include-groups = [...]`, as PEP 735 has it, and `lvpm install`
and `sync` select groups with `--with`, `--without` and `--only`. The
expansion happens at sync time; the lock records each group's own lines.

Amended on 2026-12-10 (labview-package-manager/lvpm#145): every group,
including `dev`, is ordinary and uses `[dependencies.<name>]`. No group is
implicit, and there are no dev-specific CLI flags. `[dependency-groups]` and
`[dev-dependencies]` in `lvpm.toml` are rejected with migration guidance;
VIPM's `[dev-dependencies]` remains valid in `vipm.toml` and converts to
`[dependencies.dev]`.

## Context

S1 adds `lvpm build`, so `lvpm.toml` needs keys that describe a package. The
vision proposed a new `[package]` table with `name`, `version`, `labview` and
`library`. `lvpm.toml` already has a `[project]` table with the same first
three keys, so every repo would have had two names and two versions.

"Build" also means two different things here:

- a `.lvproj` build spec makes LabVIEW compile something (PPL, exe, source
  distribution);
- `lvpm build` packs files into a `.vip` or `.lvpkg`.

`vipm.toml` mixes the two. Its `[build.<name>]` table takes
`type = "ppl" | "exe" | "lvproj" | "vipb"`, which restates build specs in TOML
and puts VIPM packaging under the same word. A `[build]` table in `lvpm.toml`
would look like VIPM's and do something else.

uv separates them: `pyproject.toml` has one `[project]` identity,
`[build-system]` names the backend that compiles, and `uv build` is the
frontend that calls the backend and ships the distribution.

lvpm has no users yet, so no names need a migration.

## Decision

1. **The `.lvproj` owns how to compile; `lvpm.toml` owns what to ship.** lvpm
   never redefines a build spec. A `ppl` package names an existing build spec,
   the way `[build-system]` names a backend, and `lvpm build` runs it.
2. **One identity: `[project]`.** `name` and `version` live there and nowhere
   else. A package is a project that has a `[distribution]` table. There is no
   `[package]` table. `[distribution.vip]`'s `name` only
   spells that one identity the way VIPM needs it.
3. **`labview` is a constraint**, written like uv's `requires-python`:
   `labview = ">=2021"`. It uses the `[dependencies]` constraint syntax. Venvs
   bind to the installed LabVIEW of its lower bound, else the oldest newer one, and source packages
   are saved at its lower bound.
4. **Packaging settings live in `[distribution]`**, with VIPM-only fields in
   `[distribution.vip]`. lvpm never uses a `[build]` table.
5. **Use VIPM's key name when the meaning is the same, and a different name when
   it isn't.** So `name`, `version`, `description`, `authors`, `license`,
   `repository` and `top-level-library` match `vipm.toml`. `labview` stays
   different from VIPM's `labview-version`, because it is a minimum and not one
   version.
6. **Dependencies stay in `[dependencies]` and named tables.**
   `[distribution]` does not get a second list.
7. **Dependency groups.** Every group, including `dev`, uses
   `[dependencies.<name>]`, the way uv uses PEP 735 groups (for example
   `ci`). Groups use the `[dependencies]` syntax. Slice S11 adds named
   groups; they are opt-in and `dev` has no special behavior.
8. **Paths are relative and explicit.** Every path in `lvpm.toml`, including
   `top-level-library` and a `.lvproj`, is relative to the folder that holds
   `lvpm.toml`, uses forward slashes, and must stay inside that folder. lvpm
   never picks a `.lvproj` on its own: the file is always named. A build spec
   is named with all three parts LabVIEW's `ExecuteBuildSpec` needs: the
   `.lvproj`, the target and the build spec name.
9. **The command stays `lvpm build`.** For a `ppl` package it runs the LabVIEW
   build spec and then packs the result, as `uv build` calls its backend and then
   ships the distribution.

```toml
[project]
name    = "@hexagon/motion-lib"
version = "2.1.0"
labview = ">=2021"

[distribution]
top-level-library = "src/Motion.lvlib"   # membership defines the payload
kinds        = ["source"]
vendor       = "Hexagon"
display-name = "Motion Library"
```

A `ppl` package names its build spec like this; the table's final key names
are fixed by the slice that adds PPLs:

```toml
[distribution.ppl]
project    = "Motion.lvproj"   # relative to lvpm.toml, always named
target     = "My Computer"
build-spec = "Motion PPL"
```

```toml
[dependencies.dev]                   # the group "dev"
jki_lib_caraya = "*"

[dependencies.ci]
hexagon_ci_tools = "*"
```

## Consequences

- S1 parses `[distribution]` and changes the `labview` parser from a plain
  version to a constraint. S1 accepts only `>=`, and `project.rs` hands the
  lock and venv code the lower bound, so they don't change. A plain `labview = "2025"` (the form in docs/usage.md)
  becomes an error that suggests `">=2025"`; since the 2026-11-23
  amendment (labview-package-manager/lvpm#44), a warning (see Status).
- `package.toml` inside a `.lvpkg` (S7a) reuses these key names.
- S11 changes the lockfile's per-package `dev = true` into a list of groups,
  before any lockfile is public.
- `lvpm launch` keeps taking the `.lvproj` as an argument.
- A `vipm.toml` and an `lvpm.toml` side by side share `[project]` and
  `[dependencies]`; VIPM's `[dev-dependencies]` converts to `[dependencies.dev]`.
  Only the LabVIEW key and the
  packaging table differ, and both differ on purpose.
