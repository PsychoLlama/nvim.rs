# shellcheck shell=bash
# The `key` row, sourced by verify.sh.
#
# The row was first baselined at commit 3b60d34f69 -- the pre-batch tree, i.e. B13's P0
# close, before any of the input modules is rewritten.
#
# The sweep's own work directory is a fixed short path (/tmp/ksweep):
# absolute paths reach `:map <buffer>` listings and the fixture names,
# and messages are truncated to 80 columns, so two runs from different
# work directories compare as all-different.
#
# All three artifacts are compared, stderr included: nvim's own messages
# go to the prompt, which in a headless process is stderr, and for
# "recording @q", the mode messages and several error texts that is the
# only view of them.  The report's final `exit N` line is the hang
# assertion -- 124 is the harness timeout, and this subsystem's
# characteristic regression is a hang, not a wrong answer.
