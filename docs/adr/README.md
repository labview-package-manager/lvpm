# Architecture decisions

Each record states one decision, the context it was made in and what follows
from it. A superseded record stays, with a pointer to the one that replaced
it.

| ADR | Decision | Status |
| --- | --- | --- |
| [1](0001-manifest-project-and-distribution.md) | `lvpm.toml`: one `[project]`, a `[distribution]` table, LabVIEW builds stay in the `.lvproj` | Accepted, amended by 6 |
| [2](0002-vip-first-lvpkg-later.md) | `.vip` first, `.lvpkg` later | Superseded by 6 |
| [3](0003-install-hooks-off-by-default.md) | Install hooks are off by default, with a warning and an allowlist | Accepted, amended by 12 |
| [4](0004-sources-first-wins-and-pinning.md) | Sources: the first one wins, a dependency can pin one | Accepted, amended by 8, 9 and 11 |
| [5](0005-core-and-cli-split.md) | Core does the work, the CLI does the terminal | Accepted |
| [6](0006-lvpkg-only-vip-read-only.md) | lvpm writes `.lvpkg` only; `.vip` is read, never written | Accepted |
| [7](0007-oci-sources-are-explicit.md) | OCI sources are explicit: asked only for the packages pinned to them | Accepted, amended by 10 |
| [8](0008-community-index-sources-take-part-in-first-source-wins.md) | Community index sources take part in first-source-wins: a `404` is "not listed", a missing index repo fails | Accepted, amended by 10 |
| [9](0009-the-public-defaults-are-one-source.md) | The public NI and JKI indexes count as one source: their versions merge | Accepted, amended by 11 |
| [10](0010-the-lock-records-no-package-source.md) | `lvpm.lock` records no package source (format version 3) | Proposed |
| [11](0011-the-model-for-local-packages.md) | Local packages: imports hide nothing, a `[sources]` entry can be a project folder, what the cache holds | Proposed |
| [12](0012-a-venv-runs-an-allowed-post-install.md) | A venv runs an allowed PostInstall, and nothing else | Proposed |
| [13](0013-shared-labview-crates-are-pinned-git-dependencies.md) | lv-viserver is a git dependency pinned to a commit, and pins lv-file-format; the linker reads PTH0 through its `Pth` | Proposed |
