# shellcheck shell=bash
# The `decode` row, sourced by verify.sh.
#
# This is `1785820781-decodediff.sh` turned into a BATTERY ROW.  That
# script is a *paired* differential: it takes two nvim binaries and
# diffs them against each other, which is why it was never in the
# battery -- the battery's contract is "one binary, one stored
# baseline".  The pairing turned out not to be fundamental.  Measured at
# 068df58956: all five corpora are byte-identical across three
# consecutive runs of the same binary AND across a change of working
# directory (they were run from the repo root and from /tmp).  Nothing
# in any artifact carries a path, a pid, a version string, a timestamp
# or a raw handle -- the rpc corpus already scrubs channel ids to `N`
# and stream pointers to `PTR`, which is exactly what a baseline needs
# and is why it was worth checking rather than assuming.
#
# So the five sections keep their driver scripts and their corpora
# verbatim; this file only replaces "the other binary" with a stored
# answer.  Use `decodediff.sh` when you have two binaries (a rewrite
# against its pre-rewrite build); use this one from the battery.
#
# WHAT IT WATCHES, and why it matters to the typval/value layer:
#
#   json / msgpack   eval/decode.rs -- every parser error arm, every
#                    escape and surrogate path, every truncated document
#                    and every msgpack token width.  evalsweep drives
#                    json and msgpack only over ENCODER-GENERATED values,
#                    so all of that is invisible to it.
#   walk             the encoders' shared container walk (cycles, deep
#                    nests, partials, special dicts, floats, the error
#                    path text), every byte-prefix of a set of valid JSON
#                    and msgpack documents, and the collector over cycles
#                    through partials, watchers, :for cursors and v: vars.
#   luajson          crates/nvim/src/cjson/ (incl. `fpconv.rs`, a
#                    hand-rolled grisu whose exact output is a byte
#                    contract no test asserts).
#   lumpack          crates/msgpack/ + lua/mpack/ -- every token width, the ext
#                    types, the Packer/Unpacker objects.
#   rpc              THE FULL Object TYPE MATRIX, in both directions,
#                    over a real msgpack-RPC job channel -- which makes
#                    this the only stored-baseline oracle in the tree
#                    that round-trips `api/private/helpers/value.rs`'s
#                    copy/free/convert surface over every Object kind.
#                    Plus forty malformed framings fed as raw bytes to a
#                    fresh `--embed` child each, and `nvim__unpack`.
#
# Baseline: base.{json,msgpack,luajson,lumpack,rpc}, CUT from the binary
# `test/battery/BASE` pins rather than committed, and cached under
# target/battery/base/<sha>/.  Line counts 269 / 122 / 1622 / 651 / 164 at
# the 068df58956 cut.  A deliberate re-cut is a BASE bump in its own
# commit; see README.md.
#
# TAKES ~40 s, almost all of it the rpc corpus's forty child processes.
# That section is also the only one here with any plausible flake
# surface (it reaps children and reads their logs); if it ever DIFFERS
# on child bookkeeping alone, re-run before believing it.
PARTS=(json msgpack walk luajson lumpack rpc)
# The rpc corpus is ~30 s of forty children on a good day; without a bound, a
# mutant that wedged one wedged the whole row.
LIMIT=${DECODE_TIMEOUT:-180}
run_sweep() {
  # The corpora are cwd-independent; a fixed short directory anyway, the rule
  # every other sweep follows.
  local work=$BATTERY_TMP/decodesweep-work corpus status failed=0
  local -a args
  rm -rf "$work"
  mkdir -p "$work"
  cd "$work"
  for corpus in "${PARTS[@]}"; do
    case $corpus in
      json | msgpack | walk) args=(-S "$HERE/decodecorpus-$corpus.vim" -c qa) ;;
      *) args=(-i NONE -l "$HERE/decodecorpus-$corpus.lua") ;;
    esac
    status=0
    timeout -k 5 "$LIMIT" "$NVIM_BIN" --headless -u NONE "${args[@]}" \
      >"$OUT/$LABEL.$corpus" 2>&1 || status=$?
    # `timeout`'s own status: said here rather than left to read as a content
    # diff against a truncated artifact.
    if [[ $status == 124 ]]; then
      echo "$corpus: TIMED OUT after ${LIMIT}s"
      failed=1
    fi
  done
  return "$failed"
}
