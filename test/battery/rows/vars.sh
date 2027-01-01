# shellcheck shell=bash
# The `vars` row, sourced by verify.sh.
#
# The row was first baselined at commit ac4b0e92c1 -- P23-13's close, i.e. the commit
# P23-14 starts from.  It was re-cut there only because P23-14 APPENDED
# s19 (the reference-counting surface: dictwatcheradd/del, which no
# oracle reached at all, and what test_garbagecollect_now() leaves
# behind); every line of s1-s18 is byte-identical to the previous
# baseline, taken at 5d5aeaf4fa -- B14-14, after the eval/vars rewrite,
# after userfunc.rs was carved, and after the E884 fix (O-B14-12).
# Sections s13-s18 cover the :function layer.
#
# All three artifacts are compared, stderr included: nvim's own messages
# go to the prompt, which in a headless process is stderr, and the
# `:let` listing's column alignment reaches only that artifact when a
# case escapes `execute()`.  The report's final `exit N` line is the
# hang/crash assertion -- 124 is the harness timeout and 134 an abort.
SWEEP=varsweep.sh
