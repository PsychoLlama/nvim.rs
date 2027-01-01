# shellcheck shell=bash
# The `jmark` row, sourced by verify.sh.
#
# The row was first baselined at commit 88faae2d3f (p20-14, re-cut off
# p20-12's 070c9cfc00 for the new s15 column block).  It lives in the
# CHECKOUT either way -- never in a session scratchpad, which is the
# mistake that cost `spellverify` a phase (p19-close).
#
# It is the PRE-REWRITE behaviour of mark/: cut at phase 20 slice 12,
# before S14 touches a line of the batch, which is the whole point of
# standing this oracle up first.
#
# All three artifacts are compared, stderr included: nvim's own messages
# go to the prompt, which in a headless process is stderr, and s16 is
# the only place E19/E20/E78/E475 and the :delmarks range errors are
# visible at all.  The report's final `exit N` line is the hang/crash
# assertion -- 124 is the harness timeout and 134 an abort.
#
# When a slice *adds* cases, land the additions against unchanged
# behaviour first (0 removed lines, N added, which is itself the proof
# that they are pure), re-baseline, and only then land the behaviour
# change -- so that the second delta is nothing but the behaviour.
#
# Overrides: JMARK_BASELINE, SWEEP_OUT, JMARKSWEEP_WORK, REPO, NVIM.
