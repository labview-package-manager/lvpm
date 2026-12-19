# 13. Shared LabVIEW crates are git dependencies, pinned to a commit

Date: 2026-12-19

## Status

Proposed 2026-12-19. Part of labview-package-manager/lvpm#177.

## Context

Two pieces of lvpm are useful outside it:

- **The VI Server client.** It was `crates/lvpm-core/src/viserver.rs`, a TCP
  protocol that needs only a port and a path. labview-mcp reaches LabVIEW over
  the same protocol, and G-CLI (#37) could use it.
- **LabVIEW's file formats.**
  [lv-file-format](https://github.com/labview-package-manager/lv-file-format)
  reads RSRC containers, link tables, VCTP type descriptors and flattened paths
  (PTH0, PTH1, PTH2). It started in lvlint and now has its own repository in
  this organization. lvlint depends on it (lvlint's ADR 0052).

lvpm had its own PTH0 codec in `linker.rs`, and the VI Server client used it as
well. Moving the client out of the core meant it could no longer use a codec
that lives there. Copying the codec would give the organization three of them.

Neither crate is on crates.io.

## Decision

1. **The VI Server client is its own repository,
   [lv-viserver](https://github.com/labview-package-manager/lv-viserver).**
   It holds the wire protocol and its byte-for-byte tests. lvpm-core's
   `viserver.rs` re-exports it, and keeps what needs a LabVIEW installation:
   which port its `LabVIEW.ini` names, whether VI Server is on, and starting
   the IDE.
2. **PTH0 is read and written through lv-file-format's `Pth`.**
   `lv_viserver::path` gives a record its meaning for lvpm (`LinkPath`:
   symbolic roots, a relative path's up steps, a drive letter's colon).
   lvpm-core's linker re-exports it. Neither the VI Server client nor the
   linker writes or parses PTH0 bytes itself. `linkfix.rs` keeps its own
   codec for now (see Consequences).
3. **Both are git dependencies pinned with `rev`.** lvpm-core pins lv-viserver,
   and lv-viserver pins lv-file-format, with `default-features = false` (no
   `md5`).
4. **Changes go to the crate's repository first.** A protocol or format change,
   with its capture or fixture, goes into lv-viserver or lv-file-format. lvpm
   then bumps its pin. lvpm doesn't work around either crate with a local fix.
   The protocol document, `docs/vi-server-protocol.md`, stays in lvpm for now,
   and lv-viserver links to it.

## Consequences

- `Pth` is stricter than lvpm's old reader. A PTH0 kind above 3 is an error,
  where lvpm used to keep it as `Kind::Other`. So is a component count that
  doesn't fill the record. The linker reports such a record as unreadable.
  Kind 3 (UNC) is still `Kind::Other(3)`.
- A change to the protocol takes two pull requests: one in lv-viserver, then a
  pin bump in lvpm. lvpm's CI tests the crate only as lvpm uses it. The crate's
  own unit tests run in its own CI.
- Dependabot proposes moving each pin to the newest commit in the weekly cargo
  group. Such a bump is reviewed like any other dependency update.
- A build needs to reach github.com to fetch the crates, just as it needs
  crates.io. `cargo about` reads their licenses like any other dependency's:
  lv-viserver is MIT or Apache-2.0, and lv-file-format is MIT.
- `linkfix.rs` still has its own PTH0 code, and the rest of `linker.rs`
  overlaps with lv-file-format's RSRC and link readers. Moving those is a later
  decision: linkfix writes files, and lv-file-format's roadmap asks for
  evidence before a layout is edited.
- If either crate is published to crates.io, its pin becomes a version
  requirement.
