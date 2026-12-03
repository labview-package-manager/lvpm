# 10. lvpm.lock records no package source (format version 3)

Date: 2026-12-03

## Status

Proposed 2026-12-03. Settles #106. Amends
[ADR 8](0008-community-index-sources-take-part-in-first-source-wins.md)
decision 6 (the `github-index:` lock string) and
[ADR 7](0007-oci-sources-are-explicit.md) decision 3 (the lock records the
OCI source). [ADR 11](0011-the-model-for-local-packages.md) builds on it.

## Context

Every `[[package]]` in `lvpm.lock` has a required `source`
(`LockedPackage.source`): a feed's index URL, `https://github.com/<repo>`, an
`oci://` URL, `github-index:<owner>/<repo>`, or `local`. A package is
identified by its name, version and SHA-256. Where the bytes came from is
configuration, and configuration lives in `lvpm.toml`. A recorded source goes
stale when a feed moves or a mirror is used, and `local` names
nothing another machine can use. A lock should be the same on every machine.

Today `source` is used in four places:

| Use | Where |
| --- | --- |
| An OCI package is fetched by its locked digest from the registry the lock names | `LockedPackage::oci_reference` |
| `lock` keeps a locked package only while it still comes from the pinned feed, the same GitHub repo or the same community index | the `from_pinned_feed` closure and `from_same_repo` in `ops/lock.rs` |
| A tag that moved is found by comparing the locked row's source with the entry's | `moved_tag` in `ops/lock.rs` |
| `sync` decides which source may hold a locked package | `Source::answers_for` in `ops/sync.rs` |

For an ordinary feed package `sync` asks every source and keeps the archive
whose SHA-256 matches, but `answers_for` still reads `source` to exclude some
sources: an OCI row is asked only of the registry the lock names, a community
index row only of that index, and a feed row never of a community index. `[inputs]` (`sources`, `defaults`,
`github`, `index`) already records what the manifest said, makes a lock stale
when it changes, and stays.

## Decision

1. **`[[package]]` has no `source`. The lock format is `version = 3`.** The
   other keys are unchanged: `name`, `version`, `sha256`, `md5`, `digest`
   (OCI only), `requires`, `groups`, the attestation keys. No marker of the
   kind of source (`oci`, `index`) replaces it: the digest and the SHA-256
   are enough.

2. **A v2 lock is read, and its `source` is ignored.** `lvpm lock` and a plain
   `lvpm sync` write it again as v3. The archives are the same, so the rows
   are kept and nothing is fetched that the cache already holds. A v1 lock is
   still refused: its `dev = true` marker means something else.

3. **Staleness for `lock --check` differs from the tolerance of `sync`.**
   Today `format_is_outdated()` (`version < FORMAT_VERSION`) is the first rule
   of `staleness()` and the only rule of `sync --frozen`, so raising
   `FORMAT_VERSION` to 3 would make every v2 lock unusable by `--locked` and
   `--frozen`. The two questions are split in `lockfile.rs`:
   - `format_is_outdated()` (`version < 3`) stays in `staleness()`. So
     `lvpm lock --check` reports a v2 lock as outdated, naming the format,
     and `lvpm lock` and a plain `lvpm sync` (which relock a stale lock)
     rewrite it.
   - A new `format_is_unreadable()` (`version < 2`) replaces
     `format_is_outdated()` in `sync --frozen`, and in `sync --locked` it
     replaces the format rule of `staleness()`. Both install from a v2 lock.
     `sync --locked` is the default on a headless machine, so a CI job on a
     newer lvpm keeps working with the lock a teammate committed under an
     older one.
   - `--locked` still applies the manifest rules of `staleness()` to a v2
     lock (`labview`, `[inputs]`, dependencies). Only the format rule is
     relaxed.

   The cost: a pipeline that runs `lvpm lock --check` after upgrading lvpm
   fails until someone runs `lvpm lock` and commits. That is what a format
   change means, and the message names the command.

4. **OCI: a package with a `digest` is fetched by that digest from the
   registry its pin names.** The pin is `[inputs] index` (the name's
   `index = "<source>"`), resolved in `[sources]`; this is ADR 7. An OCI
   source is explicit and is asked only for the names pinned to it. Sync does
   not ask each `oci://` entry in file order: that sends requests to
   registries no dependency names and, on ghcr.io, turns a `403` for a
   repository that is not there into a failure of an unrelated source. A
   locked row with a `digest` and no pin in the manifest cannot be current,
   because removing a pin makes the lock stale; `sync --frozen`, which checks
   no input, fails naming the package and says the manifest has no pin for
   it. A package is never asked for by tag. `LockedPackage::oci_reference`
   takes the pinned feed's URL as an argument instead of reading
   `self.source`.

5. **A community index package is asked of the `github:` sources in
   `[sources]`, in order** (ADR 8: one request per name, a `404` means not
   listed), or of the one it is pinned to. The lock's `sha256` is the check,
   and the index entry's own pin (the release URL and its SHA-256) is checked
   as before. No `github-index:` string is written.
   `Source::answers_for` loses its `locked.source` tests and asks the
   manifest instead: `Oci` answers a row with a `digest` only for the source
   the name's pin names; `Index` answers any row not pinned elsewhere and not
   a GitHub dependency; a feed or folder answers any row with no `digest` and
   no `github` line, and, for a name with an `index` pin, only the pinned
   source (ADR 4, decision 2). A feed is now also asked for a row that came
   from a community index; that is the one widening, and the SHA-256 decides. The SHA-256 check decides what a wider question finds.

6. **A GitHub dependency needs nothing recorded.** Its repo is in
   `lvpm.toml` and in `[inputs] github`.

7. **What `lock` keeps from the previous lock, without a `source`.** The
   three users of `source` consult the previous lock's `[inputs]` instead,
   which hold the same facts by name:
   - `kept_of` / `from_same_repo`: a GitHub entry keeps a locked package only
     if `previous.inputs.github[name]` equals the entry's repo (case-blind).
     A community index entry keeps it only if the locked `sha256` equals the
     SHA-256 the index entry pins. Any other entry keeps it as today.
   - the `from_pinned_feed` closure: a pinned name keeps its locked package only if
     `previous.inputs.source_pins[name]` (the `[inputs] index` table) names the same source as the
     manifest's pin now. A name that was not pinned before and is now is
     locked fresh.
     shortcut: the pin is compared by its name, not by the URL behind it, so
     a pin whose source URL was edited keeps the locked bytes; the SHA-256
     still decides at sync. Compare the URL here when that bites.
   - `moved_tag`: a locked row with a `digest`, whose name was pinned to the
     same source in the previous lock and whose digest differs from the
     entry's, is a tag that moved. A row under another pin, or none, is a
     package that changed source, as before.
   - `index::oci_reference(entry)` reads the entry's `url`, not the lock, and
     does not change.

8. **The SBOM leaves each package's URL out.** It takes name, version and
   hashes from the lock. A URL taken from the sources when the SBOM is made
   would differ between machines and between days, and the SBOM would claim a
   provenance the lock does not hold. `crates/lvpm-core/src/sbom.rs` is in
   `integration/fork` and reads `LockedPackage.source` into each component's
   `distribution` external reference (`component()`); its tests build a
   `LockedPackage` with a `source` and assert `local` is given verbatim. #106
   changes it: no `external_references`, and that test goes. `lvpm build` and
   an application build write it as `bom.cdx.json` (`ops/build.rs`,
   `ops/build_app.rs`), so the change reaches users on the next build.
   No `lvpm sbom` command calls it.

9. **`sync` names the sources it asked** when no archive with the locked
   SHA-256 is found, as it does today: the package, version, SHA-256 and the
   sources tried, then the `lvpm cache add <file>` or path-source hint.

## Consequences

- A lock is the same on every machine. `LOCAL_SOURCE`, `source_of`,
  `entry_source` and `github_lock_source` go away. Fixtures and tests that
  build a `LockedPackage` lose that field.
- **Downgrade.** An older lvpm requires `source` and cannot read a v3 lock.
  `lvpm lock` on the older lvpm writes v2 again. A team moves together, as it
  did for ADR 7.
- ADR 8's "changing the string later needs a new format version" is spent: v3
  removes the string.
- A package that no source lists any more cannot say where it came from. The
  error names the sources that were asked (point 9).
- `sbom.rs` loses the URL it took from `source` (point 8): `bom.cdx.json`
  no longer carries a `distribution` reference, and README.md's description
  of it ("an SBOM of the locked packages") stays true.
- docs/usage.md (Lock format, Out of date) and docs/manifest.md describe
  format 3 in the slice that implements it.
