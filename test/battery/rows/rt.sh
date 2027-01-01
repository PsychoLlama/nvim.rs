# shellcheck shell=bash
# The `rt` row, sourced by verify.sh.
#
# The row was first baselined at commit 2ecc9b69f7 -- B16-4's runtime.rs carve, the last
# revision before any of runtime/'s eight children is rewritten.  It is
# the *pre-rewrite* behaviour of the whole family: rtp.rs's
# 'runtimepath' construction, search.rs's :runtime, cache.rs's search
# path, pack.rs's :packadd, expand.rs's completion, source.rs's :source,
# estack.rs's <sfile> and script.rs's registry.
#
# All three artifacts are compared, stderr included: s20 runs a block of
# commands through `-c` in children, which is the only spelling under
# which nvim *displays* an error and keeps going, so that artifact is
# the only view of this subsystem's message path (E471/E484/E919/E168,
# "Cannot source a directory", and the 'verbose' sourcing trace).  The
# report's final `exit N` line is the hang/crash assertion -- 124 is the
# harness timeout and 134 an abort -- and s91's rows are the per-input
# version of the same question.  **s91 aborts nowhere at the baseline**,
# so any ABORTED row is a regression, not a re-baseline.
#
# Does NOT need `runtime/doc/tags`: nothing here drives `:help`.  It does
# need the `runtime` argument to be a real VIMRUNTIME, because s01 asks
# what the default 'runtimepath' is and `$VIM` is derived from it.
#
# When a slice *adds* cases, land the additions against unchanged
# behaviour first (0 removed lines, N added, which is itself the proof
# that they are pure), re-baseline, and only then land the behaviour
# change -- so that the second delta is nothing but the behaviour.
