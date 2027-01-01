#!/usr/bin/env bash
# Write the reference the editor's metadata documents: runtime/doc/
# {options,vimfn,vvars}.txt and the LuaLS types beside them
# (runtime/lua/vim/_meta/{options,vimfn,vvars}.gen.lua), from the descriptions
# in crates/nvim/src/{options,eval,vvars,auevents}.lua. Edit those, never the
# output. The text above the jump line of options.txt and vvars.txt is the
# hand-written part, and is kept.
#
#   gen-eval-docs.sh           rewrite the files that changed
#   gen-eval-docs.sh --check   fail, naming them, if any would
#
# The generator runs under the built nvim: it asks the binary for its option
# defaults and renders markdown with the bundled tree-sitter parsers. The
# _meta/api*.gen.lua files are not written here; upstream reads those out of
# its C sources.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
: "${NVIM_DEPS_PREFIX:?NVIM_DEPS_PREFIX must be set (enter the flake dev shell)}"
nvim=${NVIM_BIN:-$root/target/debug/nvim}
if [[ ! -x $nvim ]]; then
  echo "gen-eval-docs: no $nvim; run \`just build\` first" >&2
  exit 1
fi
check=
case ${1:-} in
  '') ;;
  --check) check=1 ;;
  *)
    echo "gen-eval-docs: unknown argument: $1" >&2
    exit 64
    ;;
esac

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
# An environment of its own: option defaults are spelled from $HOME and the
# XDG directories.
env -i HOME="$tmp/home" PATH="$PATH" VIMRUNTIME="$root/runtime" \
  NVIM_LOG_FILE="$tmp/nvim.log" \
  "$nvim" -u NONE -i NONE --headless \
  --cmd "set runtimepath+=$NVIM_DEPS_PREFIX/lib/nvim" \
  -l "$root/crates/nvim/src/gen/gen_eval_files.lua" "$root" "$tmp/out"

stale=()
while IFS= read -r file; do
  cmp -s "$tmp/out/$file" "$root/$file" || stale+=("$file")
done < <(find "$tmp/out" -type f -printf '%P\n' | LC_ALL=C sort)
if ((${#stale[@]} == 0)); then exit 0; fi
if [[ -n $check ]]; then
  for file in "${stale[@]}"; do
    diff -u --label "$file" --label "$file (generated)" \
      "$root/$file" "$tmp/out/$file" | head -40 >&2 || true
  done
  echo "gen-eval-docs: stale: ${stale[*]}" >&2
  echo "Edit crates/nvim/src/*.lua, not the output; then run \`just refresh\`." >&2
  exit 1
fi
for file in "${stale[@]}"; do
  cp "$tmp/out/$file" "$root/$file"
  echo "wrote $file"
done
