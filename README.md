<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/lvpm-logo-dark.svg">
    <img alt="lvpm: open-source package manager for LabVIEW" src="docs/assets/lvpm-logo.svg" width="520">
  </picture>
</h1>

[![Release](https://github.com/labview-package-manager/lvpm/actions/workflows/tag.yml/badge.svg?branch=main)](https://github.com/labview-package-manager/lvpm/actions/workflows/tag.yml)
[![Docs](https://github.com/labview-package-manager/lvpm/actions/workflows/docs.yml/badge.svg?branch=main)](https://labview-package-manager.github.io/lvpm/)
[![Latest release](https://img.shields.io/github/v/release/labview-package-manager/lvpm?include_prereleases&sort=semver)](https://github.com/labview-package-manager/lvpm/releases)
[![Downloads](https://img.shields.io/github/downloads/labview-package-manager/lvpm/total)](https://github.com/labview-package-manager/lvpm/releases)
[![Rust](https://img.shields.io/badge/rust-stable%20%C2%B7%20edition%202024-orange?logo=rust)](Cargo.toml)
[![Platforms](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-blue)](docs/install.md)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

An open-source package manager for LabVIEW.

**Documentation: <https://labview-package-manager.github.io/lvpm/>**, with a tutorial
from an empty folder to a published package, how-to guides and the full
reference.

lvpm installs `.vip` and `.ogp` packages, the formats VIPM and OpenG use, and
its own `.lvpkg`, by name. It takes them from the public package directories, your own hosted
indexes, or local folders. It installs them either into a LabVIEW installation
or into a project's own **venv**, so two projects on one machine can use
different versions of the same library. Venvs are new to LabVIEW: the
packages live beside the project, LabVIEW mounts them as an
[LVAddons](https://labviewwiki.org/wiki/LVAddons) overlay (LabVIEW 2024 Q1
and later), and `C:\Program Files` never changes
([How a venv works](docs/venvs.md)). Then **linkfix** repairs the installed
VIs' links and separates their compiled code, without starting LabVIEW
([Linkfix](docs/linkfix.md)); `--relink` has LabVIEW load and save them
instead. Install hooks are off by default: a package's hooks run only if
you allow them ([Hooks](docs/labview-integration.md#hooks)).

Not affiliated with JKI or NI. Working, in active development; see
[docs/roadmap.md](docs/roadmap.md) and [Known limitations](docs/limitations.md).

<!-- ANCHOR: how-it-works -->
## How it works

```mermaid
flowchart LR
  S["Package sources<br/>VIPM / NI indexes · GitHub releases · your indexes · local folders"] --> L["lvpm<br/>resolve · download · verify · unpack"]
  P["lvpm.toml + lvpm.lock<br/>(optional, per project)"] -.-> L
  L --> T["LabVIEW installation<br/>or project .lv-venv"]
  L -- "VI Server" --> LV["LabVIEW<br/>resave a venv's packages · relink with --relink or relink = true · run allowed hooks"]
```

1. lvpm resolves the package and its dependencies, downloads them and checks
   their MD5.
2. It unpacks them into the target: a LabVIEW installation, or a project venv
   that LabVIEW overlays onto its own tree.
3. Linkfix repairs the installed VIs' links without LabVIEW. Over VI Server,
   LabVIEW relinks them only with `--relink` or for a package marked
   `relink = true`, resaves a venv's packages, and runs the install hooks of the
   packages you allowed (a venv runs PostInstall only).

In a project, `lvpm.toml` says what you depend on. `lvpm.lock` records the
exact versions, so every machine and CI job gets the same packages, byte for
byte.
<!-- ANCHOR_END: how-it-works -->

## Install

Windows 10/11 with LabVIEW 2020 or later (venvs need LabVIEW 2024 Q1 or
later). Run `lvpm-x86_64-pc-windows-msvc.msi` from the
[Releases](https://github.com/labview-package-manager/lvpm/releases) page, or in
PowerShell:

```powershell
cd $env:TEMP
irm https://raw.githubusercontent.com/labview-package-manager/lvpm/main/scripts/install.ps1 -OutFile install.ps1
.\install.ps1
```

The script verifies the release zip's SHA-256 and puts `lvpm.exe` in
`%LOCALAPPDATA%\lvpm\bin`, on your user `PATH`. Both install per-user and
need no elevation. If PowerShell refuses to run the script, allow it with
[Set-ExecutionPolicy](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.security/set-executionpolicy?view=powershell-7.6).

On Linux x64:

```sh
curl -fsSLO https://raw.githubusercontent.com/labview-package-manager/lvpm/main/scripts/install.sh
sh install.sh
```

It verifies the release tarball's SHA-256 and puts `lvpm` in `~/.local/bin`
(`/usr/local/bin` as root), adding that to `PATH` in `~/.profile`. Script
options, the checksum steps and building from source are in
[docs/install.md](docs/install.md).

## Quick start

```console
$ lvpm targets                              # which LabVIEW installations lvpm sees
$ lvpm search error                         # find packages in the public indexes
$ lvpm install oglib_error --global --labview-version 2026
$ lvpm list --labview-version 2026          # what lvpm has installed there
$ lvpm uninstall oglib_error --global --labview-version 2026
```

Or browse and install in a terminal UI: `lvpm tui`.

`--global` writes into the LabVIEW installation itself, which changes every
project that uses it, so lvpm asks for it; `--labview-version` picks which LabVIEW
when more than one is installed, and `--global` alone takes the only one.
Relinking, hooks and a venv's resave need LabVIEW's VI Server (TCP) enabled, which
is its default setting (Tools » Options » VI Server). lvpm starts LabVIEW
itself when it is not running, and says so.

For a project, start with `lvpm init` ([Starting a project](docs/usage.md#starting-a-project)).
It writes an `lvpm.toml` and a `.gitignore`, makes a git repository and binds a venv to your LabVIEW;
`lvpm init --from <file.vipc>` or `--from vipm.toml` takes the dependencies over from VIPM:

```console
$ cd C:\Git\MyProject
$ lvpm init --labview-version 2026         # lvpm.toml, .gitignore, git and .lv-venv/ in one go
$ lvpm install                              # locks lvpm.toml into lvpm.lock, installs exactly that into .lv-venv
$ lvpm install oglib_error                  # one more dependency: lvpm.toml, lvpm.lock and .lv-venv together
$ lvpm launch MyProject.lvproj              # a LabVIEW that sees the venv
```

Commit `lvpm.toml` and `lvpm.lock` ([The lock file](docs/usage.md#the-lock-file)).

A project that already has a `vipm.toml` or a `.vipc` gets its packages into
`lvpm.toml` with `lvpm import <file>`, then `lvpm sync`
([Importing into a project](docs/usage.md#importing-into-a-project)).

To package your own library, add a `[distribution]` table to `lvpm.toml`
([Building a package](docs/usage.md#building-a-package)), then:

```console
$ lvpm build                                # dist/<name>-<version>.lvpkg, no LabVIEW needed
$ lvpm publish --to D:/feeds/packages        # copy it into a folder feed, never replacing
```

`lvpm build` checks the library's members first, so it needs a venv
(`lvpm venv create`, `lvpm sync`) or `--no-check`.

To build a LabVIEW application, add an `[application]` table with the
`.lvproj` and the build specification
([Building an application](docs/usage.md#building-an-application)), then run
`lvpm build --app`. lvpm runs the build in the venv's LabVIEW and writes
`bom.cdx.json`, an SBOM of the locked packages, next to the build. A `.lvpkg`
carries an SBOM of its locked dependencies when `lvpm.lock` is current.
Application builds are tested on LabVIEW 2026 only.

## Why

LabVIEW packaging was open before it was closed. The **OpenG Package Tools**
(2002–2005) designed and documented all of it: the zip-with-a-`spec`
package, the INI package directory, `Target Dir` tokens, file groups, replace
modes, install-time script VIs, the installed-package database, dependency
resolution, and a per-project "development system configuration" you could
export and re-import. VIPM descends from that design and is closed source;
the design, its documents and its source are still public at
<https://ogpm.sourceforge.net/>.

lvpm goes back to that model and finishes it: same formats, so today's `.vip`
and `.ogp` packages and the public `.ogpd` / `.vipr` directories work as-is,
with the LabVIEW-side work (fixing VI links, running hook VIs) done over VI
Server, a documented TCP protocol. [docs/ogpm-model.md](docs/ogpm-model.md)
is the reference and the term-by-term map from OGPT to lvpm.

## JSON output and exit codes

<!-- ANCHOR: json-output -->

`--json` makes every command but the diagnostics (`app-probe`, `vi-probe`,
`vi-save`, `vi-run`) write JSON Lines to stdout. Each event is one line,
`{"event": "<name>", "data": {...}}`, for example
`{"event": "phase_started", "data": {"phase": "download"}}`; an event with no
fields has no `data`, for example `{"event": "indexes_loading"}`. The last line is
`{"result": ...}` when the command succeeds or `{"error": "<message>"}` when
it fails; no other line has either key. The query commands put their data in
the result (`search`, `info`, `list`, `targets`, `config get`, `cache add`,
`venv status`, `lock --check`, `check`); the others put `{"command": "<name>"}` there.
`venv status` gives `{"exists": false, "status": null}` when there is no venv.
A LabVIEW's `version` is its internal version (`26.3` for LabVIEW 2026), not
a package version.
Under `--json` a command never prompts: `venv remove` fails unless it gets
`--yes` (or `LVPM_YES=1`).

The exit code is the same with or without `--json`:

| Code | Meaning |
| --- | --- |
| 0 | The command succeeded |
| 1 | The command failed; the message says why. For `check`, it found a problem; the findings are the result |
| 2 | The arguments are wrong (a usage error); nothing ran |

The event names, the result and error keys and these codes are stable: a
change to them is a breaking change and gets a major version.
<!-- ANCHOR_END: json-output -->

## Upgrading

lvpm has no `lvpm update` command. Upgrading is two steps, as in uv
(`uv lock --upgrade`, then `uv sync`): `lvpm lock --upgrade` moves the lock to
the newest versions the manifest allows, and `lvpm sync` installs them.

```text
lvpm lock --upgrade
lvpm sync
```

## Learn more

The documentation site, <https://labview-package-manager.github.io/lvpm/>, holds the docs
below as one book, starting with a tutorial; CONTRIBUTING.md stays in the repo.

| Document | What is in it |
| --- | --- |
| [docs/install.md](docs/install.md) | Install script options, manual and Linux install, building from source |
| [docs/usage.md](docs/usage.md) | Commands and flags, `lvpm.toml`, `lvpm.lock`, install/uninstall/upgrade, venvs, package sources, configuration |
| [docs/venvs.md](docs/venvs.md) | How a venv works: the overlay, its palettes, keeping the LabVIEW installation clean |
| [docs/labview-integration.md](docs/labview-integration.md) | What an install does inside LabVIEW: linkfix, relinking, install hooks, VI Server |
| [docs/package-notes.md](docs/package-notes.md) | Commonly used packages in a venv: which hooks they need, which don't work yet |
| [docs/ci-docker.md](docs/ci-docker.md) | Running lvpm headless in NI's Windows container |
| [docs/linux.md](docs/linux.md) | LabVIEW for Linux: what differs, measured in NI's Linux container |
| [docs/manifest.md](docs/manifest.md) | The `lvpm.toml` format, and how a `vipm.toml` is read ([compatibility with VIPM](docs/manifest.md#compatibility-with-vipmtoml)) |
| [docs/limitations.md](docs/limitations.md) | Known limitations |
| [docs/ogpm-model.md](docs/ogpm-model.md) | The OpenG package model lvpm implements, mapped term by term |
| [docs/adr/](docs/adr/README.md) | Architecture decisions, and why |
| [Architecture map](https://labview-package-manager.github.io/lvpm/map/) | Interactive map of the code, with guided flows from `lvpm init` to an installed package |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Development setup, PR rules, releases, code layout |

## Known limitations

[docs/limitations.md](docs/limitations.md) lists what does not work yet, and
[docs/roadmap.md](docs/roadmap.md) what is planned.

## License

MIT OR Apache-2.0
