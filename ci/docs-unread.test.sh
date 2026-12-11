#!/usr/bin/env bash
# Self-test for docs-unread.sh: each file list prints true or false.
set -uo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
failures=0
expect() { # expect <true|false> <name> <file list>
  local got; got=$(printf '%s' "$3" | bash "$here/docs-unread.sh" 2>&1)
  if [ "$got" = "$1" ]; then echo "ok   $1 $2"; else echo "FAIL want $1 got '$got': $2"; failures=$((failures+1)); fi
}
expect true  "an ADR" "docs/adr/0010-the-lock-records-no-package-source.md"
expect true  "a spec" "docs/specs/lvpm-ci-pipeline.md"
expect true  "an ADR and a spec" $'docs/adr/0003-x.md\ndocs/specs/a.md'
expect false "ADR 1, which a test reads" "docs/adr/0001-manifest-project-and-distribution.md"
expect false "ADR 7, which a test reads" $'docs/adr/0003-x.md\ndocs/adr/0007-oci-sources-are-explicit.md'
expect false "the spec include_str! reads" "docs/specs/lvpm-unattended-s10d.md"
expect false "the usage guide" "docs/usage.md"
expect false "the book's summary" "docs/SUMMARY.md"
expect false "a release note" "docs/release-notes/0.4.0.md"
expect false "the README" "README.md"
expect false "an ADR and a source file" $'docs/adr/0003-x.md\ncrates/x.rs'
expect false "a docs-like folder name" "docs/adrs/a.md"
expect false "an empty list" ""
[ $failures = 0 ] && echo "all docs-unread scenarios passed" || { echo "$failures scenario(s) failed"; exit 1; }
