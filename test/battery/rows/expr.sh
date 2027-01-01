# shellcheck shell=bash
# The `expr` row, sourced by verify.sh.
#
# The expression parser's oracle: WHERE the parser stops and WHAT it says.
# The other rows ask what a value *is*; none asks where `eval0` left the
# cursor, which error text names which rest-of-line, or what happens when
# the line is cut short -- and that is what a rewrite of the cursor moves.
# exprsweep.vim is the driver and its header says what it runs:
#
#   exprcorpus.txt  expressions, each whole and cut at EVERY BYTE, through
#                   eval(), `:let`, `:echo .. | echon`, `:execute`, `:call`
#                   and `:elseif` in skip mode;
#   exprcmds.txt    commands (lvalues, `:unlet`, `:lockvar`, `:function`
#                   argument lists, heredocs, control flow), each whole and
#                   cut at every byte, through execute();
#   reent           an expression that changes the text being evaluated:
#                   'foldexpr', 'indentexpr', an `<expr>` mapping, the status
#                   line and `:s/\=/`.
#
# Artifacts: base.txt (the report) and base.stderr (the prompt, with the
# script directory masked as <HERE>, ending in the process's `exit N`: 124 is
# the harness timeout and 134 an abort).
#
# The fixture is rebuilt before every evaluation, so a line's answer does
# not depend on the lines before it.  No time, pid or address reaches either
# artifact; three runs of one binary were byte-identical.  It costs ~200 s
# on a debug build (2026-11), almost all of it the expression section's
# seven entries over ~3,800 prefixes, so the harness timeout is a hang guard
# well past that: a sharded battery beside another ran it past 300 s.
PARTS=(txt stderr)
run_sweep() {
  # A fixed, short work directory: `:p` and `%:p` answers carry it, and the
  # buffer is named inside it, so it must be the same path on both sides.
  local work=$BATTERY_TMP/exprsweep-work out=$OUT/$LABEL status=0
  rm -rf "$work"
  mkdir -p "$work/home"
  cd "$work"
  : >"$work/empty"
  # `env -i`: no locale, editor configuration or XDG directory of the
  # caller's reaches the run.
  timeout -k 5 "${EXPR_TIMEOUT:-900}" \
    env -i HOME="$work/home" PATH=/usr/bin:/bin TERM=dumb SHELL=/bin/sh \
    LANG=C.UTF-8 VIMRUNTIME="$REPO/runtime" DIFFOUT="$out.txt" \
    "$NVIM_BIN" --headless -u NONE -i NONE -n --cmd 'set noswapfile' \
    "$work/buffer.txt" -S "$HERE/exprsweep.vim" \
    <"$work/empty" >"$out.stderr.raw" 2>&1 || status=$?
  sed "s#$HERE#<HERE>#g" "$out.stderr.raw" >"$out.stderr"
  rm -f "$out.stderr.raw"
  printf '\nexit %d\n' "$status" >>"$out.stderr"
  touch "$out.txt"
}
