# shellcheck shell=bash
# The `ex` row, sourced by verify.sh.
#
# The row was first baselined at commit cda7f911f3 (the B17 prelude's last rev).  It replaces the phase-14
# `REF-{parse,excmd}-base.txt` taken at 341d60cfea, against which the current
# tree differs on exactly nine rows, all of them accounted for:
#
#   * parse: NONE.  1,946 rows byte-identical across six months and a
#     sandbox change -- that half has never moved.
#   * excmd 1001, 1303, 1304, 1315, 1316: the five recorded ABORTs
#     (`:later 2147483647` and four `nvim_cmd{count=0}` forms), all fixed by
#     P0.3 / P0.4b and now ordinary rows.
#   * excmd 1058 `pwd` and 1064/1065 `checkhealth`: environment leaks,
#     scrubbed and narrowed at B17-5 (see ex-run.sh).
#   * excmd 937/938 `:put +` / `:put! +`: a THIRD environment leak, found
#     while sandboxing.  The old runner inherited the caller's environment,
#     so the clipboard provider was live and `:put +` recorded whatever was
#     in the system clipboard -- two lines of this probe's own scene, on the
#     day the REF was taken.  Under `env -i` there is no provider and the
#     register is empty, every time.
#
# The probe is DIFFERENTIAL, not paired: two artifacts per side, both diffed
# whole.  The `.cases` file exists because `--headless` writes :print/:ls
# output straight to stdout, so a row has to announce itself.
PARTS=(parse excmd)
run_sweep() {
  local probe
  for probe in "${PARTS[@]}"; do
    "$HERE/ex-run.sh" "$NVIM_BIN" "$REPO/runtime" "$OUT" "$LABEL" "$probe"
  done
}
