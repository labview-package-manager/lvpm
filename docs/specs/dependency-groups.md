<!-- spec-version: 1 -->
# Spec: Dependency groups (slice S11, #75)

> **Amended 2026-12-10 (labview-package-manager/lvpm#145):** Every group,
> including `dev`, is ordinary and uses `[dependencies.<name>]`. No group is
> implicit, and lvpm has no dev-specific flags. `[dependency-groups]` and
> `[dev-dependencies]` are rejected in lvpm manifests; VIPM's
> `[dev-dependencies]` still converts to `[dependencies.dev]`.

## Intent Description

CI needs tooling a developer machine does not, and the other way round, and
both should come from one `lvpm.lock`. A project names such sets as
dependency groups: `[dependencies.<name>]` tables, including the group
named `dev` (the same model as uv's PEP 735 groups).

`lvpm sync` installs `[dependencies]`; `--group <name>` adds explicitly
defined groups. Every group is opt-in. What the selected groups do not need
is not installed, and is taken out when it is. `lvpm add/remove --group
<name>` edit a group's table.

## Architecture Specification

- **Manifest (`project.rs`).** `Project` stores every named group in file
  order, parsed with the same dependency validation and GitHub uniqueness
  checks as `[dependencies]`. Group names are case-sensitive; `dev` is not
  reserved or implicitly defined. `[dependency-groups]` and
  `[dev-dependencies]` are rejected with migration guidance.
- **Lockfile (`lockfile.rs`).** `FORMAT_VERSION` = 4. Each locked package has
  sorted `groups: Vec<String>`, omitted when empty: the groups through which
  alone the package is needed. Empty means `[dependencies]` needs it.
  `Inputs.groups` maps each group to its `name → constraint` map. Previous
  formats cannot represent the generic input model and are unreadable.
- **Lock (`ops/lock.rs`).** One resolution over every table, as now. A
  package's `groups` is the set of non-main tables from whose entries it is
  reachable, empty when `[dependencies]` reaches it. `constraint_updates`
  covers group tables.
- **Sync (`ops/sync.rs`).** Selection contains named groups only. A package
  is wanted when `[dependencies]` needs it or one of its groups is selected.
  An unselected installed package is removed with a reason naming its groups.
  An undefined `--group` fails before anything is done, naming the defined
  groups.
- **Selection.** One `Selection { groups, without, only, keep_listed }`
  decides what a sync wants. A plain sync selects `[dependencies]` only.
  `add/remove` sync the main table and the explicitly edited group, while
  keeping any package the new lock still lists.
- **Group names.** `[A-Za-z0-9_-]+`, checked in one place and used by the
  manifest reader and the CLI. Every name, including `dev`, is known only
  when its table is defined. Group names are case-sensitive.
- **JSON.** `ManifestEdited` identifies an optional `group`; no dev-specific
  field remains.
- **Edit (`manifest_edit.rs`, `ops/add_remove.rs`, `ops/uninstall.rs`).**
  `DependencyTable` gains `Group(String)`, header `[dependencies.<name>]`,
  created when missing. The "package is in another table" hint and
  `UninstalledStillListed` name the group's flag (`--group ci`).
- **CLI (`src/main.rs`, `src/render/`).** `--group <name>` (repeatable) on
  sync and project add/remove. `--with`, `--without` and `--only` use the
  same generic group model. The special `--dev` and `--no-dev` flags are
  removed.
- **Docs.** ADR 1 stands. Update build-slices.md S11 and the manifest.md
  note and "Named dependency groups" section to this syntax; usage.md gets
  the flags.
- **Out of scope:** `--only-group`, `--all-groups`,
  a configurable default group set, groups on a global `lvpm install`.
  (include-groups was out of scope here too; it shipped in
  labview-package-manager/lvpm#68.)

## Acceptance Criteria

1. `lvpm sync --group ci` installs the `ci` group's packages; `lvpm sync`
   alone does not install them and removes them when installed. (#75 AC1)
2. A package that `[dependencies]` and `ci` both need is installed by every
   `sync`, with and without `--group ci`, and with any other group selection.
3. Adding, removing, or changing to an excluding constraint an entry in a
   group makes `lvpm lock --check` report the lock stale, naming the entry
   and `[dependencies.<name>]`. (#75 AC3)
4. `[dependency-groups]` and `[dev-dependencies]` in an lvpm manifest fail
   with migration guidance; `[dependencies.dev]` is an ordinary group.
5. The lock records generic groups and writes format 4.
6. `lvpm add pkg --group ci` writes `pkg` under `[dependencies.ci]`,
   creating the table; `lvpm remove pkg --group ci` removes it.
7. `lvpm lock` writes `groups = ["ci", "dev"]` for a package that only `ci`
   and `dev` reach, and no `groups` for one `[dependencies]` reaches.
8. `lvpm sync --group nope` fails naming `nope` and changes nothing.
9. A prior-format `lvpm.lock` is reported unreadable, and `lvpm lock` rewrites it as format 4.
10. `lvpm add/remove` install main + the edited group and remove no
    package the new lock still lists.
11. `--json` events identify a group when one is edited; removal reasons
    remain (`groups_only`, with a separate
    `groups` list).

## Glossary

| Term | Definition | Status | Source |
|------|------------|--------|--------|
| group | A named table of dependencies a project needs only sometimes; every group uses `[dependencies.<name>]` | `verified` | issue #145 |
| main | `[dependencies]`; always installed; not a group | `verified` | ADR 1 |
| selected groups | Explicitly selected groups, including `dev` only when it is defined and selected | `verified` | issue #145 |

## Ambiguity Log

| Decision | Classification | Resolved By | Rationale / Answer |
|----------|---------------|-------------|-------------------|
| Is `dev` a special group | `resolved` | user | No; every group is ordinary and must be explicitly defined and selected |
| Manifest group syntax | `resolved` | user | Every group uses `[dependencies.<name>]`; legacy `[dependency-groups]` and `[dev-dependencies]` are rejected |
| Lock field name/shape | `resolved` | implementation | Generic `groups = [..]` inputs, format 4 |
| Which groups add/remove sync | `resolved` | implementation | Main dependencies and the explicitly edited group; keep packages that the new lock still lists |
| Unknown `--group` on sync | `inferable` | inference | uv errors; silently ignoring a typo would skip tooling in CI |
| Group name characters | `inferable` | inference | A dot or quote in a header makes a different TOML table; bare-key set is the safe subset |
| `--json` event shape | `resolved` | implementation | The event records an optional group; there is no dev-specific field |
| Group names | `verified` | implementation | TOML group keys are case-sensitive; `dev` is not reserved |
| Package reached by both dev and ci, not main | `verified` | implementation | Wanted when any of its groups is selected |
| Empty group table | `inferable` | inference | Valid, defines the group; `--group` on it is no error |
| Same package in a group and main with different constraints | `verified` | implementation | All table constraints go to the solver |
| `lock --upgrade-package` rewrites group constraints | `inferable` | inference | `constraint_updates` already covers every table it knows; plain `--upgrade` never rewrites the manifest (build, 2026-11-01) |
| Groups on global `install` / venv-less install | `inferable` | inference | Issue scopes groups to sync/add/remove; out of scope |
| Prior lock compatibility | `verified` | implementation | Formats before 4 are unreadable because their inputs encode special dev semantics |
| Completeness sweep, group entity: create (add/manifest), read (sync/lock), update (lock --upgrade), delete (remove, hand edit → stale) | `inferable` | inference | All covered by AC 1, 3, 6; auth/audit n/a (local CLI); errors AC 4, 8 |

## Consistency Gate
- [x] Intent is unambiguous
- [x] Every behavior/goal maps to an acceptance criterion
- [x] Architecture constrains without over-engineering
- [x] Terminology consistent across artifacts
- [x] No contradictions between artifacts
- [x] Every gap/ambiguity finding is logged — inferable with rationale or resolved by human
