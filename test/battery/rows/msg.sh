# shellcheck shell=bash
# The `msg` row, sourced by verify.sh.
#
# All three artifacts are compared (see msgsweep.sh for what each holds).
#
# THE CASE COUNT IS AN ASSERTION OF ITS OWN.  `.vals` ends with
# `## LAST <n>`, the number of the last case the driver reached, and this
# script fails unless it is EXPECTED_CASES below.  A driver that returns
# early on both sides (the `expr` row lost half its cases that way for four
# slices while it read IDENTICAL) diffs clean; it cannot also reach the
# last case.  A slice that adds cases bumps the number in the same commit.
#
# TAKES ~30 s debug per side; a cold run cuts the base first.
PARTS=(txt attrs vals)
EXPECTED_CASES=697
run_sweep() {
  "$HERE/msgsweep.sh" "$NVIM_BIN" "$OUT" "$LABEL"
}
# A driver that stopped early agrees with a baseline that stopped at the same
# place, so the last case reached is checked too.
check_run() {
  local last
  last=$(grep -aoE '^## LAST [0-9]+$' "$OUT/$LABEL.vals" | awk '{print $3}')
  if [[ $last != "$EXPECTED_CASES" ]]; then
    echo "cases: DIFFERS (reached ${last:-none}, expected $EXPECTED_CASES)"
    return 1
  fi
  echo "cases: IDENTICAL ($last)"
}
