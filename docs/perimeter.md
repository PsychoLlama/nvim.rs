# The unsafe perimeter

Unchecked code is one of two things: transpiled editor logic that safe Rust
can replace, or the seam where this program meets a C library, the operating
system, or raw memory — code that will still be `unsafe` when the migration is
finished, because the thing on the other side cannot be rewritten from here.
For most of the migration the tree carried tens of thousands of statements of
the first kind; reading them as one number with the second was misleading.

The **perimeter** is that second part, named explicitly. What was left over
was the migration's debt, counted by the ratchet as
`unsafe_stmts_outside_perimeter` and driven to zero; the ratchet now refuses
unsafe code anywhere off this list (see "How the ratchet enforces it").
[docs/unsafe-audit.md](unsafe-audit.md) is the same list read row by row for a
reader who is not a specialist: what each row holds, the contract that keeps
it sound, and what would retire it.

Today: **1,322** unchecked statements inside the perimeter (64 files),
**0** outside it (0 files, of 1,624 measured). It was 138,877 when this
file was written, at the end of phase 23's slice 15 — in _lines_, which is what
this metric counted until phase 31 changed the unit to statements.

## What qualifies

A module belongs on the perimeter when removing its unchecked code would mean
rewriting something this tree does not own:

- **A foreign ABI.** It calls into, or is called by, a C library — LuaJIT,
  libuv, libc, tree-sitter — or it
  exports C symbols someone else resolves.
- **The operating system.** Syscalls, the PTY, process control, the
  environment.
- **A raw-memory primitive everything above it is built on.** The allocator,
  the checked wrapper over c2rust's mutable statics, the swap file's page
  store, the handles that make dereferencing the window/buffer graph and the
  value graph (Lists, Dictionaries, Blobs, partials) safe.
  These exist so that a raw operation happens in one place and nowhere else;
  moving their unsafe upward would be a regression.

Nothing else qualifies, however raw it looks today. A transpiled algorithm
over pointers, a codec, an in-memory data structure and an on-disk parse can
all become safe Rust, and listing them here would retire them by fiat. So
`memline/` (including the on-disk block structs), `shada/`,
`spellfile/`, `undo/`, `msgpack_rpc/`, `mpack/`'s own codec, `grid/` and
`log.rs` are **outside** the perimeter and are expected to leave the debt
column the ordinary way. `memline/`, `undo/`, `shada/`, `spellfile/`,
`msgpack_rpc/` and the whole of `mpack/` (the codec, now the `nvim-msgpack` crate, and `vim.mpack`'s binding, now `nvim-lmpack`),
with `vim.json` (now the `nvim-cjson` crate), have: each forbids unsafe code (the `:mkspell` word tree is an index slab that
charges the arena's old byte counts, so compression runs where it did). `memline/` (its tree and block layouts now the `nvim-memline` crate) reads its pages through bounds-checked block views
over the `Box<[u8]>` pages the memfile (the `nvim-memfile` crate) owns, and holds a block by a
generation-checked id; the memfile itself keeps its swap file as a
`std::fs::File` and forbids unsafe code too, so the page store, which had a
row here at 206 unchecked statements, has none.

**Membership is by module, not by line or by file.** An entry is a directory
prefix or one exact path, because a module is the unit that owns a boundary. A
file inside a perimeter module that turns out to be ordinary editor logic
should move out of the module rather than be carved out of the list.

## The list

| module                                | files | unchecked | why, and what would retire it                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| ------------------------------------- | ----: | --------: | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `crates/luajit/src/ffi.rs`            |     1 |        66 | LuaJIT's C API declared, with luv's and lpeg's entry points and the inline shims over LuaJIT's header macros: a declaration is an unchecked promise about a C signature. Retires with the embedded interpreter, not before.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                      |
| `lua/executor/{luv,state}.rs`         |     2 |        33 | luv's C hooks that run a libuv callback on the right `lua_State` (`luv.rs`), and making and closing states and opening the C libraries (LuaJIT's own, lpeg, luv) onto them (`state.rs`). Retires with the embedded interpreter, not before. The rest of `lua/` — the executor, the standard library, the converters — reaches Lua through `nvim-luajit`'s `Stack` and forbids unsafe code.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `crates/luajit/src/stack/`            |     5 |       110 | The typed `Stack`: the one module that pushes, pops and reads the `lua_State` stack (references, userdata and the debug interface included), and the one trampoline every safe C-function body enters through. It also reads and writes the head of LuaJIT's `lua_State` directly (`L->top`/`L->base`, for `top` and `pop`): LuaJIT is pinned by `nix/deps.json`, and `check_state_layout` aborts on every new state whose layout drifted. Every region is one LuaJIT call (a `lua_*`/`luaL_*` function), a read of what one answered (`lua_tolstring`'s bytes, `lua_getinfo`'s strings), the head read of `top`/`pop`, or a userdata block (`lua_newuserdata`'s write, `luaL_testudata`'s loan); `dispatch.rs`'s raise is `luaL_where`/`luaL_argerror`/`luaL_check*`/`lua_error` once the body has returned. Dropping or moving a slot by index aborts at or below a view's base in every build; an operation consuming values off the top (`set_field`, `raw_set`, `next`, `concat`, ...) is checked in debug builds only -- its contract is that it consumes values this view pushed -- because the release check cost `luapush`/`luapop`/`objpop` 0.8-1.7 % Ir over the floor.                                                                                                                                                                                                                                                                                                                                                                                                               |
| `crates/treesitter/src/`              |    10 |       205 | the tree-sitter C library — parsers, trees, queries and cursors are opaque C objects with C lifetimes, held by userdata whose `__gc` deletes them. What is unsafe here is the calls into the library and the reads of what it answers; the Lua stack is reached through `crates/luajit/src/stack/` only.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `crates/uv/src/ffi.rs`                |     1 |        90 | libuv's C API declared: the one `extern` block every `uv_*` call in the tree resolves through, in the `nvim-uv` crate with the library's struct layouts and error codes (neither of which holds unchecked code). Retires when libuv does.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `crates/eventloop/src/`               |     3 |        61 | libuv: the loop, its timers and its signal watchers are C objects registered by address, and an error code's text and name (`strerror`, `err_name`) for every crate above. There is one loop, a private static; `uv_loop()` hands out its address for a caller registering a handle of its own, and everything else is a safe function. The queue table (`queue.rs`) keeps every queue by id and forbids unsafe code; what is unsafe is a libuv call, a watcher rebuilt from the address libuv hands back, and running an event's C-shaped form (`RawEvent`: a handler and one word), which a watcher builds with its own address. Timers are boxed and freed by their close event (`timer::OwnedTimer`); signal watchers are `signal::SignalWatcher`s their owners drive through `&self`, opening being the one unsafe step.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| `crates/streams/src/`                 |     7 |       275 | libuv and the PTY: streams, sockets and child processes are C objects registered by address, on the loop `crates/eventloop/src/` owns; the editor reaches the crate (`nvim-streams`) through `event/`'s re-exports and is its `Host` (`event/host.rs`: the interrupt flag, the exit, the block pool, the process-tree kill), so nothing here names editor state. A `Stream` is neither `Unpin` nor `Copy`; its owner holds it pinned and changes it through the methods on its pin (`wstream.rs`). Each region is a libuv call, a handle rebuilt from the address libuv hands back, a pin projection, or one of the PTY's libc calls (`pty/`: `forkpty`, `fcntl`, `ioctl`, `ptsname`, `killpg`, `poll`, and in the forked child `setsid`/`signal`/`execvp`, each on a `&PtyProc` the process layer lends). A child's command line, directory and environment are owned (`objects::Command`, over `argv::CStrVec`) and handed to libuv or `execvp` as `char **` only at the one spawn call; job control keeps its child list in a checked cell and its three libuv handles in one static (`proc.rs`). A read stream's block is a pool block with two offsets (`rstream::ReadBuffer`), and its consumer is handed a slice; its owners (stdin, the TUI, a socket or stdio channel) hold a `rstream::ReadStream` in place and drive it through `&self`, opening it being the one unsafe step (a child's two output streams are still bare `RStream` fields of its `Proc`). Running a command to completion is the safe `libuv_proc::run_to_exit`; what becomes of its output is `shell/system.rs`'s. |
| `event/`                              |     2 |        40 | libuv, from the editor's side: `event/channel.rs` is the one place a channel's transport is handed to libuv, by channel id; callbacks carry ids, not addresses. A transport lives in a pinned box (`Pin<Box<ChannelStream>>`, private to `Channel`), so no safe code can move or swap a registered handle: outside `event/` a transport is read through `&` and changed through the methods on its pin, and `event/channel.rs` is the one place it is projected. Each region is a call into `crates/streams/src/` on a stream or child at its fixed address, or a pin projection; `loop.rs` reads the loop's handles for the debug dump.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `os/`                                 |    13 |       134 | The operating system, and in each file only the foreign call, its declaration and the buffer it fills: libuv's `uv_fs_*` and libc's `xattr`/`FILE`/`fcntl`/`write` calls (`fs/`), `uv_os_setenv`/`unsetenv`/`homedir`, `uv_random`, `uname` and the `environ` walk (`env/`), `setlocale` and `nl_langinfo` (`lang.rs`), the `getpw*` family (`users.rs`), `tzset`/`localtime_r`/`strftime`/`strptime` (`time.rs`), `tcdrain` and the loop polls (`input.rs`), signals, `dlopen`, `iconv`, and `cshim.rs`'s declarations. Reading one variable, the working directory, `realpath`, the executable path and descriptors (`File`/`OwnedFd`/`BorrowedFd`) are `std`. What the editor makes of them -- `$VAR`/`~` expansion, `$VIM`/`$VIMRUNTIME`, the XDG directories, building the shell's command line, running it and collecting its output, buffered file I/O -- is outside, in `env/`, `shell/` and `fileio/buffered.rs`.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `crates/i18n/src/catalogue.rs`        |     1 |        19 | GNU gettext: the lookups, whose answers are copied before anything can unload a catalogue, the calls that say which catalogues to read, and gettext's own counter of locale changes. `nvim-i18n`'s template interpreter and its macros are outside. Retires with a catalogue reader in Rust.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `crates/tui/src/`                     |     4 |        47 | The terminal's libuv handles, in four files of the `nvim-tui` crate, whose others forbid unsafe code: the output tty/pipe handle on a private write loop, the startup timer, the SIGWINCH watcher and the suspend `kill` (`lifecycle.rs`); stdin's read stream, the escape and background-query timers and the line discipline's erase character via `tcgetattr` (`input.rs`); the flush's one `uv_write` (`output.rs`); and the UI events that reach libuv -- tty mode, the bell's sleep, `ui_send`'s direct write, `uv_chdir` (`events.rs`). The TUI's state is one cell (`lifecycle.rs`) for the life of the process: every callback looks it up rather than carrying its address, the lifecycle steps that turn the event loop hold nothing of it while they wait, and the files take `&mut TUIData`; the handles themselves are not in what that lends, but pinned behind `lifecycle::Handles`, which hands these four files raw pointers only (and stdin's read stream as its `ReadStream`). termkey's parser, the terminfo description, negotiation, quirks, painting and attributes are safe Rust beside them.                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| `harness.rs`                          |     1 |         8 | The C symbols the in-repo test harnesses resolve by name — the editor rows of `docs/abi-ledger.md` (`starting`, `test_disable_char_avail`, `early_init`/`event_init`, `vterm_primary_device_attr`, …) — and the C-string readers `tests/unit` still calls (`utf_ptr2char`, `utf_ptr2len`, `utf_ptr2char_info_impl`, `schar_get`), which were exports while a C harness called them. Each function is a front over its module's own form that reads a caller's pointer here; each data symbol is defined here and read or re-exported by its module, so the module forbids unsafe code. Retires row by row with the specs that resolve the names.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| `memory/`                             |     1 |         4 | The allocation family's editor host: what a failed `xmalloc` gives back (the scrollback, the memfile caches, the block pool's spare blocks) and how the process ends; the fallible reservation that reports `E342`; and the C `memchr` scan and `qsort_r` sort over a slice. The read-block pool (`blocks.rs`) lives here as safe Rust and forbids unsafe code.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `crates/memory/src/`                  |     4 |        77 | The global allocator (`allocator.rs`: malloc/realloc/free, so a `Vec` and an `xmalloc` block are interchangeable); `xmalloc` and its family over it, with the out-of-memory retry and the allocation log the unit suite reads (`lib.rs`); the C-shaped string helpers the perimeter's callers and the unit specs still call (`xstrdup`, `xmemdupz`, …); and the two owned C strings, `XString` and `ThinCString`, which adopt a `malloc` block from C and hand one back (`xstring.rs`, `thin_cstring.rs`) — the floor under every owned type in the tree.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| `crates/globalcell/src/lib.rs`        |     1 |        13 | The checked wrapper over c2rust's mutable statics; the raw static is touched here so it is nowhere else.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| `crates/slot/src/`                    |     2 |        42 | Type-stable slots (`SlotPool`, `SlotRef`): a slot's memory is never given back, so a handle reads its slot's generation word -- one load and a compare -- however long it outlives the value, and a stale one panics instead of reading freed memory. The value is reached through the slot's own address. `slot/guards.rs` lends a value through the slot's own words: `edit_at`'s edit bit, `read_at`'s counted borrow, and `lend_part_at`'s loan of one interior part (a buffer's memline) beside reads of the rest. `IdTable` is built on it, and so are the window, buffer, tab page and frame pools.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| `winlayer.rs`, `winlayer/`            |     6 |        62 | The window/buffer/position handles, the terminal handle (`Term` in `winlayer/terminal.rs`, which the emulator's callbacks, the channel and the buffer all reach a `:terminal` through), and the window's syntax block (`w_s`): constructing one is the unsafe step, dereferencing it is not.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| `crates/typval/src/{handle,store}.rs` |     2 |        36 | The value handle `ObjRef` (`ListRef`, `DictRef`, `BlobRef` and `PartialRef` are its aliases) and a dictionary's item store: constructing a handle is the unsafe step, dereferencing it is not. A value is reached from many holders at once and the evaluator re-enters at every call, so `read()`/`edit()` lend from a shared handle, counted in every build by the object's `Lent` word as a `RefCell` counts its borrows (`typval/edit.rs`); a handle points at a `Counted` -- the reference count, the `Lent` word and the registry slot beside the value, which is all a borrow lends -- held in a `Box`. `store.rs` is the item table, whose slots own boxed `DictItem`s by address; `TypVal::bit_copy` (an argument frame naming its caller's values) is the rest. Retires only with a different value model.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |

Paths are relative to `crates/nvim/src/`. "files" counts the files that
carry `#![allow(unsafe_code)]`, "unchecked" their `unsafe_stmts`; both are
checked by the ratchet (below). The list, not the table, is the contract.

## How the ratchet enforces it

`PERIMETER` in `scripts/ratchet.py` is the list, one entry per row above, each
carrying its reason. Six things follow from it:

- **Unsafe code is allowed here and nowhere else.** `check_unsafe_placement`
  fails `just ratchet --check` — so `just minimal-ci` and the pre-commit hook —
  and `just refresh` alike on any `crates/nvim/src` file whose attributes are in
  the wrong place: an `allow(unsafe_code)` off the list, generated files
  included; a file with neither attribute that is not a module file over an
  allowing descendant (the "neither" list below, computed rather than listed);
  and an allow file without `deny(unsafe_op_in_unsafe_fn)` or without its row
  named above the attribute. The message names each file, the rule it breaks
  and its two exits — finish the file, or give its module a row here with a
  reason; `--dimension unsafe_placement` prints the same list. While the files
  outside were finishing, this was a shrink-only count (`unsafe_placement`)
  beside `unsafe_stmts_outside_perimeter` (the unchecked statements off the
  list) and `files_allowing_unsafe_code`; when the first read zero the check
  went hard, and the three counts retired with the four the check implies
  (`files_without_deny_unsafe_op`, `stored_addr_handles`, `lua_raw_stack`,
  `raw_variadic_calls`, beside the long-zero `ml_get_raw` and the per-file
  `static_mut`/`variadic` counts of `os/cshim.rs`'s shim).
- **The perimeter cannot silently grow.** It needs no check of its own for
  that: every file's `unsafe_stmts` is ratcheted individually, a brand-new
  file included, so unchecked code appearing inside the perimeter is a
  violation — and moving an unsafe file into a perimeter module shows up as a
  new path at full size. A region is charged by what it _does_: every
  `;`-terminated statement, every block's tail expression and every `match`
  arm, at every depth, minimum one. Splitting `unsafe { a; b; c }` into three
  regions is not progress; deleting an operation is.
- **The list is self-pruning.** `check_perimeter` fails the run when an entry
  has no file with unchecked code behind it, so a module that finishes,
  moves or disappears has to leave the list in the same commit. A module
  reaching zero is the outcome the list is for, and it has to say so.
- **A file on the list says so in its own source.** See below.
- **The "Today" line above is written, not typed.** `sync_perimeter_doc`
  rewrites its five numbers from the same measurement, and the `--check` form
  fails when they are stale. Hand-maintained, all five drifted — the line
  claimed 48,358 outside against a real 47,002 — and a number in prose that
  nothing checks is a number nobody can cite.
- **The tables are written too.** `sync_row_tables` does the same for every
  row of the list above and for all the numbers in
  [docs/unsafe-audit.md](unsafe-audit.md): its rows (files, unchecked
  statements, `unsafe fn`s), class totals, headline and the per-file counts
  in each row's prose. A `PERIMETER` entry that is not in exactly one row, or
  a file name in a row's prose that the row does not hold, fails the run.
  While people kept them, the counts drifted (the raw-memory class read 13
  files and 221 statements against a measured 16 and 246).

To add an entry: put the path and its reason in `PERIMETER`, add the row here,
run `just refresh`, and justify it in the commit message. The number this
lowers is the number the migration is judged by, so the bar is the criteria
above and nothing softer.

## The raw vocabularies, and where each bottoms out

Three vocabularies make up almost everything the perimeter does with raw
memory: C strings, manual allocation, and pointer arithmetic. This is where
each one's floor sits and why it is not lower. The totals are the ratchet's
needles (`metrics/ratchet.json`), split per row by the same needles. Off the
perimeter a raw pointer _type_ is safe to write — it is reading through one
that needs `unsafe` — so a few appear there; they are listed too.

**C strings.**

- `*const c_char`/`*mut c_char` (`raw_cstr`, 167). On the perimeter, 145:
  the declarations of C functions that take or answer a C string
  (`os/cshim.rs` 18, `crates/i18n/src/catalogue.rs` 18, `crates/uv/src/ffi.rs` 33, `crates/luajit/src/ffi.rs` 19), the C-shaped
  string helpers, the owned strings' C views and a child's argument vector
  (`crates/memory/src/` 16), tree-sitter's names and query strings
  (`crates/treesitter/src/` 18), the fields of libuv's structs (`crates/uv/src/types.rs` 13),
  `libcall()`'s arguments and the PTY's name (`os/dl.rs` 5,
  `crates/streams/src/pty/` 1), and the C entry points the harnesses
  call (`harness.rs` 5). Off it, 22:
  a score of safe functions and fields that
  hold or hand an owned string's address (`as_ptr()`) to a perimeter callee
  without reading through it (`types/buffer.rs` 4, `cmdexpand/defs.rs` 3,
  …). The floor is the C side's signatures: a string crosses into C as a
  pointer.
- `CStr::from_ptr` (35, all on the perimeter): where a C callee's answer
  becomes a `&CStr` — `os/` 18 (`strerror`/`uv_strerror`, directory entries,
  the `getpw*` records, `environ`, locale names, `dlerror`, `ptsname`), `crates/i18n/src/catalogue.rs` 4 (a translation), `crates/memory/src/` 7 (the owned strings adopting a block), `crates/luajit/src/stack/` 5
  (`lua_tolstring`, `lua_getinfo`), `crates/treesitter/src/` 1. Each falls only
  with its callee.
- `[c_char; N]` (`cchar_scratch`, 2). On the perimeter, 1: the 400-byte
  buffer `iconv(3)` writes its probe into (`os/iconv.rs`). Off it, 1: `windowsversion()`'s always-empty string
  (`os/state.rs`), a byte table spelled in C's type. None is filled through a
  pointer by editor code.
- `slice::from_raw_parts` (15, all on the perimeter): a slice over memory C
  describes by pointer and length — `lua_tolstring`'s bytes (`crates/luajit/src/stack/` 5),
  tree-sitter's arrays (`crates/treesitter/src/` 5), the owned strings' blocks
  (`crates/memory/src/` 2), the harness's C arguments (`harness.rs` 3).

**Allocation.**

- The `xmalloc` family (`manual_alloc`, 14, all on the perimeter): the family
  itself and the owned strings (`crates/memory/src/` 12); buffers tree-sitter frees
  (`crates/treesitter/src/` 2).
- `Box::from_raw` (13) and `Box::into_raw` (9): a box parked behind an
  address — libuv handle data (`crates/streams/src/` and `crates/eventloop/src/`, 6 and 5: the loop's, a timer's, a
  write request's and a listening socket's), the value objects
  (`crates/typval/src/handle.rs` 4, taken back at the last release; they are
  `Box::leak`ed at the allocation) and a dictionary's items
  (`crates/typval/src/store.rs` 2 and 1), Lua userdata (`crates/luajit/src/stack/userdata.rs` 1
  and 2). One
  `into_raw` sits off the perimeter (`crates/apivalue/src/string.rs`): `into_raw` is
  safe, and it hands its box to a perimeter file that takes it back.
- `GlobalCell`s holding a raw pointer (`cell_raw_ptr`, 3), all on the
  perimeter: `curwin`/`CURBUF`/`CURTAB` (`winlayer/graph.rs`; `curwin` is a C
  symbol the unit suite reads). The raw escape hatches `.ptr()`/`.as_raw()`
  (`cell_ptr`, 9) are all on the perimeter too: `MAIN_LOOP` and
  `JOB_HANDLES`, which libuv holds by address (`crates/eventloop/src/lib.rs`,
  `crates/streams/src/proc.rs`), the saved termios the PTY hands to `forkpty`, and the cell's own tests (`crates/globalcell/src/lib.rs`, 3).

**Pointer arithmetic** (`ptr_arith`, 77: `.add`/`.offset`/`.sub`/
`.offset_from` and pointer `wrapping_*`). On the perimeter, 23: the Miri
stand-ins for libc's string functions and the `isspace` table read
(`os/cshim.rs` 9; `os/env/mod.rs`'s `environ` walk 2), the C-shaped string
helpers and the owned strings (`crates/memory/src/` 6), `crates/luajit/src/stack/` 2,
`crates/treesitter/src/` 2, the read stream's tail handed to libuv's read
(`crates/streams/src/rstream.rs` 1) and `harness.rs` 1. The 54 off the perimeter are not pointer arithmetic:
the needle matches any method named `add`/`offset`/`sub`, and those are the
evaluator's cursor `offset()` and the keyword and visited-file tables' `add`.
The needle keeps counting them, because one a rewrite could make grow would be
worse than one that over-counts.

No vocabulary sits higher than its foreign callee requires any more: the
read stream's block positions, the last editor-shaped item here, are offsets
into an owned block, and only the tail handed to libuv is a pointer.

## The default, and what a file has to say

`unsafe_code` is allow-by-default in rustc, so for most of the migration
nothing in the tree said where unsafe was _permitted_ to live: the answer was
the absence of `#![forbid(unsafe_code)]`, which is not a claim a file makes but
one it fails to make, and a new file inherited permission by saying nothing.
Phase 28 flipped that. `crates/nvim/Cargo.toml` now has

    [lints.rust]
    unsafe_code = "deny"

which governs the library, the `nvim` binary and the test and bench roots
alike. A file that needs unsafe — a block, an `unsafe fn`, an `unsafe trait`
or `impl`, an `unsafe extern` block, an `#[unsafe(no_mangle)]` export — carries
an inner

    #![allow(unsafe_code)]

with its other inner attributes, and `scripts/ratchet.py`'s placement check
holds where that line may appear. Three rules about it:

- **A file inside a perimeter module names its row**, in a one-line comment
  directly above the attribute — "Unsafe perimeter: the `os/` row in
  docs/perimeter.md." That allow is permanent — the module is on the list
  precisely because its unsafe does not retire — and the comment is what makes
  the difference visible while reading the file rather than the list.
- **No other file carries it.** For most of the migration a file off the list
  carried it bare, because there the count was the reason: those files were
  the debt, and each that finished dropped the allow for a `forbid`. The last
  of them did, and the placement check now refuses the line off the list. A
  file exporting a C symbol somebody else resolves is no exception any more:
  an export that is only a front over a module's own function (or a data
  symbol the module can re-export) lives in `harness.rs`, a row of its own,
  so the module it reaches forbids.
- **A generated file takes it from the generator.** A hand-written attribute
  under `crates/nvim/src/api/private/dispatch*/` or `src/lua/api_wrappers/` is
  gone at the next `just apigen`, so `tools/apigen` emits it — and only for a
  chunk that actually holds unsafe. No generated file is on the list, so
  every one takes `forbid`, and a chunk that came out holding unsafe fails
  the placement check like any other file.

`forbid` still overrides the deny and still cannot be lifted by a module
underneath it, so it remains the stronger claim and the one a finished module
takes. What retired with the flip is the metric that used to stand in for
this: `files_without_forbid_unsafe` counted files that had not made a claim,
where `files_allowing_unsafe_code` counted the ones that had made the opposite
claim, deliberately, in a line a reviewer can see — until the placement
check made that count the perimeter's own file count, and it retired too.

**There are no free `forbid`s left.** Exactly 10 files carry neither
attribute, and every one of them is a module file with a descendant on the
perimeter that allows unsafe: `allow` under a `forbid` is `E0453`, a hard
error, so writing the attribute on any of them fails to compile. They stay
bare for as long as the row beneath them does: `lib.rs`, the root of
everything; `lua/mod.rs` and `lua/executor/mod.rs` (over
`lua/executor/{luv,state}.rs`); `event/mod.rs`; and `os/mod.rs`.
Every other module file
forbids — `charset/`, `input/`, `mbyte/`, `startup/`, `strings/`,
`terminal/`, `memfile/` and `eval/` among the last, each in
the commit that finished the last of its descendants. This is the same rule as
"take a `mod.rs` last", stated for the attribute rather than for the lint.

**The cast deny stops at the same line.** Clippy's cast lints are denied
crate-wide (`[lints.clippy]`, as `unsafe_code` is); the files that allow
them are a written floor, `CAST_ALLOW_FLOOR` in `scripts/ratchet.py`,
checked both ways by every run: the files whose own casts are out of the
migration's scope (the vendored libxdiff of `crates/xdiff`, `os/input.rs`,
`os/fs/meta.rs`, `crates/treesitter/src/ranges.rs`), and `narrow.rs`, the one
module whose job is to write the deliberate narrowings, for good. A floor
row on a module root (`crates/xdiff/src/xdiffi/mod.rs`) reaches its children, so each
of them denies the lints again; anywhere else a per-file deny is redundant,
and the run fails on it.

## The types the perimeter cannot hold

The perimeter is measured in unchecked lines, and it prunes itself on them:
an entry with no `unsafe` behind it is stale by definition. That leaves one
population it structurally cannot describe: the type definitions of the
libraries this tree links or ports with their C ABI intact. c2rust hoisted
each library's structs into a per-library file under `types/`; they now live
beside the code that calls the library — a `uv_loop_t`'s layout in
`crates/uv/src/types.rs` next to the `uv_run` that needs it. Those files hold **zero**
unchecked lines, so a file row would be rejected by `check_perimeter`; some
sit inside a perimeter module anyway (`event/`, `os/`). Either way their
`#[repr(C)]` is the library's layout, not this tree's.

`FOREIGN_ABI_TYPES` in `scripts/ratchet.py` names them, on exactly the "a
foreign ABI" bullet above and nothing softer: `crates/uv/src/types.rs`,
`crates/luajit/src/abi.rs`, `os/libc.rs`, and
the two perimeter files a one-struct type joined (`crates/streams/src/libuv_proc.rs`'s
`LibuvProc`, `crates/streams/src/pty/mod.rs`'s `PtyProc`). It splits
one metric in two:

- **`repr_c_ffi_types`** — `#[repr(C)]` in those files, on the perimeter or
  off it. Not debt, but
  ratcheted like everything else, so a new foreign type is visible.
- **`repr_c_editor_state`** — `#[repr(C)]` everywhere else off the perimeter:
  this tree's own aggregates, which are transpiler residue except where a
  codec, a flexible array member or a state-machine base pins the layout.
  This is the number to drive down.

The two partition what `repr_c_outside_perimeter` used to total. A type this
tree defines and only this tree reads is not on the list however C-shaped it
looks: `api/keysets.rs` is written through byte offsets by our own generated
keydict codec, and `terminal/state.rs` is `#[repr(C)]` only because the
FFI-safety lint follows a pointer out of `Buffer`. All of those
are still expected to leave the residue column the ordinary way.
