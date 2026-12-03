# Proposed edits to #106, #100, #101 and #98

For the user to apply by hand. They follow
[ADR 10](../docs/adr/0010-the-lock-records-no-package-source.md) and
[ADR 11](../docs/adr/0011-the-model-for-local-packages.md). Nothing here has
been posted. Order of work: #106, #100, #101, #98.

## Fixes that apply to more than one issue

- The ADR a slice writes: #100 and #101 say "ADR 0010". It is now ADR 0010
  (#106: the lock) and ADR 0011 (the local-package model). #106, #100 and #101
  are all closed by these two ADRs being accepted; the slices implement them.
- "The lock records X" disappears from #100 and #101 (#106). A scenario that
  asserts `lvpm.lock takes … from "<x>"` asserts only `lvpm.lock takes "alpha"
  2.0`, plus, where the source matters, what `sync` or `lock` read.

## #106 — lvpm.lock does not record where a package came from

| Where | Now | Change to |
| --- | --- | --- |
| Proposal, OCI | "sync asks each `oci://` entry in `[sources]`, in file order, for the name at that digest" | "sync fetches it by that digest from the registry the name's `index` pin names (`[inputs] index`), as ADR 7 says: an OCI source is asked only for names pinned to it." Contradicts ADR 7 as written. |
| Proposal, Community index | "sync asks the community indexes" | "sync asks the `github:` sources in `[sources]`, in order, or the pinned one (ADR 8)". |
| Proposal, Keeping locked packages | "`[inputs]` makes the lock stale, and the affected packages are locked fresh" | Add: "a relock that is stale for another reason consults the previous lock's `[inputs] github` and `[inputs] index` per package, because `kept_of`, `from_same_repo`, `from_pinned_feed` and `moved_tag` can no longer read `source`" (ADR 10, point 7). |
| Proposal, Reading a v2 lock | "`lock --check` reports it as outdated" | Add: "`sync --locked` and `--frozen` still accept a v2 lock that is otherwise current. Today `format_is_outdated` (`version < FORMAT_VERSION`) is the first rule of `staleness()` and the only rule of `--frozen`, so it is split: `format_is_unreadable` (`version < 2`) for sync, `format_is_outdated` (`version < 3`) for `lock --check` and `lock`." |
| Today, table | "`Source::answers_for`" is listed for OCI | Right symbol (`ops/sync.rs`). Also list `moved_tag`: the table has three uses, there are four. `answers_for` also keeps feeds from answering for OCI and community-index rows; ADR 10 point 5 says what replaces it. |
| Today, "For an ordinary feed package, `sync` doesn't use it" | | Not quite: `answers_for` reads `source` to pick which sources are asked. |
| Today, the list of values | a feed's index URL, `https://github.com/<repo>`, `oci://`, `local` | Add `github-index:<owner>/<repo>` (ADR 8, point 6). It is the fifth value. `cache` is not a lock value (see #100, error 1). |
| Today, `source` matters in three places | "a community-index package is fetched only from the index the lock names" | Confirm against the code: `from_same_repo` compares `github-index:` rows, and `moved_tag` is a fourth use. List both. |
| Open question 1 | "Does `sync` name the sources it asked?" | Answered: yes (ADR 10, point 9). |
| Open question 2 | marker of the kind of source | Answered: no (ADR 10, point 1). |
| Open question 3 | SBOM URL | Answered: the SBOM leaves the URL out (ADR 10, point 8). `crates/lvpm-core/src/sbom.rs` is in `integration/fork` but no `lvpm sbom` command calls it, but `lvpm build` writes it as `bom.cdx.json`. #106 changes `sbom.rs` (see Done when). |
| Done when | "docs/usage.md and docs/manifest.md describe lock format 3" | Add: "`sbom.rs` no longer reads `LockedPackage.source` (line 117, `component()`): components carry no `distribution` external reference, and the test `a_local_package_gives_its_source_verbatim` and the fixture at line 213 change with it. `lvpm build` and application builds stop writing component external references into `bom.cdx.json`; their `LockedPackage` fixtures (`ops/build.rs:331`, `ops/build_app.rs:519`) lose `source`." Also: "`LOCAL_SOURCE`, `source_of`, `entry_source` and `github_lock_source` are removed, and the fixtures that build a `LockedPackage` lose `source`." |
| Effect on other slices, #100 | "drop … 'an import that is gone fails naming its path'" | The sync failure still names the package, version, SHA-256 and sources asked, and suggests `lvpm cache add <file>` or a path source; it cannot name a path, and it says the version may exist only as a file imported on the machine that locked it (ADR 11, point 4). `lvpm lock` names the import's file at lock time instead (ADR 11, point 4). |

Add a scenario:

```gherkin
  Scenario: sync --locked accepts a v2 lock, lock --check does not
    Given an lvpm.lock of format 2 that is otherwise current
    When I run "lvpm sync --locked --prefix dest"
    Then the command succeeds
    When I run "lvpm lock --check"
    Then the command fails saying the lock is format 2 and naming "lvpm lock"
```

## #100 — rename and rewrite

New title: "An import hides no other source and is never a source". The old title
says the import's source is the file it came from, which ADR 10 removes.

Errors in the current text:

1. "`lvpm.lock` records `"cache"`" is wrong. The lock records `local`: an
   imported entry's `url` is `cache:<sha256>`, and `source_of` (`index.rs`)
   turns any local url into `LOCAL_SOURCE`. (`"cache"` is `CACHE_SOURCE`, the
   in-memory `Entry.source`, which is never written to the lock.)
2. The table's "Source recorded in lvpm.lock" column is removed (ADR 10). Its
   row for `sources.local` says "the folder (unchanged)": the lock stores the
   literal `local`, not the folder.
3. "lvpm.lock records the declared source", "lvpm.lock records its path" and
   "the import's path is recorded" are all removed.
4. "ADR 0010 amends ADR 4 and ADR 9": it is ADR 0011.
5. "While the cache ranks first (ADR 4)": ADR 4 left the place to S13; the code
   is `LOCAL_RANK`. Say "S13".

Replace the table with:

| Kind | Declared in | Ranking |
| --- | --- | --- |
| Hosted index, OCI registry, community index | `[sources]` | first-source-wins, file order; OCI explicit (ADR 7) |
| Folder inside the project (`lvpm import` extracts a `.vipc`'s archives into one) | `[sources]` as `{ path = "…" }` (#101) | first-source-wins, ahead of `sources.local` (ADR 11) |
| Per-user folder | `sources.local` | first-source-wins, ahead of `[sources]` (unchanged) |
| Imported file (`lvpm cache add`) | nowhere: one machine's cache | **no rank; adds a version, hides nothing** |
| Download | the index it came from | by the source it came from (its declared rank) |

Replace "This slice" with:

- The cache is never a source.
- An import lists one version and hides nothing. The versions a name can be
  locked at are the first declared source's, plus imported versions it does
  not list.
- A declared source wins for a version both list. `lvpm.lock` holds the
  version and SHA-256 and no source. Sync finds the imported bytes by SHA-256 and
  downloads nothing.
- An import is locked only for a version no declared source lists. `lvpm lock`
  warns, naming the file; `sync` on another machine fails with ADR 10's
  message and suggests `lvpm cache add <file>` or a path source.
- A pin ignores imports.
- The error for a hidden version names the later source and `index = "<name>"`.

Scenario changes (`lvpm.lock takes … from …` becomes `lvpm.lock takes …`):

- "lvpm.lock records the imported file": delete it. Replace with "an import no
  source lists is locked with a warning naming its file": `lvpm lock`
  succeeds, `lvpm.lock` has "alpha" 3.0 and no `source`, and the output names
  `C:/pkgs/alpha-3.0.vip`.
- "a version only a source lists…", "the public indexes are not hidden…",
  "an imported version newer than every source…", and "a version an import
  and a source both list…": drop `from "<…>"` from the Then lines. In the
  last, keep "no archive was downloaded".
- "an import that is gone from cache and disk fails naming its path": the
  lock holds no path. It now says: `sync` fails naming "alpha" 1.0 and its
  SHA-256, says the sources asked, says the version may exist only as a file imported on the machine that locked it, and suggests `lvpm cache add <file>` or a path source. Drop
  "naming C:/pkgs/alpha-1.0.vip".
- "a local folder still hides a later source": unchanged.
- Add: "the failure for a public later source names it and suggests no pin".

Open questions, answered:

- Locks that record `local`: ADR 10 reads and rewrites any v2 lock with
  `lvpm lock`. No `lock --upgrade` needed.
- The same version imported twice: the newer import (`added_at`) is used and
  `lvpm lock` warns naming both files. The path is not recorded.
- A pin to the public indexes: out of scope, and the error does not suggest a
  pin when the later source is a public default.

Done when: "ADR 0011 amends ADR 4 and ADR 9 …" and "ADR 0010 is accepted".

## #101 — rename and rewrite

Errors in the current text:

1. "lvpm.lock records the source's name": wrong today and after #106. Today the
   lock records the feed's index URL, not the name; after #106 it records
   nothing. Remove the sentence. A clone syncs with no setup because the
   folder is in the project, not because of a name in the lock.
2. The scenarios that assert `takes "alpha" 1.0 from "vendored"` assert instead
   what `lvpm lock` read: use "Then the command succeeds and lvpm.lock takes
   "alpha" 1.0", and "the output says "alpha" came from "vendored"" if the
   lock output reports it. Name the Then line you keep.
3. In alternative B's table, delete "lvpm.lock | … so the lock differs per
   machine" and the sentence "its per-machine lock paths": #106 removes the
   cause. Keep "Private names: unprotected" as B's reason.
4. "Builds on #100, whose ADR 0010": the model is ADR 0011.
5. The "[sources]" entry that today "takes only http(s):// index folders and
   oci:// registries": add `github:` (ADR 8) and `{ path = … }` (this change); it takes four kinds, not two.
6. "Read live, never cached … `fetch.rs`": confirm the file. `Downloads::keep`
   (`ops/session.rs`, called from `ops/sync.rs`) stores the bytes a sync read
   from any source, a live-read folder included, as a blob with no entry. The
   scenario "the cache holds no alpha" is true only because it means no entry
   (ADR 11, point 14). Say "the cache holds no entry for alpha".

Open questions, answered:

- Rank: path sources first in file order, then `sources.local`, then hosted
  `[sources]` in file order, then the public defaults (ADR 11, point 10). This
  is the proposal, with the reason added: a per-user folder must not hide the
  project's own `Dependencies/`.
- The source name `lvpm import` writes: the folder's name, made unique, never
  `defaults` or `min-age-days`.
- Subfolders: not listed.

Add to "Done when" and the scenarios:

- `[inputs] sources` records a path source as `path:<relative path>`, so
  changing a path makes the lock stale and changing a file does not:

```gherkin
  Scenario: changing a path source's folder makes the lock stale
    Given lvpm.lock was made with vendored = { path = "deps" }
    When lvpm.toml names vendored = { path = "vendor" }
    And I run "lvpm lock --check"
    Then the command fails saying the sources changed

  Scenario: a path source that sits behind a link out of the project is refused
    Given "deps" is a junction to a folder outside the project
    When I run "lvpm lock"
    Then the command fails naming "sources.local" and "lvpm cache add"
    # the manifest read refuses it, so any command that reads lvpm.toml does
```

- A path source is ranked ahead of `sources.local`:

```gherkin
  Scenario: the project's folder beats a per-user folder
    Given sources.local holds "alpha" 9.0
    And the project folder "deps" holds "alpha" 1.0 as the path source "vendored"
    And the project depends on "alpha" "*"
    When I run "lvpm lock"
    Then lvpm.lock takes "alpha" 1.0
```

## #98 — lvpm cache list and cache remove

Errors in the current text:

1. "While the cache ranks first (ADR 4), it also hides every other source's
   versions": #100 removes both. Rewrite as "Until #100, …" or drop it.
2. "`lvpm search --all` … shows no downloads": confirm; it does not matter
   to the design.
3. "the cache stores content once per SHA-256" is only half the model. A blob
   with no entry exists (sync's `downloads.keep`). `list` and `remove` are
   defined over entries (ADR 11, points 13 to 15).

Add to "Proposal: `lvpm cache list`":

- The last line also counts the archives held with no entry: "and 4 archives
  held for sync, 12 MB". `--json` gives it as a final event.

Change in "Proposal: `lvpm cache remove`":

- "The archive's bytes are deleted only when no other entry refers to them":
  also "and a blob sync stored under that SHA-256 goes with it, unless another
  entry still refers to that SHA-256, so a removed package is not found by
  SHA-256 either."
- Blobs with no entry are never matched by name. `lvpm cache prune` removes
  them (below).
- "A version the current project's lock can get only from the cache": define
  it as: `lvpm.lock` lists the removed name and version at the SHA-256 of a
  removed imported entry, and no downloaded entry holds that SHA-256. It is
  conservative: `remove` reads no source.
- "the output says which kind each removed entry was": keep.

Scenario changes: none of the existing ones change meaning. Add:

```gherkin
  Scenario: removing a downloaded package also drops the copy sync kept
    Given "alpha" 2.0 was downloaded and later read by "lvpm sync" from "first"
    When I run "lvpm cache remove alpha"
    Then the cache holds no archive with the SHA-256 of "alpha" 2.0

  Scenario: list counts archives that have no entry
    Given sync kept the archive of "beta" 1.0 from a path source
    When I run "lvpm cache list"
    Then the output has no line for "beta"
    And the last line counts 1 archive held for sync
```

Add "Proposal: `lvpm cache prune`" (decided by the user 2026-12-03, ADR 11
point 14):

- Removes every archive no entry refers to, and prints the count and size
  freed. Entries, installed packages, `lvpm.toml` and `lvpm.lock` are not
  touched. A pruned archive a lock needs is fetched by the next `sync`.
- `--json` gives the same as a final event.
- `lvpm cache list` shows the count it would free (above).

```gherkin
  Scenario: prune removes archives no entry refers to
    Given sync kept the archive of "beta" 1.0 from a path source
    And "alpha" 1.0 was imported with "lvpm cache add"
    When I run "lvpm cache prune"
    Then the output says it removed 1 archive
    And the cache holds no archive with the SHA-256 of "beta" 1.0
    And "lvpm cache list" still shows "alpha" 1.0

  Scenario: prune on a cache with nothing to remove
    Given every archive in the cache has an entry
    When I run "lvpm cache prune"
    Then the output says it removed 0 archives
    And the command succeeds
```

Open question, answered: no narrowing by kind or origin in this slice, as
proposed.
