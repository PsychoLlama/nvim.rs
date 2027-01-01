# shellcheck shell=bash
# The `au` row, sourced by verify.sh.
#
# The row was first baselined at commit 3273bf014a -- B14-4's assertion-demotion commit,
# i.e. after the eval prelude and before autocmd.rs is rewritten
# (B14-15/16).
#
# The sweep's own work directory is a fixed short path (/tmp/ausweep) and
# the report is scrubbed of it; the run is cwd-independent (verified from
# a second directory), but keep the fixed path anyway -- `<afile>`, the
# pattern-matching section and several stderr messages name files.
#
# All three artifacts are compared, stderr included: nvim's own messages
# go to the prompt, which in a headless process is stderr, and the
# `:autocmd` listings, W19 and two regexp errors from the pattern corpus
# reach only that artifact.  The report's final `exit N` line is the
# hang/crash assertion -- 124 is the harness timeout and 134 an abort,
# and a firing walk that fails to pop `active_apc_list` produces either.
