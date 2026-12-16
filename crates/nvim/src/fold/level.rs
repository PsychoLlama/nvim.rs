//! The level of each line for the 'foldmethod' values that compute folds
//! (indent, expr, marker, syntax and diff), and the update of the folds with
//! them, which is the `folds` crate's.
//!
//! Asking for a level is user code: 'foldexpr' runs Vimscript, and the syntax
//! and diff getters can run 'diffexpr' or get to the folds through
//! `foldlevel()`. So the folds are only lent in between.

#![forbid(unsafe_code)]

use crate::charset::skip;
use crate::cstr::byte_at;
use crate::diff::diff_infold;
use crate::diff::state::DIFF_CONTEXT;
use crate::drawscreen::redraw_win_range_later;
use crate::eval::eval_foldexpr;
use crate::eval::vars::set_vim_var_nr;
use crate::indent::{get_indent_buf, get_sw_value};
use crate::input::state::{GOT_INT, KEY_TYPED};
use crate::mbyte::Codepoint;
use crate::r#move::changed_window_setting;
use crate::optionstr::OptString;
use crate::os::input::line_breakcheck;
use crate::strings::has_char;
use crate::syntax::syn_get_foldlevel;
use crate::types::{LineNr, VarNumber, Vv};
use crate::winlayer::graph::switch_to;
use crate::winlayer::{Buf, Win};
use core::ffi::c_int;

use super::marker::*;
use super::*;
use ::folds::{Host, Line, Method, Update, update};

/// The window that the folds are updated for.
struct Levels<'a> {
    win: Win,
    method: Method,
    /// The halves of 'foldmarker', which can not change during an update: the
    /// marker method runs no user code.
    markers: (&'a [u8], &'a [u8]),
}

impl Host for Levels<'_> {
    fn with_folds<R>(&self, f: impl FnOnce(&mut Folds) -> R) -> R {
        self.win.with_folds(f)
    }

    fn measure(&self, lnum: LineNr, line: &mut Line) {
        line_breakcheck();
        let win = self.win;
        match self.method {
            Method::Indent => foldlevel_indent(win, lnum, line),
            Method::Expr => foldlevel_expr(win, lnum, line),
            Method::Marker => {
                let (start, end) = self.markers;
                foldlevel_marker(win.buffer(), lnum, line, start, end);
            }
            Method::Syntax => foldlevel_syntax(win, lnum, line),
            Method::Diff => foldlevel_diff(win, lnum, line),
        }
    }

    fn line_count(&self) -> LineNr {
        self.win.buffer().line_count()
    }

    #[inline(never)]
    fn is_interrupted(&self) -> bool {
        GOT_INT.get()
    }

    #[inline(never)]
    fn set_stale(&self, lines: Span) {
        INVALID_TOP.set(lines.first);
        INVALID_BOT.set(lines.last);
    }

    #[inline(never)]
    fn set_previous(&self, previous: Option<(LineNr, i32)>) {
        let (lnum, level) = previous.unwrap_or((LineNr::ZERO, -1));
        PREV_LNUM.set(lnum);
        PREV_LNUM_LVL.set(level);
    }
}

/// Update the folding for window "wp", at least from lines "top" to "bot".
pub(super) fn fold_update_computed(win: Win, mut top: LineNr, mut bot: LineNr) {
    if INVALID_TOP.get() != LineNr::ZERO {
        // Already updating this window; the recursion would fight itself.
        return;
    }
    if win.w_foldinvalid() {
        top = LineNr::ONE;
        bot = win.buffer().line_count();
        win.set_w_foldinvalid(false);
        win.with_folds(Folds::forget_sizes);
    }
    if foldmethod_is_diff(win) {
        // 'diffopt' context lines belong to the same fold as the change.
        top = (top - DIFF_CONTEXT.get()).max(LineNr::ONE);
        bot += DIFF_CONTEXT.get();
    }
    top = top.min(win.buffer().line_count());
    let method = if foldmethod_is_marker(win) {
        parse_marker(win);
        Method::Marker
    } else if foldmethod_is_expr(win) {
        Method::Expr
    } else if foldmethod_is_syntax(win) {
        Method::Syntax
    } else if foldmethod_is_diff(win) {
        Method::Diff
    } else {
        Method::Indent
    };
    let foldmarker = win.read().w_onebuf_opt.wo_fmr.get();
    let levels = Levels {
        win,
        method,
        markers: markers(&foldmarker),
    };
    let span = Span {
        first: top,
        last: bot,
    };
    let Update {
        changed,
        by_hand,
        last,
    } = update(method, span, &levels);
    if by_hand {
        win.set_w_fold_manual(true);
    }
    if changed && win.wo_fen() != 0 {
        changed_window_setting(win);
    }
    if let Some(last) = last {
        redraw_win_range_later(win, top, last);
    }
    INVALID_TOP.set(LineNr::ZERO);
}

/// Low level function to get the foldlevel for the "indent" method.
/// Doesn't use any caching.
///
/// Returns a level of -1 if the foldlevel depends on surrounding lines.
fn foldlevel_indent(win: Win, lnum: LineNr, line: &mut Line) {
    let buf = win.buffer();
    let mut lines = buf.lines();
    let text = lines.line(lnum);
    let first = byte_at(&text, skip::white(&text));
    drop(text);
    // A blank line, or one starting with a 'foldignore' character, takes
    // its level from its neighbours.
    if first == 0
        || has_char(
            win.read().w_onebuf_opt.wo_fdi.cstr(),
            Codepoint::from(first),
        )
    {
        line.level = if lnum == LineNr::ONE || lnum == buf.line_count() {
            0
        } else {
            -1
        };
    } else {
        line.level = get_indent_buf(buf, lnum) / get_sw_value(buf);
    }
    let foldnestmax = c_int::try_from(win.wo_fdn().max(0)).unwrap_or(c_int::MAX);
    line.level = line.level.min(foldnestmax);
}

/// Low level function to get the foldlevel for the "diff" method.
/// Doesn't use any caching.
fn foldlevel_diff(win: Win, lnum: LineNr, line: &mut Line) {
    let infold = diff_infold(win, lnum);
    line.level = c_int::from(infold);
}

/// Low level function to get the foldlevel for the "expr" method.
/// Doesn't use any caching.
///
/// Returns a level of -1 if the foldlevel depends on surrounding lines.
fn foldlevel_expr(win: Win, lnum: LineNr, line: &mut Line) {
    // The current window is restored below.
    let saved = switch_to(win);
    set_vim_var_nr(Vv::Lnum, VarNumber::from(lnum));
    line.starts = 0;
    line.previous_end = line.end;
    line.end = MAX_LEVEL + 1;
    if lnum <= LineNr::ONE {
        line.level = 0;
    }
    // 'foldexpr' must not count as typed input.
    let save_keytyped = KEY_TYPED.get();
    let (n, verdict) = eval_foldexpr(win);
    KEY_TYPED.set(save_keytyped);
    // `eval_foldexpr` writes one byte of the expression's answer, so the
    // conversion below is exact.
    match u8::try_from(verdict).unwrap_or(0) {
        b'a' => {
            // "a1": one level deeper from here on.
            // Levels saturate (`a2147483647` twice): the fold tree stops
            // at its own depth anyway.
            if line.level >= 0 {
                line.level = line.level.saturating_add(n);
                line.next_level = line.level;
            }
            line.starts = n;
        }
        b's' => {
            // "s1": one level shallower from the next line.
            if line.level >= 0 {
                line.next_level = if n > line.level {
                    0
                } else {
                    line.level.saturating_sub(n)
                };
                line.end = line.next_level.saturating_add(1);
            }
        }
        b'>' => {
            // ">1": a fold of level 1 starts here.
            line.level = n;
            line.next_level = n;
            line.starts = 1;
        }
        b'<' => {
            // "<1": a fold of level 1 ends here.
            line.next_level = line.level.min(n.saturating_sub(1));
            line.end = n;
        }
        b'=' => {
            // "=": the same level as the line above.
            line.next_level = line.level;
        }
        _ => {
            line.next_level = if n < 0 { line.level } else { n };
            line.level = n;
        }
    }
    if line.level < 0 {
        // An undefined level at either end of the buffer has nothing to
        // inherit from.
        if lnum <= LineNr::ONE {
            line.level = 0;
            line.next_level = 0;
        }
        if lnum == Buf::current().line_count() {
            line.next_level = 0;
        }
    }
    saved.restore();
}

/// Low level function to get the foldlevel for the "syntax" method.
/// Doesn't use any caching.
fn foldlevel_syntax(win: Win, lnum: LineNr, line: &mut Line) {
    line.level = syn_get_foldlevel(win, lnum);
    line.starts = 0;
    if lnum < win.buffer().line_count() {
        // A fold that starts on the next line starts here as far as the
        // tree is concerned, so the syntax item's first line is inside.
        let n = syn_get_foldlevel(win, lnum + 1);
        if n > line.level {
            line.starts = n - line.level;
            line.level = n;
        }
    }
}
