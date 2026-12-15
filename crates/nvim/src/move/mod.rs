//! Where the cursor is on the screen, and which part of the buffer the window
//! shows.
//!
//! Carved by the question each part answers:
//!
//! | child | what |
//! | --- | --- |
//! | [`topline`] | `update_topline()` -- has the cursor left the visible range? |
//! | [`columns`] | `curs_columns()`, `screenpos()`, `virtcol2col()` -- the horizontal half |
//! | [`scroll`] | `scrolldown()`/`scrollup()` and the clamped forms |
//! | [`scrollcur`] | the `scroll_cursor_*` family and `cursor_correct()` |
//! | [`page`] | `pagescroll()` and `'cursorbind'` |
//! | [`arith`] | the pointer-free viewport arithmetic they share |
//!
//! What stays here is the `w_valid` flag alphabet the five share, the
//! `LineOff` cursor those flags guard, the small predicates that read or
//! invalidate them (`validate_cursor`, `validate_virtcol`,
//! `validate_cursor_col`, `changed_cline_bef_curs` and friends), `curs_rows`,
//! and the two `win_col_off` helpers that say how much of a window is not
//! text.
//!
//! The windows arrive as [`Win`] at the module boundary -- callers hold
//! several at once and re-enter through autocommands, so the *pointer* stays
//! raw, but its **construction** is the unsafe step and it happens at the
//! caller, not here. What is left inside is ordinary safe code: the `impl
//! Win` block below adds one thin wrapper per call into a neighbouring module
//! that has not been lifted yet, and this family's arithmetic never sees a
//! pointer at all.
//!
//! Original: `src/nvim/move.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::winlayer::{Buf, Win};
use core::ffi::c_int;

pub mod arith;

// The carve of the transpiled module; see each child's docs.
mod columns;
mod page;
mod scroll;
mod scrollcur;
mod topline;

pub use self::columns::*;
pub use self::page::*;
pub use self::scroll::*;
pub use self::scrollcur::*;
pub use self::topline::*;

use crate::cursor::check_cursor_lnum;
use crate::decoration::{SIGN_WIDTH, decor_conceal_line, win_lines_concealed};
use crate::drawscreen::state::DOLLAR_VCOL;
use crate::drawscreen::{
    UPD_INVERTED, UPD_SOME_VALID, UPD_VALID, conceal_cursor_line, number_width, redraw_buf_later,
    redraw_win_line, redrawing, win_cursorline_standout,
};
use crate::fold::fold_adjust_cursor;
use crate::normal::visual_active;
use crate::option::defs::CpoFlag;
use crate::option::{
    cpo_has, get_scrolloff_value, get_scrolloffpad_value, get_sidescrolloff_value,
};
use crate::options::{OPT_CULOPT_FLAG_SCREENLINE, OptCuloptFlags};
use crate::optionstr::OptString;
use crate::os::libc::int64_t;
use crate::plines::{
    disp_vcol2vcol, getvvcol_disp, line_has_extconceal, linetabsize_disp_eol, plines_m_win,
    plines_win, plines_win_nofill, win_get_fill, win_may_fill,
};
use crate::types::{ColNr, LineNr, ScreenChar, WLine};
use crate::window::win_fdccol_count;
use crate::winfloat::win_check_anchored_floats;

/// One buffer line as the vertical scrolling walks it: the line, the filler
/// lines drawn above it, and the screen lines it takes.
#[derive(Debug)]
pub struct LineOff {
    pub lnum: LineNr,
    pub fill: c_int,
    pub height: c_int,
}

crate::flag_set! {
    /// Which of a window's cached cursor and scroll positions are still
    /// right -- upstream's `VALID_*`, the bits `Window::w_valid` carries.
    /// A field whose bit is clear must be recomputed before it is read.
    pub struct WinValid;

    /// `w_wrow` is right.
    const WROW = 0x1;
    /// `w_wcol` is right.
    const WCOL = 0x2;
    /// `w_virtcol` is right.
    const VIRTCOL = 0x4;
    /// `w_cline_height` and `w_cline_folded` are right.
    const CHEIGHT = 0x8;
    /// `w_cline_row` is right.
    const CROW = 0x10;
    /// `w_botline` is right.
    const BOTLINE = 0x20;
    /// `w_botline` is at worst approximately right.
    const BOTLINE_AP = 0x40;
    /// `w_topline` shows the cursor with 'scrolloff' context.
    const TOPLINE = 0x80;
}

// ---------------------------------------------------------------------------
// The window, as this family reads it
//
// Each method below is one call into a neighbouring module or one projection
// off the window pointer, resting on the promise `Win`'s constructor took.
// Everything else in the family is safe code written on top of them.

impl Win {
    /// Screen columns to the left of the text: the 'number'/'statuscolumn'
    /// column, the fold column and the sign column. None of them move when the window scrolls horizontally.
    ///
    /// This is upstream's `win_col_off(wp)`, and it is the editor's own entry
    /// point. The unmangled `win_col_off` symbol the ABI ledger carries is a
    /// separate C-ABI shim over this, in `winlayer::graph` beside the `curwin`
    /// static `test/functional/lua/ffi_spec.lua` pairs it with.
    ///
    /// Kept out of line: `win_line` asks it a handful of times per screen
    /// row, and inlining all of them there spilled registers across the
    /// per-cell loops (scrbench +0.7 %).
    #[inline(never)]
    pub(crate) fn col_off(self) -> c_int {
        self.number_col() + self.fdccol_count() + self.w_scwidth() * SIGN_WIDTH
    }

    /// The extra offset the *second* and later screen lines of a wrapped line
    /// get. Positive only with 'number'/'relativenumber' and `n` in
    /// 'cpoptions'.
    pub(super) fn col_off2(self) -> c_int {
        let indents = cpo_has(CpoFlag::NUMCOL);
        if indents { self.number_col() } else { 0 }
    }

    /// Both text widths at once: a line's first screen line, then its later
    /// ones. Upstream reads the two offsets once each and so does this --
    /// asking [`Win::col_off`] twice would ask [`number_width`] twice.
    pub(super) fn text_widths(self) -> (c_int, c_int) {
        let width1 = self.w_view_width() - self.col_off();
        (width1, width1 + self.col_off2())
    }

    /// Text width of a line's first screen line.
    pub(super) fn text_width(self) -> c_int {
        self.w_view_width() - self.col_off()
    }

    /// The width the 'number'/'statuscolumn' column takes: 'numberwidth'
    /// digits plus one separating space, and nothing at all when neither
    /// option is on.
    ///
    /// The early return is not just a shortcut. [`number_width`] *memoises*
    /// into `w_nrwidth_width`, and this is on the per-line draw path, so
    /// asking it where upstream would not both costs and writes.
    fn number_col(self) -> c_int {
        let stc_empty = self.read().w_onebuf_opt.wo_stc.first_byte() == 0;
        if self.wo_nu() == 0 && self.wo_rnu() == 0 && stc_empty {
            return 0;
        }
        number_width(self) + c_int::from(stc_empty)
    }

    pub(super) fn fdccol_count(self) -> c_int {
        win_fdccol_count(self)
    }

    /// Screen lines line `lnum` takes with 'wrap' and folds accounted for but
    /// filler lines left out, optionally capped at the window height.
    pub(super) fn plines_nofill(self, lnum: LineNr, limit_winheight: bool) -> c_int {
        plines_win_nofill(self, lnum, limit_winheight)
    }

    /// As [`Win::plines_nofill`], filler lines included.
    pub(super) fn plines(self, lnum: LineNr, limit_winheight: bool) -> c_int {
        plines_win(self, lnum, limit_winheight)
    }

    /// Screen lines the range `first..=last` takes, capped at `max`.
    pub(super) fn plines_range(self, first: LineNr, last: LineNr, max: c_int) -> c_int {
        plines_m_win(self, first, last, max)
    }

    /// Screen cells line `lnum` takes, the cell past its end included -- the
    /// width 'smoothscroll' measures a line by.
    pub(super) fn line_display_width(self, lnum: LineNr) -> c_int {
        linetabsize_disp_eol(self, lnum)
    }

    /// Move the cursor to the first line of the fold it landed in.
    pub(super) fn fold_adjust_cursor(self) {
        fold_adjust_cursor(self);
    }

    /// Screen lines line `lnum` takes, folds, filler lines and 'wrap' all
    /// counted. Answers the height, the last line of a fold starting at
    /// `lnum` (`lnum` itself when there is none), and whether it is folded.
    pub(super) fn plines_full(
        self,
        lnum: LineNr,
        cache: bool,
        limit_winheight: bool,
    ) -> (c_int, LineNr, bool) {
        let mut next = lnum;
        let mut folded = false;
        let height = self.screen_lines_full(
            lnum,
            Some(&mut next),
            Some(&mut folded),
            cache,
            limit_winheight,
        );
        (height, next, folded)
    }

    /// Whether the window has filler lines above its top line ('diff').
    pub(super) fn may_fill(self) -> bool {
        win_may_fill(self)
    }

    /// Filler lines drawn above line `lnum`.
    pub(super) fn fill_above(self, lnum: LineNr) -> c_int {
        win_get_fill(self, lnum)
    }

    /// Whether any line of the window is hidden outright by a decoration.
    pub(super) fn lines_concealed(self) -> bool {
        win_lines_concealed(self)
    }

    /// Whether line `lnum` (zero-based, as the decoration layer counts) is
    /// hidden outright.
    pub(super) fn conceals_line(self, lnum: c_int, include_cursor: bool) -> bool {
        decor_conceal_line(self, lnum, include_cursor)
    }

    /// Whether the cursor line is drawn concealed in the current mode.
    pub(super) fn conceal_cursor_line(self) -> bool {
        conceal_cursor_line(self)
    }

    /// Whether 'cursorline' would draw this window's cursor line differently.
    fn cursorline_standout(self) -> bool {
        win_cursorline_standout(self)
    }

    /// 'scrolloff' for this window, its window-local value preferred.
    pub(super) fn scrolloff(self) -> int64_t {
        get_scrolloff_value(self)
    }

    /// Whether 'scrolloffpad' may add to 'scrolloff': only for the automatic
    /// correction that keeps the cursor visible. The value is a boolean for
    /// now: 0 disables, anything above enables.
    pub(super) fn use_scrolloffpad(self) -> bool {
        self.scrolloff() > 0 && get_scrolloffpad_value(self) > 0
    }

    /// Whether there are too few buffer lines below `lnum` for `so` lines of
    /// context, so that 'scrolloffpad' pads past the end of the buffer.
    pub(super) fn scrolloffpad_eof_pressure(self, lnum: LineNr, so: int64_t) -> bool {
        // Subtracting keeps a huge 'scrolloff' from overflowing `lnum + so`.
        so > 0
            && self.use_scrolloffpad()
            && i64::from(lnum) > i64::from(self.buffer().line_count()) - so
    }

    /// 'sidescrolloff' for this window, its window-local value preferred.
    pub(super) fn sidescrolloff(self) -> int64_t {
        get_sidescrolloff_value(self)
    }

    /// Redraw just the cursor's line.
    pub(super) fn redraw_cursor_line(self) {
        redraw_win_line(self, self.cursor().lnum());
    }

    /// Let any float anchored to this window follow it.
    pub(super) fn check_anchored_floats(self) {
        win_check_anchored_floats(self);
    }

    /// Clamp the cursor's line number to the buffer.
    pub(super) fn check_cursor_lnum(self) {
        check_cursor_lnum(self);
    }

    /// One of the screen lines the window remembers drawing, copied out.
    ///
    /// Copied rather than borrowed because the walk that reads these also
    /// calls back into the fold and decoration layers between reads.
    pub(super) fn remembered_line(self, i: c_int) -> WLine {
        debug_assert!(i >= 0 && i < self.w_lines_valid(), "i < wp->w_lines_valid");
        self.read().w_lines[usize::try_from(i).expect("a valid w_lines index")].clone()
    }
}

/// Screen lines of the top line that `w_skipcol` scrolls out of sight.
fn adjust_plines_for_skipcol(win: Win) -> c_int {
    let (width1, width2) = win.text_widths();
    arith::skipped_plines(win.w_skipcol(), width1, width2)
}

impl Win {
    /// Screen lines line `lnum` takes, corrected for it being the top line
    /// (where `w_skipcol` may hide part of it) and optionally capped at the
    /// window height. Also answers the last line of a fold starting at
    /// `lnum`, and whether there is one.
    pub(super) fn corrected_plines(
        self,
        lnum: LineNr,
        limit_winheight: bool,
    ) -> (c_int, LineNr, bool) {
        let (mut n, next, folded) = self.plines_full(lnum, true, false);
        if lnum == self.w_topline() {
            n -= adjust_plines_for_skipcol(self);
        }
        if limit_winheight && n > self.w_view_height() {
            n = self.w_view_height();
        }
        (n, next, folded)
    }
}

/// [`Win::corrected_plines`], for the callers still holding a raw window.
///
/// Answers the height and the last line of a fold starting at `lnum`.
/// Upstream passes both back through `LineNr *`/`bool *` out-params; no
/// caller ever asked for the third.
pub fn plines_correct_topline(window: Win, lnum: LineNr, limit_winheight: bool) -> (c_int, LineNr) {
    let (n, next, _) = window.corrected_plines(lnum, limit_winheight);
    (n, next)
}

/// Recompute `w_botline` for the current `w_topline`.
fn comp_botline(win: Win) {
    win.check_cursor_moved();
    // If `w_cline_row` is valid start there, otherwise at the top line.
    // The heights the previous redraw remembered in `w_lines` are what
    // `corrected_plines` would compute while the display is up to date, so
    // reuse them rather than measure every line on each scroll, as
    // `curs_rows` does. Only when redrawing, the buffer is unchanged, no "$"
    // is shown for a change and `w_lines` starts at or above the top line.
    // With 'smoothscroll' or filler lines a remembered height counts the
    // skipped rows or the filler too, so not then either.
    let use_cache = redrawing()
        && !win.buffer().b_mod_set()
        && DOLLAR_VCOL.get() == ColNr::NONE
        && win.w_skipcol() == ColNr::ZERO
        && !win.may_fill()
        && win.w_lines_valid() > 0
        && win.remembered_line(0).wl_lnum <= win.w_topline();
    let (mut lnum, mut done) = if win.w_valid().has(WinValid::CROW) {
        (win.cursor().lnum(), win.w_cline_row())
    } else {
        (win.w_topline(), 0)
    };
    // The remembered entry for the starting line.
    let mut i: c_int = 0;
    if use_cache {
        while i < win.w_lines_valid() && win.remembered_line(i).wl_lnum < lnum {
            i += 1;
        }
    }
    while lnum <= win.buffer().line_count() {
        let mut remembered = None;
        if use_cache && i < win.w_lines_valid() {
            let wl = win.remembered_line(i);
            if wl.wl_lnum < lnum || !wl.wl_valid {
                // A changed or deleted line: on to the next entry.
                i += 1;
                continue;
            }
            if wl.wl_lnum == lnum {
                remembered = Some(wl);
                i += 1;
            }
            // Otherwise hold at the entry: lines were inserted above it.
        }
        let (n, last, folded) = match remembered {
            Some(wl) => (c_int::from(wl.wl_size), wl.wl_lastlnum, wl.wl_folded),
            None => win.corrected_plines(lnum, true),
        };
        if lnum <= win.cursor().lnum() && last >= win.cursor().lnum() {
            win.set_w_cline_row(done);
            win.set_w_cline_height(n);
            win.set_w_cline_folded(folded);
            redraw_for_cursorline(win);
            win.set_w_valid(win.w_valid() | (WinValid::CROW | WinValid::CHEIGHT));
        }
        if done + n > win.w_view_height() {
            break;
        }
        done += n;
        lnum = last + 1;
    }
    // `w_botline` is the line just below the window.
    win.set_w_botline(lnum);
    win.set_w_valid(win.w_valid() | (WinValid::BOTLINE | WinValid::BOTLINE_AP));
    win.set_w_viewport_invalid(true);
    win.set_empty_rows(done);
    win.check_anchored_floats();
}

/// Redraw when `w_cline_row` changed and 'relativenumber' or 'cursorline' is
/// set, or when concealing is on and 'concealcursor' is not active.
fn redraw_for_cursorline(win: Win) {
    if win.w_valid().has(WinValid::CROW) {
        return;
    }
    if win.wo_rnu() != 0 || win.cursorline_standout() {
        // `win_line()` will redraw the number column and cursorline only.
        win.redraw_later(UPD_VALID);
    }
}

/// Redraw when 'concealcursor' is active, or when `w_virtcol` changed and
/// 'cursorcolumn' is set, 'cursorlineopt' contains "screenline", or Visual
/// mode is active.
fn redraw_for_cursorcolumn(win: Win) {
    // Moving horizontally under 'concealcursor' changes what the line looks
    // like, so it has to be drawn again to place the cursor.
    if win.is_current() && win.wo_cole() > 0 && win.conceal_cursor_line() {
        win.redraw_cursor_line();
    }
    if win.w_valid().has(WinValid::VIRTCOL) {
        return;
    }
    if win.wo_cuc() != 0 {
        win.redraw_later(UPD_SOME_VALID);
    } else if win.wo_cul() != 0
        && OptCuloptFlags::from(win.w_p_culopt_flags()) & OPT_CULOPT_FLAG_SCREENLINE != 0
    {
        win.redraw_later(UPD_VALID);
    }
    // The current buffer's cursor moving in Visual mode changes the highlight.
    if visual_active() && win.w_buffer().is_current() {
        redraw_buf_later(Buf::current(), UPD_INVERTED);
    }
}

/// Record a `w_virtcol` the caller has already computed, redrawing if it was
/// invalid before.
pub fn set_valid_virtcol(win: Win, vcol: ColNr) {
    win.set_w_virtcol(vcol);
    redraw_for_cursorcolumn(win);
    win.set_w_valid(win.w_valid() | WinValid::VIRTCOL);
}

/// [`Win::marker_overlap`], for the callers still holding a raw window.
pub fn sms_marker_overlap(window: Win, extra2: c_int) -> c_int {
    window.marker_overlap(extra2)
}

impl Win {
    /// Columns of buffer text the 'listchars' "precedes" or 'smoothscroll'
    /// `<<<` marker covers. `extra2` is the padding on a wrapped line's second
    /// screen line, or -1 to compute it.
    pub(super) fn marker_overlap(self, extra2: c_int) -> c_int {
        let extra2 = if extra2 == -1 {
            self.col_off() - self.col_off2()
        } else {
            extra2
        };
        arith::marker_overlap(
            extra2,
            self.has_showbreak(),
            self.wo_list() != 0 && self.read().w_p_lcs_chars.prec != ScreenChar::EMPTY,
        )
    }

    /// The `w_skipcol` that hides `plines_off` screen lines of the top line.
    pub(super) fn skipcol_from_plines(self, plines_off: c_int) -> ColNr {
        let (width1, width2) = self.text_widths();
        ColNr::new(arith::skipcol_from_plines(plines_off, width1, width2))
    }

    /// Set `w_skipcol` back to zero, redrawing if it was not already.
    pub(super) fn reset_skipcol(self) {
        if self.w_skipcol() == ColNr::ZERO {
            return;
        }
        self.set_w_skipcol(ColNr::ZERO);
        // The cheapest redraw that shows everything that changed:
        // UPD_NOT_VALID is too expensive and UPD_REDRAW_TOP redraws too
        // little when the top line gains a screen line.
        self.redraw_later(UPD_SOME_VALID);
    }
}

/// The length of the cursor line changed *before* the cursor, so its screen
/// height -- and with it `w_topline` and `w_crow` -- may have changed.
/// `w_botline` is the caller's problem.
pub fn changed_cline_bef_curs(window: Win) {
    window.invalidate_above_cursor();
}

/// As [`changed_cline_bef_curs`], for a line *above* the cursor in the
/// current window.
pub fn changed_line_abv_curs() {
    Win::current().invalidate_above_cursor();
}

/// As [`changed_line_abv_curs`], for a given window.
pub fn changed_line_abv_curs_win(window: Win) {
    window.invalidate_above_cursor();
}

impl Win {
    /// Mark the current view valid for the current cursor position. A
    /// bound cursor can be off screen; later cursor checks must keep this
    /// view (upstream 1ddfd385d2).
    pub(crate) fn set_topline_valid(self) {
        self.set_w_topline_cursor_lnum(self.cursor().lnum());
        self.set_w_valid(self.w_valid() | WinValid::TOPLINE);
    }

    /// Forget everything that depends on the cursor line's screen height.
    fn invalidate_above_cursor(self) {
        self.set_w_valid(self.w_valid().without(
            WinValid::WROW
                | WinValid::WCOL
                | WinValid::VIRTCOL
                | WinValid::CROW
                | WinValid::CHEIGHT
                | WinValid::TOPLINE,
        ));
    }
}

impl Win {
    /// Make sure `w_botline` is right.
    pub(super) fn validate_botline(self) {
        if !self.w_valid().has(WinValid::BOTLINE) {
            comp_botline(self);
        }
    }

    /// Make sure `w_wrow` and `w_wcol` are right.
    pub(super) fn validate_cursor(self) {
        self.check_cursor_lnum();
        self.check_cursor_moved();
        if !self.w_valid().has_all(WinValid::WCOL | WinValid::WROW) {
            self.curs_columns(true);
        }
    }

    /// Make sure `w_virtcol` is right.
    pub(super) fn validate_virtcol(self) {
        self.check_cursor_moved();
        if self.w_valid().has(WinValid::VIRTCOL) {
            return;
        }
        self.set_w_virtcol(self.virtual_cursor_vcol(self.cursor()));
        redraw_for_cursorcolumn(self);
        self.set_w_valid(self.w_valid() | WinValid::VIRTCOL);
    }
}

/// [`Win::validate_botline`], for the callers still holding a raw window.
pub fn validate_botline_win(window: Win) {
    window.validate_botline();
}

/// [`Win::invalidate_botline`], for the callers still holding a raw window.
pub fn invalidate_botline_win(window: Win) {
    window.invalidate_botline();
}

impl Win {
    /// Mark `w_botline` invalid, because the buffer changed.
    pub(super) fn invalidate_botline(self) {
        self.set_w_valid(
            self.w_valid()
                .without(WinValid::BOTLINE | WinValid::BOTLINE_AP),
        );
    }
}

/// Mark `w_botline` as only approximately right.
pub fn approximate_botline_win(win: Win) {
    win.set_w_valid(win.w_valid().without(WinValid::BOTLINE));
}

/// Whether `w_wrow` and `w_wcol` are both right.
pub fn cursor_valid(win: Win) -> c_int {
    win.check_cursor_moved();
    c_int::from(win.w_valid().has_all(WinValid::WROW | WinValid::WCOL))
}

/// Make sure `w_wrow` and `w_wcol` are right. `w_topline` must already be --
/// callers usually want `update_topline()` first.
pub fn validate_cursor(window: Win) {
    window.validate_cursor();
}

/// Compute `w_cline_row` and `w_cline_height` from the current `w_topline`.
fn curs_rows(win: Win) {
    // Are the remembered `w_lines[].wl_size` usable at all?
    let all_invalid = !redrawing()
        || win.w_lines_valid() == 0
        || win.remembered_line(0).wl_lnum > win.w_topline();
    let mut i: c_int = 0;
    win.set_w_cline_row(0);
    let mut lnum = win.w_topline();
    while lnum < win.cursor().lnum() {
        let mut valid = false;
        let mut skipped = false;
        if !all_invalid && i < win.w_lines_valid() {
            let wl = win.remembered_line(i);
            if wl.wl_lnum < lnum || !wl.wl_valid {
                // A changed or deleted line; move on to the next entry.
                skipped = true;
            } else if wl.wl_lnum == lnum {
                // Newly inserted lines below this row mean the folds have to
                // be looked at again.
                if !win.buffer().b_mod_set()
                    || wl.wl_lastlnum < win.cursor().lnum()
                    || win.buffer().b_mod_top() > wl.wl_lastlnum + 1
                {
                    valid = true;
                }
            } else if wl.wl_lnum > lnum {
                // Hold at inserted lines: the `i += 1` below undoes this.
                i -= 1;
            }
        }
        if !skipped {
            if valid
                && (lnum != win.w_topline() || (win.w_skipcol() == ColNr::ZERO && !win.may_fill()))
            {
                let wl = win.remembered_line(i);
                lnum = wl.wl_lastlnum + 1;
                // The cursor is inside folded or concealed lines; this row
                // does not count.
                if lnum > win.cursor().lnum() {
                    break;
                }
                win.set_w_cline_row(win.w_cline_row() + c_int::from(wl.wl_size));
            } else {
                let (n, last, _) = win.corrected_plines(lnum, true);
                lnum = last + 1;
                if lnum + i32::from(win.conceals_line((lnum - 1).get(), false))
                    > win.cursor().lnum()
                {
                    break;
                }
                win.set_w_cline_row(win.w_cline_row() + n);
            }
        }
        i += 1;
    }

    win.check_cursor_moved();
    if !win.w_valid().has(WinValid::CHEIGHT) {
        // The remembered entry is unusable when it names another line or was
        // marked stale.
        let stale = i < win.w_lines_valid() && {
            let wl = win.remembered_line(i);
            !wl.wl_valid || wl.wl_lnum != win.cursor().lnum()
        };
        if all_invalid || i == win.w_lines_valid() || stale {
            let (height, _, folded) = win.plines_full(win.cursor().lnum(), true, true);
            win.set_w_cline_height(height);
            win.set_w_cline_folded(folded);
        } else if i > win.w_lines_valid() {
            // A line too long to fit on the last screen line.
            win.set_w_cline_height(0);
            win.set_w_cline_folded(win.fold_span(win.cursor().lnum()).0);
        } else {
            let wl = win.remembered_line(i);
            win.set_w_cline_height(c_int::from(wl.wl_size));
            win.set_w_cline_folded(wl.wl_folded);
        }
    }
    redraw_for_cursorline(win);
    win.set_w_valid(win.w_valid() | (WinValid::CROW | WinValid::CHEIGHT));
}

/// Make sure `w_virtcol` is right, and nothing else.
pub fn validate_virtcol(window: Win) {
    window.validate_virtcol();
}

/// [`Win::validate_cheight`], for the callers still holding a raw window.
pub fn validate_cheight(window: Win) {
    window.validate_cheight();
}

impl Win {
    /// Make sure `w_cline_height` is right, and nothing else.
    pub(super) fn validate_cheight(self) {
        self.check_cursor_moved();
        if self.w_valid().has(WinValid::CHEIGHT) {
            return;
        }
        let (height, _, folded) = self.plines_full(self.cursor().lnum(), true, true);
        self.set_w_cline_height(height);
        self.set_w_cline_folded(folded);
        self.set_w_valid(self.w_valid() | WinValid::CHEIGHT);
    }
}

/// Make sure `w_wcol` and `w_virtcol` are right, and nothing else.
pub fn validate_cursor_col(win: Win) {
    win.validate_virtcol();
    if win.w_valid().has(WinValid::WCOL) {
        return;
    }
    let off = win.col_off();
    win.set_w_wcol(arith::cursor_screen_col(
        cursor_disp_vcol(win),
        off,
        win.w_view_width(),
        win.w_view_width() - off + win.col_off2(),
        win.wo_wrap() != 0,
        win.w_leftcol(),
    ));
    win.set_w_valid(win.w_valid() | WinValid::WCOL);
}

/// The cursor's displayed vcol (see `CharsizeArg::extconceal_off`): its
/// `w_virtcol` less the cells extmark-conceal hides before it. Needs a valid
/// `w_virtcol`.
pub(crate) fn cursor_disp_vcol(win: Win) -> ColNr {
    if !line_has_extconceal(win, win.cursor().lnum()) {
        return win.w_virtcol();
    }
    let mut pos = win.cursor().get();
    getvvcol_disp(win, &mut pos).1
}

/// The extra column offset a wrapped line's later screen lines get.
pub fn win_col_off2(window: Win) -> c_int {
    window.col_off2()
}
