# shellcheck shell=bash
# The `syn` row, sourced by verify.sh.
#
# WHY IT EXISTS.  The `re` row drives both engines over a corpus written
# for them -- a few hundred patterns.  The patterns users actually run
# the engines on are the runtime's syntax files: ~35,000 `syn match` and
# region `start=`/`skip=`/`end=` patterns in 771 files, ~21,000 of them
# distinct, written over thirty years by people who knew which corners
# the engines had.  This row compiles every distinct one under
# 'regexpengine' 0, 1 and 2 and matches it against its own source line
# and a fixed probe, so a rewritten parser or matcher that answers one of
# them differently -- or refuses it with a different `E` code -- shows
# here before it shows as a mis-highlighted file.  It is its own row so
# `re` keeps its budget.
#
# THREE ARTIFACTS:
#
#   base.txt     one row per distinct pattern (`e012=` when the three
#                settings agree), then `syn/files`, `syn/errors`,
#                `syn/enginedelta` and `syn/deltalist`.  The delta count
#                is a fingerprint, not a target: the two engines refuse
#                some syntax-only atoms with different codes.
#   base.err     the error messages, one per pattern x engine.
#   base.stderr  EMPTY at the baseline, and that is the assertion.
#
# THE CORPUS MOVES WITH THE RUNTIME.  The patterns are read from the
# tree's `runtime/syntax` on both sides of the differential, so a runtime
# update re-cuts the row (the cache key covers test/battery only -- a
# changed syntax file shows as DIFFERS until the next cut, which is a
# runtime change to review, not an engine change).  ~30 s.
PARTS=(txt err stderr)
