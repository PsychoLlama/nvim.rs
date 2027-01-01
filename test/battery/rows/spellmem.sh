# shellcheck shell=bash
# The `spellmem` row, sourced by verify.sh.
#
# The baseline is CUT, not committed (see README.md); a behaviour change
# is a BASE bump in a commit of its own. The cut is the slow half: the
# reference binary's .sug pass is quadratic in a run of words that fold
# alike, ~12 s per SAL setting in a debug build.
PARTS=(txt)
run_sweep() {
  SPELLMEMSWEEP_WORK=${SPELLMEMSWEEP_WORK:-$BATTERY_TMP/spellmemsweep-verify} \
    "$HERE/spellmemsweep.sh" "$NVIM_BIN" "$REPO/runtime" "$OUT" "$LABEL"
}
