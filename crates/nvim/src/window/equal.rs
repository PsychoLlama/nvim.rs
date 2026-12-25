//! `win_equal()` -- redistributing the space between windows.
//!
//! The CTRL-W = operation and the `'equalalways'` implementation. Which window
//! gets what is [`winlayout::Tree::equalize`]'s to say.
//!
//! Original: `src/nvim/window.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use winlayout::Axis;

use super::plan::Plan;
use super::*;
use crate::drawscreen::UPD_NOT_VALID;
use crate::option::vars::p_ead;
use crate::winlayer::Win;

pub fn win_equal(next_curwin: Option<Win>, current: bool, dir: u8) {
    equal(next_curwin, current, dir);
}

/// Make all windows the same size, from `win_equal()`.
///
/// `next_curwin` will soon be the current window, so it is the one that gets
/// `'winheight'`/`'winwidth'` if there is room; `dir` is `'v'`, `'h'`, `'b'`
/// or 0 to take it from `'eadirection'`.
pub(crate) fn equal(next_curwin: Option<Win>, current: bool, dir: u8) {
    let only = match if dir == 0 { p_ead(cstr::first) } else { dir } {
        b'v' => Some(Axis::Height),
        b'h' => Some(Axis::Width),
        _ => None,
    };
    let mut plan = Plan::of(current_topframe());
    let next = plan.window(next_curwin.unwrap_or_else(Win::current));
    let changed = plan.tree.equalize(next, current, only);
    plan.apply();
    if changed {
        redraw_all(UPD_NOT_VALID);
    }
    if !is_autocmd_window(next_curwin) {
        fix_scroll(true);
    }
}
