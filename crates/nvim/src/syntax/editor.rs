//! The editor's side of the syntax engine: its [`Host`], the one parser
//! [`with_parser`] reaches, and the entry points the screen and the
//! expression functions call.
//!
//! The parser is moved out of its cell for each call and back after, so
//! nothing of the parser is borrowed while a call runs; a message that can
//! reach user code -- the 'redrawtime' one -- is said by [`with_parser`]
//! itself, after the state is back.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use crate::buffer::buf_get_changedtick;
use crate::charset::display::foldcase;
use crate::drawscreen::state::display_tick;
use crate::fold::fold_update_all;
use crate::fold::foldmethod_is_syntax;
use crate::global_cell::GlobalCell;
use crate::highlight_group::syn_id2attr;
use crate::indent_c::find_start_comment;
use crate::input::state::GOT_INT;
use crate::memline::Lines;
use crate::memline::ml_get_buf_len;
use crate::message::msg;
use crate::optionstr::OptString;
use crate::os::input::line_breakcheck;
use crate::profile::profile_start;
use crate::regexp::{OwnedProg, RegMMatch, vim_regexec_syntax};
use crate::syntax::{SYN_TIME_ON, SynBlockRef, SynEdit, SynFlags, SynRead, SynState};
use crate::types::{ColNr, LPos, LineNr, ProfTime};
use crate::ui::state::ROWS;
use crate::winlayer::graph::{switch_buffer, switch_window};
use crate::winlayer::{Buf, BufId, Win, WinId, windows};
use ::syntax::{Block, Exec, Found, Host, Search};
use core::ops::{Deref, DerefMut};
use i18n::gettext;
use unicode::{Codepoint, WordSet};

/// The window and buffer a parse is for, and the block it parses: the
/// window's, which after `:ownsyntax` is not the buffer's.
///
/// The window and buffer are identities, kept between calls; the buffer's
/// handle is resolved again by each entry point -- the per-column path must
/// not pay a registry lookup per character, and a handle is not to be kept
/// past the call it was resolved in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct EditorSyntax {
    pub(crate) win: Option<WinId>,
    pub(crate) buf: Option<BufId>,
    pub(crate) buffer: Buf,
    pub(crate) block: SynBlockRef,
}

impl EditorSyntax {
    /// The parse of `window`'s syntax over its buffer.
    pub(crate) fn of_window(window: Win) -> EditorSyntax {
        let buffer = window.buffer();
        EditorSyntax {
            win: Some(window.id()),
            buf: buffer.try_id(),
            buffer,
            block: window.syntax(),
        }
    }
}

/// The engine's part of a block, borrowed through its owner.
#[clippy::has_significant_drop]
pub(crate) struct EngineRead(SynRead<'static>);

/// The engine's part of a block, lent mutably through its owner.
#[clippy::has_significant_drop]
pub(crate) struct EngineEdit(SynEdit<'static>);

impl Deref for EngineRead {
    type Target = Block<OwnedProg>;

    #[inline(always)]
    fn deref(&self) -> &Block<OwnedProg> {
        &self.0.syntax
    }
}

impl Deref for EngineEdit {
    type Target = Block<OwnedProg>;

    #[inline(always)]
    fn deref(&self) -> &Block<OwnedProg> {
        &self.0.syntax
    }
}

impl DerefMut for EngineEdit {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Block<OwnedProg> {
        &mut self.0.syntax
    }
}

impl Host for EditorSyntax {
    type Prog = OwnedProg;
    type Read = EngineRead;
    type Edit = EngineEdit;

    #[inline(always)]
    fn read(self) -> EngineRead {
        EngineRead(self.block.read())
    }

    #[inline(always)]
    fn edit(self) -> EngineEdit {
        EngineEdit(self.block.edit())
    }

    fn same_target(self, other: EditorSyntax) -> bool {
        self.block == other.block && self.buf == other.buf
    }

    #[inline]
    fn buffer_key(self) -> i32 {
        self.buffer.handle().get()
    }

    #[inline]
    fn changedtick(self) -> i64 {
        buf_get_changedtick(self.buffer)
    }

    #[inline]
    fn line_count(self) -> LineNr {
        self.buffer.line_count()
    }

    #[inline]
    fn with_line<R>(self, lnum: LineNr, f: impl FnOnce(&[u8]) -> R) -> R {
        let mut lines = Lines::in_buffer(self.buffer);
        let line = lines.line(lnum);
        let answer = f(&line);
        drop(line);
        answer
    }

    #[inline]
    fn line_len(self, lnum: LineNr) -> ColNr {
        ml_get_buf_len(self.buffer, lnum)
    }

    #[inline]
    fn synmaxcol(self) -> i64 {
        self.buffer.b_p_smc()
    }

    #[inline]
    fn words(self) -> WordSet {
        WordSet(self.buffer.b_chartab())
    }

    fn syntax_words(self) -> Option<WordSet> {
        let held = self.block.read();
        let words = (!held.b_syn_isk.is_unset()).then(|| WordSet(held.b_syn_chartab));
        drop(held);
        words
    }

    fn fold_keyword(self, keyword: &[u8], room: usize) -> Vec<u8> {
        foldcase(keyword, Some(room))
    }

    #[inline]
    fn joins(self, one: Codepoint, two: Codepoint) -> bool {
        crate::arabic::arabic_combine(one, two)
    }

    #[inline]
    fn attr_of(self, id: c_int) -> i32 {
        syn_id2attr(id)
    }

    // Not `#[inline]`: the engine's generics are instantiated in this
    // crate, so the call inlines anyway, and the attribute would ship the
    // body cross-crate and export the cell it reads (`just state-exports`).
    fn rows(self) -> i32 {
        ROWS.get()
    }

    #[inline]
    fn display_tick(self) -> u64 {
        display_tick.get()
    }

    fn interrupted(self) -> bool {
        line_breakcheck();
        GOT_INT.get()
    }

    // Not `#[inline]`: the engine's generics are instantiated in this
    // crate, so the call inlines anyway, and the attribute would ship the
    // body cross-crate and export the cell it reads (`just state-exports`).
    fn timing(self) -> bool {
        SYN_TIME_ON.get()
    }

    fn now(self) -> u64 {
        profile_start()
    }

    fn exec(self, prog: &mut Option<OwnedProg>, search: Search<'_>) -> Exec {
        let zero = LPos {
            lnum: LineNr::ZERO,
            col: ColNr::ZERO,
        };
        let mut regmatch = RegMMatch {
            regprog: prog.take(),
            startpos: [zero; 10],
            endpos: [zero; 10],
            rmm_matchcol: ColNr::ZERO,
            rmm_ic: c_int::from(search.ignore_case),
            rmm_maxcol: search.maxcol,
        };
        // The window may have gone; the buffer never has once the parse has
        // begun.
        let win = self.win.and_then(WinId::get);
        let mut timed_out = false;
        let lines = vim_regexec_syntax(
            &mut regmatch,
            win,
            self.buffer,
            search.lnum,
            search.col,
            search.deadline.as_ref(),
            Some(&mut timed_out),
            search.io,
            search.words,
        );
        *prog = regmatch.regprog.take();
        let found = (lines > LineNr::ZERO).then(|| Found {
            start: regmatch.startpos[0],
            end: regmatch.endpos[0],
        });
        Exec {
            found,
            timed_out: timed_out && win.is_some(),
        }
    }

    fn in_c_comment(self, lnum: LineNr, maxlines: c_int) -> bool {
        // `find_start_comment` works on the current window and buffer, with
        // the cursor where the search starts. The window moves without its
        // buffer: the parser's buffer need not be the one the window shows.
        let Some(window) = self.win.and_then(WinId::get) else {
            return false;
        };
        let saved_win = switch_window(window);
        let saved_buf = switch_buffer(self.buffer);
        let cursor_save = window.w_cursor();
        window.cursor().set_lnum(lnum);
        window.cursor().set_col(ColNr::ZERO);
        let found = find_start_comment(maxlines).is_some();
        window.set_w_cursor(cursor_save);
        saved_win.restore();
        saved_buf.restore();
        found
    }
}

/// The editor's parser.
pub(crate) type Parser = SynState<EditorSyntax>;

/// The parser, between calls. `None` only while a call holds it.
static PARSER: GlobalCell<Option<Box<Parser>>> = GlobalCell::new(None);

/// Run `f` on the parser.
///
/// The state is moved out of its cell for the call and back after, so `f`
/// holds it by `&mut` with no borrow of the cell open. A call that re-enters
/// -- a message the parse emits reaching a Lua handler that asks for
/// `synID()` -- finds the cell empty and parses with a fresh state of its
/// own, which the outer call's put-back then replaces: neither sees the
/// other's half-done state, where upstream's statics would have been
/// clobbered under the outer parse. Moving a `Box` is a pointer swap, which
/// is what lets the per-column entry points pay for it.
#[inline]
pub(crate) fn with_parser<R>(f: impl FnOnce(&mut Parser) -> R) -> R {
    let mut parser = PARSER.take().unwrap_or_else(fresh_parser);
    let answer = f(&mut parser);
    let too_slow = core::mem::take(&mut parser.too_slow);
    let nested = PARSER.with_mut(|slot| slot.replace(parser));
    if nested.is_some() {
        drop_nested(nested);
    }
    if too_slow {
        say_too_slow();
    }
    answer
}

/// Turning the highlighting off for 'redrawtime' is said after the parse
/// step, with the parser back in its cell: a message can reach a Lua
/// handler that parses again.
#[cold]
#[inline(never)]
fn say_too_slow() {
    msg(
        gettext(c"'redrawtime' exceeded, syntax highlighting disabled"),
        0,
    );
}

/// A parser for the first call, or for one nested inside another.
#[cold]
#[inline(never)]
fn fresh_parser() -> Box<Parser> {
    Box::new(SynState::new())
}

/// Drop what a nested call left in the cell. Out of line, so the usual
/// empty slot costs the caller a test and no registers.
#[cold]
#[inline(never)]
fn drop_nested(nested: Option<Box<Parser>>) {
    drop(nested);
}

/// Set the time limit for parsing ('redrawtime'), or clear it with `None`.
pub(crate) fn syn_set_timeout(deadline: Option<ProfTime>) {
    with_parser(|parser| parser.deadline = deadline);
}

impl Win {
    /// Start syntax recognition for a line.
    ///
    /// Normally called from the screen update, once per displayed line. The
    /// window and buffer are remembered in the parser, because
    /// [`Buf::syntax_attr`] is not given the window -- and careful: `curwin`
    /// and `CURBUF` are likely to point somewhere else entirely.
    pub(crate) fn syntax_start(self, lnum: LineNr) {
        with_parser(|parser| parser.start(EditorSyntax::of_window(self), lnum));
    }
}

impl Buf {
    /// Highlight attributes for the character at `col`.
    ///
    /// [`Win::syntax_start`] must have been called for the line first. `col` is
    /// normally 0 for the first use in a line and increments by one each time;
    /// skipping characters and stopping before the end of the line are both
    /// allowed, but `col` may never go backwards.
    ///
    /// `can_spell`, when given, is set to whether spell checking applies there.
    /// `keep_state` keeps the state stack as it stands at `col` rather than
    /// closing the items that end there, which is what `synstack()` needs.
    ///
    /// `buffer` is the buffer of the window `syntax_start` was given: the caller
    /// has it in hand, and passing it spares a registry lookup per column.
    ///
    /// Answers [`get_syntax_info`](super::get_syntax_info)'s two as well,
    /// which the draw path wants for the same cell: asking for them
    /// separately would cost a second trip to the parser per column.
    // Out of line: inlined, the parser's take and put-back cost the draw loop
    // its register allocation (scrbench +0.04 % in `win_line` alone).
    #[inline(never)]
    pub(crate) fn syntax_attr(
        self,
        col: ColNr,
        can_spell: Option<&mut bool>,
        keep_state: bool,
    ) -> SyntaxCell {
        with_parser(|parser| {
            let Some(host) = parser.host.as_mut() else {
                return SyntaxCell::NONE; // never started
            };
            debug_assert!(
                host.buf == self.try_id(),
                "`buffer` is the buffer being parsed"
            );
            host.buffer = self;
            let attr = parser.attr_at(col, can_spell, keep_state);
            SyntaxCell {
                attr,
                flags: parser.current.flags,
                seqnr: parser.current.seqnr,
            }
        })
    }
}

/// What [`Buf::syntax_attr`] answers for one cell.
#[derive(Debug)]
pub(crate) struct SyntaxCell {
    /// The highlight attribute.
    pub(crate) attr: c_int,
    /// The `HL_*` flags of the item the cell is in.
    pub(crate) flags: SynFlags,
    /// That item's sequence number, which tells two runs of the same group
    /// apart.
    pub(crate) seqnr: c_int,
}

impl SyntaxCell {
    /// Outside every item, before any parse.
    const NONE: SyntaxCell = SyntaxCell {
        attr: 0,
        flags: SynFlags::NONE,
        seqnr: 0,
    };
}

/// Stop parsing syntax above line `lnum`.
///
/// If the stored state at or below this line depended on a change before it,
/// it now depends on the line below the last parsed one. The window looks
/// like: the line which changed, the displayed lines, then `lnum` -- the line
/// below the window.
pub(crate) fn syntax_end_parsing(window: Win, lnum: LineNr) {
    with_parser(|parser| {
        let Some(host) = parser.host else {
            return;
        };
        if host.block.raw() != window.w_s() {
            return; // not the right window
        }
        parser.end_parsing(lnum);
    });
}

/// Throw the parser's state away and mark it invalid: the items it was
/// parsing are about to change.
pub(crate) fn invalidate_current_state() {
    with_parser(Parser::invalidate_current_state);
}

/// Has the syntax at the start of `lnum` changed since last time?
///
/// Only called just after [`Buf::syntax_attr`] for the previous line, to
/// decide whether the next line has to be redrawn too.
pub(crate) fn syntax_check_changed(lnum: LineNr) -> bool {
    with_parser(|parser| {
        let Some(host) = parser.host.as_mut() else {
            return true;
        };
        let Some(buffer) = host.buf.and_then(BufId::get) else {
            return true;
        };
        host.buffer = buffer;
        parser.check_changed(lnum)
    })
}

/// Free a synblock's whole cache.
pub(crate) fn syn_stack_free_block(block: SynBlockRef) {
    block.edit().syntax.b_sst.clear();
}

/// Free a synblock's cache and force a resync everywhere.
///
/// Used when the syntax items themselves changed, so nothing cached can be
/// trusted any more.
pub(crate) fn syn_stack_free_all(block: SynBlockRef) {
    syn_stack_free_block(block);

    // With 'foldmethod' "syntax", every fold has to be recomputed too.
    for wp in windows() {
        if wp.w_s() == block.raw() && foldmethod_is_syntax(wp) {
            fold_update_all(wp);
        }
    }
}

/// Adjust the cached states of every synblock showing `buffer` for the change
/// recorded in its `b_mod_*` fields.
///
/// Called from `update_screen()` before the screen is updated, once for each
/// displayed buffer.
pub(crate) fn syn_stack_apply_changes(buffer: Buf) {
    syn_stack_apply_changes_block(buffer.syntax(), buffer);

    for wp in windows() {
        if wp.w_buffer() == buffer && wp.w_s() != buffer.syntax_block() {
            syn_stack_apply_changes_block(wp.syntax(), buffer);
        }
    }
}

/// [`StateCache::apply_changes`](super::StateCache::apply_changes) for one
/// block, with `buffer`'s change.
fn syn_stack_apply_changes_block(block: SynBlockRef, buffer: Buf) {
    let linebreaks = block.read().syntax.b_syn_sync_linebreaks;
    let (top, bot, xlines) = (
        buffer.b_mod_top(),
        buffer.b_mod_bot(),
        buffer.b_mod_xlines(),
    );
    block
        .edit()
        .syntax
        .b_sst
        .apply_changes(linebreaks, top, bot, xlines);
}
