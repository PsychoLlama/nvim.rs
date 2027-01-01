# shellcheck shell=bash
# The `op` row, sourced by verify.sh.
#
# The row was first baselined at commit bd1d648849 -- B15-2, the P0 prelude, which is the
# rev every B15 oracle baselines against.  It is the *pre-rewrite*
# behaviour of ops.rs, register.rs, change.rs, textobject.rs and
# edit.rs: none of those files has been touched yet, which is the whole
# point of standing this oracle up first.
#
# All three artifacts are compared, stderr included: nvim's own messages
# go to the prompt, which in a headless process is stderr, and s20 is
# the only place the "N fewer lines" / "block of N lines yanked" /
# E353 path is visible at all.  The report's final `exit N` line is the
# hang/crash assertion -- 124 is the harness timeout and 134 an abort.
#
# When a slice *adds* cases, land the additions against unchanged
# behaviour first (0 removed lines, N added, which is itself the proof
# that they are pure), re-baseline, and only then land the behaviour
# change -- so that the second delta is nothing but the behaviour.
