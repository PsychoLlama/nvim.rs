# Deliberate differences from upstream Neovim

The port tracks upstream Neovim **v0.13.0** (`16d7f0183c`) and matches its
behaviour, except where this page says otherwise. Every row is a choice, not a
gap: what differs, why, and where the port enforces it. A difference a user
can run into is also written into the runtime documentation the port ships
(the "documented" column), so `:help` never promises upstream's behaviour where
the port's differs.

Tests that encode a difference are listed in
[test/DEFLAKES.md](../test/DEFLAKES.md) (classes "port-identity" and
"divergence"). Re-check this page at every upstream bump: a row upstream has
since adopted, or made moot, is deleted.

## Bounds the port enforces where upstream overflows

Upstream stores these in a C `int` and lets arithmetic on a huge value wrap
(or allocate a line of that many spaces). The port refuses the value instead,
at the bound `'tabstop'` already had.

| what                                             | port                                                                                                                | upstream                                  | enforced in                                          | documented                                                                  |
| ------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------- | ----------------------------------------- | ---------------------------------------------------- | --------------------------------------------------------------------------- |
| `'shiftwidth'`, `'softtabstop'`                  | at most 9999 (E474)                                                                                                 | any `int`                                 | `crates/nvim/src/option/validate.rs` (`TABSTOP_MAX`) | `options.txt`, `_meta/options.gen.lua` (from `crates/nvim/src/options.lua`) |
| `'wrapmargin'`                                   | not negative (E487)                                                                                                 | any `int`                                 | `crates/nvim/src/option/validate.rs`                 | `options.txt`, `_meta/options.gen.lua`                                      |
| `:center`/`:right` `[width]`, `:left` `[indent]` | at most 9999 (E475); a larger `'textwidth'` counts as 9999                                                          | any `int`                                 | `crates/nvim/src/ex_cmds/text.rs`                    | `change.txt`                                                                |
| `'cinoptions'` `N`                               | at most 9999, fraction at most four digits (E474)                                                                   | any `int`                                 | `crates/cindent/src/amounts.rs`                      | `indent.txt`                                                                |
| NFA `\{n,m}`                                     | a count that would write out more than 65536 items is E339 (the backtracking engine still takes it)                 | expands without bound                     | `crates/regexp/src/nfa/parse.rs`                     | `pattern.txt`, `message.txt`                                                |
| `$NVIM_TERMDEFS` integers                        | clamped to an `int`                                                                                                 | truncated by a cast                       | `crates/terminfo/src/termdefs.rs`                    | not user documentation: a terminal database no terminal sends               |
| UI client (`--remote-ui`, `:connect`) grids      | `grid_resize` narrower than 2 columns or wider than `MAX_COLUMNS` refused, `grid_cursor_goto` clamped into the grid | validated at flush, sizes up to `INT_MAX` | `crates/tui/src/client/grid.rs`                      | not user documentation: only a misbehaving server sends them                |

## Spell checking

The engine is a crate with no editor around it, which shows in a few places:

- The patterns of a spell file (the conditions of its affixes, its compound
  rules) do not depend on 'regexpengine', 'maxmempattern' or 'iskeyword', and
  matching one is not interrupted by CTRL-C.
- Letter case is Unicode's, whatever 'casemap' says, and a lam-alef is one
  character whatever 'arabicshape' says.
- `:spelldump` stops at the first language whose word tree is damaged.

## Where upstream crashes or hangs

The port answers instead; each was reported as an upstream bug locally, not
copied.

- `nvim_set_keymap()` with a NUL in the lhs or rhs: the port cuts the string at
  the NUL; upstream never returns.
- `printf('%1S', "a\xffb")`: the port answers `a<ff>b`; upstream runs out of
  memory on a negative pad.
- `:spelldump` over a spell file whose shared sub-tree points into a node: the
  port stops with E759; upstream reads out of bounds.
- A good word of more than 253 bytes in the file 'spellsuggest' names: the port
  passes it over; upstream writes past its buffer.
- A `CmdAtom` whose origin buffer was wiped before it is emitted: the port
  skips the event; upstream reads freed memory.
- `:tabdo` when an autocommand closes the tab page it goes to: the port stops
  there; upstream reads the freed tab page for the next one.
- `g$` in a window whose 'number' column leaves no room for text: the port
  leaves the cursor; upstream divides by zero.
- A conceal extmark with a replacement on a line break past the last column: the
  port leaves the replacement out; upstream writes past the line buffer.
- An autocommand that wipes buffers while the location or quickfix window
  changes buffers: the port leaves the shown buffer loaded; upstream asserts.

## Editing

- `'.` after `J`, or after deleting text across lines, is where the lines were
  joined. Upstream leaves it at the start of the line below, which may not exist
  any more: `` `. `` is then E19.
- `Vp` over the only line of a buffer, an empty one, leaves no empty line behind,
  also when that line was typed or set (as Neovim v0.12 did).
- `nvim_win_set_height()` and `nvim_win_resize()` on a window in another tab page
  change that tab page's 'cmdheight'. Upstream changes the current one's, whose
  windows do not get the rows.

## Port identity

| what                          | port                                                                                                         | enforced in                             | documented                         |
| ----------------------------- | ------------------------------------------------------------------------------------------------------------ | --------------------------------------- | ---------------------------------- |
| `:version`, the intro screen  | name this editor (`nvim.rs`) above `NVIM v0.13.0 compatible`; no compile flags (there is no C compiler line) | `crates/nvim/src/version/`              | test edits in `test/DEFLAKES.md`   |
| `:verbose version` build line | `Build: release, rustc …` instead of `Build type: …`                                                         | `crates/nvim/src/version/mod.rs`        | `faq.txt`                          |
| `has('terminfo')`             | always 1: the terminfo database is built in                                                                  | `crates/nvim/src/eval/funcs/runtime.rs` | —                                  |
| `nvim__panic()`               | a private (`since=-1`) API method that panics on purpose, for the panic-policy tests                         | `crates/nvim/src/api/vim/inspect.rs`    | [panic-policy.md](panic-policy.md) |
| A panic                       | ends the process like a deadly signal (swap files preserved, then `abort()`)                                 | `crates/nvim/src/startup/panic_hook.rs` | [panic-policy.md](panic-policy.md) |

## Runtime files that differ from upstream

`git diff 16d7f0183c -- runtime` lists exactly these, each for a row above:
`doc/change.txt`, `doc/faq.txt`, `doc/indent.txt`, `doc/message.txt`,
`doc/options.txt`, `doc/pattern.txt`, `lua/vim/_meta/options.gen.lua`, and
`pack/dist/opt/netrw/README.md` (only the end-of-file newline the repository's
formatter adds).
