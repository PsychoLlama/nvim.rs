//! Folding.
//!
//! The tree of folds itself is the `folds` crate's: a window has one
//! ([`Folds`]), and this is what it is asked and told. The level of each line
//! for the 'foldmethod' values that compute folds is in [`level`], the commands
//! that make, delete, open and close folds in [`open_close`], the `{{{`/`}}}`
//! markers in [`marker`], what is drawn for a closed fold in [`text`], the
//! motions and what follows changed lines in [`adjust`], `:mkview` output in
//! [`session`], and the Vimscript functions in [`builtins`].
//!
//! # Reaching the tree
//!
//! It is lent for one call at a time ([`Win::with_folds`]), and nothing that
//! runs then may ask for it. How many rows a line takes can be up to a Lua
//! callback, so a walk that needs that ends, and starts again with the answer
//! ([`Win::ask_folds`]).

#![forbid(unsafe_code)]

use crate::ascii::TAB;
use crate::decoration::defs::VirtText;
use crate::diff::state::NEED_DIFF_REDRAW;
use crate::drawscreen::{UPD_NOT_VALID, find_wl_entry};
use crate::global_cell::GlobalCell;
use crate::input::state::GOT_INT;
use crate::mcursor::mc_replaying;
use crate::plines::plines_win_nofold;
use crate::state::mode::STATE;
use crate::types::{LineNr, OptInt};
use crate::winlayer::Win;
use ::folds::{At, Changed, Folds, MAX_LEVEL, Span, View};
use core::ffi::{c_int, c_uint};

pub mod adjust;
mod builtins;
mod level;
mod marker;
mod open_close;
mod session;
mod text;

pub(crate) use adjust::fold_mark_adjust;
pub use adjust::{fold_adjust_cursor, fold_adjust_visual, fold_move_to};
pub use builtins::{f_foldclosed, f_foldclosedend, f_foldlevel, f_foldtext, f_foldtextresult};
pub use open_close::{
    close_fold, close_fold_recurse, delete_fold, fold_check_close, fold_create,
    fold_manual_allowed, fold_open_cursor, new_fold_level, op_fold_range, open_fold,
    open_fold_recurse,
};
pub use session::put_folds;
pub(crate) use text::{FoldText, get_foldtext};

use crate::pos::MAXLNUM;
use crate::state::MODE_INSERT;

use crate::optionstr::OptStringRef;
use level::fold_update_computed;

pub(crate) static DISABLE_FOLD_UPDATE: GlobalCell<c_int> = GlobalCell::new(0 as c_int);

pub const VIRTTEXT_EMPTY: VirtText = VirtText::new();

/// Size of the buffer `get_foldtext` renders the default fold text into.
pub const FOLD_TEXT_LEN: c_uint = 51;

static E_NOFOLD: &::core::ffi::CStr = c"E490: No fold found";

/// While the folds are being updated, the lines between `INVALID_TOP` and
/// `INVALID_BOT` have an undefined fold level. Only meaningful for the window
/// currently being updated.
static INVALID_TOP: GlobalCell<LineNr> = GlobalCell::new(LineNr::ZERO);
static INVALID_BOT: GlobalCell<LineNr> = GlobalCell::new(LineNr::ZERO);

/// With 'foldexpr' we sometimes ask for the level of the *next* line, which
/// calls `foldlevel()` for the current one — which has not been stored yet.
/// The previous line's level is parked here to break that cycle;
/// `PREV_LNUM` is zero when there is nothing to offer.
static PREV_LNUM: GlobalCell<LineNr> = GlobalCell::new(LineNr::ZERO);
static PREV_LNUM_LVL: GlobalCell<c_int> = GlobalCell::new(-1);

/// 'foldmarker' split into its two halves, refreshed by `parse_marker`.
static FOLDSTARTMARKERLEN: GlobalCell<usize> = GlobalCell::new(0);
static FOLDENDMARKERLEN: GlobalCell<usize> = GlobalCell::new(0);

/// Copy the folding state from window `wp_from` to window `wp_to`.
pub fn copy_folding_state(wp_from: Win, wp_to: Win) {
    wp_to.set_w_fold_manual(wp_from.w_fold_manual());
    wp_to.set_w_foldinvalid(wp_from.w_foldinvalid());
    // Cloned before the assignment, so the two windows may be one.
    let folds = wp_from.read().w_folds.clone();
    wp_to.edit().w_folds = folds;
}

/// The fold questions a caller asks *of a window*, as [`Win`] methods.
///
/// They live here rather than in `winlayer` for the reason that module's docs
/// give: a family hangs its own projections off `impl Win`, so the shared
/// module stays the minimum. Each is one call to [`Win::has_folding`] with the
/// out-parameters read back.
impl Win {
    /// First line of the fold containing `lnum`, if there is one.
    #[inline(always)]
    pub fn fold_first(self, lnum: LineNr) -> Option<LineNr> {
        let mut first = lnum;
        // `firstp` is written only when the answer is true, so the seed
        // survives a line that is in no fold.
        let folded = self.has_folding(lnum, Some(&mut first), None);
        folded.then_some(first)
    }

    /// Last line of the fold containing `lnum`, or `lnum` when it is in none.
    #[inline(always)]
    pub fn fold_last(self, lnum: LineNr) -> LineNr {
        let mut last = lnum;
        // `lastp` is written only when folded.
        self.has_folding(lnum, None, Some(&mut last));
        last
    }

    /// Last line of the fold containing `lnum`, `None` when it is in none --
    /// [`Win::fold_first`]'s partner at the other end.
    #[inline(always)]
    pub fn fold_end(self, lnum: LineNr) -> Option<LineNr> {
        let (folded, _, last) = self.fold_span(lnum);
        folded.then_some(last)
    }

    /// The whole fold containing `lnum`: whether there is one, and its first
    /// and last line (both `lnum` when there is not).
    #[inline(always)]
    pub fn fold_span(self, lnum: LineNr) -> (bool, LineNr, LineNr) {
        let (mut first, mut last) = (lnum, lnum);
        // Both out-params are written only when folded.
        let folded = self.has_folding(lnum, Some(&mut first), Some(&mut last));
        (folded, first, last)
    }

    #[inline(always)]
    pub fn has_any_folding(self) -> bool {
        has_any_folding(self) != 0
    }

    /// Lend the window's folds to `f`, which must not reach the window.
    #[inline(always)]
    pub(crate) fn with_folds<R>(self, f: impl FnOnce(&mut Folds) -> R) -> R {
        f(&mut self.edit().w_folds)
    }

    /// [`with_folds`](Self::with_folds) for what wants to know whether closed
    /// folds take no more than 'foldminlines' rows. `f` is called again when
    /// that had to be found out.
    fn ask_folds<R>(
        self,
        mut f: impl FnMut(&mut Folds, View, &dyn Fn(Span) -> Result<bool, Span>) -> Result<R, Span>,
    ) -> R {
        let view = View {
            level: self.wo_fdl(),
            min_rows: self.wo_fml(),
        };
        let mut known: Vec<(Span, bool)> = Vec::new();
        loop {
            let has_few_rows = |span| {
                let answer = known.iter().find(|(asked, _)| *asked == span);
                answer.map(|&(_, is_small)| is_small).ok_or(span)
            };
            match self.with_folds(|folds| f(folds, view, &has_few_rows)) {
                Ok(answer) => return answer,
                Err(span) => known.push((span, fits_in_rows(self, span, view.min_rows))),
            }
        }
    }

    /// What is folded at `lnum`, without any cache.
    fn look_at_fold(self, lnum: LineNr) -> At {
        self.ask_folds(|folds, view, has_few_rows| folds.look(lnum, view, has_few_rows))
    }
}

/// Returns true if there may be folded lines in window "win".
///
/// A window on screen always shows a buffer, which is what reading
/// `terminal` through [`Win::buffer`] leans on -- as the C does.
pub fn has_any_folding(win: Win) -> c_int {
    c_int::from(
        win.buffer().terminal().is_none()
            && win.wo_fen()
            // A multicursor replay treats every fold as open.
            && !mc_replaying()
            && (!foldmethod_is_manual(win) || !win.read().w_folds.is_empty()),
    )
}

impl Win {
    /// When returning true, `firstp` and `lastp` are set to the first and last
    /// lnum of the sequence of folded lines (each skipped when `None`).
    ///
    /// Returns true if line "lnum" in window "win" is part of a closed fold.
    pub fn has_folding(
        self,
        lnum: LineNr,
        firstp: Option<&mut LineNr>,
        lastp: Option<&mut LineNr>,
    ) -> bool {
        self.has_folding_with(lnum, firstp, lastp, true)
    }

    /// [`has_folding`](Self::has_folding), which may take the answer from what
    /// is drawn if `cache`.
    pub fn has_folding_with(
        self,
        lnum: LineNr,
        firstp: Option<&mut LineNr>,
        lastp: Option<&mut LineNr>,
        cache: bool,
    ) -> bool {
        checkupdate(self);
        if has_any_folding(self) == 0 {
            return false;
        }
        let drawn = if cache {
            find_wl_entry(self, lnum)
        } else {
            None
        };
        let closed = match drawn.filter(|entry| entry.wl_lnum != LineNr::ZERO) {
            Some(entry) => entry.wl_folded.then_some(Span {
                first: entry.wl_lnum,
                last: entry.wl_foldend,
            }),
            None => self.look_at_fold(lnum).closed,
        };
        let Some(span) = closed else {
            return false;
        };
        if let Some(lastp) = lastp {
            *lastp = span.last.min(self.buffer().line_count());
        }
        if let Some(firstp) = firstp {
            *firstp = span.first;
        }
        true
    }
}

/// Returns fold level at line number "lnum" in the current window.
fn fold_level(lnum: LineNr) -> c_int {
    let win = Win::current();
    if INVALID_TOP.get() == LineNr::ZERO {
        checkupdate(win);
    } else if lnum == PREV_LNUM.get() && PREV_LNUM_LVL.get() >= 0 {
        return PREV_LNUM_LVL.get();
    } else if lnum >= INVALID_TOP.get() && lnum <= INVALID_BOT.get() {
        return -1;
    }
    if has_any_folding(win) == 0 {
        return 0;
    }
    fold_level_win(win, lnum)
}

/// Low level function to check if a line is folded.  Doesn't use any caching.
///
/// Returns true if line is folded or,
///          false if line is not folded.
///
pub fn line_folded(win: Win, lnum: LineNr) -> bool {
    fold_info(win, lnum).fi_lines != 0
}

/// Count the number of lines that are folded at line number "lnum".
/// Normally "lnum" is the first line of a possible fold, and the returned
/// number is the number of lines in the fold.
/// Doesn't use caching from the displayed window.
///
/// Returns with the fold level info.
///         fi_lines = number of folded lines from "lnum",
///                    or 0 if line is not folded.
///
pub fn fold_info(win: Win, lnum: LineNr) -> FoldInfo {
    checkupdate(win);
    if has_any_folding(win) == 0 {
        return FoldInfo::default();
    }
    let at = win.look_at_fold(lnum);
    let line_count = win.buffer().line_count();
    FoldInfo {
        fi_lnum: at.first,
        fi_level: at.level,
        fi_low_level: at.low_level,
        fi_lines: at
            .closed
            .map_or(0, |span| span.last.min(line_count) - lnum + 1),
    }
}

/// Whether 'foldmethod' in `window` is non-empty and carries `c` at index `at`.
///
/// The six predicates below are each one such test: the six values
/// ("manual", "indent", "expr", "marker", "syntax", "diff") are told apart by
/// a single byte in the first three, which is what upstream leans on too.
///
fn foldmethod_byte_is(window: Win, at: usize, c: u8) -> bool {
    // Every legal 'foldmethod' is at least four bytes long, so a non-empty
    // value always has a byte at `at <= 3`.
    window.read().w_onebuf_opt.wo_fdm.bytes().get(at) == Some(&c)
}

/// Returns true if 'foldmethod' is "manual"
pub fn foldmethod_is_manual(window: Win) -> bool {
    foldmethod_byte_is(window, 3, b'u')
}

/// Returns true if 'foldmethod' is "indent"
pub fn foldmethod_is_indent(window: Win) -> bool {
    foldmethod_byte_is(window, 0, b'i')
}

/// Returns true if 'foldmethod' is "expr"
pub fn foldmethod_is_expr(window: Win) -> bool {
    foldmethod_byte_is(window, 1, b'x')
}

/// Returns true if 'foldmethod' is "marker"
pub fn foldmethod_is_marker(window: Win) -> bool {
    foldmethod_byte_is(window, 2, b'r')
}

/// Returns true if 'foldmethod' is "syntax"
pub fn foldmethod_is_syntax(window: Win) -> bool {
    foldmethod_byte_is(window, 0, b's')
}

/// Returns true if 'foldmethod' is "diff"
pub fn foldmethod_is_diff(window: Win) -> bool {
    foldmethod_byte_is(window, 0, b'd')
}

/// Remove all folding for window "win".
///
pub fn clear_folding(win: Win) {
    win.edit().w_folds = Folds::new();
    win.set_w_foldinvalid(false);
}

/// Update folds for changes in the buffer of a window.
/// Note that inserted/deleted lines must have already been taken care of by
/// calling fold_mark_adjust().
/// The changes in lines from top to bot (inclusive).
///
pub fn fold_update(window: Win, top: LineNr, bot: LineNr) {
    if DISABLE_FOLD_UPDATE.get() != 0
        || STATE.get() & MODE_INSERT != 0 && !foldmethod_is_indent(window)
    {
        return;
    }
    if NEED_DIFF_REDRAW.get() {
        return;
    }
    // They may take other rows now.
    let changed = Span {
        first: top.min(bot),
        last: top.max(bot),
    };
    window.with_folds(|folds| folds.forget_sizes_in(changed));
    if foldmethod_is_indent(window)
        || foldmethod_is_expr(window)
        || foldmethod_is_marker(window)
        || foldmethod_is_diff(window)
        || foldmethod_is_syntax(window)
    {
        // `fold_update_computed` runs 'foldexpr', which the user can
        // interrupt; a CTRL-C there must not leak out into whatever the
        // caller was doing.
        let save_got_int = GOT_INT.get();
        GOT_INT.set(false);
        fold_update_computed(window, top, bot);
        GOT_INT.set(GOT_INT.get() | save_got_int);
    }
}

/// Updates folds when leaving insert-mode.
pub fn fold_update_after_insert() {
    let win = Win::current();
    if foldmethod_is_manual(win) || foldmethod_is_syntax(win) || foldmethod_is_expr(win) {
        return;
    }
    fold_update_all(win);
    fold_open_cursor();
}

/// Update all lines in a window for folding.
/// Used when a fold setting changes or after reloading the buffer.
/// The actual updating is postponed until fold info is used, to avoid doing
/// every time a setting is changed or a syntax item is added.
///
pub fn fold_update_all(win: Win) {
    win.set_w_foldinvalid(true);
    win.redraw_later(UPD_NOT_VALID);
}

/// Returns fold level at line number "lnum" in window "wp".
///
fn fold_level_win(window: Win, lnum: LineNr) -> c_int {
    window.read().w_folds.depth_at(lnum)
}

/// Check if the folds in window "wp" are invalid and update them if needed.
///
fn checkupdate(window: Win) {
    if !window.w_foldinvalid() {
        return;
    }
    fold_update(window, LineNr::ONE, MAXLNUM);
    window.set_w_foldinvalid(false);
}

/// Get the lowest 'foldlevel' value that makes the deepest nested fold in
/// window `window`.
///
pub fn deepest_fold_nesting(window: Win) -> c_int {
    checkupdate(window);
    window.read().w_folds.max_depth()
}

/// Do the lines in `span` take no more than `foldminlines` rows in `window`?
/// That may run a Lua callback.
fn fits_in_rows(window: Win, span: Span, foldminlines: OptInt) -> bool {
    let mut count = 0;
    span.first.through(span.last).all(|lnum| {
        count += OptInt::from(plines_win_nofold(window, lnum));
        count <= foldminlines
    })
}

#[derive(Copy, Clone, Default, Debug)]
pub struct FoldInfo {
    pub fi_lnum: LineNr,
    pub fi_level: ::core::ffi::c_int,
    pub fi_low_level: ::core::ffi::c_int,
    pub fi_lines: i32,
}
