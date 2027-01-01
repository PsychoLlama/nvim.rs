# shellcheck shell=bash
# The `undo` row, sourced by verify.sh.
#
# The row was first baselined at commit 96d70c6f79 (p20-3).  It lives in
# the CHECKOUT either way -- not in a session scratchpad, which is what
# cost 1785449630-spellverify a whole phase.
#
# The sweep reuses one work directory path for every run because 'undodir'
# munges that path into the undo file's *name* and the report prints it.
#
# Environment:
#   UNDO_BASELINE   baseline directory       (default: beside this script)
#   SWEEP_OUT       where this run's artifacts land (default: /tmp/undogold-out)
#   UNDOGOLD_WORK   the sweep's sandbox      (default: /tmp/ugold)
#   REPO            the tree to build        (default: the nvim.rs checkout)
#   NVIM            skip the build, use this binary instead
SWEEP=undogold.sh
PARTS=(txt struct hashes)
