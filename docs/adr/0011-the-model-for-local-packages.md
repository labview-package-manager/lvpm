# 11. The model for local packages

Date: 2026-12-03

## Status

Proposed 2026-12-03. Settles #100, #101 and the open question of #98, and adds `cache prune` to #98. It
amends [ADR 4](0004-sources-first-wins-and-pinning.md) (where local packages
sit in the order, and decision 1's "versions of one name are never merged":
an import's versions merge with the winning source's, point 2) and [ADR 9](0009-the-public-defaults-are-one-source.md) (its
consequence that the cache hides the defaults). It rests on
[ADR 10](0010-the-lock-records-no-package-source.md): the lock records no
source, so no package row below carries one; the only lock write is the
`path:` entry in `[inputs] sources` (point 9).

## Context

Four kinds of local package exist, and each is handled by accident:

| Kind | Declared in | Ranks today |
| --- | --- | --- |
| A file imported with `lvpm cache add`, or a `.vipc`'s archives | nowhere: one machine's cache | first, as source `"cache"` (`LOCAL_RANK` in `index.rs`) |
| A per-user folder | `sources.local` | first, with the cache |
| A folder committed with the project | nowhere: `[sources]` refuses a path | not possible |
| A download | the index it came from | by that source |

On 2026-12-01 an import of `hse_lib_hse_framework` 1.10.0.5 hid the JKI
index's 1.10.0.192, because a name the cache lists hides every later source
(ADR 4, ADR 9), and nothing in `lvpm.toml` could get past it. First-source-wins
exists to protect names a project declares (dependency confusion, ADR 4). An
import is not declared anywhere. It is one machine's copy of a file.

## Decision

### Imports hide nothing and are never a source (#100)

1. **The cache is never a source.** It holds bytes by SHA-256 and a record of
   where each entry came from (`packages.source_ref`). It takes no rank.
2. **An import lists one version of a name, and hides nothing.** The versions
   a name can be locked at are those of the first declared source that lists
   it (ADR 4, ADR 9), plus the imported versions that source does not list.
   An import therefore adds a version; it never removes one and never changes
   which source wins. A name only imports list is taken from them.
3. **A declared source wins for a version both list.** `[sources]`,
   `sources.local`, a path source and the public defaults all count as
   declared. The lock holds the version and its SHA-256, and no source
   (ADR 10), so it works on every machine. `sync` still finds the bytes by
   SHA-256 in the cache first, so an import that matches downloads nothing.
   An import with other bytes than the declared source's is not used: the lock
   has the declared source's SHA-256.
4. **An import is locked only for a version no declared source lists** (an old
   version no index carries, a one-off file). `lvpm lock` then warns, naming
   the file the import came from (`source_ref`), that the version can be
   synced only on this machine. A lock built from an import-only version
   cannot be synced on a machine without that file, and `sync`'s error must
   say so: ADR 10's message (the package, version and SHA-256 and the sources
   asked) plus that this version may exist only as a file imported on the
   machine that locked it, and `lvpm cache add <file>` or a path source as the
   way out. The lock never records the path.
5. **The same version imported twice with different bytes:** the newer import
   (`added_at`) is the one used, and `lvpm lock` warns naming both files.
6. **A pin ignores imports** (`index = "..."`, ADR 4), as before.
7. **The error for a hidden version names the later source.** When the first
   source lacks the asked version and a later source lists it, the message
   says which source lists it and suggests `index = "<that source>"`. It does
   not suggest changing the version in `lvpm.toml`. When the later source is
   a public default (no `[sources]` name, ADR 4's pin rule), the message
   names it and does not suggest a pin.
8. **A private package that exists only as an import** can now see a higher
   version of its name listed by a public index next to it. An exact version
   in `lvpm.toml` and the lock's SHA-256 still hold it. A path source or
   `sources.local` is where private packages belong.

### A `[sources]` entry can be a folder inside the project (#101)

9. **`{ path = "<folder>" }` is a source kind.**

   ```toml
   [sources]
   vendored = { path = "Dependencies" }
   ```

   - `path` is relative to `lvpm.toml` and must resolve, after symlinks and
     junctions, to a folder inside the project. An absolute path, a path that
     leaves the project, or a file is refused when the sources are read (an
     absolute path and any `..` segment already when the manifest is read,
     even a `..` that stays inside), naming `sources.local` and
     `lvpm cache add`.
   - It lists the `.vip` and `.lvpkg` files directly in the folder.
     Subfolders and other files are ignored, as for `sources.local`.
   - It takes part in first-source-wins and can be pinned
     (`index = "vendored"`). Private names are what ADR 4 protects, and a
     committed folder holds them.
   - **Read live, never imported into the cache** (no entry is made; sync
     may keep a blob of an archive it read, point 14). `sync` reads each
     archive and checks its SHA-256 against the lock, as `sources.local` is
     read today. A missing folder fails naming it.
   - `[inputs] sources` records it as `path:<relative path>`, so a changed
     path makes the lock stale. A changed file does not; the SHA-256 at sync
     decides.
10. **Rank: path sources, then `sources.local`, then hosted `[sources]`, then
    the public defaults.** Path sources keep their file order among
    themselves, and the hosted entries keep theirs. Imports have no rank
    (point 1). This amends ADR 4's order and replaces the list in
    docs/usage.md (imports, `sources.local`, `[sources]`, defaults).
    Why path sources before `sources.local`: a per-user folder would
    otherwise hide the project's own `Dependencies/`, and the lock would differ
    between two clones of one commit. Why before hosted entries rather than at
    their file position: a path source is the same on every clone and a
    hosted feed is not, so the committed files outrank a feed whatever the
    order of the lines. A project that wants a hosted feed to win for a name
    pins the name to it.
    `sources.local` keeps its place ahead of hosted `[sources]`, as S13
    decided; this ADR does not reopen that.
11. **`lvpm import` (and `lvpm init --from`) extracts a `.vipc`'s archives.**
    It is the only thing that reads a `.vipc`. It installs nothing:
    - a `.vipc` with no archives writes `[dependencies]` only;
    - one with archives also extracts them into the `.vipc`'s own folder when
      that is inside the project, else `packages/` next to `lvpm.toml`
      (`--extract-to <dir>`, inside the project, overrides), and adds
      `[sources] <name> = { path = "<folder>" }`. `<name>` is the folder's
      name, made unique among `[sources]` keys, and never `defaults` or
      `min-age-days`.
    - A file already there with the same name and bytes is kept. With other
      bytes, import fails naming the file, before it writes anything.
    - Nothing goes into the cache. This replaces importing a `.vipc`'s
      archives into the cache.
12. **`lvpm cache add` never edits `lvpm.toml`.** It is a machine-level
    command that works outside a project. When the path is inside the current
    project it imports and prints the `[sources]` line to add.

### What "the cache holds" means (#98)

13. **The cache holds entries.** An entry is a `packages` row: name, version,
    SHA-256, kind (`imported`, stored as `source_kind = 'local-add-cache'`;
    `downloaded`, stored as `'remote'`: the model's names, the column keeps its
    values) and origin (`source_ref`: the file, the
    `.vipc!/…` label, or the URL). `cache list` shows entries. `cache remove`
    removes entries.
14. **Blobs are content, not entries.** A blob is bytes stored under their
    SHA-256, and may be referred to by several entries. `sync` also stores,
    through `Downloads::keep`, every locked archive it finds and checks (from
    a feed, a registry, `sources.local` or a path source). That blob has no
    row, because sync does not know a kind or an origin worth recording and a
    path source is read live (point 9), so no entry is made for it. Such a
    blob is only a copy of bytes whose SHA-256 the lock already vouches for.
    - `cache remove <name>[@<version>]` removes every entry of that name or
      version, of both kinds, and then each blob no entry refers to any more.
      So a downloaded package comes back by a fresh download, and a version
      imported and downloaded loses both entries.
    - A blob with no entry is never matched by name. `cache list` counts
      them on its last line ("and N archives held for sync, X MB") so the
      space is not hidden.
    - `lvpm cache prune` removes every blob no entry refers to, and prints
      the count and size it freed. It touches no entry, installed package,
      `lvpm.toml` or `lvpm.lock`. A pruned archive that a lock needs is
      fetched again by the next `sync`; one that exists only as an import has
      an entry and is not pruned. It is part of #98.
    - The blob of a removed entry is deleted whether sync or an import
      stored it, unless another entry still refers to that SHA-256. So a
      removed package is no longer found by SHA-256 either, and `sync`
      fetches it again from the sources.
15. **A removal the lock needs asks.** When the current project's `lvpm.lock`
    lists a removed name and version at the SHA-256 of a removed `imported`
    entry, and no `downloaded` entry holds that SHA-256, the removal asks
    (sync's question, #55); with no terminal it fails naming `--yes`. This is
    conservative: a declared source may well list that version, but `remove`
    reads no source to find out. Installed packages, `lvpm.toml`, `lvpm.lock`
    and the package indexes are untouched.

## Alternatives considered

- **B: the files stay where they are and `lvpm cache add` fills each
  machine's cache.** `lvpm.toml` names no folder, so the setup lives in a
  README or CI script. A file added to the folder needs `cache add` again on
  every machine. Private names are unprotected, since imports hide nothing.
  The `.vipc` stays a live part of the project. It stays what `cache add`
  is for: one-off files on one machine. Better only for running VIPM alongside
  and for sharing one copy across projects.
- **C: a `.vipc` as a `[sources]` entry.** It needs a `.vipc` reader at
  resolve time, and `lock --check` would have to compare the archives'
  SHA-256s because VIPM rewrites a `.vipc` whose archives did not change.
  lvpm's goal is to leave VIPM's files behind, and extraction makes each
  package a file the user can see.
- **Imports keep ranking first but record their path.** Dropped by ADR 10 (the
  lock holds no path) and by the 2026-12-01 failure.
- **Every blob gets a row.** It would make a path source's bytes appear in
  `cache list` although they are read live, and invent an origin for them.

## Consequences

- ADR 4's "where `sources.local` and imported cache packages sit is decided
  in S13" and ADR 9's "a name … the cache lists still hides both defaults" no
  longer hold for the cache; the order is point 10.
- `lvpm search --all` and `lvpm info` show imports next to the winning
  source's versions, not instead of them.
- docs/usage.md (Package sources, `lvpm import`, `lvpm init --from`,
  `lvpm cache add`) and docs/manifest.md (`[sources]`) change with the
  slices that implement this; the existing S13, s7c and slice 10 scenarios
  change as #100 and #101 say.
- An older lvpm refuses a manifest with a `path` source, naming `[sources]`,
  as for an `oci://` source in ADR 7.
