# shellcheck shell=bash
# The `eval` row, sourced by verify.sh.
#
# The row was first baselined at commit 19ea4122e8 -- B14-2's close, i.e. after the
# constant prelude and before any of the eval/lua/api modules is
# rewritten.
#
# The sweep's own work directory is a fixed short path (/tmp/evsweep) and
# the report is scrubbed of it; the run is cwd-independent (verified from
# a second directory), but keep the fixed path anyway -- error texts name
# files.
#
# All three artifacts are compared, stderr included: nvim's own messages
# go to the prompt, which in a headless process is stderr, and the
# converter's E5100 rejections reach only that artifact.  The report's
# final `exit N` line is the hang/crash assertion -- 124 is the harness
# timeout and 134 an abort, and a generic walker over a self-referencing
# container can produce either.
