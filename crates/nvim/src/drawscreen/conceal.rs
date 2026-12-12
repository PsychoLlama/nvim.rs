#![forbid(unsafe_code)]

//! 'concealcursor' reveals the cursor line and the Visual area. Revealing
//! changes a line's height once extmark-conceal reflows 'wrap', so the lines
//! that enter or leave the revealed set are invalidated, not only redrawn.

use super::{conceal_cursor_line, redraw_win_range_later};
use crate::change::{changed_lines_invalidate_win, changed_topline_skipcol};
use crate::decoration::decor_conceal_line;
use crate::global_cell::GlobalCell;
use crate::r#move::changed_window_setting;
use crate::normal::{visual_active, visual_anchor};
use crate::optionstr::OptString;
use crate::plines::has_extconceal;
use crate::types::{ColNr, LineNr};
use crate::winlayer::{Buf, Win, tab_windows};

/// The Visual area (first and last line) the last check saw, zeros when
/// there was none.
static CONCEAL_VISUAL: GlobalCell<[LineNr; 2]> = GlobalCell::new([LineNr::ZERO; 2]);

/// Redraws the cursor line of `window` after 'concealcursor' revealed or
/// concealed it again.
pub(crate) fn conceal_redraw_cursor_line(window: Win) {
    let lnum = window.cursor().lnum();
    conceal_reveal_changed(window, lnum, lnum);
    if decor_conceal_line(window, (lnum - 1).get(), true) {
        changed_window_setting(window);
    }
}

/// The first and last line of the Visual area of the current window, or
/// zeros when Visual mode is off.
fn visual_lines() -> [LineNr; 2] {
    if !visual_active() {
        return [LineNr::ZERO; 2];
    }
    let (anchor, cursor) = (visual_anchor().lnum, Win::current().cursor().lnum());
    [anchor.min(cursor), anchor.max(cursor)]
}

/// Redraws the lines that entered or left the Visual area since the last
/// check: 'concealcursor' reveals the area (see
/// [`conceal_cursor_reveals_line`]).
pub(crate) fn conceal_check_visual() {
    let old = CONCEAL_VISUAL.get();
    let cur = visual_lines();
    CONCEAL_VISUAL.set(cur);

    if old[0] == LineNr::ZERO && cur[0] == LineNr::ZERO {
        return;
    }
    // The Visual area is revealed in every window on the buffer.
    let buffer: Buf = Win::current().w_buffer();
    for window in tab_windows() {
        if window.w_buffer() != buffer {
            continue;
        }
        if old[0] == LineNr::ZERO {
            conceal_reveal_changed(window, cur[0], cur[1]);
        } else if cur[0] == LineNr::ZERO {
            conceal_reveal_changed(window, old[0], old[1]);
        } else {
            // The lines between the old and new start, or the old and new end.
            for (c, o) in cur.into_iter().zip(old) {
                if c != o {
                    conceal_reveal_changed(window, c.min(o), c.max(o));
                }
            }
        }
    }
}

/// Redraws lines `line1..=line2` of `window` and invalidates their heights,
/// after 'concealcursor' revealed or concealed them again.
pub(crate) fn conceal_reveal_changed(window: Win, line1: LineNr, line2: LineNr) {
    redraw_win_range_later(window, line1, line2);
    // Extmark-conceal may change their size.
    if has_extconceal(window) {
        changed_lines_invalidate_win(window, line1, ColNr::ZERO, line2 + 1, 0);
        changed_topline_skipcol(window, line1, line2);
    }
}

/// Whether 'concealcursor' reveals line `lnum` in `window`: the cursor line
/// outside the listed modes, and every line of the Visual area unless "v" is
/// listed. Drawing and height calculations must ask this the same way, or
/// they disagree about how tall a concealed line is.
pub(crate) fn conceal_cursor_reveals_line(window: Win, lnum: LineNr) -> bool {
    if window.is_current() && lnum == window.cursor().lnum() && !conceal_cursor_line(window) {
        return true;
    }
    if !visual_active() {
        return false;
    }
    let current = Win::current();
    if window.w_buffer() != current.w_buffer() {
        return false;
    }
    let (anchor, cursor) = (visual_anchor().lnum, current.cursor().lnum());
    lnum >= anchor.min(cursor)
        && lnum <= anchor.max(cursor)
        && !window.read().w_onebuf_opt.wo_cocu.has_byte(b'v')
}
