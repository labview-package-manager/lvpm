# Security policy

## Supported versions

We aim to provide a fix in the latest release.

## Reporting a vulnerability

Please don't open a public issue for a vulnerability.

Report it privately through GitHub:
[Report a vulnerability](https://github.com/labview-package-manager/lvpm/security/advisories/new).

Include what you found, the lvpm version (`lvpm --version`), your OS and
LabVIEW version if they matter, and the steps to reproduce it. A package or
manifest that triggers the problem helps.

We aim to acknowledge a report within 7 days and to say how we plan to handle
it within 30. lvpm is maintained by volunteers, so these are goals, not
guarantees. We will credit you in the advisory unless you ask us not to.

## What is in scope

lvpm installs packages that can run code on your machine, so these matter most:

- Running package code that the user did not allow, including install hooks
  that run when they should not ([ADR 3](docs/adr/0003-install-hooks-off-by-default.md)).
- Skipping the SHA-256 check of a package file against `lvpm.lock`, or of a
  release download against its checksum file.
- A malicious package, feed, index or OCI source writing files outside the
  directory it is meant to write to (path traversal in an archive, for example).
- Leaking credentials, such as tokens for a GitHub feed or an OCI registry.
- A source taking part in first-source-wins ([ADR 4](docs/adr/0004-sources-first-wins-and-pinning.md))
  when it should not.

## What is out of scope

- A package you chose to install, and whose hooks you allowed, doing what its
  author wrote. Allowing a hook trusts that package.
- Vulnerabilities in LabVIEW, VIPM or a third-party package. Report those to
  their maintainers.
- Anything that needs an attacker who already has write access to your
  machine, your `lvpm.toml` or your lockfile.
