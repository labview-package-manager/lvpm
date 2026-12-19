#!/usr/bin/env bash
# Fails unless every job in the needs JSON on stdin succeeded. With
# docs-only=true a skipped build, e2e, upstream-e2e or lint job also passes: pr.yml
# skips those on a PR that changes only docs (see docs-only.sh).
# With skip-tests=true (the optional second argument) a skipped test job passes
# too: pr.yml skips it when only docs that no test reads changed (docs-unread.sh).
# Usage: ci-ok.sh <docs-only: true|false> [skip-tests: true|false] <<<'<toJSON(needs)>'
set -euo pipefail
case "${1:-}" in true | false) ;; *) echo "::error::ci-ok.sh: docs-only must be true or false, got '${1:-}'"; exit 1 ;; esac
# Root causes (failure, cancelled) first, then jobs skipped because of them.
skip_tests=${2:-false}
case "$skip_tests" in true | false) ;; *) echo "::error::ci-ok.sh: skip-tests must be true or false, got '$skip_tests'"; exit 1 ;; esac
bad=$(jq -r --argjson docs_only "$1" --argjson skip_tests "$skip_tests" '
  def ok: .value.result == "success"
    or ($docs_only and .value.result == "skipped" and (.key | IN("build", "e2e", "upstream-e2e", "lint")))
    or ($docs_only and $skip_tests and .value.result == "skipped" and .key == "test");
  to_entries | map(select(ok | not)) | sort_by(.value.result == "skipped") | .[]
  | "::error::\(.key): \(if .value.result == "skipped" then "skipped (downstream)" else .value.result end)"')
[ -z "$bad" ] || { echo "$bad"; exit 1; }
if [ "$1" = true ]; then echo "docs-only PR: every job that ran passed"; else echo "every PR job passed"; fi
