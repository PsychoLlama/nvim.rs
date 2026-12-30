//! The plain status line, and the buffer name behind it.
//!
//! [`win_redr_status`] is the entry point the drawing layer calls once per
//! window: it hands `'statusline'` to [`win_redr_custom`] and then draws the
//! one cell below the vertical separator itself, which is the only part of a
//! status line the format language has nothing to say about.
//! [`stl_connected`] answers whether a window's status line runs on into the
//! window right of it, which decides whether that cell is a fill character or
//! a separator. [`trans_bufname`] is a buffer's displayable name, for the
//! tab line.
//!
//! Original: `src/nvim/statusline.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::window::FR_COL;
use crate::winlayer::Buf;
use core::ffi::c_int;

use super::*;
use crate::buffer::buf_spname;
use crate::cmdexpand::state::WILD_MENU_SHOWING;
use crate::drawscreen::state::REDRAW_CMDLINE;
use crate::global_cell::GlobalCell;
use crate::grid::default_gridview;
use crate::highlight_group::HLF_C;
use crate::optionstr::OptStringRef;
use crate::path::MAXPATHL;
use crate::ui::state::UI_WILDMENU;
use crate::ui::ui_has;

/// Redraw the status line of window `window`.
pub fn win_redr_status(window: Win) {
    let win = window;
    let is_stl_global = stl_is_global();

    static BUSY: GlobalCell<bool> = GlobalCell::new(false);
    // Reached recursively when 'statusline' (indirectly) invokes
    // ":redrawstatus"; ignore the call then. Also ignore it while the
    // wildmenu is showing, which may be drawn over the status line.
    if BUSY.get() || (WILD_MENU_SHOWING.get() != 0 && !ui_has(UI_WILDMENU)) {
        return;
    }
    BUSY.set(true);

    win.set_w_redr_status(false);
    // The current window may be switched for an autocommand (a context
    // switch): the status line that is current is the real one's.
    let stl_curwin = crate::context::switch::ctx_saved_curwin().or_else(Win::current_or_none);
    let is_stl_curwin = stl_curwin == Some(win);
    if win.w_status_height() == 0 && !(is_stl_global && is_stl_curwin) {
        // No status line: either 'laststatus' is 3 or this is the last
        // window, so the command line is what has to be refreshed.
        REDRAW_CMDLINE.set(true);
    } else if !redrawing() {
        // Not now -- the popup menu may be drawn over it.
        win.set_w_redr_status(true);
    } else if !win.read().w_onebuf_opt.wo_stl.bytes().is_empty()
        || !win.w_floating()
        || (is_stl_global && is_stl_curwin)
    {
        win_redr_custom(Some(window), false, false, false);
    }

    // May need to draw the character below the vertical separator.
    if win.w_vsep_width() != 0 && win.w_status_height() != 0 && redrawing() {
        let mut group = HLF_C;
        let fillchar = if stl_connected(window) {
            let (g, fillchar) = fillchar_status_of(win);
            group = g;
            fillchar
        } else {
            win.fcs_vert()
        };
        let attr = win_hl_attr(win, group as c_int);
        grid_line_start(default_gridview(), win.w_winrow() + win.w_height());
        grid_line_put_schar(win.w_wincol() + win.w_width(), fillchar, attr);
        grid_line_flush();
    }
    BUSY.set(false);
}

/// Whether the status line of `window` is connected to the status line of the
/// window right of it -- as opposed to meeting a vertical separator there.
///
/// Only meaningful when `window.w_vsep_width != 0`.
pub fn stl_connected(window: Win) -> bool {
    let mut fr = window.frame();
    while let Some(parent) = fr.parent() {
        if c_int::from(parent.fr_layout()) == FR_COL {
            // A row below this one ends the run.
            if fr.next().is_some() {
                break;
            }
        } else if fr.next().is_some() {
            // Another window beside this one, at the same height.
            return true;
        }
        fr = parent;
    }
    false
}

/// The displayable name of `buffer`, as a `MAXPATHL` buffer would have held
/// it: its special name if it has one, else its file name with `$HOME`
/// folded back to `~`, with the unprintable characters replaced by their
/// display forms.
pub(crate) fn trans_bufname(buffer: Buf) -> Vec<u8> {
    let room = MAXPATHL as usize;
    let mut name = match buf_spname(&buffer) {
        Some(special) => special.to_bytes().to_vec(),
        None => {
            let held = buffer.read();
            let shown = held.name.shown().unwrap_or(c"");
            let out = crate::env::home_to_tilde(Some(buffer), shown, room, true).to_vec();
            drop(held);
            out
        }
    };
    name.truncate(room - 1);
    name.resize(room, 0);
    crate::charset::trans_characters_in(&mut name);
    cstr::until_nul(&name).to_vec()
}
