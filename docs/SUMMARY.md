# Summary

[Introduction](introduction.md)

# Tutorial

- [Your first project](tutorial/README.md)
  - [1. A project and its venv](tutorial/project-and-venv.md)
  - [2. Add a dependency, open LabVIEW](tutorial/add-and-launch.md)
  - [3. Package and publish a library](tutorial/build-and-publish.md)

# How-to guides

- [Install lvpm](install.md)
- [Run lvpm in CI (Docker)](ci-docker.md)

# Reference

- [Commands and configuration](usage.md)
- [JSON output and exit codes](reference/json-output.md)
- [linkfix](linkfix.md)
- [The VI Server protocol](vi-server-protocol.md)
- [Package notes](package-notes.md)
- [Known limitations](limitations.md)

# Explanation

- [The OpenG package model](ogpm-model.md)
- [How a venv works](venvs.md)
- [What an install does in LabVIEW](labview-integration.md)
- [Architecture map](architecture-map.md)
- [Architecture decisions](adr/README.md)
  - [1. Manifest: project and distribution tables](adr/0001-manifest-project-and-distribution.md)
  - [2. .vip first, .lvpkg later (superseded)](adr/0002-vip-first-lvpkg-later.md)
  - [3. Install hooks off by default](adr/0003-install-hooks-off-by-default.md)
  - [4. Sources: the first one wins](adr/0004-sources-first-wins-and-pinning.md)
  - [5. Core does the work, the CLI the terminal](adr/0005-core-and-cli-split.md)
  - [6. Write .lvpkg only, read .vip](adr/0006-lvpkg-only-vip-read-only.md)
  - [7. OCI sources are explicit](adr/0007-oci-sources-are-explicit.md)
  - [8. Community index sources take part in first-source-wins](adr/0008-community-index-sources-take-part-in-first-source-wins.md)
  - [9. The public defaults are one source](adr/0009-the-public-defaults-are-one-source.md)
  - [10. The lock records no package source](adr/0010-the-lock-records-no-package-source.md)
  - [11. The model for local packages](adr/0011-the-model-for-local-packages.md)
  - [12. A venv runs an allowed PostInstall](adr/0012-a-venv-runs-an-allowed-post-install.md)
  - [13. Shared LabVIEW crates are pinned git dependencies](adr/0013-shared-labview-crates-are-pinned-git-dependencies.md)
