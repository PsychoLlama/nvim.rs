# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [CalVer](https://calver.org/).

## [Unreleased]

### Changed

- The diff engine (libxdiff) is a crate of its own, `nvim-xdiff`: safe Rust with no dependencies, taking two texts and its options and answering line-range hunks or a unified diff. Which bytes are whitespace is the caller's table rather than a read of the C locale.
- The terminal emulator behind `:terminal` (libvterm) is a crate of its own, `nvim-vterm`, with no dependencies: what it cannot know about text — how codepoints cluster, how wide a cluster is, what a cell stores for one — it asks its host through a `Glyphs` trait instead of reading the editor's options and glyph cache. Its API is Rust's rather than libvterm's: `Terminal`, `Cell`, `Color` and the rest without the `VTerm` prefix, properties, pen attributes and keys as enums that carry their values (`Prop`, `Attr`, `Key`), and reads that return what they found (`cell(pos) -> Option<Cell>`).
- Unicode text primitives are a crate of their own, `nvim-unicode`: the lenient six-byte UTF-8 codec, `Codepoint`, grapheme clusters, case folding, width classes and the utf8proc tables. What depends on settings stays in the editor: case mapping ('casemap', the locale) is a `CaseMap` trait on `Codepoint`, display width applies 'ambiwidth'/'emoji'/`setcellwidths()` to the crate's width class, and Arabic's lam-alef join is passed to the cluster readers.
- The two regexp engines are a crate of their own, `nvim-regexp`, depending only on `nvim-unicode` and the new `nvim-pos` (line and column numbers): what a match needs from an editor it asks a `Host` trait, and a `Regex` type matches Vim patterns against plain strings with no editor at all.
- The terminal key parser is a crate of its own, `nvim-termkey`: a `Reader` that is pushed bytes and read for `Key`s (an enum of characters, named keys, mouse events, reports and control strings, borrowing the reader), in place of libtermkey's key record and result codes.
- Terminal descriptions are a crate of their own, `nvim-terminfo`, with no dependencies: the system terminfo database (`Description`), the built-in fallbacks and the working subset a screen painter keeps (`Entry`, indexed by a `Cap` enum), and `tparm` as `expand`/`expand_into`.
- Keys and their `<>` notation are a crate of their own, `nvim-keys`, depending only on `nvim-unicode`: `Key`, `SpecialKey` and `ModMask`, reading and writing `<C-S-Up>`, `replace_termcodes`, and the `K_SPECIAL` byte encoding, with no editor. What only an editor knows ('isprint', the running script for `<SID>`, the leader keys) it asks a `Host` trait, and what it refuses is an error value rather than a message.
- The expression parser behind `nvim_parse_expression()` and command-line expression highlighting is a crate of its own, `nvim-vimlexpr`, depending only on `nvim-unicode` and `nvim-keys`: tokens and nodes are enums (`TokenKind`, `NodeKind`) over an `Ast` arena, errors are untranslated message ids with a position, highlight groups are an enum, and the lexer is usable alone. Vim's number-literal reader (`vim_str2nr`) moved with it as `vimlexpr::number`.
- The MessagePack codec (libmpack) is a crate of its own, `nvim-msgpack`, with no dependencies: a `Token` enum that carries its value, a `Reader` and `Writer` over input and output that arrive in pieces, the object walk (`Parser`), and msgpack-RPC envelopes (`rpc::Session`). `vim.mpack.Unpacker` no longer crashes on a string nested exactly as deep as its parser (upstream segfaults).
- The extmark tree is a crate of its own, `nvim-marktree`, with no dependencies: `MarkTree<P>` is generic over what a mark carries, and of a key's flag word it owns six bits and counts the other ten (tags) without knowing what they mean; the editor says they are decoration kinds. Walks are methods on the tree taking a detached `Cursor`, and lookups answer `Option`s.
- `'errorformat'` is a crate of its own, `nvim-errorformat`, depending only on `nvim-regexp`: `Errorformat::compile` translates the option and `parse_line` matches a line into plain `Fields`, with the regexp engine (`Engine`) and the files, buffers, directory stack and list (`Host`) left to the caller; `Plain` is both for a caller with no editor. A `%O`/`%P`/`%Q` format whose `%r` tail is the whole line now acts once, where it used to act twice on a line read with its newline.
- Fuzzy matching is a crate of its own, `nvim-fuzzy`, depending only on `nvim-unicode`: `find` scores a pattern against a candidate, both as codepoints, and answers the score with the positions behind it or `None`; case and what a word is are a `CharClass` the editor answers from 'casemap' and 'iskeyword'.
- The type-stable slot pools are a crate of their own, `nvim-slot`, depending only on `nvim-globalcell`: `SlotPool`, the generation-checked `SlotRef` and its counted guards, and the id tables built on them. The editor's handles over a pool's types (`Op`, `FcId`, `CondId`, `ExcId`, `QfId`) are newtypes now, not aliases.
- libuv's bindings are a crate of their own, `nvim-uv`, depending only on `libc`: the declarations, the struct layouts (checked against the linked library's own sizes) and the error names. It links the library, so the editor's build script no longer does.
- The two-level event queue is a crate of its own, `nvim-multiqueue`, with no dependencies: `Queues<E>` is a value generic over its event, and the editor keeps one in a cell with its main and fast queues reserved.
- The event loop is a crate of its own, `nvim-eventloop`, over `nvim-uv`, `nvim-multiqueue` and `nvim-globalcell`: the one libuv loop and its poll, the main and fast queues with their owners and job helpers, timers, signal watchers and the inbox other threads post to. Streams, sockets and child processes stay in the editor and register their handles with `eventloop::uv_loop()`; job control keeps its own child list and handles.
- `GlobalCell` is a crate of its own, `nvim-globalcell`, depending only on `nvim-mainthread`: the checked cell, its borrow-conflict reports and the emergency exit. Field selectors and `state_record!` stay in the editor, whose `global_cell.rs` holds no unsafe code now.
- LuaJIT's bindings and the typed stack are a crate of their own, `nvim-luajit`, depending only on `nvim-uv`: the C API declared (with luv's and lpeg's entry points), `Stack` with its userdata and `lua_functions!` dispatch, and the link to the three archives. The editor's counted registry references (`reference`, `take_reference`, `vim.NIL`) are a trait over `Stack`, `lua::refs::StackRefs`.
- `vim.json` (Lua CJSON) is a crate of its own, `nvim-cjson`, depending only on `nvim-luajit`: the encoder, the decoder and the C-locale `strtod`/`%.14g` they rest on, with the tests that hold those two to libc's.
- The `linematch` diff refinement is a crate of its own, `nvim-linematch`, with no dependencies: `align` answers a `Decision` (the set of buffers that show a line) per line of the aligned block.
- `linematch` takes the alignment with the fewest changes of decision when several tie, as it was meant to: unrelated lines no longer get a filler line in the middle of the block.
- `vim.diff()`: a negative `interhunkctxlen` is treated as zero.

## [2026.11.24-95d83729e6]

### Changed

- The event layer's read streams, signal watchers, listening sockets and child command lines are owned Rust types driven through safe methods, registering with libuv being the one unsafe step; clippy's lossy-cast lints are denied crate-wide rather than opted into file by file.

### Fixed

- A `--listen`/`serverstart()` address longer than 255 bytes was silently truncated.

## [2026.11.23-03b1bf7c52]

### Changed

- Windows, buffers, tab pages and frames live in type-stable slots, and every dereference of a handle checks the slot's generation: a handle that outlived its object panics where it is used instead of reading freed memory or the slot's next tenant. They, lists, dictionaries, blobs, buffer lines and terminals are lent only through counted guards (any number of reads or one edit, checked in every build), so a borrow held across user code that changes the object is caught where it happens.

### Fixed

- A `DiffUpdated` handler that closed a window freed it under the redraw, option setter or `:diffget` that fired the event; window closes are now refused there (E1312).
- `:tabclose` looped forever when the current window was a float that refused to close (a modified buffer with 'nohidden', or the autocommand window).
- `spellsuggest()` that hit its 'spellsuggest' `timeout:` raised `Vim:Interrupt` instead of answering the suggestions found so far.
- A timer started after a long stretch without an event-loop iteration fired early by the length of that stretch.
- After `:restart`, the new server kept running with no UI once its client died; and a server whose client died at a startup `-- More --` prompt waited forever for a key.

## [2026.11.17-3c323fb9b5]

### Changed

- A panic now ends the process the way a deadly signal does (swap files written out, terminal restored, message and backtrace logged, then abort), input that used to panic is an error instead, and a failed Rust allocation takes upstream's `E41` exit rather than a bare abort (`docs/panic-policy.md`).

## [2026.11.15-fd1efed7e4]

### Changed

- Built on stable Rust (1.100) instead of a pinned nightly. Nightly is kept only for the three lanes that need its `-Z` flags: Miri, AddressSanitizer and the randomized-layout build.

## [2026.11.11-84ff67e6c4]

### Changed

- Split every function over two hundred lines along its own seams, leaving no `goto`-shaped labelled block. It reaches the screen redraw, the statusline, the mode message, the hit-enter and `--More--` prompts, command-line colouring, computed folds, the mouse, closing windows, `:edit`, reading and writing files, swap-file recovery, `:!` filters, `:source`, startup, user functions and autocommands, the command line and its history, `:put`, `o`/`O` and text formatting, Insert-mode keys and `CTRL-X` completion, word and sentence motions, search and `searchcount()`, `match()`, `tr()`, `json_decode()`, `:map` and user commands, both regexp engines, spell checking (word lookup, sound-folding, `.aff` files, `'spelllang'`), extmarks, the terminal emulator and `sockconnect()`.
- Told a decoded character, a key and a byte apart (`Codepoint`, `Key`, `u8`) instead of carrying all three as one C `int`. It reaches character classes, widths and case folding, `'iskeyword'`, `'matchpairs'` and `%`, `:digraphs`, `confirm()` hotkeys, `'cinkeys'`/`'indentkeys'`, `CTRL-W` commands, register names, and every place a key is read from text or written back as text.
- Gave the remaining refusals typed errors, said once where the message is put out: Ex command parsing (ranges, modifiers, counts, `++opt` and file-name expansion), `:set`, dialogs and `confirm()`, the swap-file prompt, `:checktime`, the shell, sessions, `:source`, windows, Lua conversion and the msgpack codec. `:syntax include <cword>` with no word under the cursor no longer puts out an empty error line.

### Fixed

- Typing `ā`, `Ă` or `ă` in Insert mode fired the 'cinkeys'/'indentkeys' `o`, `O` and `=word` reindents (their code points were the values of three internal pseudo-keys).

## [2026.11.07-134f6fc430]

### Changed

- Gave the editor's results and numbers Rust types: each command and file family reports its own error type once, where the message is said, instead of a message followed by `-1`, `0` or `false`; lines, columns, window/buffer/tab handles and keys are distinct types (`LineNr`, `ColNr`, `Handle`, `Key`) rather than one C `int`; and clippy's cast lints are denied in every module outside the perimeter, so a narrowing is written once, by name. An API value is 8 bytes smaller.

### Fixed

- With `'showcmd'` on, a modifier key waiting for the next key overran the pending-key buffer.
- An `<expr>` abbreviation triggered by Esc, CTRL-O or Tab saw a wrong `v:char` (U+011B for Esc).
- `:highlight {group}` refused with E415, E416, E417, E475 or E423 still re-derived every group and redrew the UI as if it had worked.

## [2026.11.02-732b23427e]

### Changed

- Confined unsafe code to a short list of modules where the editor meets C libraries, the operating system or raw memory, and made the build's checks refuse it anywhere else; [docs/unsafe-audit.md](docs/unsafe-audit.md) says what each holds and why. The terminal emulator, the TUI's terminfo description and key parser, the event queue, the editor's hash tables and growable arrays, and the extmark tree are safe Rust, and a channel's transport can no longer be moved while libuv holds it.

### Fixed

- `confirm()` ignored a multibyte hotkey: with `&été` among the choices, typing `é` did not pick it.
- A `$LINES` or `$COLUMNS` too large for a C `int` was parsed with undefined results by the TUI; it is ignored.

## [2026.10.30-9049d0284d]

### Changed

- Rewrote the API, the RPC transport, channels, remote UIs and the Lua seam in safe Rust over a typed Lua stack: the generated `vim.api` bindings, the Lua executor and standard library, `vim.mpack`, `vim.json` and the tree-sitter bindings all reach the `lua_State` through one module, and channels, jobs, timers and attached UIs are owned records found by id.

### Fixed

- A tree-sitter logger callback (`parser:_set_logger()`) that raised an error aborted the editor instead of raising it to the `parser:parse()` caller.

## [2026.10.28-6da68164b8]

### Changed

- Rewrote the editing core and the screen over data they own: autocommands, registers and the clipboard, insert mode and changes, operators, completion and indenting, Normal mode and the command line, folds, marks, diff (the block list), decorations, windows, the statusline and the drawing of every buffer line. The fold, mark, diff and decoration stores are owned collections that survive an autocommand or Lua callback changing them mid-walk. Release builds now log as upstream's do: warnings and errors only, with no line written per key.

### Fixed

- Shifting the numbered registers left `"1` and `"2` sharing their ShaDa extra data, freed twice by the next yank or `:wshada`.
- `o` hung forever when `'comments'` had an offset of a bare `-` (`sr-:/*`).
- A `'foldexpr'` that ran `set fdm=manual | normal! zE` used freed fold memory.
- `:tabnew` abandoned by a `WinLeave` autocommand that changed tab page left a freed tab page registered.

## [2026.10.20-391bd79481]

### Changed

- Integrated neovim's upstream changes from `v0.12.6`. See [release notes](https://github.com/neovim/neovim/releases/tag/v0.12.6) for what changed. Only upstream's CI changes were omitted.

## [2026.10.19-d6234e9235]

### Changed

- Integrated neovim's upstream changes from `v0.12.5`. See [release notes](https://github.com/neovim/neovim/releases/tag/v0.12.5) for what changed. Omitted were WebAssembly parser support and Windows-only fixes.

## [2026.10.19-b2125c18d1]

### Changed

- Rewrote the pattern matchers over data they own: both regexp engines (each match carries its own context instead of global state, and a compiled pattern has one owner), search and `:substitute`, `'hlsearch'` and the match list, syntax highlighting, spell checking, suggestions and `:mkspell`. Matches, `'maxmempattern'` limits and the `.spl`/`.sug` bytes are what they were. `:mkspell` of a large word list with sound-folding is about 100 times faster: the `.sug` pass no longer rescans every word that folds alike for each word it files.

### Fixed

- A search pattern read from ShaDa with unknown keys was freed twice once a function call or autocommand saved and restored the search patterns.
- After `/a/;/b`, `n` lost its `[N/M]` count; after `//` following only a `:s`, `n` matched everywhere instead of repeating the `:s` pattern.
- `:mkspell` with sound-folding and a small `'mkspellmem'` compressed a word tree it had already freed, and could crash.
- `z=` kept the misspelled word as a pointer into the buffer line, so an `expr:` item in `'spellsuggest'` that changed the line made it read freed memory.
- A spell file with compound rules longer than its first rule hung spell checking, and `:ownsyntax` leaked the window's syntax block when a buffer switch had already replaced it.

## [2026.10.16-553e23395f]

### Changed

- Rewrote the file system and on-disk formats over data they own: path and wildcard expansion, `:find`/`gf`, tags, `:source` and the runtime path, sessions and views, the startup command line, reading and writing files, the buffer list, the swap file, undo and ShaDa. Swap, undo and ShaDa files are byte-for-byte what they were. An autocommand that wipes or renames the buffer being read, written or checked for changes, or a timer that closes the window a `:tselect` prompt jumps from, no longer leaves the editor working on freed memory.

### Fixed

- A `'tagfunc'` returning `[v:_null_dict]` crashed the editor; it is E987.
- A corrupt ShaDa file whose string length ran past its entry was read past the end of the entry.
- Interrupting the undo save of a large change with CTRL-C, then changing the buffer again, wrote to freed memory.
- A file argument that is not valid UTF-8 aborted startup, and `:undolist` aborted on a change stamped in the future (a clock set back).

## [2026.10.14-6a52875728]

### Changed

- Rewrote the Ex commands, options, messages, mappings, menus and typeahead over text and tables they own: `:set` and every option value, `:map` and `:menu` entries, the typeahead and redo buffers, user commands, signs, the argument lists and the command-history all keep their own copies, so a mapping, autocommand or option callback that deletes or redefines what is running now sees its own copy instead of freed memory. A pattern delimiter above 0x7F ends a `:g`, `:catch`, `:match` or `:syntax` pattern as it does upstream, and `sign_define()` no longer rewrites the dictionary it is given.

### Fixed

- `setreg()` of text ending in an incomplete UTF-8 sequence stored bytes past the end of the text; `CTRL-R` then inserted a NUL and a random character.

## [2026.10.08-4261f9c37a]

### Changed

- Rewrote how Vimscript keeps its values, user functions and control flow. It reaches every builtin function, `:let`, `:for`, `:if`/`:while`/`:try`, exceptions, breakpoints, dictionary watchers and `nvim_parse_expression`. A script that changes a List or Dict while a builtin, watcher or loop is still reading it now gets an error or the old value instead of crashing.

### Fixed

- `jobstart()` and `termopen()` crashed when given `v:_null_dict` as their options. A null dictionary now counts as no options.
- `:let l[0:1] .= l` and `:let l[0] .= l[0]` on a long string read freed memory and could produce a truncated result.

## [2026.10.04-0a84d0b534]

### Changed

- Rewrote where the editor keeps its own state: the message, mode, typeahead, command-line, search, autocommand and insert-mode variables that upstream keeps as hundreds of separate globals are now a handful of records, one per subsystem, and the syntax highlighter and the regexp compiler carry their working state as values passed down a call rather than as globals. A syntax match or `synID()` reached from inside another one (a message handler, a statusline expression) now starts on its own state instead of clobbering the outer one.
- Rewrote command-line completion: the expansion owns a copy of the line it completes and its matches, so a `customlist` function, a Lua completion or a UI event that runs during completion can no longer leave it pointing into a command line that has since changed.
- The RPC and Lua API handlers no longer thread a scratch arena through every call, and option dictionaries (`opts`) are decoded through one typed table per keyset instead of field offsets.
- Rewrote how insert-mode completion keeps its matches: a list the completion owns, indexed rather than linked by pointer, so a completion function or autocommand that adds matches while the list is being walked can no longer leave the walk pointing at freed memory. No completion changed what it offers or in which order. Keyword completion over a large buffer takes about a sixth fewer instructions.
- Rewrote how Vimscript's call frames and exceptions are kept: each user function call and each thrown exception is owned in one place and named by an id, instead of being shared by pointer between the call stack, the `:try` stack and the saved states of nested commands. A frame or exception freed while something still names it now stops the editor with an error instead of reading freed memory.
- Rewrote how quickfix and location lists are kept: every list stack is owned in one table and named by an id, and a list's entries are a vector its users walk by position. An autocommand, `'quickfixtextfunc'` or `setqflist()` call that changes or empties a list while a command is walking it now ends the walk instead of leaving it on freed entries.

### Fixed

- `nvim_put` leaked a copy of every line it was given.
- Freeing a quickfix list's `context` value released its memory through a reference the freeing call still held, which Miri reports as undefined behaviour.
- Insert-mode completion could crash when a completion function changed `'complete'` while matches from the old value were still listed.
- Fetching a buffer line zeroed a 4 KiB error-message buffer on every call, which was about half of the work of redrawing a highlighted window (and of any line-by-line walk: substitution, `:global`, the memline itself). Gone; the screen and memline benchmarks run in roughly half the instructions.

## [2026.09.22-b91113847b]

### Fixed

- An installed build lost its runtime: `$VIMRUNTIME` resolved to the directory the binary was compiled in rather than the `share/nvim/runtime` beside it, so `vim.lsp` and `syntax.vim` were missing unless the build tree still existed. A buffer created from inside a `searchpair()` skip expression, a `substitute()` `\=` expression or `:helpgrep` also started with no options at all. Both came from the option rewrite in the previous release, which stopped telling an option that has no value _yet_ from one emptied on purpose. A debug build now panics on the former, so the next such read fails in the test suites rather than in a release.

## [2026.09.22-76388a7c41]

### Changed

- Rewrote where every option's value is kept and how an option that refuses a value says so. No option changed what it accepts or what it does.
- Rewrote who owns an Ex command line and how a command finds its way around it. No command changed what it accepts or what it does.
- Rewrote how a pattern match reports where it matched: a match carries byte offsets into the text it ran over rather than pointers into it. No pattern changed what it matches.
- Rewrote how the editor owns the text it allocates: a string is a value that releases itself rather than a block somebody has to remember to free. It reaches the buffer and window names, the struct fields that carry a file name, a pattern, a tag or a spell language, and the message and formatting entry points that print them. No message changed its wording, and the one behaviour change is a read that was out of bounds: `'smartindent'` after a preprocessor line no longer indents by whatever byte happened to lie in front of an empty line.

## [2026.09.16-b12dec0bc2]

### Changed

- Rewrote how every Ex command (`:`) and every Normal-mode command reaches the code that runs it, and what that code is handed. No command changed what it does.

## [2026.09.12-3ebebe0c9b]

A cycle of value-model rewrites: the values Vimscript passes around, and the ones every API method takes and answers.

### Changed

- Rewrote the Vimscript value model, which reaches every builtin function and every List, Dictionary, Blob and Funcref the interpreter holds. An optional argument a caller left out is now absent rather than empty, and `:lockvar` locks the variable rather than whatever value it happens to hold, which is what it always meant. The order `keys()`, `values()` and `items()` hand out is unchanged. Several values the interpreter used to leak are released, `flatten()` on a locked List no longer frees it out from under the variable, and a function call, from the interpreter or through `vim.fn`, costs less than it did.
- Rewrote the values every `nvim_*` method takes and answers, over msgpack-RPC and from Lua alike, down to how a Lua table becomes one.
- Rewrote how a failing API call reports itself, over msgpack-RPC and from Lua. The messages read as they did, with two exceptions that were bugs: an empty `'winborder'` no longer clears a window's border, title and footer settings, and `nvim_buf_set_text`/`nvim_buf_get_text` no longer swallow the reason they refused.
- Rewrote how an `nvim_*` method reads the option dictionary it is handed, and the ShaDa reading that shares it. Which keys a returned option dictionary carries, and what an unnamed key falls back to, are unchanged.
- Rewrote how the editor reads a buffer line and walks the characters in it, covering folding, diffs, text formatting, paragraph and sentence motions, spell checking, searching, indent measurement and the `:syntax` item arguments.
- Rewrote the C indenter (`'cindent'`, `'cinoptions'`, `'cinkeys'` and `cindent()`) and the blockwise operators (`I`, `A`, `c`, `d`, `CTRL-A`) to work over the line's bytes rather than pointers into it, quirks included.
- Rewrote the text the editor builds for itself instead of writing it through a shared buffer: the line `:s` fills with its replacement, the items a spell affix file is read as, and the command lines behind `:!`, `:make`, `:grep` and an external `:diffupdate`.
- Rewrote how the editor hands text to the message area, which every command that prints a listing goes through: `:highlight`, `:syntax`, `:syntime`, `:map`, `:marks`, `:jumps`, `:changes`, `:registers`, `:tags`, `:tselect`, `:checkpath`, `:autocmd`, `:command`, `:sign`, `:function`, `:let`, `:oldfiles`, `:recover`, `:version`, `:menu` and the quickfix and spell listings.
- Rewrote how file names and strings are walked, covering how two names are compared and how one is shortened for a listing, the `'path'` and `'runtimepath'` searches, tag files, spell files, ShaDa, `printf()` and the character-index functions.
- Continued naming windows, buffers and tab pages by handle rather than by address, reaching option setting, the screen and fold drawing, `:quit`, `:mksession` and `:mkview`.

### Fixed

- The TUI client no longer reads freed memory when it re-attaches to a restarted server, or when the terminal is restarted after `CTRL-Z`.
- `vim.on_print` is no longer handed the rest of the message along with the chunk it was called for, so a headless message containing a control character or an invalid byte reaches the callback once rather than several times over.
- `complete()` no longer leaks the `user_data` of an item whose word was already in the match list.

## [2026.09.07-26d0ee304e]

### Changed

- Rewrote how the editor refers to its own windows, buffers, tab pages and window layout: each is now a handle that carries its own identity, so a window closed by an autocommand is noticed rather than followed. `curwin` keeps the exported symbol plugins read it through.

### Fixed

- `:split` and `:tabedit` no longer crash when the `WinEnter` autocommand they fire, or `'findfunc'`, closes the window they were called from.
- Keyword completion (`CTRL-N`) no longer crashes when an autocommand or function wipes out a buffer while the scan is walking it.

## [2026.09.06-4cef5c0a5c]

### Changed

- Rewrote the collections the editor builds its answers and keeps its state in, covering `:execute`/`:echomsg`/`:echoerr`, `string()`, `json_encode()`, `:echo` of a container, `substitute()`, `tr()`, `state()`, `winrestcmd()`, `print()` from Lua, the `assert_*()` messages appended to `v:errors`, the `@:` and `<Cmd>` replay paths, completion of shell commands, mappings, user functions and `:s` patterns, `:args`/`:argadd`/`:argdelete`, `:diffupdate` with `'diffopt'`+=`inline:`, `:loadkeymap`, `:profile` and `:breaklist`, `:source` and `q:`, `:packadd` and the `'runtimepath'`/`'packpath'` search, `:recover` with the swap-file ATTENTION message, `swapinfo()` and `swapfilelist()`, Replace mode's backspace, `:augroup`, namespaces and extmarks with `nvim_get_namespaces()`, the loaded treesitter parsers, the marks and variables a ShaDa file carries between sessions, and `nvim_cmd()`.
- Rewrote mappings and abbreviations, covering `:map` and `:abbrev` and their listings, `maparg()`, `maplist()`, `mapcheck()`, `mapset()`, `nvim_get_keymap()`, `nvim_set_keymap()`, and the commands `:mkexrc` and `:mksession` write for them.
- Rewrote syntax highlighting, covering everything `:syntax` defines, `:syntax list`, `:syntax sync`, `:syntime report`, `synID()`, `synstack()`, `synconcealed()` and the highlighting itself.
- Rewrote spell checking and the files behind it, covering `z=`, `spellbadword()`, `spellsuggest()` in all three `'spellsuggest'` methods, `soundfold()`, `:spelldump`, `:spellinfo`, `:mkspell`, and how a `.spl` or `.sug` file is read. The one visible change is `E5042`, which now names the error the read actually failed with.
- Rewrote the Ex commands that read, write and rearrange buffer text, covering `:write`/`:read`, `:!`/`:range!`, `:sort`/`:uniq`, `:global`, `:append`/`:insert`/`:change`, `:move`/`:copy`, `:edit`, `:normal`, `:left`/`:right`/`:center`, `:z` and `:ascii`. One detail differs: `:sort` and `:uniq` are interruptible while they read the lines and build the keys, not while the sort itself runs, so `CTRL-C` during a very large sort is honoured a little later. The buffer is left untouched either way.
- Renamed and rehoused what the C-to-Rust transpiler left behind: the 212 `_T` typedefs and the structs under them, some 3,400 abbreviated parameter names, the functions and globals it spelled in C's case conventions, and the ~880 globals it parked in one module beside `main()`, which now live with the code that owns them. The names the editor publishes are deliberately untouched: `nvim_get_api_info()` reports the same parameter names, `nvim__*` keeps its spelling, and an `Invalid '<name>'` message reads as it did. What changes is the crate's own type names and item paths, and all but eight of the globals are no longer visible outside it.

### Fixed

- `:s///c` in Ex mode no longer crashes when the match ends on a later line. It sizes its `^^^` marker to the columns it has.

## [2026.09.02-bc9e0f515a]

### Changed

- Rewrote the hash table that holds every name the editor knows: Dictionary keys, variables and functions, syntax keywords, and the tables a spell file is read into. The order those come back in is unchanged, which is what `keys()`, `items()`, `:echo` of a Dictionary and every listing that walks one show.

## [2026.08.31-2f51c2ec04]

### Changed

- Rewrote every message and error the editor shows: what `:messages` lists, the errors commands report, what a UI receives as `msg_show`, and the translation of all of them. Messages that quote text keep its bytes exactly, and every message reads exactly as before.
- Rewrote the error a failing API call reports, both over RPC and from Lua. The message a client receives, and the kind it is classified as, are unchanged.
- Rewrote how the editor compares, measures and copies text, which reaches every command that searches, completes, sorts or copies. Every command reads and writes exactly the same bytes as before, including for text that is not valid UTF-8.
- Rewrote how the editor holds its own behaviour back for the duration of an operation: messages kept quiet, the buffer list held still, autocommands kept from firing while a window is swapped out, fold and extmark updates deferred. Such a hold is now always lifted when the operation ends, whichever way it ends, which fixes the five cases below.
- Rewrote the `$NVIM_LOG_FILE` log. Its lines say the same thing, with two exceptions: a missing string prints as `[NULL]` rather than `(null)`, and one over-long server address is cut to the same forty bytes by a different route.
- Rewrote how the editor's internals report whether an operation worked, which reaches every command, Vimscript evaluation, and the files `:mksession` and `:mkview` write. Everything behaves exactly as before.

### Fixed

- `:all` and `:tab drop` no longer suppress `WinEnter` and `WinLeave` autocommands for the rest of the session when a window cannot be split.
- Opening a line in a buffer that will not take it no longer suppresses every later extmark update for the rest of the session.
- `CTRL-A` and `CTRL-X` over a Visual block no longer leave fold updates turned off for the rest of the session.
- Setting `'cpoptions'` from a `CTRL-R =` expression inside a `:s///c` prompt no longer leaves undo synchronisation off, which ran later edits together into one undo block.
- An error inside a Lua callback from the event loop no longer leaves the editor treating every later callback as a fast one, where much of `vim.api` refuses to run.
- The warning the editor prints when it cannot create the directory for `$NVIM_LOG_FILE` now names that directory, rather than whatever was left in freed memory.

## [2026.08.29-f6c6cf531e]

### Changed

- Reworked how the editor holds the objects an editing session is made of: buffers, windows and tab pages, the in-memory form of a file's text, and the values Vimscript passes around. Each is now owned by the editor's own tables and referred to by name rather than by address, so a list or a link between two of them can no longer outlive what it points at. The editor behaves exactly as before.

## [2026.08.26-a99ef8068b]

### Changed

- Reworked the editor's shared state so that re-entering the editor in the middle of an operation (an autocommand, a Lua callback, an expression mapping, a provider, a `:substitute` with a function in its replacement) no longer disturbs the operation it interrupted. This covers the command line, the screen and message grids, insert-mode completion, the Visual selection, `:set` and every option's value, `/` and `:substitute` matching, mappings and recorded keys, command modifiers, decoration providers, and every message, error and path the editor renders before showing it. Normal editing is unaffected.
- Renamed the library crate from `c2rust_neovim` to `neovim`. The editor behaves exactly as before.

### Fixed

- `sign_define()` and `complete()` no longer confuse the values of two dictionary keys given as numbers. Defining a sign with a numeric `icon` and a numeric `text` gave it the same icon as its text.
- Sourcing a script whose first line is a `#!` shebang no longer cancels the command modifiers of the `:source` that reached it. `:silent source` on such a file printed everything the script said from the second line on, and `:filter /pat/ source` on one could crash the editor.
- A message printed after `:messages` no longer takes its "kind" from freed memory, so a UI no longer sees the wrong kind on the next `msg_show`.
- `setcmdline()` called while the command line is suspended, from a `<C-r>=` expression or from inside `input()`, no longer corrupts the heap when the new text is longer than that command line's buffer.
- Command-line completion over Lua names no longer leaks its matches. Every `:lua vim.<Tab>` that was typed and then abandoned leaked one allocation per match.

## [2026.08.23-529b135d5d]

### Changed

- Moved the unit tests into the editor's own source tree, so it no longer publishes a second, C-shaped copy of itself for a test harness to call from outside: the exported symbols that existed only for those tests, the swappable allocator one of them installed underneath every allocation, and the C memory layout most of the editor's internal records were held in are all gone. Nothing the editor does changes.

## [2026.08.21-c764fbe67d]

### Changed

- Rewrote undo and redo, covering `u`, CTRL-R, `U`, `g-`/`g+`, `:earlier`/`:later`, `:undo`, `:undolist`, `:undojoin`, `undotree()` and the undo files `'undofile'` writes and `:rundo`/`:wundo` read.
- Rewrote folding, covering the `z` fold commands, `:fold`, `:foldopen`, `:foldclose` and `:folddoopen`/`:folddoclosed`, all six values of `'foldmethod'`, the fold options from `'foldlevel'` to `'foldminlines'`, `foldclosed()`/`foldclosedend()`/`foldlevel()`/`foldtext()`/ `foldtextresult()`, the fold block `:mkview` writes, and how folds follow the buffer when lines are inserted, deleted or moved.
- Rewrote marks, the jump list and the change list, covering `m` and every mark name from `'a` to `'Z`, `'0`-`'9` and the whole `'.`/`'^`/`'"`/`'[`/ `']`/`'<`/`'>` family, `:marks`, `:delmarks`, `:jumps`, `:changes`, `:clearjumps`, CTRL-O/CTRL-I and `g;`/`g,`, `getpos()`/`setpos()`/ `getmarklist()`/`getjumplist()`/`getchangelist()`, the `nvim_*_mark` API, `:lockmarks`/`:keepjumps`/`:keepmarks`, the marks a ShaDa file carries between sessions, and how every one of those follows the buffer when lines or columns move.
- Rewrote the vimscript functions that ask about buffers and windows, covering `bufadd()`/`bufexists()`/`bufname()`/`bufnr()` and the rest of the `buf*()` family, `getline()`/`getbufline()`/`setline()`/`setbufline()`/ `appendbufline()`/`deletebufline()`, `getbufinfo()`/`getwininfo()`/ `gettabinfo()`/`winlayout()`, `winnr()`/`tabpagenr()`/`win_getid()` and the window-id family, `winsaveview()`/`winrestview()`/`winrestcmd()`, `win_execute()`/`win_splitmove()`/`win_move_separator()`, the `prompt_setprompt()` family, and the compound assignments `:let x += y` and `:let s .= t`.
- Rewrote the window, tab page and option entry points of the API, covering `nvim_win_get_buf()` and the rest of the `nvim_win_*` family, `nvim_tabpage_*()` and `nvim_open_tabpage()`, `nvim_get_option_value()`/ `nvim_set_option_value()`/`nvim_get_option_info2()`/ `nvim_get_all_options_info()`, and the wording of every "invalid argument" message the API answers with.
- Rewrote the msgpack-RPC transport, covering the framing every RPC client and embedder talks over: `serverstart()`/`serverstop()`/`serverlist()`, `--listen` and `$NVIM_LISTEN_ADDRESS`, `sockconnect()` and `jobstart()`'s `rpc` channels, `rpcrequest()`/`rpcnotify()`, the `--embed` and `--remote-ui` stdio channels, the exact bytes a request, notification and response are written as, what a malformed message is answered with before the channel is closed, and the `RPC:` lines `$NVIM_LOG_FILE` records.
- Rewrote the event loop and everything that runs on it, covering `jobstart()`/`jobstop()`/`jobwait()`/`jobsend()` and the `on_stdout`/ `on_stderr`/`on_exit` callbacks, `:terminal` and `termopen()`, `system()` and `:!`, `timer_start()`/`timer_stop()`/`timer_info()`/`timer_pause()`, how a signal reaches the editor, the order queued work is delivered in, and how much a job's output may buffer before its writer is made to wait.
- Rewrote signs, covering `:sign` and the `sign_*()` builtins, the `text=` a sign is drawn with, the signs `getbufinfo()` reports, and the order signs appear in when several land on one line.
- Rewrote floating-window borders, covering `'winborder'` and `nvim_open_win()`'s `border`: the six named styles, the eight-cell and comma-separated forms, and the highlights each cell takes.
- Rewrote the options that take their value from a fixed list of words, from `'background'` and `'fileformat'` to `'diffopt'` and `'foldopen'`, and the completion of those values.
- Rewrote `mode()`, `state()`, the `ModeChanged` autocommand and the `'virtualedit'` rules behind every move onto a column no character occupies.
- Rewrote `vim.json.encode()` and `vim.json.decode()`, covering numbers at the edges of the integer range, `\uXXXX` escapes and surrogate pairs, and the position a malformed document is reported at.
- Rewrote `vim.diff()`, covering its `unified` and `indices` results, the `on_hunk` callback and the `linematch` refinement.
- Rewrote how the editor reads and writes files, `stdpath()` and the `$XDG_*` directories behind it, `expand('~user')`, the pseudo-terminal `:terminal` and `jobstart({pty = true})` run programs in, and the terminfo entry the TUI reads for `$TERM`.

### Fixed

- An undo file whose extmark records had been tampered with could crash the editor when the change was undone. Such a record is now rejected as a corrupt undo file, like every other field that does not make sense.
- Redrawing a screenful of wrapped text is back to the speed it had before 2026.08.20, which lost it about 2%.

## [2026.08.20-6fa6afd7b2]

A rewrite of the editor's internal vocabulary, reaching most of the tree without changing what any of it does.

### Changed

- Rewrote the API layer: all 212 `nvim_*` functions reachable over RPC or from Lua, and the generated bindings in front of them. Each keeps its name, its arguments and its documented behaviour.
- Reworked how the editor suspends itself, so that no failure can leave it silent, frozen or unable to be typed at, covering errors, messages, the hit-enter prompt, redrawing and key mapping.
- Reworked the types and shared state the whole tree is built on, covering pattern matching in `/`, `:substitute` and the `match*()` family, the values `:set` writes and the letters of `'cpoptions'`, `'shortmess'`, `'formatoptions'` and `'backspace'`, `v:` variables, command-line completion, `:` ranges, quickfix, the delete operator, swap and undo files, digraphs, window sizing, syntax highlighting and the terminal.

## [2026.08.18-0975a8efd3]

### Changed

- Rewrote signs and the decorations drawn beside and inside a line, covering `:sign` and the `sign_define()`/`sign_place()` family, the sign column and its width, and the extmark highlights, virtual text, conceal and URLs drawn on a row.
- Rewrote the width arithmetic behind every wrapped line, covering `'linebreak'`, `'showbreak'`, `'breakindent'`, `'tabstop'`/`'vartabstop'` and inline virtual text.
- Reworked the types and shared state the whole tree is built on, covering pattern matching in `/`, `:substitute` and the `match*()` family, the values `:set` writes, and shell, wildcard and file-name expansion.

## [2026.08.15-2b1aee84f3]

### Changed

- Rewrote the mark tree, the interval tree behind every extmark, sign, inline virtual text, conceal and decoration the editor draws, along with the arithmetic that moves them all as text is inserted, deleted or moved.
- Rewrote the terminal emulator and the terminal buffer in front of it: the escape-sequence parser and its state machine, every CSI and the whole SGR alphabet, the mode table, the UTF-8 decoder and the charset designators, OSC/DCS and the OSC 52 selection decoder, the mouse and key encoders, and the cell grid with its damage merging, scrollback and reflow; `:terminal` and `nvim_open_term()` on top of it, covering the `g:terminal_color_*` palette, the scrollback ring and `'scrollback'`, terminal-mode input and mouse handling, `TermRequest` and the reply writer; and the key reader that decodes every escape sequence the TUI receives.

### Fixed

- A terminal window one column wide no longer crashes the editor when the program inside it prints a double-width character. The terminal emulator wrote the second half of the glyph past the end of the row; it now truncates the glyph to the columns that exist.
- Setting `g:terminal_color_0` .. `_15` (or the buffer-local equivalent) no longer corrupts the heap. Opening a terminal freed the variable's own string, so reading, reassigning or unsetting it afterwards was a double free; the palette is now read without taking ownership.

## [2026.08.14-954ee76f86]

### Changed

- Rewrote what was left of the expression layer: the Vimscript expression lexer, string decoder and parser behind `nvim_parse_expression`, the filesystem builtins from `fnamemodify()` and `glob()` through `readfile()`/`writefile()` and the directory family, the list/dict/blob builtins (`filter()`, `map()`, `count()`, `extend()`, `insert()`, `remove()`, `reverse()` and friends), JSON and msgpack encoding, and the character-class tables and cursor-position arithmetic the editor asks about every character it draws or moves over.
- Rewrote movement and the screen shell: the viewport arithmetic behind every cursor move and scroll, from `'scrolloff'`/`'scrolljump'` and horizontal scrolling to `CTRL-D`/`CTRL-U`/`CTRL-F`/`CTRL-B` and `'smoothscroll'`; mouse input, covering the click counter, `'mousemodel'`, drag-resizing a window, the wheel and `getmousepos()`; the menu tree behind `:menu`/`:emenu`/`:popup`, `menu_get()` and `:menutranslate`; the format expander shared by `'statusline'`, `'tabline'`, `'winbar'`, `'statuscolumn'` and `'rulerformat'`, and the `%@Func@` click definitions it records; `'guicursor'`; and the compositor that blends floating windows and the message grid onto the screen.
- Rewrote windows and buffers over a shared safe layer: window splitting and the frame tree behind every `CTRL-W` command, `:resize` and the `'equalalways'`/`'winfix*'`/`'winmin*'` geometry rules, entering and closing windows and tab pages along with the `Win*`/`Tab*` autocommands they fire, and floating-window configuration: `relative`, `anchor`, `zindex`, borders, titles and `bufpos`; the Ex commands in front of all of it, from `:split`/`:vsplit`/`:new` and `:tabnew`/`:tabnext`/`:tabmove`/`:tabs` to `:wincmd` and the preview window's `:pedit`/`:psearch`/`:pbuffer`; the buffer list behind `:ls`, `:buffer`, `:bdelete`/`:bwipeout` and buffer-name completion, buffer creation, unloading and wiping with the `Buf*` autocommands around them, modelines, `CTRL-G` and `getbufinfo()`; the change notifications `nvim_buf_attach()` delivers; extmarks; the quickfix and location list windows behind `:copen`/`:lopen`; and the command line's own buffer, the text every `:` line is edited in. Window, tab page, frame and buffer identity now travel as typed handles instead of raw pointers.

### Fixed

- `nvim_parse_expression()` no longer rescans the whole parse stack for every token it reads. The check is one the original keeps to debug builds; 8,000 nested parentheses parse in 28 ms instead of 1,658 ms, and a release build no longer dies if the check ever fails.
- `getmousepos()` no longer kills the editor after a click past column 2^31. The window column it reports is computed in the width the answer carries, so it reads 2147483648 instead.

## [2026.08.11-3d48beea07]

### Changed

- Replaced the eight `printf`-style message wrappers (`semsg` and its siblings) with macros across all 724 of their call sites, leaving vimscript's own `printf()` as the only format machinery that is still a C variadic. No message text changes.
- Rewrote version reporting, covering `:version`, `nvim -v`, the intro screen and the `has("nvim-…")`/`has("patch-…")` predicates. `:version` now names the port and the version it was built from, and reports the real build profile and compiler instead of the CMake-era text the transpiler baked in; `Build type:` and `Compilation:` are gone.
- Swept the transpiler's C idioms out of the whole tree: NUL-terminated byte strings became C string literals, pointer arithmetic became the unsigned form, the `logmsg` C variadic became a macro, and the casts those changes made redundant are gone. ~2,000 sites; nothing observable changed.
- Rewrote the runtime layer, covering how `'runtimepath'` and `'packpath'` are built from `$XDG_*`, `$NVIM_APPNAME` and `--clean`, the search behind `:runtime`, `require()` and runtime-file completion, `:packadd`/`:packloadall` and the `after/` ordering they splice in, `:source` of a file, a buffer or a range in either language, and the script registry `:scriptnames`, `getscriptinfo()`, `<sfile>` and `getstacktrace()` read.
- Rewrote the channel layer behind jobs, RPC clients and `:terminal`, the `assert_*()` family and `v:errors`, logging and `--startuptime` profiling, the clipboard provider and the `input()`/`confirm()` prompts, the context stack behind `ctxget()`/`ctxset()`, and the remaining transpiled file-system and indent code.
- Rewrote the Ex command layer, everything an `:` command does once it has been parsed. That covers `:substitute` and `:global` including the `c` confirm prompt, `\=` replacements and `'inccommand'` preview; `:sort`/`:uniq`, `:move`/`:copy`, `:append`/`:insert`/`:change`/`:z`, `:left`/`:right`/`:center`, `:read`/`:write`/`:wall`, `:edit` and the buffer swap behind it, and `:!`/`:filter` and the shell they run; `:try`/`:catch`/`:finally`/`:throw` and the exception state they share with `:while` and `:function`; user-defined commands, their attributes and their completion; `:mksession`/`:mkview`/`:mkvimrc`; the help system and `:helptags`; the `:debug` prompt, breakpoints and profiling ranges; the argument list and `:argdo`/`:bufdo`/`:windo`/`:tabdo`; digraphs; command-line history; and the `nvim_cmd`/`nvim_parse_cmd` API pair.
- The table that decides which `:` commands exist and how each one's range and arguments are parsed is generated from `ex_cmds.lua` now, as the original generated it at build time. The emitted table is byte-identical to the one it replaces.

### Fixed

- Internal consistency checks that came from the original's `assert()` no longer abort a release build. 237 of them across the tree are debug-only now, as they are in the original, and a release `nvim` carries on past the cases it used to die on.
- `require()` from inside a `vim.uv` thread no longer aborts. Any module loaded off the main thread went through the runtime search path, which a debug build refused to touch there.
- A number too large for the option it appears in no longer kills the editor. `'cinoptions'`, `'breakindentopt'`, `'comments'`, `'spellsuggest'`, `'rulerformat'`, `:sign place`, `:breakadd` and the `:syntax` offsets all read their numeric fields the same way, and anything outside the representable range aborted the process, even from a modeline in a release build. Such a number is clamped now.
- A count too large for the command it appears in no longer ends the editor. `:digraph a: 4294967296`, `:2147483647verbose set` and the `verbose` and `tab` modifiers of `nvim_cmd()` saturate now.

## [2026.08.08-0be4297933]

### Changed

- Rewrote the OS layer, covering environment variables and `$VAR`/`~` expansion, running the shell for `:!`, `system()` and wildcard expansion, the locale and `:language`, and the input buffer every keystroke arrives in. File-system access was reorganised but not rewritten.
- Rewrote the string and multibyte layer, covering `printf()`'s whole format language, UTF-8 decoding, character width and character classes, case folding, and the `iconv`-backed encoding conversion behind `++enc` and `'fileencoding'`.
- Rewrote the msgpack codec and the `vim.mpack` module.
- Rewrote the JSON codec behind `vim.json`, including its float formatting, which is what decides the exact text `vim.json.encode()` produces for a number.
- Rewrote diffing, covering the vendored Myers, minimal, patience and histogram algorithms, `vim.diff()`, diff mode's internal and external paths, the highlighting down to the inline character diff, diff folds, `]c`/`[c` and `:diffget`/`:diffput`.
- Rewrote C indenting, covering `'cindent'`, `cindent()` and the whole `'cinoptions'`/`'cinkeys'`/`'cinwords'`/`'cinscopedecls'` vocabulary.
- Rewrote putting and the registers, covering `p`/`P` and their `g`, `]`, `[` and `z` variants, yanking into a register and appending to one, recording with `q` and replaying with `@`, CTRL-R in Insert mode and on the command line, `:registers`, and the `getreg()`/`setreg()` surface the clipboard provider and shada share.
- Rewrote the buffer-change primitives, covering inserting and deleting text, opening a new line with its indent and comment leader, and the notifications an edit sends to the display, the extmark tree and the buffer-update callbacks.
- Rewrote the operators, covering `d`, `c`, `y`, `<`/`>`, `J`/`gJ`, `r`, `g~`/`gu`/`gU`/`g?`, blockwise `I`/`A`, CTRL-A/CTRL-X, `!`, `=`, `g@` and `g CTRL-G`, the blockwise geometry they share, and the dispatcher that turns an operator plus a motion or a Visual selection into the region each one is given.
- Rewrote Insert mode, covering the key loop and everything a key can mean in it: backspace and delete under every `'backspace'` spelling, `<Tab>` under `'expandtab'`/`'softtabstop'`/`'vartabstop'`, the arrow keys and their shifted and CTRL- forms, CTRL-V and CTRL-K, CTRL-R, CTRL-O, CTRL-G, Replace and Virtual Replace mode's undo of what they overwrote, `.` repeating an insert, and the prompt buffer.
- Rewrote text formatting and the text objects, covering auto-wrap at `'textwidth'`, `gq`/`gw` and `'formatexpr'`, the `'formatoptions'` and `'comments'` rules that decide where a paragraph ends, every `i`/`a` object and the word, sentence and paragraph motions they share their rules with, and the indent-width arithmetic behind `'shiftwidth'`, `'softtabstop'` and `'vartabstop'`.

### Fixed

- `printf()` no longer exits the editor when `%S`'s field width is wider than the string it formats (`printf('%3S', 'éèü')`).
- `vim.mpack.encode()` no longer aborts the editor on a number over 2^53, on `math.huge` or on a NaN, and no longer drops the high half of a negative integer larger than 2^32 (which decoded back as a different number).
- A `vim.mpack.Packer({ ext = ... })` no longer aborts the editor when it encodes a table whose metatable has no handler in the ext table.
- `vim.json.encode()` called from inside a metamethod of the value it is encoding no longer corrupts the document its caller was building.
- `vim.diff()` with a negative `ctxlen` no longer answers a hunk header that contradicts the hunk body; the count is clamped at zero.

## [2026.08.06-eb75350b02]

### Changed

- Rewrote the input layer, covering key codes, the typeahead and its stuff/redo/record buffers, `:map` and friends, `maparg()`/`mapset()`, `nvim_set_keymap`, abbreviations, and `'langmap'`.
- Rewrote command-line completion, covering `<Tab>` and the wildmenu, every `EXPAND_*` source, and `getcompletion()`.
- Rewrote the command-line editor, covering the `:`, `/` and `?` key loop and its history, the command-line window, `'incsearch'` and `'inccommand'`, command-line highlighting, `input()`, the `getcmd*()` and `setcmdline()` functions, and the `ext_cmdline` UI events.
- Rewrote insert-mode completion, covering every `CTRL-X` source, `'complete'` and `'completeopt'`, `'completefunc'`/`'omnifunc'`/`'thesaurusfunc'`, the completion popup menu, and `complete()`, `complete_info()` and `CompleteDone`.
- Rewrote the Vimscript value core, covering lists, dictionaries and blobs, `sort()` and `uniq()`, dictionary watchers, and the type checks every builtin argument and return value goes through.
- Rewrote value encoding and decoding, covering msgpack, JSON, `string()`, `:echo`, `json_decode()` and `msgpackparse()`, and the conversions to Lua values and API objects.
- Rewrote the variable layer, covering `:let`, `:unlet`, `:const`, `:lockvar`, the `g:`/`b:`/`w:`/`t:`/`v:`/`l:`/`s:` scopes, the `getbufvar()`/`setwinvar()` family, here-documents, and `:redir =>`.
- Rewrote user functions, covering `:function` and `:delfunction`, argument defaults and `...`, funcrefs, partials, closures and lambdas, `:call`, `:return` and `:defer`, and autoloading.
- Rewrote autocommands, covering `:autocmd` and `:augroup`, `:doautocmd` and `:doautoall`, the `<buffer=N>` patterns, `++once` and `++nested`, `'eventignore'` and `'eventignorewin'`, `exists('#…')`, and the `nvim_create_autocmd` family.
- Rewrote the Lua runtime, covering `:lua`, `:luado` and `:luafile`, `luaeval()` and `v:lua`, `vim.schedule()` and `vim.wait()`, the luv event bridge, Lua-implemented user commands, `vim.regex()` and `vim.iconv()`, the `vim.*` table, `vim.ui_attach()`, and the tree-sitter bindings.
- Rewrote the API layer, covering every `nvim_*` function from buffers, windows and tabpages to extmarks and decorations, options, user commands and `nvim_cmd`, expression parsing, the UI attach protocol, and the deprecated shims.

### Fixed

- Internal consistency checks no longer abort a release build, so cases the original carries on past (`nvim_set_hl()` with a negative namespace id, for one) no longer kill the editor.
- `nvim_parse_expression()` no longer kills the editor on an unfinished curly-braces name such as `'a{b'`.
- A dictionary key decoded from msgpack is no longer randomly read-only or randomly leaked.
- Assigning to a `v:` variable through the `v:` dictionary rather than by name no longer replaces the variable's type.
- `nvim_win_text_height()` no longer writes past the end of the reply it allocates.

## [2026.08.02-af6bcec290]

### Changed

- Rewrote the screen pipeline, covering the cell grid, screen-line measurement, highlight groups, decorations and virtual text, signs, matches, the popup menu, syntax highlighting, and redrawing.
- Rewrote searching and navigation, covering `/` and `?`, `n`, `*` and `gd`, the bracket motions, tags, path expansion and `:find`, fuzzy matching, and the quickfix and location lists.
- Rewrote the persistence layer, covering swap files and crash recovery, reading and writing files with their encodings and backups, and shada.
- Rewrote spell checking, covering `:mkspell`, the `.spl` and `.sug` formats, `'spelllang'` and `'spellfile'`, `]s`, `z=`, and `:spelldump`.
- Rewrote the user interface, covering the built-in terminal UI and its input parser, `:terminal` buffers, and the remote-UI protocol on both ends.

### Fixed

- A sign text wider than two cells no longer overruns its buffer, whether it comes from `:sign define` or an extmark's `sign_text`.

## [2026.07.30-4b9dee25d3]

### Changed

- Rewrote the regular-expression engines, covering search, `:substitute`, syntax highlighting, and both 'regexpengine' settings.
- Rewrote the option logic, covering `:set` and its relatives, option validation, and the per-window and per-buffer values.
- Rewrote the Vimscript builtin functions, covering every builtin from `abs()` to `wordcount()`.
- Rewrote the Vimscript expression evaluator, covering expression syntax, `:let`, `:for`, `:echo`, `:execute`, timers, and the garbage collector.
- Rewrote normal mode, covering motions, operators, counts and registers, Visual and Select mode, scrolling and folding, marks and jumps, and the tag and identifier lookups.
- Rewrote startup, covering command-line arguments, config sourcing, `--embed`, `--headless`, `-l`, `--remote`, and every path out of the process.
- Rewrote the Ex command dispatcher, covering every `:` command, ranges, counts and registers, command modifiers, `nvim_parse_cmd` and `nvim_cmd`, and the sourcing loop behind `:source`, `:execute`, `:global`, autocommands and mappings.
- Generated the API dispatch layer, the option table and the Vimscript builtin-function table from their specs again (`just apigen`), covering every msgpack-RPC method, the `vim.api` Lua binding, `nvim --api-info`, every option's default and valid values, and every builtin function call.

### Fixed

- `:later`, `:resize`, `:tabmove`, `:tabnext`, `zH`, `zL`, `z<N>l` and a Visual reselection count at the number extremes wrap as documented instead of aborting a debug build.
- A write to freed memory in the backtracking regexp engine, on a pattern that visits enough distinct back edges.

## [2026.07.27-dd16441f3f]

### Changed

- Rewrote the terminal stack (`vterm`, `termkey`, `terminfo`), covering `:terminal`, terminal key input, and TUI rendering.
- Rewrote the event loop, job control, msgpack-rpc, and channels, covering jobs, pty processes, RPC clients, and UI attachments.
- Rewrote the Vimscript expression parser, covering expression evaluation, `nvim_parse_expression`, and cmdline highlighting.
- Rewrote the extmark store and the core hash containers, covering extmarks, signs, decorations, and virtual text.
- Rewrote character classification, display translation, cursor motion, and indenting, covering unprintable rendering, `'vartabstop'`, and cursor movement.
- Rewrote undo, the argument list, folds, and marks, covering undo files (format unchanged), `:args`, folding, marks, the jumplist, and shada.
- Rewrote the buffer, window, and compound-assignment builtins, covering the `*bufline*()` and `win_*()` function families and `:let x += y`.

### Fixed

- Several crashes and hangs reachable from any program running under `:terminal`.
- Four out-of-bounds reads and writes reachable from terminal key input.
- A leak and an aliasing fault in cmdline highlighting of figure braces.
- `:set vartabstop` no longer clears a buffer's tabstops when it rejects the new value.
- `:let n += 1` at the largest representable number wraps as documented instead of aborting a debug build.

## [2026.07.26-d0c5cf2147]

### Changed

- Rust toolchain bumped forward by 3 years.
- Migrate fully off unstable language features.

### Fixed

- Patched several UB gaps identified by new aggressive analysis tools.

## [2026.07.23-95cd63254c]

### Changed

- Cleared the build-warning noise floor and made the warning count a ratchet, then enforced `-D warnings` in CI.
- Extracted the ~215k lines of embedded LuaJIT bytecode out of `executor.rs`; the `vim.*` core modules are now compiled from `runtime/lua` at build time.
- Unified the duplicated c2rust type graph into a single canonical `src/nvim/types/` tree, so every logical type has exactly one definition.
- Replaced the per-module `extern "C"` re-declarations with real imports, so cross-module calls are checked by the compiler instead of the linker.
- Cut the unit suite loose from the frozen `v0.12.4` C tree: FFI definitions are generated from the crate, pure-logic specs moved to Rust tests, and the upstream header scaffolding is gone.
- Rewrote `sha256`, `cmdhist`, `digraph`, and `profile` as safe idiomatic Rust.

### Removed

- De-exported the internal-only symbol surface and deleted the dead transpiled code that pruning exposed.
- Dropped `unibilium` and `utf8proc` from the dependency build, porting the used subset of each into the tree.

## [2026.07.21-aa530a7]

Safety foundation: make undefined behavior observable, then structurally shrink its two worst sources (manual heap ownership, aliased mutable globals).

### Added

- AddressSanitizer test coverage, an ABI ledger of the exported-symbol surface, and ratchet safety metrics (`unsafe`/`static mut`/`#[no_mangle]`/file size).

### Changed

- Unified Rust and the legacy `xmalloc` family onto a single global allocator, so ownership can cross the FFI boundary without copying.
- Gave the shared memory primitives (`garray`, `hashtab`, the `memory.rs` and `strings.rs` helpers) safe cores behind C-ABI shims.
- Replaced editor-state `static mut` with `GlobalCell`, a checked cell that detects reentrancy aliasing in debug builds.
- Rewrote `math`, `base64`, `arabic`, and `clipboard` as fully safe modules.

## [2026.07.19-2a6342c]

First tagged release (unstable). The c2rust transpile of Neovim from C to Rust, made to build and pass the functional, old, and unit suites, with the CalVer release pipeline in place. The starting point: ~1.21M lines of mostly `unsafe` Rust with no user-visible change from upstream.

[Unreleased]: https://github.com/PsychoLlama/nvim.rs/compare/2026.11.24-95d83729e6...HEAD
[2026.11.24-95d83729e6]: https://github.com/PsychoLlama/nvim.rs/compare/2026.11.23-03b1bf7c52...2026.11.24-95d83729e6
[2026.11.23-03b1bf7c52]: https://github.com/PsychoLlama/nvim.rs/compare/2026.11.17-3c323fb9b5...2026.11.23-03b1bf7c52
[2026.11.17-3c323fb9b5]: https://github.com/PsychoLlama/nvim.rs/compare/2026.11.15-fd1efed7e4...2026.11.17-3c323fb9b5
[2026.11.15-fd1efed7e4]: https://github.com/PsychoLlama/nvim.rs/compare/2026.11.11-84ff67e6c4...2026.11.15-fd1efed7e4
[2026.11.11-84ff67e6c4]: https://github.com/PsychoLlama/nvim.rs/compare/2026.11.07-134f6fc430...2026.11.11-84ff67e6c4
[2026.11.07-134f6fc430]: https://github.com/PsychoLlama/nvim.rs/compare/2026.11.02-732b23427e...2026.11.07-134f6fc430
[2026.11.02-732b23427e]: https://github.com/PsychoLlama/nvim.rs/compare/2026.10.30-9049d0284d...2026.11.02-732b23427e
[2026.10.30-9049d0284d]: https://github.com/PsychoLlama/nvim.rs/compare/2026.10.28-6da68164b8...2026.10.30-9049d0284d
[2026.10.28-6da68164b8]: https://github.com/PsychoLlama/nvim.rs/compare/2026.10.20-391bd79481...2026.10.28-6da68164b8
[2026.10.20-391bd79481]: https://github.com/PsychoLlama/nvim.rs/compare/2026.10.19-d6234e9235...2026.10.20-391bd79481
[2026.10.19-d6234e9235]: https://github.com/PsychoLlama/nvim.rs/compare/2026.10.19-b2125c18d1...2026.10.19-d6234e9235
[2026.10.19-b2125c18d1]: https://github.com/PsychoLlama/nvim.rs/compare/2026.10.16-553e23395f...2026.10.19-b2125c18d1
[2026.10.16-553e23395f]: https://github.com/PsychoLlama/nvim.rs/compare/2026.10.14-6a52875728...2026.10.16-553e23395f
[2026.10.14-6a52875728]: https://github.com/PsychoLlama/nvim.rs/compare/2026.10.08-4261f9c37a...2026.10.14-6a52875728
[2026.10.08-4261f9c37a]: https://github.com/PsychoLlama/nvim.rs/compare/2026.10.04-0a84d0b534...2026.10.08-4261f9c37a
[2026.10.04-0a84d0b534]: https://github.com/PsychoLlama/nvim.rs/compare/2026.09.22-b91113847b...2026.10.04-0a84d0b534
[2026.09.22-b91113847b]: https://github.com/PsychoLlama/nvim.rs/compare/2026.09.22-76388a7c41...2026.09.22-b91113847b
[2026.09.22-76388a7c41]: https://github.com/PsychoLlama/nvim.rs/compare/2026.09.16-b12dec0bc2...2026.09.22-76388a7c41
[2026.09.16-b12dec0bc2]: https://github.com/PsychoLlama/nvim.rs/compare/2026.09.12-3ebebe0c9b...2026.09.16-b12dec0bc2
[2026.09.12-3ebebe0c9b]: https://github.com/PsychoLlama/nvim.rs/compare/2026.09.07-26d0ee304e...2026.09.12-3ebebe0c9b
[2026.09.07-26d0ee304e]: https://github.com/PsychoLlama/nvim.rs/compare/2026.09.06-4cef5c0a5c...2026.09.07-26d0ee304e
[2026.09.06-4cef5c0a5c]: https://github.com/PsychoLlama/nvim.rs/compare/2026.09.02-bc9e0f515a...2026.09.06-4cef5c0a5c
[2026.09.02-bc9e0f515a]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.31-2f51c2ec04...2026.09.02-bc9e0f515a
[2026.08.31-2f51c2ec04]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.29-f6c6cf531e...2026.08.31-2f51c2ec04
[2026.08.29-f6c6cf531e]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.26-a99ef8068b...2026.08.29-f6c6cf531e
[2026.08.26-a99ef8068b]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.23-529b135d5d...2026.08.26-a99ef8068b
[2026.08.23-529b135d5d]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.21-c764fbe67d...2026.08.23-529b135d5d
[2026.08.21-c764fbe67d]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.20-6fa6afd7b2...2026.08.21-c764fbe67d
[2026.08.20-6fa6afd7b2]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.18-0975a8efd3...2026.08.20-6fa6afd7b2
[2026.08.18-0975a8efd3]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.15-2b1aee84f3...2026.08.18-0975a8efd3
[2026.08.15-2b1aee84f3]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.14-954ee76f86...2026.08.15-2b1aee84f3
[2026.08.14-954ee76f86]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.11-3d48beea07...2026.08.14-954ee76f86
[2026.08.11-3d48beea07]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.08-0be4297933...2026.08.11-3d48beea07
[2026.08.08-0be4297933]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.06-eb75350b02...2026.08.08-0be4297933
[2026.08.06-eb75350b02]: https://github.com/PsychoLlama/nvim.rs/compare/2026.08.02-af6bcec290...2026.08.06-eb75350b02
[2026.08.02-af6bcec290]: https://github.com/PsychoLlama/nvim.rs/compare/2026.07.30-4b9dee25d3...2026.08.02-af6bcec290
[2026.07.30-4b9dee25d3]: https://github.com/PsychoLlama/nvim.rs/compare/2026.07.27-dd16441f3f...2026.07.30-4b9dee25d3
[2026.07.27-dd16441f3f]: https://github.com/PsychoLlama/nvim.rs/compare/2026.07.26-d0c5cf2147...2026.07.27-dd16441f3f
[2026.07.26-d0c5cf2147]: https://github.com/PsychoLlama/nvim.rs/compare/2026.07.23-95cd63254c...2026.07.26-d0c5cf2147
[2026.07.23-95cd63254c]: https://github.com/PsychoLlama/nvim.rs/compare/2026.07.21-aa530a7...2026.07.23-95cd63254c
[2026.07.21-aa530a7]: https://github.com/PsychoLlama/nvim.rs/compare/2026.07.19-2a6342c...2026.07.21-aa530a7
[2026.07.19-2a6342c]: https://github.com/PsychoLlama/nvim.rs/commits/2026.07.19-2a6342c
