# shellcheck shell=bash
# The `spell` row, sourced by verify.sh.
#
# The row was first baselined at commit 47e44ab7c6 (the phase-18 close, i.e. phase 19's base)
# by the P19 close, after the original baseline was lost with the dead
# session scratchpad this script used to hardcode.
#
# The sweep reuses one work directory path for every run because the
# generated .spl/.sug bytes and the report both record it.
PARTS=(txt hashes)
run_sweep() {
  SPELLSWEEP_WORK=${SPELLSWEEP_WORK:-$BATTERY_TMP/spellsweep-verify} \
    "$HERE/spellsweep.sh" "$NVIM_BIN" "$REPO/runtime" "$OUT" "$LABEL"
}
