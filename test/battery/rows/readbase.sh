# shellcheck shell=bash
# The `readbase` row, sourced by verify.sh.
#
# Unlike every other row, the baseline is NOT cut from `test/battery/BASE`:
# it is <goldens>/expected.txt, written when the goldens were recorded
# (`readbase.sh --record <nvim> <vimruntime> <goldens>`), by the same
# binary that wrote the artifacts.  The goldens are a recording, not a
# function of the tree, so they live outside it and the row takes their
# directory as an argument; `battery.sh <label> <goldens>` runs it, and
# without one the battery skips it.  Recording them once, from a binary
# taken before a change to the swap, ShaDa or undo code, is what lets
# every later binary prove it still reads the old bytes -- the `pers` and
# `undo` rows only read back what the binary under test itself wrote.
#
# Cost: ~2 s (42 short nvim processes).
#
# Environment:
#   SWEEP_OUT   where this run's report lands (default: /tmp/readbase-out)
#   NVIM        skip the build, use this binary instead
PARTS=(txt)
GOLDENS=${GOLDENS:?the readbase row wants GOLDENS=<directory readbase.sh --record wrote>}
run_sweep() {
  "$HERE/readbase.sh" "$NVIM_BIN" "$REPO/runtime" "$GOLDENS" "$OUT" "$LABEL"
}
# The goldens are the baseline; nothing is cut.
find_baseline() {
  echo "$GOLDENS"
}
baseline_part() {
  echo "$GOLDENS/expected.$1"
}
