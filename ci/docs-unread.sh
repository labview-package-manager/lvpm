#!/usr/bin/env bash
# Prints true when every path on stdin (one per line) is a doc that no test
# reads, else false. pr.yml skips the `test` job on such a PR.
# Unread: docs/adr/** and docs/specs/**, except the files the suite does read
# (tests/steps/docs.rs, tests/features/build-slices/s7b-oci-docs.feature,
# src/main.rs's include_str!). Those two folders are also exempt from the
# "deleted writer is still named" scan in tests/steps/docs.rs. Every other
# doc is read, listed by name or swept by that scan, so it keeps the tests.
# An empty list prints false. Run docs-unread.test.sh after changing this.
# Usage: git diff --no-renames --name-only <base>...HEAD | docs-unread.sh
set -euo pipefail
files=$(cat)
read_by_tests='^docs/adr/(0001-manifest-project-and-distribution|0007-oci-sources-are-explicit)\.md$|^docs/specs/lvpm-unattended-s10d\.md$'
if [ -n "$files" ] && ! grep -qvE '^docs/(adr|specs)/' <<<"$files" && ! grep -qE "$read_by_tests" <<<"$files"; then echo true; else echo false; fi
