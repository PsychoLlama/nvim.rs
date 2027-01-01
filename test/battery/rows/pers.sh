# shellcheck shell=bash
# The `pers` row, sourced by verify.sh.
#
# The row was first baselined at commit 54d1dd441d (B10-1), re-cut at
# 96d70c6f79 once shadamask.py gave the ShaDa header's version a fixed
# width -- before that the shada half could never match a later build --
# and again at 041fcdbea1 for the `twolevel` swap case.
#
# Both halves are real stored-baseline differentials.  The shada half used
# to drift with the commit -- the header embeds `nvim.rs <version>` and
# that string's *length* moves every entry offset -- and was worked around
# with a base-vs-HEAD self-differential (p19-close).  P20-4 removed the
# drift instead: shadamask.py rewrites the version to a fixed
# `<prefix> <VERSION>` before anything is decoded.  Proven by running the
# sweep against two binaries whose version strings differ by 28
# characters: txt, struct and hashes all IDENTICAL.
#
# Environment:
#   PERS_BASELINE     baseline directory      (default: beside this script)
#   SWEEP_OUT         where this run's artifacts land
#   PERSSWEEP_NO_MASK set to skip the version masking (pre-P20-4 behaviour)
#
# The sweep's own work directory is a fixed path (/tmp/psweep) because the
# swap files record it in b0_fname and the ShaDa marks record it too; two
# runs from different work directories compare as all-different.
PARTS=(txt struct hashes)
