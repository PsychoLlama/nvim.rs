//! Entering a window -- `win_goto()`, `win_enter()` and the directional
//! moves.
//!
//! [`enter_ext`] is the one that actually changes `curwin`: it fires
//! `WinLeave`/`BufLeave` and `WinEnter`/`BufEnter`, syncs undo, updates the
//! working directory ([`update_cwd`]) and revalidates the
//! cursor -- and every one of those may close the window it was entering.
//! [`win_vert_neighbor`] and [`win_horz_neighbor`] answer which window lies
//! in a given direction, and the `buf_jump_open_*` pair finds a window
//! already showing a buffer.
//!
//! Original: `src/nvim/window.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::autocmd::defs::AutoEvent;
use crate::buffer::BCO_ENTER;
use crate::buffer::BCO_NOHELP;
use crate::memory::{ThinCString, XString};
use crate::narrow::number_as_int;
use crate::winlayer::WinId;
use crate::winlayer::prev_window;
use core::ffi::c_int;
use std::ffi::CStr;

use super::*;
use crate::buffer::{do_autochdir, maketitle};
use crate::drawscreen::state::REDRAW_TABLINE;
use crate::drawscreen::{
    UPD_NOT_VALID, UPD_VALID, conceal_cursor_line, conceal_redraw_cursor_line,
};
use crate::ex_eval::aborting;
use crate::ex_getln::text_or_buf_locked;
use crate::file_search::do_autocmd_dirchanged;
use crate::fileio::shorten_fnames;
use crate::mouse::setmouse;
use crate::r#move::{changed_line_abv_curs, update_topline};
use crate::normal::{reset_visual_and_resel, visual_active};
use crate::option::buf_copy_options;
use crate::option::vars::{P_SPK, p_acd, p_wh, p_wiw};
use crate::os::fs::{current_dir, os_chdir};
use crate::os::state::{GLOBALDIR, LAST_CHDIR_REASON};
use crate::path::path_fnamecmp;
use crate::state::mode::RESTART_EDIT;
use crate::state::{MODE_CMDLINE, MODE_NORMAL, MODE_TERMINAL, get_real_state, virtual_active};
use crate::types::{CdCause, CdScope, OptInt};
use crate::undo::u_sync;
use crate::winlayer::graph::PREVWIN;
use crate::winlayer::{first_window, frames, tabs, windows_in_tab};

pub fn win_goto(window: Win) {
    goto_win(window);
}

/// Make `window` the current window and redraw what the move uncovers.
pub(crate) fn goto_win(window: Win) {
    if text_or_buf_locked() {
        beep();
        return;
    }

    if !window.w_buffer().is_current() {
        // careful: triggers ModeChanged autocommand
        reset_visual_and_resel();
    } else if visual_active() {
        window.set_w_cursor(Win::current().w_cursor());
    }

    // autocommand may have made `window` invalid
    let Some(window) = valid_win(window.id()) else {
        return;
    };
    enter(window, true);
}

/// The tab page `win` is on, or null.
///
/// `win` stays a raw pointer and is **only compared**, never read: this is one
/// of the questions the editor asks about a window an autocommand may already
/// have closed. `nvim_open_win` calls it right after `win_set_buf`, whose
/// `BufEnter`/`BufLeave` handlers can close the very window being asked about.
pub(crate) fn win_find_tabpage(win: WinId) -> Option<TabPage> {
    tabs().find(|tp| windows_in_tab(*tp).any(|wp| wp.id() == win))
}

/// The axis a directional move travels along.
///
/// The vertical and horizontal searches are exact duals: each looks for a
/// parent frame laid out along its own axis, and descends through a frame laid
/// out along the other one by following the cursor's position across it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Axis {
    /// Up and down, through `FR_COL` parents.
    Vertical,
    /// Left and right, through `FR_ROW` parents.
    Horizontal,
}

impl Axis {
    /// The parent layout a neighbour along this axis is found in.
    fn own(self) -> c_int {
        match self {
            Axis::Vertical => FR_COL,
            Axis::Horizontal => FR_ROW,
        }
    }

    /// The layout of a frame that must be crossed to reach the cursor.
    fn cross(self) -> c_int {
        match self {
            Axis::Vertical => FR_ROW,
            Axis::Horizontal => FR_COL,
        }
    }

    /// Where the cursor of `window` sits along the crossed axis.
    fn cursor(self, window: Win) -> c_int {
        match self {
            Axis::Vertical => window.w_wincol() + window.w_wcol(),
            Axis::Horizontal => window.w_winrow() + window.w_wrow(),
        }
    }

    /// One past the last row or column `fr` covers along the crossed axis.
    fn frame_end(self, fr: FrameRef) -> c_int {
        let win = fr.first_window();
        match self {
            Axis::Vertical => win.w_wincol() + fr.fr_width(),
            Axis::Horizontal => win.w_winrow() + fr.fr_height(),
        }
    }
}

pub fn win_vert_neighbor(tabpage: TabPage, window: Win, up: bool, count: c_int) -> Option<Win> {
    let (tp, wp) = (tabpage, window);
    neighbor(tp, wp, Axis::Vertical, up, count)
}

/// Move to the window above or below, `count` times.
pub(crate) fn goto_ver(up: bool, count: c_int) {
    if let Some(win) = neighbor(
        TabPage::current(),
        Win::current(),
        Axis::Vertical,
        up,
        count,
    ) {
        goto_win(win);
    }
}

pub fn win_horz_neighbor(tabpage: TabPage, window: Win, left: bool, count: c_int) -> Option<Win> {
    let (tp, wp) = (tabpage, window);
    neighbor(tp, wp, Axis::Horizontal, left, count)
}

/// Move to the window left or right, `count` times.
pub(crate) fn goto_hor(left: bool, count: c_int) {
    if let Some(win) = neighbor(
        TabPage::current(),
        Win::current(),
        Axis::Horizontal,
        left,
        count,
    ) {
        goto_win(win);
    }
}

/// A float's neighbour in `tabpage`, which it has none of in the frame
/// tree: the tab page's previous window, or its first. The tab page's own,
/// not the current one's (f82a97011d).
fn float_neighbor(tabpage: TabPage) -> Win {
    let (prev, first) = if tabpage.is_current() {
        (prev_window().map(|w| w.id()), first_window())
    } else {
        (
            tabpage.tp_prevwin(),
            tabpage.tp_firstwin().and_then(WinId::get),
        )
    };
    prev.filter(|&id| tabpage_win_valid(tabpage, id))
        .and_then(WinId::get)
        .filter(|w| !w.w_floating())
        .or(first)
        .expect("a tab page has a window")
}

/// The `count`th neighbour of `window` along `axis`, `backwards` for up or left.
///
/// Answers `window` itself when there is no such neighbour, and the previous
/// window (or the first) when `window` floats, since a float is not in the tree.
fn neighbor(
    tabpage: TabPage,
    window: Win,
    axis: Axis,
    backwards: bool,
    count: c_int,
) -> Option<Win> {
    if window.w_floating() {
        return Some(float_neighbor(tabpage));
    }

    let mut foundfr = window.frame();
    let mut count = count;
    'end: loop {
        let more = count != 0;
        count -= 1;
        if !more {
            break;
        }
        // First go upwards in the tree of frames until we find a neighbour
        // along this axis.
        let mut fr = foundfr;
        let mut nfr = loop {
            if fr == tabpage.topframe() {
                break 'end;
            }
            let next = if backwards { fr.prev() } else { fr.next() };
            let parent = fr.parent().expect("not the top frame");
            match next {
                Some(nfr) if c_int::from(parent.fr_layout()) == axis.own() => break nfr,
                _ => fr = parent,
            }
        };

        // Now go downwards to find the frame at the far end of it.
        loop {
            if c_int::from(nfr.fr_layout()) == FR_LEAF {
                foundfr = nfr;
                break;
            }
            let mut fr = nfr.child().expect("a frame that is not a leaf has a child");
            if c_int::from(nfr.fr_layout()) == axis.cross() {
                // Find the frame the cursor is at, across the other axis.
                while fr.next().is_some() && axis.frame_end(fr) <= axis.cursor(window) {
                    fr = fr.next().expect("just tested");
                }
            }
            if c_int::from(nfr.fr_layout()) == axis.own() && backwards {
                fr = frames(Some(fr))
                    .last()
                    .expect("a frame's sibling list holds at least itself");
            }
            nfr = fr;
        }
    }
    foundfr.win()
}

pub fn win_enter(window: Win, undo_sync: bool) {
    enter(window, undo_sync);
}

/// Make `window` the current window.
///
/// Autocommands may close it immediately, so the caller must re-check it with
/// [`valid_win`].
pub(crate) fn enter(window: Win, undo_sync: bool) {
    let sync = if undo_sync { WEE_UNDO_SYNC } else { 0 };
    let enter = WEE_TRIGGER_ENTER_AUTOCMDS;
    enter_ext(window, sync | enter | WEE_TRIGGER_LEAVE_AUTOCMDS);
}

/// Make `window` the current window, `flags` saying which autocommands to fire.
///
/// `WEE_CURWIN_INVALID` means `curwin` has just been closed and must not be
/// read.
pub(crate) fn enter_ext(window: Win, flags: c_int) {
    let curwin_invalid = flags & WEE_CURWIN_INVALID != 0;
    if window.is_current() && !curwin_invalid {
        return; // nothing to do
    }
    let mut other_buffer = false;
    if !curwin_invalid {
        leave_window(Win::current());
    }
    if !curwin_invalid && flags & WEE_TRIGGER_LEAVE_AUTOCMDS != 0 {
        // Be careful: if autocommands delete the window, return now.
        if !window.w_buffer().is_current() {
            fire(AutoEvent::BufLeave, Buf::current());
            other_buffer = true;
            if valid_win(window.id()).is_none() {
                return;
            }
        }
        fire(AutoEvent::WinLeave, Buf::current());
        if valid_win(window.id()).is_none() {
            return;
        }
        // autocmds may abort script processing
        if aborting() {
            return;
        }
    }

    // sync undo before leaving the current buffer
    if flags & WEE_UNDO_SYNC != 0 && !window.w_buffer().is_current() {
        u_sync(false);
    }
    // Might need to scroll the old window before switching, e.g. when the
    // cursor was moved.
    if split_keep_cursor() && !curwin_invalid {
        update_topline(Win::current());
    }
    // may have to copy the buffer options when 'cpo' contains 'S'
    if !window.w_buffer().is_current() {
        let flags = BCO_ENTER | BCO_NOHELP;
        buf_copy_options(window.buffer(), flags);
    }
    if !curwin_invalid {
        PREVWIN.set(Win::current_or_none().map(Win::id)); // remember for CTRL-W p
        Win::current().set_w_redr_status(true);
    }
    window.make_current();
    window.buffer().make_current();

    revalidate_cursor(Win::current());
    if !virtual_active(Win::current()) {
        Win::current().cursor().set_coladd(0);
    }
    if split_keep_cursor() {
        changed_line_abv_curs(); // assume cursor position needs updating
    } else {
        // Make sure the cursor position is valid, either by moving the cursor
        // or by scrolling the text.
        let state = get_real_state();
        fix_cursor(state & (MODE_NORMAL | MODE_CMDLINE | MODE_TERMINAL) != 0);
    }
    update_cwd(CdCause::Window);
    enter_window(Win::current());

    // Careful: autocommands may close the window and make `window` invalid.
    if flags & WEE_TRIGGER_NEW_AUTOCMDS != 0 {
        fire(AutoEvent::WinNew, Buf::current());
    }
    if flags & WEE_TRIGGER_ENTER_AUTOCMDS != 0 {
        fire(AutoEvent::WinEnter, Buf::current());
        if other_buffer {
            fire(AutoEvent::BufEnter, Buf::current());
        }
    }

    maketitle();
    Win::current().set_w_redr_status(true);
    REDRAW_TABLINE.set(true);
    if !RESTART_EDIT.get().is_nul() {
        Win::current().redraw_later(UPD_VALID); // causes status line redraw
    }
    // Change background colour according to NormalNC, but only if actually
    // defined (otherwise no extra redraw).
    if Win::current().w_hl_attr_normal() != Win::current().w_hl_attr_normalnc() {
        Win::current().redraw_later(UPD_NOT_VALID);
    }
    if let Some(prev) = current_prevwin()
        && prev.w_hl_attr_normal() != prev.w_hl_attr_normalnc()
    {
        prev.redraw_later(UPD_NOT_VALID);
    }

    // set window height to desired minimal value
    let cur = Win::current();
    if OptInt::from(cur.w_height()) < p_wh() && cur.wo_wfh() == 0 && !cur.w_floating() {
        setheight_win(number_as_int(p_wh()), cur);
    } else if cur.w_height() == 0 {
        setheight_win(1, cur);
    }
    // set window width to desired minimal value
    let cur = Win::current();
    if OptInt::from(cur.w_width()) < p_wiw() && cur.wo_wfw() == 0 && !cur.w_floating() {
        setwidth_win(number_as_int(p_wiw()), cur);
    }

    // Conceal the cursor line in the previous window, reveal it in the
    // current one.
    if !curwin_invalid
        && let Some(prev) = current_prevwin()
        && prev.wo_cole() > 0
        && !conceal_cursor_line(prev)
    {
        conceal_redraw_cursor_line(prev);
    }
    let cur = Win::current();
    if cur.wo_cole() > 0 && !conceal_cursor_line(cur) {
        conceal_redraw_cursor_line(cur);
    }

    setmouse(); // in case jumped to/from help buffer
    // Change directories when the 'acd' option is set.
    do_autochdir();
}

/// Whether `'splitkeep'` is `"cursor"`, which keeps the cursor line put and
/// scrolls the text instead.
fn split_keep_cursor() -> bool {
    P_SPK.first_byte() == b'c'
}

/// The window CTRL-W p goes back to, `None` when there is none.
fn current_prevwin() -> Option<Win> {
    prev_window()
}

/// Whose own directory [`own_dir`] reads and [`set_own_dir`] writes.
#[derive(Clone, Copy, Debug)]
pub(crate) enum DirOwner {
    Buffer(Buf),
    Window(Win),
    TabPage(TabPage),
    /// What the global directory was before a local one was set.
    Global,
}

/// A copy of the directory `owner` has of its own, or `None` when it has
/// none.
pub(crate) fn own_dir(owner: DirOwner) -> Option<XString> {
    match owner {
        DirOwner::Buffer(buffer) => buffer
            .read()
            .b_localdir
            .as_ref()
            .map(|dir| XString::from_cstr(dir.as_cstr())),
        DirOwner::Window(window) => window.read().w_localdir.clone(),
        DirOwner::TabPage(tabpage) => tabpage.read().tp_localdir.clone(),
        DirOwner::Global => GLOBALDIR.with(Clone::clone),
    }
}

/// Whether `owner` has a directory of its own.
pub(crate) fn has_own_dir(owner: DirOwner) -> bool {
    match owner {
        DirOwner::Buffer(buffer) => buffer.read().b_localdir.is_some(),
        DirOwner::Window(window) => window.read().w_localdir.is_some(),
        DirOwner::TabPage(tabpage) => tabpage.has_localdir(),
        DirOwner::Global => GLOBALDIR.with(Option::is_some),
    }
}

/// Replace the directory `owner` has of its own, releasing the old one.
pub(crate) fn set_own_dir(owner: DirOwner, dir: Option<XString>) {
    match owner {
        DirOwner::Buffer(buffer) => buffer.edit().b_localdir = dir.map(ThinCString::from),
        DirOwner::Window(window) => window.edit().w_localdir = dir,
        DirOwner::TabPage(tabpage) => tabpage.edit().tp_localdir = dir,
        DirOwner::Global => GLOBALDIR.set(dir),
    }
}

/// A copy of the directory `:cd -` goes back to at `scope`'s owner.
pub(crate) fn prev_dir_of(owner: DirOwner) -> Option<XString> {
    match owner {
        DirOwner::Buffer(buffer) => buffer
            .read()
            .b_prevdir
            .as_ref()
            .map(|dir| XString::from_cstr(dir.as_cstr())),
        DirOwner::Window(window) => window.read().w_prevdir.clone(),
        DirOwner::TabPage(tabpage) => tabpage.read().tp_prevdir.clone(),
        DirOwner::Global => crate::ex_docmd::global_prev_dir(),
    }
}

/// Replace the directory `:cd -` goes back to, releasing the old one.
pub(crate) fn set_prev_dir(owner: DirOwner, dir: Option<XString>) {
    match owner {
        DirOwner::Buffer(buffer) => buffer.edit().b_prevdir = dir.map(ThinCString::from),
        DirOwner::Window(window) => window.edit().w_prevdir = dir,
        DirOwner::TabPage(tabpage) => tabpage.edit().tp_prevdir = dir,
        DirOwner::Global => crate::ex_docmd::set_global_prev_dir(dir),
    }
}

/// Apply the effective working directory of the current window: its
/// buffer's own (`:bcd`), else the window's (`:lcd`), else its tab page's
/// (`:tcd`), else the global one saved when the first local directory was
/// entered. Called after `curbuf`/`curwin` changed; `cause` is what
/// `DirChanged` reports.
pub(crate) fn update_cwd(cause: CdCause) {
    // A copy: the directory-change autocommands below may replace it.
    let local = [
        (CdScope::Buffer, DirOwner::Buffer(Buf::current())),
        (CdScope::Window, DirOwner::Window(Win::current())),
        (CdScope::Tabpage, DirOwner::TabPage(TabPage::current())),
    ]
    .into_iter()
    .find_map(|(scope, owner)| own_dir(owner).map(|dir| (scope, dir)));
    // What `os_dirname` leaves when it fails is not a directory: the empty
    // string stands for "unknown", as the NUL upstream wrote did.
    let cwd = current_dir().unwrap_or_default();

    if let Some((scope, new_dir)) = local {
        // A local directory applies: save the current one as global (unless
        // that was done already) and change to the local one.
        if GLOBALDIR.with(Option::is_none) && !cwd.is_empty() {
            GLOBALDIR.set(Some(cwd.clone()));
        }
        chdir_to(new_dir.as_cstr(), scope, cause, cwd.as_cstr());
    } else if let Some(global) = GLOBALDIR.with(Clone::clone) {
        // No local directory, and we are not in the global one: change back
        // to it. It is only forgotten afterwards, as upstream frees it after
        // the directory-change autocommands.
        chdir_to(global.as_cstr(), CdScope::Global, cause, cwd.as_cstr());
        GLOBALDIR.set(None);
    } else {
        return;
    }
    LAST_CHDIR_REASON.set(None);
    shorten_fnames(true);
}

/// `chdir()` to `dir`, firing `DirChangedPre` and `DirChanged` around it when
/// it actually differs from `cwd` and `'autochdir'` is off.
fn chdir_to(dir: &CStr, scope: CdScope, cause: CdCause, cwd: &CStr) {
    let differs = path_fnamecmp(dir.to_bytes(), cwd.to_bytes()) != 0;
    let announce = !p_acd() && differs;
    if announce {
        do_autocmd_dirchanged(dir, scope, cause, true);
    }
    if os_chdir(dir).is_ok() && announce {
        do_autocmd_dirchanged(dir, scope, cause, false);
    }
}

pub fn buf_jump_open_win(buffer: Buf) -> Option<Win> {
    jump_open_win(buffer)
}

/// Enter the first window of the current tab page showing `buffer`, if there is
/// one.
pub(crate) fn jump_open_win(buffer: Buf) -> Option<Win> {
    if Win::current().w_buffer() == buffer {
        enter(Win::current(), false);
        return Some(Win::current());
    }
    let wp = windows().find(|wp| wp.w_buffer() == buffer)?;
    enter(wp, false);
    Some(wp)
}

pub fn buf_jump_open_tab(buffer: Buf) -> Option<Win> {
    jump_open_tab(buffer)
}

/// [`jump_open_win`] over every tab page, the current one first.
pub(crate) fn jump_open_tab(buffer: Buf) -> Option<Win> {
    // First try the current tab page.
    if let Some(wp) = jump_open_win(buffer) {
        return Some(wp);
    }
    for tp in tabs() {
        // Skip the current tab page, which was checked above.
        if tp.is_current() {
            continue;
        }
        for wp in windows_in_tab(tp) {
            if wp.w_buffer() == buffer {
                goto_tab_win(tp, wp);
                // If the current window did not switch, something went wrong.
                return wp.is_current().then_some(wp);
            }
        }
    }
    // If we made it this far, we did not find the buffer.
    None
}
