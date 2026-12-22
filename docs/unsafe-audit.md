# The unsafe audit

This is the whole of the unsafe code in the editor, written so that someone
who does not know the code base — or Rust's `unsafe` in any depth — can check
it: what is unsafe, where it is, why it cannot be otherwise, and what would
have to change for it to go.

## The shape

Rust checks memory safety at compile time everywhere except inside `unsafe`
code, where the programmer promises what the compiler cannot verify. In this
tree that code is confined to **66 files**, holding **1,360 unchecked
statements** — every one of them on the _perimeter_ ([docs/perimeter.md](perimeter.md)),
the list of modules where the program meets something it does not own. The
other 1,167 of the editor's 1,233 source files (`crates/nvim/src`, the libuv
declarations' `crates/uv/src`, the cell's `crates/globalcell/src`, the slot pools' `crates/slot/src`, the allocation family's `crates/memory/src`, the value model's `crates/typval/src`, the event loop's `crates/eventloop/src`, the streams' `crates/streams/src`, the terminal client's `crates/tui/src`, gettext's `crates/i18n/src`, and the
emulator's `crates/vterm/src`, which has none at all) contain no
unsafe code, and all but 11 say so with `#![forbid(unsafe_code)]`, which the
compiler enforces; the 11 are module roots that cannot carry the attribute
because a file beneath them is on the perimeter. The unsafe code falls into
four classes:

- **A foreign ABI — 35 files, 936 statements.** Calls into C libraries the
  editor links: LuaJIT and its libraries, libuv (the event loop, processes,
  sockets, the terminal's I/O) and tree-sitter. The unsafe is the
  call itself, and the reads of what the library answers.
- **The operating system — 14 files, 179 statements.** System calls the
  standard library does not offer, or offers with different error text:
  libuv's file-system calls, the environment, locales, the user database,
  clocks, signals, `dlopen` and `iconv`. (The PTY's libc calls sit with
  the streams and children they serve, in the foreign class.)
- **Raw memory — 16 files, 237 statements.** The few primitives every safe
  type above them is built on: the allocator, the `xmalloc` family and the
  owned C strings, the checked cell that replaces C's global variables, the
  type-stable slots handles check their target's liveness against, and
  the handles through which the editor reaches windows, buffers and
  Vimscript values.
- **Exported test ABI — 1 file, 8 statements.** C functions and data the
  in-repo test harnesses resolve by name: a handful of editor entry points
  the functional specs' FFI, the unit harness and the old-style test harness
  reach, and the C-string readers the cargo unit suite still calls.

## How it is held

- `crates/nvim/Cargo.toml` denies `unsafe_code`, so a file can contain unsafe
  code only by writing `#![allow(unsafe_code)]` itself.
- `scripts/ratchet.py`'s placement check fails `just ratchet --check` — run by
  `just minimal-ci` and by the pre-commit hook — when that line appears in a
  file not on the perimeter list, when an allowing file lacks
  `#![deny(unsafe_op_in_unsafe_fn)]` (which makes every unsafe operation
  inside an `unsafe fn` need its own visible `unsafe { }` block), or when a
  perimeter file does not name its row in a comment above the attribute.
- Every file's count of unchecked statements is ratcheted: it may shrink and
  never grow without an explicit, justified override. A statement is what the
  code _does_ — splitting a block into smaller ones does not lower it.
- Every `unsafe fn` (162) carries a `# Safety` section saying what its caller
  must guarantee; the ratchet fails on one without. An `unsafe fn` whose
  signature shows no raw pointer needs a row in
  [docs/unsafe-fn-allowlist.md](unsafe-fn-allowlist.md), with the class of
  obligation that earns it.
- Checked builds add one check the release build compiles out: `GlobalCell`'s
  per-access main-thread check (its borrow checks, and the overlapping-edit
  check on Vimscript values, are in every build). It is the cfg
  `soundness_checks`, which `--features soundness-checks` turns on in a
  release build too. What the safe API over the unsafe code leaves to those
  checks, or to convention, is surveyed class by class in
  [docs/safe-surface.md](safe-surface.md). The functional, old-style
  and unit suites run against debug builds; whole-suite AddressSanitizer runs
  and Miri (over the crate's own tests) back them. `just miri-perimeter` runs
  Miri over the raw-memory rows' own tests alone: each of those files holds
  a `tests` module the recipe names by its whole path, and
  `just ratchet --check` fails on one that does not.

The numbers here are checked: `just ratchet --check` measures every row of
the table below (files that allow unsafe code, their unchecked statements and
`unsafe fn`s), the class totals and the headline above, and fails when one is
stale or a `PERIMETER` entry is missing from the table. To read them yourself:
`metrics/ratchet.json` holds each file's `unsafe_stmts`, `python3
scripts/ratchet.py --dimension unsafe_fns` lists the `unsafe fn`s, and `rg -l
'allow\(unsafe_code\)' crates/nvim/src` lists the files. The per-file counts
in the sections below are the same measurement, by hand.

## The rows

| row                                   | class    | files | statements | `unsafe fn`s | what it holds                               |
| ------------------------------------- | -------- | ----: | ---------: | -----------: | ------------------------------------------- |
| `crates/luajit/src/ffi.rs`            | foreign  |     1 |         67 |            0 | LuaJIT's, luv's and lpeg's declarations     |
| `lua/executor/{luv,state}.rs`         | foreign  |     2 |         33 |            8 | luv's hooks, state making                   |
| `crates/luajit/src/stack/`            | foreign  |     5 |        111 |            7 | the typed Lua stack                         |
| `crates/treesitter/src/`              | foreign  |    10 |        205 |           10 | the tree-sitter library                     |
| `crates/uv/src/ffi.rs`                | foreign  |     1 |         97 |            0 | libuv's declarations                        |
| `crates/eventloop/src/`               | foreign  |     3 |         61 |           13 | libuv: the loop, timers, signal watchers    |
| `crates/streams/src/`                 | foreign  |     7 |        275 |           53 | libuv: streams, sockets, children, the PTY  |
| `event/`                              | foreign  |     2 |         40 |            1 | libuv: a channel's transport                |
| `crates/tui/src/`                     | foreign  |     4 |         47 |            3 | the terminal's libuv handles                |
| `os/`                                 | OS       |    13 |        160 |           10 | system calls                                |
| `crates/i18n/src/catalogue.rs`        | OS       |     1 |         19 |            2 | gettext                                     |
| `memory/`                             | memory   |     1 |          4 |            2 | the allocation family's editor host         |
| `crates/memory/src/`                  | memory   |     4 |         77 |           23 | the allocator, `xmalloc`, owned C strings   |
| `crates/globalcell/src/lib.rs`        | memory   |     1 |         13 |            1 | the cell under every global                 |
| `crates/slot/src/`                    | memory   |     2 |         42 |           10 | type-stable slots and their checked handles |
| `winlayer.rs`, `winlayer/`            | memory   |     6 |         65 |            9 | window, buffer and terminal handles         |
| `crates/typval/src/{handle,store}.rs` | memory   |     2 |         36 |            5 | Vimscript value handles                     |
| `harness.rs`                          | test ABI |     1 |          8 |            5 | editor symbols the harnesses resolve        |

Paths are relative to `crates/nvim/src/`. "files" counts the files that
carry `#![allow(unsafe_code)]`; `winlayer/`'s two field-getter files hold no
counted statement of their own (their unsafe is `slot_fields!`'s expansion).

### `crates/luajit/src/ffi.rs`, `lua/executor/{luv,state}.rs` — LuaJIT, luv, lpeg

- **What:** `ffi.rs` (67) declares LuaJIT's, luv's and lpeg's C functions —
  a declaration is an unchecked promise about a C signature, and costs one
  statement each — and the inline shims over LuaJIT's header macros.
  `luv.rs` (19) holds the four hooks luv calls to run a libuv callback on the
  right Lua state; `state.rs` (16) creates and closes Lua states and opens
  the C libraries onto them.
- **Contract:** a hook runs on the frame luv calls it on, with the state luv
  hands it; a state is closed once, by the code that made it.
- **Retires:** with the embedded Lua interpreter. Not planned.

### `crates/luajit/src/stack/` — the Lua stack

- **What:** the one module that pushes, pops and reads LuaJIT's value stack
  (`mod.rs` 58, `dispatch.rs` 24, `userdata.rs` 18, `debug.rs` 9,
  `table.rs` 2). Every region is one LuaJIT call, a read of what one
  answered, a userdata block, or the read of the state's `top`/`base`
  fields. The editor's `lua/` reaches Lua only through this module and
  forbids unsafe code; its counted registry references (`lua/refs.rs`)
  are built on `reference_in`/`unreference_in`.
- **Contract:** a `Stack` is a view of a C function's frame rooted at a
  base slot. Dropping or moving a slot at or below the base aborts in every
  build. An operation that consumes values off the top (`set_field`,
  `raw_set`, `next`, `concat`, …) consumes values this view pushed — an
  `assert!` in every build. The `lua_State`
  layout is read directly: LuaJIT is pinned by `nix/deps.json`, and
  `check_state_layout` aborts on every new state whose layout drifted. A Lua
  error (a C `longjmp`) is raised only after the Rust body has returned, so
  no Rust frame is unwound by it. A userdata block holds its value beside a
  collected record: `__gc` is reachable from plain Lua
  (`getmetatable(x).__gc(x)`), so the first one drops the value and marks
  the block, a second does nothing, and the accessors refuse a marked block
  with a Lua error. A `CollectedMark` is that record read without a lookup,
  sound while its holder keeps the userdatum reachable.
- **Retires:** with LuaJIT. Not planned.

### `crates/treesitter/src/` — the tree-sitter library

- **What:** parsers, trees, queries and cursors are C objects with C
  lifetimes, held by Lua userdata whose finaliser deletes them (`mod.rs` 76,
  `node.rs` 38, `lang.rs` 24, `parser.rs` 21, `query.rs` 14, `cursor.rs` 12,
  `tree.rs` 8, `ranges.rs` 7, `logger.rs` 4, `init.rs` 1). The unsafe is the
  calls and the reads of the arrays and strings they answer.
- **Contract:** a userdata's object lives until its first `__gc` (which
  plain Lua can call early); a node, cursor or match that points into
  another userdatum's object checks that userdatum's collected record before
  every use (a node through its tree's `CollectedMark`), and a parse lends
  its parser and old tree out of their userdata while the Lua log callback
  can run. A query's strings and capture arrays are read only while the
  query is alive; the Lua stack is reached through `nvim-luajit`'s `Stack` only.
- **Known, upstream too:** `_ts_inspect_language`'s subtype off-by-one is
  upstream's behaviour, kept. (A parse re-entered from its own logger is
  refused: the parser is lent out.)
- **Retires:** if the C library were replaced. Not planned.

### `crates/eventloop/src/` — libuv's loop

- **What:** the one libuv loop, the poll timer and wake-up handle beside
  it, timer watchers and signal watchers, and `uv_strerror`/`uv_err_name`
  as static strings (`lib.rs` 32, `timer.rs` 15, `signal.rs` 14). Each region is a libuv call, a place read or write of
  the loop's static, or a watcher rebuilt from the address libuv hands
  back to a callback.
- **Contract:** the loop is a static, so it never moves; it is libuv's from
  `init` to `close`, and a use before `init` panics. A timer is boxed and
  freed by its own close event; a signal watcher stays where its owner
  opened it (`SignalWatcher::open`, the one unsafe step). Events are held
  in a table by id (`queue.rs`, which forbids unsafe code); the C-shaped
  event (`RawEvent`: a handler and one word) is the only one whose making
  is unsafe.
- **Checked by:** both ASan suites; `tests/queue.rs` for the queue table.
- **Retires:** if the C library were replaced. Not planned.

### `crates/streams/src/` — libuv's streams and processes, and the PTY

- **What:** streams, sockets and child processes are C objects libuv holds
  _by address_ (`socket/mod.rs` 65, `proc.rs` 63, `pty/mod.rs` 36,
  `rstream.rs` 34, `stream.rs` 31, `libuv_proc.rs` 30, `wstream.rs` 16).
  Each region is a libuv call, a handle rebuilt from the address libuv
  hands back to a callback, a pin projection, or one of the PTY's libc
  calls: `forkpty`, `fcntl`, `ioctl`, `ptsname`, and in the forked child
  `setsid`/`execvp`.
- **Contract:** a registered handle never moves: a stream is neither
  `Unpin` nor `Copy`, so safe code cannot move or swap one. The C-shaped
  event (`RawEvent`: a handler and one word) is built only here and by the
  loop's own watchers. The crate names no editor state: the interrupt
  flag, the exit, the block pool and the process-tree kill are its `Host`,
  installed once (`event/host.rs`). The `# Safety` sections say the rest: "`stream` has been through
  `rstream_init`", "`uv_loop` is live and `stream` points at storage that
  does not move afterwards".
- **Owned, handed over by address:** a child's command line, directory and
  environment are an owned `Command` (`CStrVec`: the words and the
  NULL-terminated vector over them), lent to `uv_spawn`/`execvp` at the
  one spawn call and freed by `Drop`. A read stream's block is a pool block
  with two offsets, and its consumer takes a slice.
- **Checked by:** both ASan suites; the crate's own tests for the read
  buffer, the argument vector, the socket addresses and the wait status.
- **Retires:** with libuv. Not planned.

### `event/` — a channel's transport

- **What:** the editor's side of the streams (`channel.rs` 35, `loop.rs`
  5): a channel's stream or child reached at its fixed address, and the
  loop's handles walked for the debug dump.
- **Contract:** a channel's transport sits in a pinned box
  (`Pin<Box<ChannelStream>>`, private to `Channel`); `event/channel.rs` is
  the one place it is projected. Callbacks carry a channel id rather than
  an address wherever libuv allows it.
- **Retires:** with a typed child owner (below), and with libuv.

### `crates/tui/src/` — the terminal's libuv handles

- **What:** the output tty/pipe handle on a private write loop, the startup
  timer, the window-size signal and the suspend `kill` (`lifecycle.rs` 18); stdin's
  read stream's opening, the escape and query timers and `tcgetattr` (`input.rs` 14);
  the UI events that reach libuv (`events.rs` 10); the flush's one
  `uv_write` (`output.rs` 4).
- **Contract:** the TUI's state is one cell for the life of the process;
  every callback looks it up rather than carrying its address, and the
  lifecycle steps that turn the event loop hold no borrow of it while they
  wait. The key parser and the terminfo description are crates of their own
  (`nvim-termkey`, `nvim-terminfo`) that forbid unsafe code; negotiation and
  painting are safe Rust beside these files.
- **Retires:** with libuv. Not planned.

### `os/` — the operating system

- **What:** in each file only the foreign call, its declaration and the
  buffer it fills: libuv's `uv_fs_*` and libc's `xattr`/`FILE`/`fcntl`/`write`
  (`fs/` 43), the environment, `uv_random`, `uname` and the `environ` walk
  (`env/mod.rs` 13), `setlocale`/`nl_langinfo` (`lang.rs` 3),
  the `getpw*` family (`users.rs` 8), the clocks and `strftime`/`strptime`
  (`time.rs` 8), `tcdrain` and the loop polls (`input.rs` 3), the
  signals (`signal.rs` 5),
  `dlopen` for `libcall()` (`dl.rs` 13), `iconv` (`iconv.rs` 7), process
  inspection (`proc.rs` 7), and the C library surface the `libc` crate
  lacks (`cshim.rs` 55: declarations — among them the three C globals
  `environ`, `stdout` and `stderr`, `static mut` because C writes them — and the stand-ins the Miri lane runs instead of
  libc, one of them the C-variadic `snprintf`).
- **Contract:** each region's `// SAFETY:` comment names the buffer and
  length handed to the call; descriptors the editor owns are
  `std::fs::File`/`OwnedFd`/`BorrowedFd`, so closing one twice is not
  expressible. Reading one variable, the working directory, `realpath`,
  the executable path and opening files are `std`, not here.
- **Retires:** never; this is the operating system.

### `crates/i18n/src/catalogue.rs` — gettext

- **What:** the two lookups (`gettext`, `ngettext`), the three calls that say
  which catalogues and codeset, and `_nl_msg_cat_cntr`, the counter gettext
  bumps when the locale changes (19), with the Miri lane's stand-ins.
- **Contract:** every argument is a `&CStr`. An answer that is not the msgid
  itself is copied at once, as gettext promises it only until the next change
  of catalogue; the counter is read and bumped on the thread messages are
  looked up on.
- **Retires:** with a `.mo` reader in Rust. Not planned.

### `memory/` — the allocation family's editor host

- **What:** the host the `crates/memory/src` family calls when an
  allocation fails (`try_to_free_memory`: the scrollback, the memfile
  caches and the block pool's spare blocks), the fallible reservation that
  reports `E342` instead of ending the process, and the C library's
  `memchr` and `qsort_r` over a slice. The block pool (`blocks.rs`, a list
  of spent `Vec<u8>` blocks) is safe Rust beside them.
- **Contract:** no borrow of what `try_to_free_memory` frees may be live
  across an allocation (its `# Safety`); `qsort_by` sorts `Copy` items, which
  `qsort_r` may move as bytes.
- **Retires:** never.

### `crates/memory/src/` — the allocator, `xmalloc`, owned C strings

- **What:** the `xmalloc` family with its out-of-memory retry and the
  allocation log the unit suite asserts sequences against, and the C-shaped
  string helpers (`xstrdup`, `xmemdupz`, …) the perimeter's
  callers and the unit specs still call (`lib.rs`); `XString` and
  `ThinCString`, the owned NUL-terminated strings that adopt a `malloc`
  block from C and hand one back (`thin_cstring.rs`, `xstring.rs`). What a
  failed allocation gives back, and how the process ends when even that did
  not help, are the program's (`Host`).
- **Contract:** a block from the family is freed once, with `xfree`; the
  retry runs the host's `release`, so no borrow of what it frees may be
  live across an allocation (`Host::release`'s `# Safety`); a string
  helper's caller supplies NUL-terminated input and a destination of the
  stated size.
- **Retires:** the pointer-form string helpers go with their last perimeter
  and unit-spec callers; the family stays.

The global allocator (`allocator.rs`) is the same crate's:

- **What:** Rust's global allocator over the same libc `malloc` the
  `xmalloc` family uses (`malloc`, `posix_memalign`, `realloc`, `free`; 16).
- **Contract:** because both sides draw from one allocator, a block can cross
  the C boundary in either direction without a copy; adopting a `malloc`
  block as a smaller-capacity `Vec` is sound because `free` and `realloc`
  ignore the stated size. The `GlobalAlloc` trait's own contract covers the
  rest. A refused request calls out (cold, out of line) to the safe
  out-of-memory exit (the host's `refused`, `startup/out_of_memory.rs` in the editor); the allocator holds no
  state, so that exit may allocate through it again.
- **Retires:** never.

### `crates/globalcell/src/lib.rs` — the cell under every global

- **What:** `GlobalCell<T>`, the replacement for the C globals c2rust
  rendered as mutable statics: one `UnsafeCell` and the `Sync` promise
  (13).
- **Contract:** editor state is touched from the main thread only, and no
  reference handed out by `with`/`with_mut`/`with_field` overlaps another
  access to the same cell. **The borrows are checked in every build**,
  RefCell-style in a word beside the value (a conflicting re-entry panics;
  a `with`/`with_field` loan is a node in the borrower's frame, so a write
  checks only the loans open on its cell). **The thread is a contract**,
  held by keeping the ways off the main thread few and audited (luv's
  thread states and their function list, the panic hook and the
  allocation-failure path, and thread starts, which clippy refuses outside
  an audited site; [safe-surface.md](safe-surface.md) S2), and checked on
  every access in checked builds only. The value comes first (`repr(C)`),
  so the exported cells keep their C address. `ptr()`, the raw
  escape hatch, is used only on the perimeter (9 sites: the globals libuv
  holds by address, and the cell's own tests).
- **After an emergency** (`emergency`, every exit that abandons) the
  interrupted frames' borrows stay recorded, as nothing can give them back.
  A write that meets a shared loan goes on only past the loans above
  `emergency`'s own frame (the interrupted ones); one below it, made by the
  exit itself, still panics. An exclusive borrow is one state word with no
  owner in it, so a conflict with one goes on for the rest of the exit --
  `getout` too, on `preserve_exit`. Narrowing that further would cost every
  `with_mut` a store of its frame; clearing the flag after the swap files
  instead would turn an `E41` inside a `with_mut` into an abort in
  `getout`, losing `VimLeave` and the ShaDa write.
- **Retires:** never; it is the replacement.

### `crates/slot/src/` — type-stable slots

- **What:** `SlotPool<T>`, which allocates each slot once and never gives
  its memory back, `SlotRef<T>`, a `Copy` handle of the slot's address and
  the generation its value was handed out under, and `SlotBox<T>`, the one
  owner of a value in its type's pool, and the guards a value is lent
  through (`guards.rs`): `SlotEdit` (the edit bit), `SlotRead` (a
  counted borrow) and `SlotPart` (one interior part lent mutably beside
  reads of the rest -- a buffer's memline) (`lib.rs` 22, `guards.rs` 20):
  the header reads (generation, index, reader count), the value's writes,
  reads and drops as it enters and leaves a slot, the dereferences of a
  live handle, a detached slot, a vacant place being filled, the pool's own
  borrow and the guards, and the `unsafe fn`s that take a value address
  apart (`slot_of`, `generation_at`, `word_at`, `SlotRef::from_parts`; the
  graph handles' constructors and checks from a bare address) or lend
  through one (`edit_at`, `read_at`, `check_write`), with their tests.
  `IdTable`/`ViewTable` (`id_table.rs`, forbid) are built on it, and
  so are the window, buffer, tab page, frame and terminal pools
  (`winlayer/handles.rs`, forbid; `winlayer/terminal.rs`).
- **Contract:** a slot's value is initialised exactly while its generation
  is odd; every handle is handed an odd generation, and emptying a slot
  moves it on (to even, or to zero for a slot that reached the limit, which
  is never reused). Because the memory stays a `Slot<T>` for the rest of the
  run, reading the generation through any handle ever made is sound, so a
  dereference is one load and one compare, and a stale one panics. A pool
  has no destructor: every pool is a field of a static. A value address
  handed to any of the value-address `unsafe fn`s must be a slot's
  (`SlotRef::raw`). The generation's top bit is the edit bit: `edit_at`
  sets it while its guard lends the value, so every exact compare refuses
  meanwhile; `read_at` counts its guard, and an edit, `check_write` or
  emptying the slot refuses while the count is not zero. `lend_part_at`
  counts one reader and sets the reader word's top bit, so a second part
  loan and a part read (`check_part_unlent`) refuse; the part lives in an
  `UnsafeCell` and is reached only through these. `abandon_loans` zeroes
  every guard's mark, and takes the `Emergency` token only
  `global_cell::emergency` makes, which never returns (their guards'
  frames never resume). A `SlotRef` lends only through
  those guards (no `Deref`), and `get_mut` (the pool's uncounted borrow) is
  private to the crate, used only by `IdTable`, which hands out no handle.
- **Retires:** never; it is the floor the window, buffer and tab page
  handles stand on.

### `winlayer.rs`, `winlayer/` — the window, buffer and terminal handles

- **What:** `Win`, `Buf`, `TabPage`, `FrameRef`, `PosRef` and the
  terminal handle `Term` — each a
  `Copy` value over one pointer (`winlayer.rs` 9, `graph.rs` 17,
  `deref.rs` 40 — the checked handles, `edit()`/`read()` and the
  `slot_fields!` place getters and setters that `deref/buf_fields.rs` and
  `deref/win_fields.rs` expand —, `terminal.rs` 1). Building one from an address is the
  unsafe step; dereferencing it is not. A terminal handle is a
  slot handle of its own pool. `curwin`/`CURBUF`/`CURTAB` are cells
  holding a raw pointer (`curwin` is a C symbol a functional spec reads).
- **Contract:** the constructor's caller promises the object is live when
  the handle is made: the handle takes its slot's generation then. The
  handle registries build handles from ids and are safe. Every
  `Win`/`Buf`/`TabPage`/`FrameRef` dereference compares that generation
  with the slot's header (`winlayer/deref.rs`: one load, one compare), and
  a slot's memory is never given back, so a handle that outlived its object
  panics instead of reading freed memory or the slot's next tenant.
  **The re-entry rule:** a handle held across a call that may fire an
  autocommand or run Lua or Vimscript is re-derived from its id afterwards
  (now checked: the stale use panics), and no `&mut` reached through one is
  held across such a call (`Win`, `Buf`, `TabPage`, `FrameRef` and
  `PosRef` lend no reference but through checked guards, so a breach
  panics; S5 in [safe-surface.md](safe-surface.md)). A freed window's block is an owned
  `ParkedWindow`, freed by dropping it; freeing an unregistered window is
  debug-asserted impossible.
- **Retires:** only with a different object model (owning registries with
  ids end to end). Not planned; the settled verdict is that re-entry handles
  stay handles.

### `crates/typval/src/{handle,store}.rs` — Vimscript value handles

- **What:** `ObjRef`, the one handle type behind `ListRef`, `DictRef`,
  `BlobRef` and `PartialRef` (`handle.rs`, 28, four of them test cases):
  the `Counted` each points at -- the
  reference count, the borrow word and, for a list or a dictionary, the
  registry slot and the deep copy's memo, beside the value -- reached field
  by field through the handle's pointer, the lending of the value,
  allocation and release, the collector's registry views, the deep copy's
  memo, `TypVal::bit_copy` and its one user, and the raw bridges for callers
  that still hold a pointer; and a dictionary's item store (`store.rs`, 8):
  a hash table whose kept slots own boxed `DictItem`s by address.
- **Contract:** a value is reached from many holders at once and the
  evaluator re-enters at every call, so a List, Dict or Blob value is
  borrowed only through `read()` and `edit()` from a shared handle. **Every
  build counts both:** any number of reads or one edit, as a `RefCell` (the
  object's `Lent` word, `typval/edit.rs`); a partial is never written once
  built, except by its last holder (`PartialRef::get_mut`). Neither borrow
  reaches the words beside the value, whose fields are `handle.rs`'s alone:
  the count is written only by a handle's clone and drop and by a scope's
  counted seed (`DictSeed`/`ListSeed`), the registry is entered and left
  only with `handle.rs`'s `RootKey`, and a memo names a copy only under the
  `CopyWalk` that holds it. `bit_copy` duplicates a value without its
  reference: exactly one of the two may be released
  (`docs/unsafe-fn-allowlist.md`); its one user is
  `CallFrame::push_borrowed`, whose frame borrows the value for its own
  lifetime. The collector's registry views take a reference, and a
  structure is freed only when the view's is the last. The item table's
  entry type is `store.rs`'s and no slot is reachable outside it: an item
  enters as a box and leaves as one, so a table moved, swapped or replaced
  whole still owns each of its items once.
- **Retires:** only with a different value model.

### `harness.rs` — editor symbols the harnesses resolve

- **What:** the editor rows of [docs/abi-ledger.md](abi-ledger.md):
  `starting` and `test_disable_char_avail` (the old-style harness's
  overrides), `early_init`/`event_init` (the unit harness boots the editor),
  `display_tick`, `vterm_primary_device_attr` (the DA1 answer a `:terminal`
  is made with), the autocommand block pair and two UI events; and four
  functions that were exports until their C callers went -- the UTF-8
  readers and `schar_get` -- which `crates/nvim/tests/unit` still calls as
  Rust (8 statements).
- **Contract:** each function is a front over its module's safe slice form
  that reads the caller's pointer here — the UTF-8 readers read at most one
  sequence, stopping at the NUL. Each data symbol is defined here and
  read or re-exported by its module, so the module forbids unsafe code.
- **Retires:** row by row, with the spec that resolves the name; the four
  readers when the cargo unit cases that call them read slices.

## Soundness by contract

What is still sound by a rule the type system does not hold. (The Lua
stack's consuming operations, the handle borrow model, the value bit
copies, the container header words and the dictionary item store were
here; all closed: an always-on check, [safe-surface.md](safe-surface.md)
S7, guards on every handle, S5, a lifetime on the argument frame with
copies elsewhere, S10, the header beside the value it lends, S11, a
table that owns its items, S12, and the TUI's libuv handles pinned out of
the `&mut TUIData` the painters borrow, S14, and a lent buffer line
counted in its memfile, which refuses every walk while it is out, S13.)

Nothing is left on this list: the emulator's offset keepers, the last
row, went with its C interface -- nothing reads libvterm's layout any
more, so the structs carry no slot for one.

## Every row closed

Each class [safe-surface.md](safe-surface.md) found in the safe surface,
and each row this file listed as sound by contract, is closed one of three
ways -- a type that holds the invariant, a check that is always on, or an
`unsafe fn` with a real contract. There is no fourth state; the detail of
each is its section in [safe-surface.md](safe-surface.md).

| row     | what it was                       | closed by                          | where                                                                                             |
| ------- | --------------------------------- | ---------------------------------- | ------------------------------------------------------------------------------------------------- |
| S1      | `GlobalCell` re-entrant borrows   | always-on check                    | `global_cell.rs` loan word                                                                        |
| S2      | main-thread confinement           | `unsafe fn` contract               | the ways off the main thread (`nlua_init`'s thread states, libuv work)                            |
| S3      | `SharedCell<T>`                   | type                               | `global_cell.rs`                                                                                  |
| S4      | `ConstTable<T>`                   | type                               | `global_cell.rs`                                                                                  |
| S5      | `Copy` handles lending `&`/`&mut` | type (checked guards)              | `crates/slot/src/`, `winlayer/`                                                                   |
| S6      | value-handle edits                | always-on check, type for partials | `crates/typval/src/handle.rs`                                                                     |
| S7      | Lua stack consuming operations    | always-on check                    | `crates/luajit/src/stack/`                                                                        |
| S8      | event handles' `DerefMut`         | type                               | `crates/streams/src/stream.rs` field writers, `Incoming`                                          |
| S9      | a safe fn adopting a raw pointer  | `unsafe fn` contract               | `treesitter::push_tree`                                                                           |
| S10     | value bit copies                  | type                               | `CallFrame`, copies                                                                               |
| S11     | container header words            | type                               | `Counted<T, H>` (`handle.rs`)                                                                     |
| S12     | dictionary item store slots       | type                               | `DictTab` (`store.rs`)                                                                            |
| S13     | line cache slices                 | always-on check                    | `LineText` + `MemFile::lend_text` (`winlayer/deref.rs`, `nvim-memfile`); `MemPin` for `HeldLines` |
| S14     | TUI libuv handles under `&mut`    | type                               | `lifecycle::Handles`                                                                              |
| S15     | emergency abandons                | type                               | `global_cell::Emergency`                                                                          |
| keepers | emulator offset keepers           | deleted with the C interface       | —                                                                                                 |

## Listed for later

Editor-shaped residue on the perimeter, each with what removes it.

- **A child's output streams are bare `RStream`s.** A job's stdout and
  stderr stay raw fields of its `Proc`, driven through the `event/`
  functions that take `*mut RStream`, where stdin, the TUI and the socket
  and stdio channels hold a `ReadStream`. The owner gates its safe
  operations on "has a read block", and a job's stderr is connected by the
  spawn but gets its block only when read, so a gated `close` would leak
  its handle. Removed by a "registered" flag on `Stream` (set when libuv
  takes the handle, cleared by its close callback): `Proc`'s streams become
  `ReadStream`s, `close` gates on registered and `start`/`consume` on the
  block, and `open` can then take `Pin<&Self>` with a `Drop` assertion,
  leaving no unsafe step at all.
- **The child object model.** `Proc` is the first field of
  `LibuvProc`/`PtyProc` and is cast to and from them (`Child::pty`, a
  `field:` row of [docs/unsafe-fn-allowlist.md](unsafe-fn-allowlist.md));
  a channel's `Stream`s are built by `Conn::new` and projected out of their
  pin by `event/channel.rs`. Removed by a typed child owner -- one value
  owning the `Proc` and its kind's handle, driven through `&self` as
  `ReadStream` and `SignalWatcher` are -- which first needs a design for
  re-entry: a libuv callback reaches a child while a caller up the stack
  holds it. Roughly a hundred statements of `event/` by estimate.
- **The 10 `test` rows of [docs/abi-ledger.md](abi-ledger.md).** Eight are
  defined in `harness.rs`, plus `curwin` and `win_col_off` in
  `winlayer/graph.rs`; they exist for Lua clients in this repository: the
  functional specs' FFI and the old-style harness. `harness.rs` retires row
  by row with the spec that resolves each name.
- **`harness.rs`'s four C-string readers.** `utf_ptr2char`, `utf_ptr2len`,
  `utf_ptr2char_info_impl` and `schar_get` are no longer exports, and
  `crates/nvim/tests/unit` is their only caller. Removed by having those
  cases read the slice forms, which leaves the file's unsafe code to the
  `HarnessString` reader alone.
- **The cast floor's perimeter files.** `os/input.rs`, `os/fs/meta.rs`,
  `crates/treesitter/src/ranges.rs` and `crates/xdiff`'s vendored files still allow
  clippy's cast lints (`CAST_ALLOW_FLOOR` in `scripts/ratchet.py`).
  Removed by finishing each file's casts, which drops its row.
