#!/usr/bin/env bash
# Runs the @labview acceptance scenarios against the LabVIEW in a Linux image.
# Usage: labview-acceptance.sh <image> <year>           (on the runner; starts the container)
#        labview-acceptance.sh --in-container <year>    (inside it; run by the line above)
# labview-acceptance.ps1 is its Windows twin: keep the steps and wording the same.
# The tests are built at /src/lvpm and mounted at the same path, because
# CARGO_MANIFEST_DIR and CARGO_BIN_EXE_lvpm are fixed at compile time.
set -uo pipefail
src=/src/lvpm
here=$(cd "$(dirname "$0")" && pwd)

if [ "${1:-}" != --in-container ]; then
  image=$1 year=$2
  # The step summary goes to out/, which the workflow copies out afterwards.
  mkdir -p out
  # --init: a LabVIEW lvpm started is reparented to PID 1, which must reap it (docs/linux.md).
  exec docker run --rm --init --entrypoint bash -e GITHUB_STEP_SUMMARY=/out/summary.md \
    -v "$src:$src" -v "$here:/e2e:ro" -v "$PWD/out:/out" "$image" \
    /e2e/labview-acceptance.sh --in-container "$year"
fi
year=$2
summary=${GITHUB_STEP_SUMMARY:-/dev/null}

fail() { # fail <message> [log]
  echo "::error::$1"
  # A step summary is capped at 1 MiB: keep the tail, where the failure and the counts are.
  printf '%s\n\n```\n%s\n```\n' "$1" "$(tail -n 200 <<<"${2:-}")" >> "$summary"
  exit 1
}

# The plan leaves starting LabVIEW to the scenarios. This script starts one up
# front on purpose, so a slow first start is not charged to the first scenario;
# the container is thrown away afterwards.
labview=/usr/local/natinst/LabVIEW-$year-64/labview
# On Linux the preferences are per user, named after the executable (docs/linux.md).
conf=$HOME/natinst/.config/LabVIEW-$year/labview.conf
# NI's image may set no VI Server port, leaving LabVIEW on its own default
# while lvpm and the test harness fall back to 3363. Pin the port in this
# throwaway container's labview.conf so all three agree, as a developer's
# machine does.
port=3363
[ -x "$labview" ] || fail "infrastructure: no labview at $labview"
mkdir -p "$(dirname "$conf")"
lines=$( [ -f "$conf" ] && grep -vE '^\s*server\.tcp\.(port|enabled)\s*=' "$conf" )
grep -qx '\[LabVIEW\]' <<<"$lines" || lines=$(printf '[LabVIEW]\n%s' "$lines")
awk -v port=$port '{ print } $0 == "[LabVIEW]" { print "server.tcp.enabled=True"; print "server.tcp.port=" port }' \
  <<<"$lines" > "$conf"
# Without NI's headless switch a container's LabVIEW blocks on an activation
# prompt nobody sees and never opens VI Server. Only this LabVIEW gets it: the
# harness picks its children's per scenario.
answers() { (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; }
start_labview() {
  LV_RTE_HEADLESS=1 "$labview" > /dev/null 2>&1 &
  local deadline=$((SECONDS + 300))
  until answers; do
    # By name, not by the started process, in case labview hands off and exits.
    pids=$(grep -lix labview /proc/[0-9]*/comm 2>/dev/null)
    [ -n "$pids" ] || fail "infrastructure: LabVIEW exited before VI Server answered on port $port"
    if [ $SECONDS -gt $deadline ]; then
      dialogs=$(cat /tmp/LabVIEW_*_headless_*_cur.txt 2>/dev/null)
      fail "infrastructure: LabVIEW did not answer VI Server on port $port within 5 minutes" "$dialogs"
    fi
    sleep 5
  done
}
start_labview

binary=$src/target/acceptance
[ -x "$binary" ] || fail "no acceptance test binary at $binary"
export LVPM_TEST_LABVIEW=1 LVPM_TEST_ONLY_LABVIEW=1 LVPM_TEST_LABVIEW_HEADLESS=1
# The container is thrown away afterwards: the @disposable-labview scenarios
# may change its LabVIEW installation and reach the public indexes.
export LVPM_TEST_DISPOSABLE_LABVIEW=1
log=$("$binary" 2>&1); status=$?
echo "$log"

# A scenario only a headless LabVIEW on Linux runs is recorded where one is:
# here. Record the missing ones (existing ones are kept) and hand them out to
# be committed.
if grep -q 'no recording `' <<<"$log"; then
  golden=$src/tests/golden
  before=$(ls "$golden")
  # The @disposable-labview scenarios may have stopped LabVIEW; they record nothing.
  answers || start_labview
  recorded=$(LVPM_TEST_DISPOSABLE_LABVIEW=0 LVPM_RECORD=1 "$binary" 2>&1); rec_status=$?
  new=$(comm -13 <(sort <<<"$before") <(ls "$golden" | sort))
  mkdir -p /out/golden
  shown=
  for d in $new; do
    cp -r "$golden/$d" /out/golden/
    for f in "$golden/$d"/*; do shown+="==> $d/$(basename "$f")"$'\n'"$(cat "$f")"$'\n'; done
  done
  [ $rec_status = 0 ] || shown+=$'\n'"the recording run failed too (exit $rec_status):"$'\n'"$recorded"
  fail "missing recordings, recorded here: $(echo $new) (the golden artifact holds them, to commit)" "$shown"
fi

if [ $status != 0 ]; then
  # What a headless LabVIEW that never answered was showing: its dialog logs.
  for f in /tmp/LabVIEW_*_headless_*_cur.txt; do
    [ -f "$f" ] && echo "==> $f" && cat "$f"
  done
  fail "the @labview scenarios failed (exit $status)" "$log"
fi
# The harness counts every @labview scenario in FEATURE_FILES as run or not run
# (with the reason), so "none not run" plus "some run" is the full check; no
# hand-kept total to bump when a slice adds scenarios.
grep -q '@labview scenarios not run' <<<"$log" && fail 'some @labview scenarios were not run' "$log"
grep -q '@disposable-labview scenarios not run' <<<"$log" && fail 'some @disposable-labview scenarios were not run' "$log"
ran=$(grep -oE '^[1-9][0-9]* @labview scenarios run' <<<"$log" | cut -d' ' -f1)
[ -n "$ran" ] || fail 'no @labview scenarios ran' "$log"
grep -q '@unsafe scenarios never run' <<<"$log" || fail 'expected the @unsafe scenarios to be reported as never run' "$log"
echo "$ran @labview scenarios passed against LabVIEW $year"
