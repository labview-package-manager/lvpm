# Contributing

Thanks for contributing to lvpm. We welcome fixes, improvements, and experiments that keep the project reliable and easy to use.

## Development setup

This project is primarily Rust-based, and Windows contributors may also need the C++ build toolchain for native dependencies or tooling.

### Rust

Install Rust via winget or rustup and make sure `cargo` and `rustc` are available on your PATH:

```powershell
winget install -e --id Rustlang.Rustup
cargo --version
cargo test
```

### VS Code

Install the Rust Analyzer extension for code completion, diagnostics, and
hover documentation for the Rust standard library:

```powershell
code --install-extension rust-lang.rust-analyzer
rustup component add rust-src
```

You can also install `rust-lang.rust-analyzer` from the Extensions view in VS
Code. Reload VS Code after installing the extension and `rust-src`.

### Windows C++ build tools

Install the Visual Studio Build Tools bootstrapper, then open the Visual Studio Installer and install the Desktop development with C++ workload (this is the step that actually provides `link.exe` for Rust's MSVC target):

```powershell
winget install -e --id Microsoft.VisualStudio.BuildTools
```

After the bootstrap finishes:

1. Open Visual Studio Installer.
2. Modify the Build Tools installation.
3. Select Desktop development with C++.
4. Ensure MSVC v143 build tools and the Windows 10/11 SDK are included.
5. Apply the changes and then open a Developer Command Prompt or Developer PowerShell before building.

This is required for the default `x86_64-pc-windows-msvc` Rust target; the bootstrap alone does not install the actual linker toolchain.

## Tests

`cargo test --workspace` runs the unit tests and the integration tests in `tests/`.
`tests/venv.rs` drives the venv workflow end to end through the lvpm binary
(create, install, the manifest, uninstall, groups, the launch check,
shadowing, import, the log) without LabVIEW: a debug build of lvpm takes
`LVPM_FAKE_LABVIEW=<version>,<bitness>,<dir>` as the one LabVIEW installed,
and each test makes a fake one. A release build never reads it, so the file
runs only in a debug build. Tests for behaviour the fork has not taken over yet
are `#[ignore]`d with the number of the issue that brings it. This is not
`LVPM_TEST_LABVIEW=1`, which turns on the `@labview` scenarios on a machine
with a real LabVIEW. `@disposable-labview` scenarios also need
`LVPM_TEST_DISPOSABLE_LABVIEW=1`, set only in a container thrown away
afterwards, and take no golden recordings: the e2e jobs' recording rerun
skips them. What needs a running
LabVIEW (relink, hooks, the overlay loading) is covered by the suite in `ci/e2e/`, which CI runs on every pull
request that changes code (a docs-only pull request skips it).

Scenarios tagged `@registry` write your registry (`HKCU`) and run only on Windows
with `LVPM_TEST_REGISTRY=1`; each saves the keys it touches and puts them back.
`@msi` ones also need `LVPM_TEST_MSI=1` and the WiX Toolset v3 (found through
`WIX`), and refuse to run while an lvpm MSI is installed for you. CI sets both.

## Contribution workflow

- Keep changes focused and easy to review.
- Prefer small, well-scoped commits.
- Run the relevant tests before opening a pull request.
- Document behavior changes when they affect users or packaging flows.

### Pre-commit checks

`.githooks/pre-commit` runs `cargo fmt --check` and `cargo clippy -D warnings` before each commit. Turn it on once per clone:

```bash
git config core.hooksPath .githooks
```

To skip it for one commit, use `git commit --no-verify`. Tests are not part of the hook; run them before you open a pull request.

## Commit messages

Use Conventional Commits for commit messages:

```text
<type>(<scope>): <short summary>
```

Examples:

```text
feat(relink): add support for the new LabVIEW tool path
fix(viserver): handle missing VI Server responses cleanly
chore(ci): update Windows build instructions
```

Common types:

- `feat` — new feature
- `fix` — bug fix
- `docs` — documentation update
- `refactor` — internal restructuring without behavior change
- `chore` — maintenance tasks
- `test` — tests only

## Pull requests

- Include a clear description of the change and why it is needed.
- Mention any Windows-specific setup or build considerations.
- Keep the patch scope narrow and explain any follow-up work.

### Which PRs are considered

Only PRs that followed the agentic dev-team workflow (`/specs`, then
`/plan`, then `/build`) are considered. Such a PR contains:

- a spec file, `docs/specs/<slug>.md`;
- a plan file, `plans/<slug>.md`;
- cucumber BDD scenarios for the changed behavior, as `.feature` files under
  `tests/features/<slug>/`, registered in `FEATURE_FILES` in
  `tests/acceptance.rs` so `cargo test` runs them. Registering is also what
  puts their `@labview` scenarios into the e2e jobs on Windows and Linux: the
  jobs take the count from the harness, so they keep no total of their own to
  update.

A PR without them is closed without review. CI does not check this rule;
maintainers apply it when they review.

### Give the PR a conventional-commit title

Do not touch the version in `Cargo.toml`. PRs are squash-merged, and
[release-please](https://github.com/googleapis/release-please) reads the
squashed titles to pick the next version. The `conventional title` check
fails on a title it cannot read; fixing the title re-runs only that check.

- `fix:`, `perf:`, `revert:`: patch (0.4.0 → 0.4.1).
- `docs:`, `test:`, `ci:`, `chore:`, `refactor:`, `build:`, `style:`: release
  nothing on their own.
- `feat: ...`: new behavior, commands or flags, minor (0.4.0 → 0.5.0).
- `feat!: ...` or a `BREAKING CHANGE:` footer: a breaking change to commands,
  `lvpm.toml` or `lvpm.lock`. While the major version is 0, this raises the
  minor version.

A scope is optional: `feat(sources): ...`.

### Main moved while my PR was open

Branch protection should require the `ci-ok` and `conventional title` checks,
and branches must be up to date with `main` before they merge (an admin sets
this in the repository settings). When another PR merges first, rebase on
`main` (or press **Update branch** on the PR) and push. Versions no longer
collide, so nothing else needs to change.

## Releases

### How releases are made

After every merge to `main`, [release-please.yml](.github/workflows/release-please.yml)
opens or updates one release PR, `chore(main): release <version>`, which
raises the version in `Cargo.toml` (and, through a later step, `Cargo.lock`) and adds the merged
titles to `CHANGELOG.md`. Merging that PR makes [tag.yml](.github/workflows/tag.yml)
push tag `v<version>`. The tag starts [release.yml](.github/workflows/release.yml),
which [dist](https://axodotdev.github.io/cargo-dist/) generates from
`dist-workspace.toml`: it builds and publishes release `v<version>` with the
Windows zip, a per-user MSI (`wix/main.wxs`), the Linux tar.gz and a
`.sha256` per file. [mark-prerelease.yml](.github/workflows/mark-prerelease.yml)
then marks a 0.x release a pre-release, which dist does not. Once the version is tagged, every other merge stops at
tag.yml's guard and releases nothing. After a change to `dist-workspace.toml`,
run `dist generate` to rewrite release.yml; `dist plan` shows what a tag would
publish. On a PR, release.yml only runs `dist plan`.

release-please needs a repository secret `RELEASE_PLEASE_TOKEN`: a token with
contents and pull-requests write. The default token will not do, because a PR
it opens runs no CI and a tag it pushes starts no release.yml. tag.yml pushes
the tag with the same secret.

### Release by tag

Any core maintainer can release by pushing a tag, without waiting for the
release PR: `git tag vX.Y.Z <commit>` then `git push <remote> vX.Y.Z`, where `<remote>` is this repository's remote. The commit's
`Cargo.toml` must carry that version, because dist refuses a tag that matches
no package version. A release candidate is `vX.Y.Z-rc.N` on a commit whose
`Cargo.toml` carries `X.Y.Z-rc.N`; it needs no release PR. Either tag
starts release.yml, and dist marks an rc a pre-release because of its suffix
(mark-prerelease.yml only handles `vX.Y.Z` tags).
The tag-pushing account needs tag rules that allow `v*`. For a final release,
check the version is free first with `git ls-remote --tags <remote>`
(`ci/version-check.sh --release` also works in a clone that holds only this
repository's tags; it rejects rc versions). Never `git push --tags`: a clone
may hold tags from the fork.

The first release on `main` is v0.4.0. `release-please-config.json` pins it
with `"release-as": "0.4.0"`, and the manifest and `Cargo.toml` stay at 0.3.1,
the last tag before it, so merging `integration/fork` tags nothing (tag.yml's guard relies on tag `v0.3.1` existing in this repository) and
release-please opens the `chore(main): release 0.4.0` PR. The workflow template `.github/workflow-templates/lvpm-release.yml` is left out of
`extra-files` for this release, because its pin would move to 0.4.0 while it
still downloads from the fork. After v0.4.0 is released, delete the `release-as`
line (or it keeps proposing 0.4.0), repoint the template's download URL, and
add the template back to `extra-files`.

To release a different version than release-please picked, add a
`Release-As: X.Y.Z` footer to a merged commit. Editing the version in the
release PR by hand also works (`Cargo.toml` and
`.release-please-manifest.json`, then `cargo update --workspace` and commit
`Cargo.lock`), but the next merge to `main` regenerates the PR and drops it.

release-please itself raises only `Cargo.toml`; release-please.yml then
refreshes `Cargo.lock` on the release branch with `cargo update --workspace`.
A new crate needs only an entry in the root `[workspace] members` and
`version.workspace = true` in its own `Cargo.toml`. If a
release PR's `ci-ok` fails on `--locked`, the lock push failed: re-run the
Release PR workflow.

Tags are pushed one at a time. A merge that lands while the release PR's
tag run is still waiting replaces that run; the newer run tags the same
version on the newer commit, so the release also contains that merge, but its
title is not in that version's `CHANGELOG.md` entry and does not raise the
version.

### Continuous integration

Every PR runs [pr-title.yml](.github/workflows/pr-title.yml) and
[pr.yml](.github/workflows/pr.yml): `cargo
test` on Windows and Linux, the release build, the CI lint
checks, and the CLI smoke flow (targets, search, `lock --check`, install,
list, uninstall) inside NI's LabVIEW images, and on Linux a check that
install.sh installs the build from a release-shaped tarball:

| Image | OS | LabVIEW | Also runs |
| --- | --- | --- | --- |
| `nationalinstruments/labview:2025q3patch1-linux` | Linux | 2025 | |
| `nationalinstruments/labview:2026q3-linux` | Linux | 2026 | the `@labview` acceptance scenarios |
| `nationalinstruments/labview:2026q3-windows` | Windows | 2026 | the `@labview` acceptance scenarios |

A PR that changes only `docs/` and top-level Markdown runs `cargo test` on
Linux only (the suite reads `README.md` and `docs/`) and skips the build, lint
and LabVIEW image jobs. If every changed file is an ADR or spec that no test
reads (`ci/docs-unread.sh`), `test` is skipped too. A test that starts reading
another doc must add it to the list in that script.

Branch protection on `main` must require two checks: `ci-ok`, which passes
only when every other job in `pr.yml` passed (or, on a docs-only PR, was
skipped), and `conventional title`.
Branches must also be up to date before merging. An admin sets this in the repository settings. Adding a job or an
image row never changes the required checks.
The design is in [the CI spec](docs/specs/lvpm-ci-pipeline.md).

### Documentation site

`docs/` is also an [mdBook](https://rust-lang.github.io/mdBook/):
[docs/SUMMARY.md](docs/SUMMARY.md) is its table of contents.
[docs.yml](.github/workflows/docs.yml) builds it and checks its links on every
PR (an advisory check, not part of `ci-ok`) and deploys it to GitHub Pages
from `main`. It drops `docs/vision`, `specs` and `manual` from the output, so
a new internal folder under `docs/` goes on that list. A new page that belongs in the
book needs a line in `SUMMARY.md`; a link from a book page to a file outside
the book (specs, vision, files outside `docs/`) is a full GitHub URL. To build
it locally, with the versions the workflow pins:

```console
cargo install --locked mdbook@0.5.4 mdbook-mermaid@0.17.1
mdbook-mermaid install .
mdbook serve --open        # target/book
```

### Release failed

A release is two runs on [Actions](https://github.com/labview-package-manager/lvpm/actions):
**Tag release** on `main`, then **Release** on the tag.

1. If **Tag release**'s guard says `tag v<version> already exists`, open the
   [Releases](https://github.com/labview-package-manager/lvpm/releases) list first. A
   published `v<version>` means the release is done. Otherwise the version is
   taken: fix the version in the next release PR (a `Release-As: X.Y.Z`
   footer sets it).
2. If only **label release PR** failed, the tag is pushed, but release-please
   opens no new release PR until the merged one is labelled
   `autorelease: tagged`. Use **Re-run failed jobs**, or swap its
   `autorelease: pending` label for `autorelease: tagged` by hand.
3. If **Release** failed, re-run its failed jobs. dist creates the release
   only after every build passed, so a failed build publishes nothing.

Releases up to v0.3.1 are in this repository's earlier history. the plain tags
v0.4.0 to v0.27.0 exist only on the ThatsTheEnd/lvpm fork (this repository has
v0.4.0-rc.1 to rc.3). Releases here start at v0.4.0.

### Test a local release installation

From a Windows checkout with the build tools installed:

```powershell
.\scripts\install.ps1 -BuildLocal
```

This runs `cargo build --release --locked`, packages the executable,
the VIs, lvpkg.ico, README and licenses into a temporary zip, verifies
its SHA-256, and uses the normal release installation path. It replaces any existing per-user
lvpm in `%LOCALAPPDATA%\lvpm\bin` and adds that directory to your user
`PATH`. No GitHub release or cargo-dist setup is required. The version
remains the one declared in Cargo.toml; temporary packaging files are removed.
The local checksum checks the packaged bytes, not publisher authenticity.

For an isolated test without changing your installed lvpm or user PATH:

```powershell
.\scripts\install.ps1 -BuildLocal -InstallDir "$PWD\sandbox\local-installer\bin" -NoPath
.\sandbox\local-installer\bin\lvpm.exe --version
```

An existing release zip can also be installed with `-Archive <FILE>` and
`-Sha256 <EXPECTED-HASH>` instead of building it. Local modes cannot be
combined with GitHub release selection options.

## Layout

lvpm is two crates. `lvpm-core` (`crates/lvpm-core/`) holds the package
management and does no terminal I/O; `lvpm` (`src/`) is the CLI over it.
Modules are in `crates/lvpm-core/src/`, except `main.rs` and `render/` (in
`src/`) and the rows that give a path.

| Module                         | Responsibility                                                                                                          |
| ------------------------------ | ----------------------------------------------------------------------------------------------------------------------- |
| `main.rs`                      | The CLI: flags, building the `OpEnv` core runs in, calling `ops`, the VI Server diagnostic commands                    |
| `render/`                      | The CLI's output: one file per core module words that module's events and what its queries return                      |
| `ops/`                         | The operations a front end calls, each taking an `OpEnv` and reporting through events: `install`, `uninstall`, `lock`, `sync`, `add_remove`, `route` (what an `install` means), `venv_cmd`, `query`, `relink`, `hooks`, `refresh`, `start`, `launch_cmd`; `env` settles the destination |
| `events.rs`                    | What core reports while it works, as typed data, and the `EventSink` that receives it                                   |
| `errors.rs`                    | Errors that carry what went wrong as data, worded without naming a command or flag                                      |
| `cancel.rs`                    | The `CancelToken`: a cancel is honoured until an operation writes its first file                                        |
| `config.rs`                    | lvpm's settings: `LVPM_CONFIG_<KEY>` over built-in defaults                                                             |
| `lockfile.rs`                  | `lvpm.lock`: the resolved set, its text and its staleness                                                               |
| `solve.rs`                     | The PubGrub solver that picks one set of versions for a manifest                                                        |
| `manifest_edit.rs`             | Edit one entry of `lvpm.toml` and leave every other byte as it was                                                      |
| `index.rs`                     | Fetch and parse package directories (`.ogpd` / `index.vipr`), resolve names to versions                                |
| `fetch.rs`                     | Acquire package bytes: cache lookup, downloads, integrity verification, and cache population                            |
| `cache.rs`                     | The cache: the SQLite index of known sources and the content-addressed store of what they served                        |
| `spec.rs`                      | The `spec` manifest inside a package (the OGPT `.ogp` format and VIPM's `.vip` dialect)                                 |
| `project.rs`                   | The project manifest `lvpm.toml`: dependencies and their constraints, sources, minimum LabVIEW, lookup from a directory |
| `target.rs`                    | LabVIEW detection, and where each `Target Dir` token points                                                             |
| `install.rs`                   | Plan, unpack, extract hook VIs, record a manifest, uninstall                                                            |
| `venv.rs`                      | A project's `.lv-venv/` venv by default: binding, lookup from the working directory, `lvpm venv`                       |
| `launch.rs`                    | Start LabVIEW on a venv: the `-pref` ini, readiness by handshake, detached spawning                                     |
| `relink.rs`                    | Drive the shipped relink VI over installed folders; folder collapsing and retries                                       |
| `refresh.rs`                   | Rebuild palettes and menus through LabVIEW's own shipping VIs                                                           |
| `viserver.rs`                  | The VI Server TCP protocol: connection, methods, flattened data                                                         |
| `version.rs`                   | Package version ordering: OGPT `version-release`, VIPM's four-part form; not semver                                     |
| `crates/lvpm-core/src/lv-src/relink-package.vi` | The relink VI, shipped beside the executable (LabVIEW 2020)                                                            |
| `crates/lvpm-core/src/lv-src/build-app.vi` | The `build --app` wrapper VI, shipped beside the executable (LabVIEW 2026)                                           |
| `scripts/install.ps1`          | Download, verify and install the latest release                                                                         |

Thank you for helping improve lvpm.
