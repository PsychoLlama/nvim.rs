//! The wheel, and the mouse in Insert mode -- `do_mousescroll()`,
//! `ins_mouse()` and `ins_mousescroll()`.
//!
//! [`do_mousescroll`] applies `'mousescroll'` to a wheel event, scrolling by
//! lines or by pages and honouring `'scrolloff'`; the `ins_*` pair is the
//! Insert-mode form, which has to leave and re-enter Insert mode around the
//! move so undo and `'backspace'` see a sane state.
//!
//! Original: `src/nvim/mouse.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::keycodes::ModMask;
use crate::keycodes::SpecialKey;
use crate::types::Key;

use super::*;
use crate::buffer::buf_is_prompt;
use crate::drawscreen::{redraw_statuslines, update_screen};
use crate::input::state::MOD_MASK;
use crate::insert::{InsertEnd, set_can_cindent, start_arrow, undisplay_dollar};
use crate::mouse::state::{MOUSE_COL, MOUSE_ROW};
use crate::r#move::pagescroll;
use crate::narrow::number_as_int;
use crate::normal::defs::CmdArg;
use crate::normal::{nv_scroll_line, with_scratch_cmd};
use crate::option::vars::{P_MOUSEM, P_MOUSESCROLL_HOR, P_MOUSESCROLL_VERT, p_mousem};
use crate::popupmenu::pum_visible;
use crate::pos::equalpos;
use crate::search::{BACKWARD, FORWARD};
use crate::siemsg;
use crate::state::MODE_NORMAL;
use crate::state::mode::STATE;
use crate::types::Direction;
use crate::types::WinKind;

/// A mouse click in Insert mode: place the cursor, then get Insert mode's own
/// bookkeeping back in order around the move.
pub(crate) fn ins_mouse(c: Key) {
    let old_curwin = Win::current();

    undisplay_dollar();
    let tpos = old_curwin.w_cursor();

    if do_mouse(None, c, BACKWARD, 1, false) {
        let new_curwin = Win::current();
        if new_curwin != old_curwin && old_curwin.is_valid() {
            // Mouse took us to another window.  We need to go back to the
            // previous one to stop insert there properly.
            old_curwin.make_current();
            old_curwin.buffer().make_current();
            if buf_is_prompt(old_curwin.buffer_or_none()) {
                // Restart Insert mode when re-entering the prompt buffer.
                old_curwin.buffer().set_b_prompt_insert(Key::ascii(b'A'));
            }
        }
        // No end means "the cursor moved to another window".
        let end = old_curwin.is_current().then_some(InsertEnd::At(tpos));
        start_arrow(end, true, Key::NUL);
        if !new_curwin.is_current() && new_curwin.is_valid() {
            new_curwin.make_current();
            new_curwin.buffer().make_current();
        }
        set_can_cindent(true);
    }

    // Redraw status lines (in case another window became active).
    redraw_statuslines();
}

/// Common mouse wheel scrolling, shared between Insert mode and NV modes.
///
/// Default action is to scroll `'mousescroll'` lines (or columns, depending on
/// the scroll direction) or one page when Shift or Ctrl is used.  Direction is
/// indicated by `cmd_arg->arg`: `K_MOUSEUP` is `MSCR_UP`, `K_MOUSEDOWN` is
/// `MSCR_DOWN`, `K_MOUSELEFT` is `MSCR_LEFT` and `K_MOUSERIGHT` is
/// `MSCR_RIGHT`.
///
/// `curwin` may have been changed to the window that should be scrolled and
/// differ from the window that actually has focus.
pub(crate) fn do_mousescroll(cmd_arg: &mut CmdArg) {
    let shift_or_ctrl = MOD_MASK.get().has(ModMask::SHIFT | ModMask::CTRL);
    let win = Win::current();
    let arg = cmd_arg.arg;

    if arg == MSCR_UP || arg == MSCR_DOWN {
        // Vertical scrolling.
        if STATE.get() & MODE_NORMAL != 0 && shift_or_ctrl {
            // Whole page up or down.
            let dir = if arg != 0 { FORWARD } else { BACKWARD } as Direction;
            pagescroll(dir, 1, false);
            return;
        }
        let count = if shift_or_ctrl {
            win.w_botline() - win.w_topline()
        } else {
            number_as_int(P_MOUSESCROLL_VERT.get())
        };
        // The count is written even when it is zero, as the C is, and
        // `nv_scroll_line` reads the counts just written.
        cmd_arg.count1 = count;
        if count > 0 {
            cmd_arg.count0 = count;
            nv_scroll_line(cmd_arg);
        }
        return;
    }

    // Horizontal scrolling.
    let step = if shift_or_ctrl {
        win.w_view_width()
    } else {
        number_as_int(P_MOUSESCROLL_HOR.get())
    };
    do_mousescroll_horiz(win, wheel_leftcol(win.w_leftcol(), step, arg));
}

/// Scrolling in Insert mode in direction `dir`, which is one of the `MSCR_`
/// values.
pub(crate) fn ins_mousescroll(dir: c_int) {
    with_scratch_cmd(|cmd_arg| ins_mousescroll_with(cmd_arg, dir));
}

/// [`ins_mousescroll`] with the command it builds.
fn ins_mousescroll_with(cmd_arg: &mut CmdArg, dir: c_int) {
    cmd_arg.arg = dir;
    cmd_arg.cmdchar = match dir {
        MSCR_UP => Key::from(SpecialKey::Mouseup),
        MSCR_DOWN => Key::from(SpecialKey::Mousedown),
        MSCR_LEFT => Key::from(SpecialKey::Mouseleft),
        MSCR_RIGHT => Key::from(SpecialKey::Mouseright),
        _ => {
            siemsg!("Invalid ins_mousescroll() argument: {}", dir);
            Key::NUL
        }
    };

    let old_curwin = Win::current();
    if MOUSE_ROW.get() >= 0 && MOUSE_COL.get() >= 0 {
        // Find the window at the mouse pointer coordinates.
        // NOTE: Must restore "curwin" to "old_curwin" before returning!
        let mut pos = MousePos::current();
        let Some(win) = find_win_inner(&mut pos) else {
            return;
        };
        win.make_current();
        win.buffer().make_current();
    }

    let mut win = Win::current();
    if win == old_curwin {
        // Don't scroll the current window if the popup menu is visible.
        if pum_visible() {
            return;
        }
        undisplay_dollar();
    }

    let orig_cursor = win.w_cursor();

    // Call the common mouse scroll function shared with other modes.
    do_mousescroll(cmd_arg);

    win = Win::current();
    win.set_w_redr_status(true);
    // `old_curwin` was live when it was taken and nothing above closes a
    // window, so it is still the window to go back to.
    let restored = old_curwin;
    restored.make_current();
    restored.buffer().make_current();

    // Upstream compares the *restored* window's cursor against the cursor of
    // the window that was scrolled, which are two different windows whenever
    // the wheel was over another one.
    if !equalpos(restored.w_cursor(), orig_cursor) {
        start_arrow(Some(InsertEnd::At(orig_cursor)), true, Key::NUL);
        set_can_cindent(true);
    }
}

/// Command-line mode scrolling in direction `dir`, one of the `MSCR_`
/// values: scrolls the completion info popup when the mouse pointer is on
/// top of it. Answers whether it scrolled.
pub(crate) fn cmdline_mousescroll(dir: c_int) -> bool {
    with_scratch_cmd(|cmd_arg| cmdline_mousescroll_with(cmd_arg, dir))
}

/// [`cmdline_mousescroll`] with the command it builds.
fn cmdline_mousescroll_with(cmd_arg: &mut CmdArg, dir: c_int) -> bool {
    cmd_arg.arg = dir;
    cmd_arg.cmdchar = match dir {
        MSCR_UP => Key::from(SpecialKey::Mouseup),
        MSCR_DOWN => Key::from(SpecialKey::Mousedown),
        MSCR_LEFT => Key::from(SpecialKey::Mouseleft),
        MSCR_RIGHT => Key::from(SpecialKey::Mouseright),
        _ => Key::NUL,
    };

    if MOUSE_ROW.get() < 0 || MOUSE_COL.get() < 0 {
        return false;
    }

    // Only scroll when the mouse is on top of the info popup.
    let mut pos = MousePos::current();
    let Some(win) = find_win_inner(&mut pos).filter(|w| w.w_kind() == WinKind::Info) else {
        return false;
    };

    // No autocommands: a raw switch to the popup and back.
    let old_curwin = Win::current();
    win.make_current();
    win.buffer().make_current();
    // Call the common mouse scroll function shared with other modes.
    do_mousescroll(cmd_arg);
    old_curwin.make_current();
    old_curwin.buffer().make_current();

    // Command-line mode doesn't normally update the screen, so do it here.
    let _ = update_screen();
    true
}

/// Whether `'mousemodel'` is set to "popup" or "popup_setpos".
pub(crate) fn mouse_model_popup() -> bool {
    P_MOUSEM.first_byte() == b'p'
}

/// Whether `'mousemodel'` is exactly "popup_setpos", which moves the cursor
/// before showing the menu.
pub(crate) fn mouse_model_popup_setpos() -> bool {
    p_mousem(|value| value == c"popup_setpos")
}
