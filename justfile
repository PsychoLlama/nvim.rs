# AddressSanitizer builds and test runs, e.g. `just asan functionaltest`.
mod asan 'just/asan.just'

set indentation := "  "
set default-list

# Prefix for the commands that need the nightly toolchain: the miri and
# randomize-layout recipes here and every `asan` recipe (just/asan.just keeps
# its own copy; modules do not share variables). The default toolchain is
# stable; `$RUST_NIGHTLY` (set by the devshell) is the only way to reach the
# nightly, and nothing else uses it.
nightly := 'PATH="${RUST_NIGHTLY:?the nightly lanes run inside the nix devshell}/bin:$PATH"'

# Compile the nvim binary.
build:
  cargo build

# Compile the nvim binary in release mode (stripped; see [profile.release]).
build-release:
  cargo build --release

# A release binary that keeps the soundness check debug builds carry
# (`GlobalCell`'s per-access thread check; docs/safe-surface.md), in its own target dir: `target/checked/release/nvim`.
# The suites take it as asan's recipes do: `NVIM_BIN=<it>
# NVIM_TEST_BUILD_DIR=target/checked/tree`.
build-checked:
  cargo build --release --features soundness-checks --target-dir target/checked

# Assemble a relocatable release tarball under `target/dist`. Mirrors the
# layout nix/package.nix installs (bin/ + runtime + tree-sitter parsers) but
# with a cargo-built binary: the baked default paths don't exist on a consumer
# machine, so nvim falls through to exe-relative resolution of this tree.
# `version` names the archive, e.g. `just package 2026.07.18-a1b2c3d4e`, and is
# also what the binary reports as its version: build.rs would otherwise infer
# one from git, which a CI checkout of a tag can't be trusted to answer for.
# Requires the devshell: $NVIM_DEPS_PREFIX is the source of the parsers.
package version:
  #!/usr/bin/env bash
  set -euo pipefail
  export NVIM_RS_VERSION='{{ version }}'
  cargo build --release
  name="nvim-{{ version }}-x86_64-linux"
  stage="target/dist/$name"
  rm -rf "$stage"
  mkdir -p "$stage/bin" "$stage/share/nvim" "$stage/lib/nvim"
  cp target/release/nvim "$stage/bin/nvim"
  cp -r runtime "$stage/share/nvim/runtime"
  cp -r "$NVIM_DEPS_PREFIX/lib/nvim/parser" "$stage/lib/nvim/parser"
  # License texts must travel with the binary: the LGPL'd xdiff/unibilium
  # ports are compiled in, and the (L)GPL requires conveying their texts.
  mkdir -p "$stage/share/doc/nvim"
  cp -r LICENSE.txt licenses "$stage/share/doc/nvim/"
  # Generate the vimscript syntax tables into the staged runtime, as upstream
  # releases ship them. The source runtime deliberately omits generated.vim
  # (the test suites' default runtime must not carry it), so it only exists
  # in generated trees: target/runtime for tests, staged runtimes here.
  HOME="$(mktemp -d)" scripts/gen.sh --nvim target/release/nvim \
    --runtime "$stage/share/nvim/runtime"
  # Regenerate help tags against the staged docs, as nix/package.nix does.
  HOME="$(mktemp -d)" target/release/nvim --headless -u NONE \
    -c "helptags $stage/share/nvim/runtime/doc" -c "qa!"
  chmod -R u+w "$stage"
  tar czf "$stage.tar.gz" -C target/dist "$name"
  echo "Wrote $stage.tar.gz"

# Format the tree in place.
fmt:
  @treefmt --quiet

# Fail if anything was unformatted. NB: treefmt always writes; `--fail-on-change`
# only adds the nonzero exit. So by the time this recipe fails it has already
# rewritten the worktree, and any measurement taken before it (line counts, the
# baselines) is stale — which is why `just refresh` formats first.
# `--quiet` keeps success silent (pre-commit hooks only speak up on failure);
# the offending paths are still reported on failure.
fmt-check:
  @treefmt --fail-on-change --quiet

# Run functional tests. Args: spec paths and/or harness flags, e.g.
# `just functionaltest test/functional/core --filter='startup'`.
# `--jobs=N` (or NVIM_TEST_JOBS=N) runs the spec files N at a time, with one
# merged report; see scripts/run-tests.sh.
functionaltest *args: build
  scripts/run-tests.sh functional {{ args }}

# Run old (Vim) tests. The mode is required:
#
#   just oldtest all                  # the whole suite, always from scratch
#   just oldtest test_arglist [more]  # only the named tests
#   just oldtest clean                # delete test artifacts, run nothing
#
# There is no incremental full run: `all` always starts from scratch, because
# a resumed one reports only the tests it re-ran. `--jobs=N` (or
# NVIM_TEST_JOBS=N) runs the test files N at a time, with one merged report.
# See scripts/run-oldtest.sh.
oldtest +args: build
  scripts/run-oldtest.sh {{ args }}

# Run benchmarks. Args: same shape as functionaltest.
benchmark *args: build
  scripts/run-tests.sh benchmark {{ args }}

# Fail if `TypVal`'s or `Object`'s drop shim grew a cleanup path.
#
# Both types release themselves -- an iterative walk that takes each owning
# payload out of its slot -- so every payload they hold sits in a
# `ManuallyDrop` and the compiler appends nothing after `Drop::drop`. Give
# one of them a field the compiler *does* drop and `drop_in_place` grows a
# landing pad, which stops the shim being a tail call and stops it inlining
# at the hundreds of sites that drop a value; that is worth ~0.5 % on four
# of the five benches, and nothing in the source or the suites shows it.
#
# Reads the shipped shape, so it wants a `--release` binary: the argument
# defaults to `target/release/nvim` and `just build-release` makes one.
drop-glue binary='target/release/nvim':
  scripts/drop-glue.py {{ binary }}

# Fail if a state record's cell (`state_record!`, the option table) or a hot
# cell is an exported (`D`/`B`) symbol, or if any other `GlobalCell` is and
# docs/exported-cells.md (shrink-only) does not list it. An exported static is
# read through the GOT, one more load on every access; a `pub` inlinable body
# that names the cell is enough to export it, and nothing in the source shows
# it (the option table's cost spellbench 0.7 %). Wants a `--release` binary,
# like `drop-glue`; run it on a `codegen-units = 1` build too.
state-exports binary='target/release/nvim':
  scripts/state-exports.py {{ binary }}

# A/B two nvim binaries on one whole-binary bench, e.g.
# `just bench-ab scrbench /tmp/a/nvim /tmp/b/nvim`. The bench is a name from
# test/benchmark/ab (edbench, evalbench, inbench, markbench, mkspellbench, mlbench,
# readbench, rebench, rpcbench, scrbench, spellbench, undobench);
# extra args go to the driver (`[rounds]`, or `--cachegrind <nvim>` in place
# of the two binaries, which is the measurement that actually settles a perf
# question). Nothing gates on these: read test/benchmark/ab/README.md before
# quoting a number, and note that the wall-clock lane wants both sides built
# `--release` with `codegen-units = 1`, which `just build-release` is not.
bench-ab bench *args:
  @test/benchmark/ab/{{ bench }}.sh {{ args }}

# Thirty-six differential oracles plus the startup probe, run over the binary
# this tree builds. Every row must say IDENTICAL and the last line must be
# `BATTERY_EXIT=0`; anything else is a behaviour change, intended or not, and
# the pin it is measured against (test/battery/BASE) moves in a commit of its
# own — never the one it gates. See test/battery/README.md.
#
# No baseline is committed: each row's is cut from the binary BASE pins and
# cached under target/battery/base/<sha>/. A cold run builds that binary once
# (~1 min) and then runs every row twice, ~14 min; a warm one is ~7 min.
#
# `label` names the log set under target/battery-logs (default: short HEAD), so
# two runs can be diffed line for line. `goldens` is a directory recorded by
# `test/battery/readbase.sh --record`; given one, the `readbase` row reads its
# swap/ShaDa/undo files with this binary (skipped otherwise).
#
# `--jobs=N` runs the rows N at a time (opt-in; same flag as functionaltest).
#
# Run the differential battery over the built binary.
[positional-arguments]
battery *args:
  test/battery/battery.sh "$@"

# Run clippy over the generator (tools/apigen). It carries
# its own workspace and lockfile on purpose — membership would make every
# `just build` compile syn — so `cargo clippy` in the root workspace never sees
# them, and this recipe names their manifests explicitly.
#
# Pass/fail at -D warnings rather than ratcheted like the crate: both baselines
# are zero and these are ~8k lines of ordinary hand-written Rust, not
# transpiler output. `--` scopes the denial to the tool itself, leaving the
# vendored syn/proc-macro2 alone. Their formatting needs no recipe: treefmt's
# rustfmt formatter globs *.rs tree-wide, so `just fmt-check` already covers
# them. Its own tests run here too: they generate the side of a switch in
# tools/apigen/metadata.txt that the committed output does not show.
lint-tools:
  @cargo clippy --quiet --all-targets --manifest-path tools/apigen/Cargo.toml -- -D warnings
  @cargo test --quiet --manifest-path tools/apigen/Cargo.toml

# Run clippy over every target, in the dev and the release profile (their
# cfgs differ: `soundness_checks`), and ratchet the warning count
# (metrics/clippy.json): per-file counts may only shrink, and deny-level
# findings (the `correctness` group) fail the run outright. Lint levels live
# in Cargo.toml's [lints.clippy]; the script clears RUSTFLAGS so the dev
# shell's `-D warnings` can't promote the counted groups to errors first.
#
# It used to also count `unreachable_pub` and `unused_qualifications` as
# whole-tree, shrink-only totals. Both reached zero and are now `deny` in the
# packages' [lints.rust], so a new one is a build error rather than a number:
# inside the crate, `pub` means externally reachable.
# `--check` compares against the committed baseline instead of writing;
# `--allow-growth` mirrors the ratchet's override.
lint *args: lint-tools
  @scripts/lint.py {{ args }}

# Build the crate's rustdoc and fail on a broken intra-doc link.
#
# `[`foo`]` in a doc comment is a claim that `foo` exists and is reachable
# from here; rustdoc leaves a broken one as literal text, so the prose keeps
# naming a function that was renamed or moved and nothing says so. Denied,
# not warned, because the baseline is zero and a ratchet would be a worse
# instrument than a gate for a number that small.
#
# `--no-deps` because the dependencies' docs are not ours to fix, and `--lib`
# because the binaries carry no prose of their own. Private items are NOT
# documented, so `private_intra_doc_links` stays a warning: a link into a
# private item is legitimate here — most of the crate is private — and
# denying it would mean deleting links that read correctly in the source.
doc *args:
  @RUSTDOCFLAGS="-D rustdoc::broken_intra_doc_links" cargo doc --workspace --no-deps --lib --quiet {{ args }}

# Run the crate's Rust tests: the #[cfg(test)] modules (safe cores' pure
# logic below the C-ABI shims), the doctests, then the integration tests
# under tests/unit (`cargo-unit`). The editor's doctests are all
# `compile_fail`: each is a call the compiler must refuse (the variadic gate
# in `variadic.rs`), which no `#[cfg(test)]` can express; a library crate's
# (`nvim-xdiff`, `nvim-vterm`, `nvim-unicode`, `nvim-pos`, `nvim-regexp`,
# `nvim-terminfo`, `nvim-termkey`, `nvim-keys`, `nvim-vimlexpr`,
# `nvim-msgpack`, `nvim-marktree`, `nvim-errorformat`, `nvim-fuzzy`,
# `nvim-linematch`, `nvim-uv`, `nvim-multiqueue`, `nvim-slot`,
# `nvim-luajit`, `nvim-cjson`, `nvim-eventloop`, `nvim-memfile`,
# `nvim-denseset`, `nvim-cells`, `nvim-flags`, `nvim-tui`, `nvim-i18n`, `nvim-hashtab`, `nvim-spell`, `nvim-bracket`, `nvim-cindent`, `nvim-digraph`, `nvim-filename`, `nvim-filesearch`, `nvim-statusline`,
# `nvim-tagsfile`, `nvim-folds`, `nvim-diffblocks`, `nvim-undotree`, `nvim-attrtable`,
# `nvim-screengrid`) are its
# documented examples.
# Cargo will not mix `--doc` with `--lib`, so it is a run of its own, as are
# the library crates' integration tests (`crates/*/tests`), which neither of
# the two reaches.
cargo-test: && cargo-unit
  cargo test --lib --quiet
  cargo test --doc -p nvim-screengrid -p nvim-attrtable -p nvim-undotree -p nvim-diffblocks -p nvim-folds -p nvim-tagsfile -p nvim-statusline -p nvim-filesearch -p nvim-filename -p nvim-digraph -p nvim-cindent -p nvim-bracket -p nvim-spell -p nvim-hashtab -p nvim-i18n -p nvim-tui -p nvim-flags -p nvim-denseset -p nvim-cells -p nvim-memfile -p neovim -p nvim-xdiff -p nvim-vterm -p nvim-unicode -p nvim-pos -p nvim-regexp -p nvim-terminfo -p nvim-termkey -p nvim-keys -p nvim-vimlexpr -p nvim-msgpack -p nvim-marktree -p nvim-errorformat -p nvim-fuzzy -p nvim-linematch -p nvim-uv -p nvim-luajit -p nvim-cjson -p nvim-multiqueue --quiet -p nvim-slot -p nvim-eventloop
  cargo test --test '*' -p nvim-compositor -p nvim-hlgroup -p nvim-syntax -p nvim-keymap -p nvim-screengrid -p nvim-attrtable -p nvim-undotree -p nvim-diffblocks -p nvim-folds -p nvim-tagsfile -p nvim-statusline -p nvim-filesearch -p nvim-filename -p nvim-cindent -p nvim-bracket -p nvim-spell -p nvim-hashtab -p nvim-apivalue -p nvim-vterm -p nvim-regexp -p nvim-terminfo -p nvim-termkey -p nvim-keys -p nvim-vimlexpr -p nvim-marktree -p nvim-errorformat -p nvim-fuzzy -p nvim-linematch -p nvim-uv -p nvim-luajit -p nvim-cjson -p nvim-multiqueue -p nvim-eventloop --quiet

# Run tests/unit (ports of former test/unit specs; they call the same exported
# surface the LuaJIT FFI harness did, minus the child process) under
# cargo-nextest: a process per case, one per core at a time, so each case gets
# a fresh editor and the lane takes its slowest case's time rather than the
# sum (~65 s against ~230 s under `cargo test`). `.config/nextest.toml` holds
# the timeouts. Pass a filter to run a subset, e.g. `just cargo-unit buffer::`.
cargo-unit *args:
  cargo nextest run --test unit --cargo-quiet {{ args }}

# Run the cargo-test lane under Miri: UB detection (aliasing, provenance,
# uninitialized memory) on the pure-logic tests — the class of bug ASan
# structurally cannot see. Slow (it interprets MIR), so it is not part of
# minimal-ci or the pre-commit hooks; run it before merging any rewrite.
# Runs on the nightly toolchain (Miri ships only there).
# Uses its own target dir (target/miri), so it doesn't clobber normal builds.
# Isolation is off because nvim-terminfo's database tests build real directory trees
# in a tempdir; UB detection is unaffected.
miri *args:
  {{ nightly }} MIRIFLAGS=-Zmiri-disable-isolation cargo miri test --lib --tests {{ args }}

# The `--lib` half of that lane: the crate's #[cfg(test)] modules alone,
# without the integration tests under tests/, and the half that covers the
# safe cores a rewrite actually moves — the tests/ half drives a live editor
# and spends its time in setup. It takes hours: 5 h 7 min for 1,265 tests
# when last timed, of which eleven tests over five minutes took 2 h; nine
# are bounded under `cfg(miri)` now (about 3.5 h expected; the other two
# are stateful sequences just past five minutes). Pass
# `-- -Z unstable-options --report-time` to see each test's time, and bound
# one that passes five minutes rather than let the lane grow. Far too slow
# for the push gate; reach for it when a rewrite touches aliasing or
# provenance.
miri-lib *args:
  {{ nightly }} MIRIFLAGS=-Zmiri-disable-isolation cargo miri test --lib {{ args }}

# Miri where it still finds what nothing else does: the lib tests of the
# raw-memory perimeter (docs/unsafe-audit.md's "memory" rows -- the
# allocator, `memory/`, `GlobalCell` and the slot pools -- crates of their own, so their lib
# tests run whole, first (a pool never gives its slots back, so a test's
# local pool is a leak by design and that run ignores leaks) -- the `winlayer` handles, the Vimscript
# value handles) and of the modules beside them that drive those handles
# through the safe API. A few minutes rather than miri-lib's hours. Each
# filter is a whole test module's path: libtest matches a filter anywhere in
# a test's name, so a bare `memory::` would also take any future
# `foo::memory::` or `memory::foo`. `just ratchet --check` fails when a
# raw-memory file has no `#[test]` of its own or no filter here, when a
# filter names no test module, and when one also matches another module's
# tests. Runs serially: Miri's ~40 s per-process startup makes nextest
# slower here. `args` go to the test binary, e.g. `-Z unstable-options
# --report-time` or `--skip x`.
miri-perimeter *args:
  {{ nightly }} cargo miri test -p nvim-globalcell --lib -- {{ args }}
  {{ nightly }} MIRIFLAGS=-Zmiri-ignore-leaks cargo miri test -p nvim-slot --lib -- {{ args }}
  {{ nightly }} MIRIFLAGS=-Zmiri-disable-isolation cargo miri test --lib -- \
    allocator::tests:: \
    memory::tests:: memory::alloc_log::tests:: memory::blocks::tests:: \
    memory::thin_cstring::tests:: memory::xstring::tests:: \
    winlayer::tests:: winlayer::deref::tests:: winlayer::deref::buf_fields::tests:: winlayer::deref::win_fields::tests:: winlayer::graph::tests:: \
    winlayer::handles::tests:: winlayer::terminal::tests:: \
    eval::typval::handle::tests:: eval::typval::access::tests:: \
    eval::typval::blob::tests:: eval::typval::dict::tests:: \
    eval::typval::dictitem::tests:: eval::typval::edit::tests:: \
    eval::typval::list::tests:: eval::typval::partial::tests:: \
    eval::typval::sort::tests:: eval::typval::store::tests:: eval::typval::string::tests:: \
    eval::typval::value::tests:: eval::typval::watcher::tests:: \
    {{ args }}

# Run the cargo-test lane with the struct layouts shuffled, to catch code
# that assumes a `repr(Rust)` type's field order or size. `seed` picks the
# permutation; run at least two, since one seed proves nothing on its own.
#
# `--cfg randomized_layout` travels with it (declared in crates/nvim/
# Cargo.toml): const assertions pin what a dictionary item, a list item or an
# error enum *costs*, which is a real budget for the shipped layout and a
# false positive here -- randomizing the layout is the compiler taking the
# freedom those asserts describe. They stand down for this lane only.
#
# `-Zrandomize-layout` is unstable, so this runs on the nightly toolchain.
# Its own target dir, so it does not clobber a normal build.
randomize-layout seed='1':
  @{{ nightly }} CARGO_TARGET_DIR=target/randlayout-{{ seed }} \
    RUSTFLAGS="-Zrandomize-layout -Zlayout-seed={{ seed }} --cfg randomized_layout" \
    cargo test --lib --tests

# Regenerate the committed msgpack-RPC dispatch wrappers
# (crates/nvim/src/api/private/dispatch_wrappers/) from the `nvim_*`
# signatures themselves plus tools/apigen/functions.txt, the attributes the
# signatures can't carry. `--check` fails on drift instead of writing.
apigen *args:
  @scripts/gen-api-dispatch.sh {{ args }}

# Regenerate crates/nvim/src/keycodes.lua from the Rust key-name table
# (crates/keys/src/tables.rs). Nothing in the editor reads it —
# the port answers key-name lookups from the Rust table directly — but
# test/benchmark/keycodes_spec.lua does, and generating beats letting a
# benchmark keep its own copy of a 187-row table. `--check` fails on drift.
keycodes-lua *args:
  @scripts/gen-keycodes-lua.py {{ args }}

# Refuse a commit carrying generated output instead of source: a path that is
# gitignored yet staged anyway (i.e. force-added), a blob over 512 KB at a path
# that wasn't already that large, or more than 4 MB of newly added files in one
# commit. It names no specific artifact: .gitignore is where a shape gets
# named, and the force-added rule turns that list into a gate, so the fix for
# one that slips through is a .gitignore entry rather than a rule here.
#
# Runs as the first pre-commit hook (.gitconfig): it reads the index, costs
# milliseconds, and nothing else about a commit matters if it has a build
# directory in it.
#
# `--range <range>` asks the same questions of every blob a push would send,
# e.g. `just artifact-guard --range origin/main..HEAD`. It walks objects rather
# than diff endpoints, so an artifact that was committed and then deleted a few
# commits later still shows up -- deleting it never got it out of the pack.
artifact-guard *args:
  @scripts/artifact-guard.py {{ args }}

# Regenerate the ABI ledger (metrics/abi-ledger.jsonl): classifies every
# #[no_mangle] export by who resolves it by name. `--check` diffs against the
# committed ledger instead of writing.
abi-ledger *args:
  @scripts/abi-ledger.py {{ args }}

# Regenerate the visibility ledger (metrics/visibility-ledger.jsonl): every
# `pub` item whose only reacher from outside the crate is an integration test
# under crates/nvim/tests, naming the test. The ABI ledger's question in its
# Rust form — a ported spec links the library from outside, so the entry point
# it drives cannot be narrowed, and nothing in the module says so. It reads the
# tests' `use` trees rather than the crate's `pub` items, so a path it cannot
# account for is an error instead of a quietly missing row. `--check` diffs
# against the committed ledger instead of writing.
visibility-ledger *args:
  @scripts/visibility-ledger.py {{ args }}

# Regenerate the ratchet baseline (metrics/ratchet.json): per-file
# unchecked-statement / static mut / #[no_mangle] / variadic / GlobalCell-ptr
# counts, file sizes (1k-line cap, current offenders grandfathered), the size
# of the crate's `pub` surface, and a count from each ledger may only shrink.
# It also writes the wrapper-callee table (metrics/wrapper-callees.tsv) and
# rewrites docs/perimeter.md's measured "Today" line. `--check` compares against the committed copies instead.
ratchet *args:
  @scripts/ratchet.py {{ args }}

# Regenerate every committed baseline, in the one order that is self-consistent:
# the generated wrappers and the keycode table, then format, then the two
# ledgers, then the ratchet, then re-check formatting. This is the entry point;
# running the pieces by hand invites a baseline that describes a tree that no
# longer exists.
#
# Code generation leads because it writes crate source every later step reads.
# The cdefs golden regenerates after formatting rather than with the other
# generators: it is derived from the crate source apigen just wrote, and it is
# not crate source itself, so nothing downstream reads it.
# Formatting comes next because rustfmt rewrapping a line changes the line counts
# the ratchet measures — and `fmt-check` (the pre-commit hook) rewrites the tree, so
# a baseline taken before it silently stops matching mid-commit. The ledgers
# precede the ratchet because the ratchet snapshots a count from each.
# The lint baseline comes last: it runs cargo clippy, by far the slowest step
# (a full check-mode compile when the tree changed), and depends on nothing
# the earlier steps write.
# The closing pass is uncached on purpose: cached, it would skip the files `fmt`
# just rewrote and prove nothing, where uncached it asserts formatting reached a
# fixed point that the pre-commit hook can't move.
#
# Args are forwarded to the ratchet and lint, e.g. `just refresh --allow-growth`.
refresh *args: apigen keycodes-lua fmt abi-ledger visibility-ledger (ratchet args) (lint args)
  @treefmt --no-cache --fail-on-change --quiet

# This is the gate CI runs on every push. It deliberately skips the slow
# suites, which are worth invoking directly (`just functionaltest`,
# `just oldtest`, ...); only the fast Rust-side tests run here.
#
# Check that the tree is formatted, every generator still reproduces its
# committed output, both ledgers are current and the ratchet holds, the
# generators and the crate compile clean, and the safe-core tests pass.
# fmt-check leads because it rewrites the tree. The ledger checks precede the
# ratchet check because the ratchet snapshots a count from each and cannot tell
# a stale ledger from a fresh one (the ABI ledger and the ratchet also run as
# pre-commit hooks, see .gitconfig). lint-tools is here rather than in `lint`
# alone because it is seconds, where the crate's clippy pass is minutes.
# build-release follows the debug build because nothing else in the tree
# compiles with `debug_assertions` off: a `#[cfg(debug_assertions)]` block can
# leave an import or a helper unused in release, which `-D warnings` rejects,
# and that break once sat unnoticed for a whole phase. It costs ~40 s.
# `lint` and `doc` come last: the clippy pass is the slowest step here by
# minutes, and rustdoc's ~10 s wants the crate already compiled. `lint-tools`
# stays listed on its own so the seconds-long generator lint still runs before
# anything expensive; just runs a recipe once per invocation, so naming it
# twice costs nothing.
minimal-ci: fmt-check (apigen "--check") (keycodes-lua "--check") (abi-ledger "--check") (visibility-ledger "--check") (ratchet "--check") lint-tools build build-release cargo-test lint doc
