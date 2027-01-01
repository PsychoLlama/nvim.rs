# shellcheck shell=bash
# The `fold` row, sourced by verify.sh.
#
# The row was first baselined at commit 070c9cfc00 (p20-12).  It lives in
# the CHECKOUT either way -- never in a session scratchpad, which is the
# mistake that cost `spellverify` a phase (p19-close).
#
# It is the PRE-REWRITE behaviour of fold/: cut at phase 20 slice 12,
# before S13 touches a line of the batch, which is the whole point of
# standing this oracle up first.
#
# All three artifacts are compared, stderr included: nvim's own messages
# go to the prompt, which in a headless process is stderr, and s19 is
# the only place E350/E351/E352/E490 and the "N lines folded" texts are
# visible at all.  The report's final `exit N` line is the hang/crash
# assertion -- 124 is the harness timeout and 134 an abort.
#
# When a slice *adds* cases, land the additions against unchanged
# behaviour first (0 removed lines, N added, which is itself the proof
# that they are pure), re-baseline, and only then land the behaviour
# change -- so that the second delta is nothing but the behaviour.
#
# Overrides: FOLD_BASELINE, SWEEP_OUT, FOLDSWEEP_WORK, REPO, NVIM.
