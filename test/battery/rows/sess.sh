# shellcheck shell=bash
# The `sess` row, sourced by verify.sh.
#
# The row was first baselined at commit cda7f911f3 (the B17 prelude's last rev, and B17-5's re-baseline
# point).  It is the pre-rewrite byte-for-byte behaviour of ex_session.rs:
# makeopens, put_view, ses_*, store_session_globals, get_view_file, ex_mkrc
# and ex_loadview.  `:mksession` is an ON-DISK FORMAT -- a session file that
# is subtly wrong still sources back cleanly, which is why the oldtest suite
# cannot see the regression this oracle exists to catch.
#
# NOTHING but the work directory and $VIMRUNTIME is normalised.  Every digit
# in a session file is load-bearing -- window sizes, `badd +N`, `normal! 016|`,
# `exe '1resize ' . ((&lines * 11 + 12) / 24)`, the fold line numbers and the
# cursor -- so a digit-normalising scrub (cmdsweep's s17s) is blind to exactly
# what this file exists to gate.
#
# Requires `runtime/doc/tags` (the `buffers` scene opens `:help help.txt`).
SWEEP=sessgold.sh
PARTS=(txt stderr)
