#!/usr/bin/env bash
# Build the working tree, run one row's sweep and diff what it wrote against
# the row's baseline.  Run from anywhere; everything is absolute.
#
#   verify.sh <row> [label]               # default label: cur
#   verify.sh <row> --cut <nvim> <dir>    # baseline.sh: cut the baseline
#   BATTERY_NVIM=path verify.sh <row>     # that binary, and no build
#
# The rows are test/battery/rows/<row>.sh: what each one watches, and the few
# things in which it differs from this script.  A row file may set or define:
#
#   SWEEP            the sweep script           (<row>sweep.sh)
#   PARTS            the artifacts compared, each $OUT/$LABEL.<part>
#                                               (txt struct stderr)
#   run_sweep        write them, with $NVIM_BIN
#                                               ($SWEEP nvim runtime out label)
#   check_run        one more verdict on a head run          (none)
#   find_baseline    where the baseline is      (baseline.sh <row>)
#   baseline_part    a part's file in it        ($BASELINE/base.<part>)
#
# The baseline is CUT, not committed: `baseline.sh` re-enters this script as
# `--cut` with the binary `test/battery/BASE` pins and caches the result under
# target/battery/base/<sha>/.  Both sides go through the one `run_sweep`, so
# they cannot drift apart.  To accept an intended change of behaviour, bump
# BASE in a commit of its own; see README.md.
set -euo pipefail

ROW=${1:?usage: verify.sh <row> [label]}
shift
HERE=$(cd "$(dirname "$0")" && pwd)
REPO=${REPO:-$(cd "$HERE/../.." && pwd)}
if [[ ! -f $HERE/rows/$ROW.sh ]]; then
  echo "verify: no row '$ROW'; the rows are:" >&2
  (cd "$HERE/rows" && printf '%s\n' *.sh | sed 's/\.sh$//' | paste -sd' ') >&2
  exit 64
fi
CUT=
if [[ ${1:-} == --cut ]]; then
  CUT=$2 OUT=$3 LABEL=base
else
  OUT=${SWEEP_OUT:-/tmp/${ROW}sweep-out} LABEL=${1:-cur}
fi
NVIM_BIN=${CUT:-${BATTERY_NVIM:-$REPO/target/debug/nvim}}
. "$HERE/tmproot.sh"

SWEEP=${ROW}sweep.sh
PARTS=(txt struct stderr)
run_sweep() {
  "$HERE/$SWEEP" "$NVIM_BIN" "$REPO/runtime" "$OUT" "$LABEL"
}
check_run() { :; }
find_baseline() {
  local override=${ROW^^}_BASELINE
  echo "${!override:-$("$HERE/baseline.sh" "$ROW")}"
}
baseline_part() {
  echo "$BASELINE/base.$1"
}
. "$HERE/rows/$ROW.sh"

mkdir -p "$OUT"
cd "$REPO"
if [[ -z $CUT ]]; then
  LOG=$OUT/build-$LABEL.log
  if [[ -z ${BATTERY_NVIM:-} ]] && ! just build >"$LOG" 2>&1; then
    echo "BUILD FAILED -- see $LOG" >&2
    grep -aE '^(error|warning)' "$LOG" | head -60 >&2
    exit 1
  fi
  # Before the sweep: a cut runs the same sweep, which deletes and remakes
  # the row's work directory.
  BASELINE=$(find_baseline)
fi

for part in "${PARTS[@]}"; do rm -f "$OUT/$LABEL.$part"; done
# In a subshell, so a row may change directory.
(run_sweep) 2>&1 | tail -n 8
# Cut and head may run in different battery slots (slotscrub.py).
"$HERE/slotscrub.py" "$OUT"
if [[ -n $CUT ]]; then exit 0; fi

fail=0
for part in "${PARTS[@]}"; do
  want=$(baseline_part "$part")
  if cmp -s "$want" "$OUT/$LABEL.$part"; then
    echo "$part: IDENTICAL"
  else
    echo "$part: DIFFERS"
    # -a: the reports carry escaped and raw high bytes, and diff would
    # otherwise call them binary and print nothing useful.
    # `|| true`: a difference must not end the loop, or the later artifacts
    # -- the ones that say *which* layer moved -- are never compared.
    diff -a "$want" "$OUT/$LABEL.$part" | head -60 || true
    fail=1
  fi
done
check_run || fail=1
exit "$fail"
