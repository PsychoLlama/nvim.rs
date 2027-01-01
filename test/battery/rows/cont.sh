# shellcheck shell=bash
# The `cont` row, sourced by verify.sh.
#
# The interpreter's CONTAINERS: lists, dictionaries and blobs, as the user
# sees them.  Three corpora, each a plain Vimscript file run in its own
# headless nvim that writes one line per observation to $DIFFOUT:
#
#   contlist.vim  list sharing and copies (shallow, deep, the deepcopy memo,
#                 cycles), what a callee keeps, the `:for` cursor over a list
#                 that is edited mid-loop, locks, `remove()`/`add()` refusing
#                 a locked list, slices and their assignment, and the
#                 collector reached from the top level and from a function.
#   contdict.vim  dictionary SLOT ORDER (`keys()`/`values()`/`items()` over
#                 every growth boundary of the table and over several key
#                 shapes) -- user-visible, so it is a contract -- plus
#                 ownership, watchers, locks and the collector.
#   contblob.vim  blob literals, sharing, ranges and their assignment,
#                 conversions to and from lists and strings, and the error
#                 arm of every operation.
#
# Each corpus began as a hand-run comparison script for a rewrite of one
# container (the list and dict rewrites, then the blob's `Vec`); each was
# run against a recorded output of the build before.  Here the other side
# is the binary `test/battery/BASE` pins, like every row, so they gate every
# rewrite of the containers from now on.
#
# Artifacts, per corpus: base.<corpus> (the report) and base.<corpus>.stderr
# (what reached the prompt: a corpus that lets an error escape a function
# shows its `Error in command line..script <HERE>/...` trace there, with the
# script directory masked as <HERE>).  Each stderr ends with the process's
# `exit N`: 124 is the harness timeout and 134 an abort.
#
# Deterministic by construction -- no time, no pid, no path, no address
# reaches either artifact -- and checked: three runs of one binary and a
# run from a second working directory were byte-identical.  It costs ~1 s.
PARTS=(list list.stderr dict dict.stderr blob blob.stderr)
run_sweep() {
  local work=$BATTERY_TMP/contsweep-work corpus out status
  rm -rf "$work"
  mkdir -p "$work/home"
  cd "$work"
  : >"$work/empty"
  for corpus in list dict blob; do
    out=$OUT/$LABEL.$corpus
    status=0
    # `env -i`: no locale, editor configuration or XDG directory of the
    # caller's reaches the run.
    timeout -k 5 "${CONT_TIMEOUT:-120}" \
      env -i HOME="$work/home" PATH=/usr/bin:/bin TERM=dumb SHELL=/bin/sh \
      LANG=C.UTF-8 VIMRUNTIME="$REPO/runtime" DIFFOUT="$out" \
      "$NVIM_BIN" --headless -u NONE -i NONE -n --cmd 'set noswapfile' \
      -S "$HERE/cont$corpus.vim" <"$work/empty" >"$out.stderr.raw" 2>&1 || status=$?
    sed "s#$HERE#<HERE>#g" "$out.stderr.raw" >"$out.stderr"
    rm -f "$out.stderr.raw"
    printf '\nexit %d\n' "$status" >>"$out.stderr"
    touch "$out"
  done
}
