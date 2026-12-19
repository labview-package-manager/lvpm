# lvpm

## Issues and pull requests

Open issues and pull requests with the templates in `.github/`
(`ISSUE_TEMPLATE/` and `pull_request_template.md`), and fill in every section.
Branch from `main`, and open the PR into `main`.

Issue and PR numbers in older commits, and in `docs/` and `plans/`, are
ThatsTheEnd/lvpm's own.

Name the repository when you use `gh` in a clone of a fork, where it may pick
another one: `gh pr create -R labview-package-manager/lvpm --base main`.

## Architecture

lvpm is a Cargo workspace:

- `crates/lvpm-core/` holds the package management and does no terminal I/O.
- `src/` is the CLI over it, and `crates/lvpm-tui/` is the terminal UI over it.
- `crates/lvpm-testkit/` is test-only: fixture packages, a local feed and a
  recording event sink, shared by the CLI and TUI tests.
- `e2e/` checks lvpm against LabVIEW in NI's container images. Plain
  `cargo build` and `cargo test` skip it; `--workspace` includes it.

Two crates live in their own repositories in the organization, as git
dependencies pinned to a commit ([ADR 13](docs/adr/0013-shared-labview-crates-are-pinned-git-dependencies.md)):

- [lv-viserver](https://github.com/labview-package-manager/lv-viserver) is the
  VI Server wire protocol. lvpm-core pins it; core's `viserver.rs` re-exports
  it, and keeps finding and starting a LabVIEW.
- [lv-file-format](https://github.com/labview-package-manager/lv-file-format)
  reads LabVIEW's file formats. lv-viserver pins it, and the linker reads PTH0
  paths through it (by way of `lv_viserver::path`). `linkfix.rs` still has its
  own PTH0 code.

A change to either goes into its repository first. lvpm then bumps its
lv-viserver pin, and a lv-file-format change reaches lvpm through lv-viserver.

- Core operations live in `ops/`. Each takes an `OpEnv` and reports what it
  does as typed events (`events.rs`), which a front end words: the CLI in
  `render/`, the TUI in its own crate.
- Core errors (`errors.rs`) carry what went wrong as data and never name a
  command or flag.

Each module's `//!` comment says what it is for. The
[architecture map](docs/architecture-map.md) shows how the parts connect.

## Build and test

```bash
cargo test --workspace
```

Scenarios are in `tests/features/` and run in `tests/acceptance.rs`. Add a new feature file to `FEATURE_FILES` there, or it does not run. The environment variables that turn on the scenarios needing LabVIEW, the registry or an MSI are in [CONTRIBUTING.md](CONTRIBUTING.md#tests); leave them unset unless you mean to use them.

Don't add features to CHANGELOG.md: it is generated at release.

## Commit messages

Follow the Conventional Commit format and examples in `CONTRIBUTING.md`.
Include a concise body summarizing the change and its user-visible impact;
avoid repeating implementation details already clear from the diff. Add a
`BREAKING CHANGE:` footer when a change breaks compatibility.
