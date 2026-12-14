//! Tab pages -- creating one, switching to it, and closing it.
//!
//! [`win_new_tabpage`] takes the current window out of the layout and gives
//! it a tab page of its own; [`leave_tab`] and [`enter_tab`] save and restore
//! the whole window layout around a switch, which is what makes a tab page a
//! layout rather than a list of windows.  [`goto_tabpage`] and [`goto_tab`]
//! are the entry points, [`tabpage_move`] reorders them, and
//! [`valid_tab`]/[`find_tabpage`]/[`tab_index`] are the lookups the rest of
//! the editor asks.
//!
//! Original: `src/nvim/window.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::autocmd::defs::AutoEvent;
use crate::narrow::number_as_int;
use crate::types::CmdIdx;
use crate::winlayer::TabId;
use crate::winlayer::last_used_tab;
use core::ffi::CStr;
use core::ffi::c_int;

use super::*;
use crate::autocmd::{AUGROUP_ALL, aucmd_defer, block_autocmds, has_event, unblock_autocmds};
use crate::context::{CtxSwitch, CtxSwitchFlags};
use crate::diff::state::DIFF_NEED_SCROLLBIND;
use crate::drawscreen::UPD_NOT_VALID;
use crate::drawscreen::state::REDRAW_TABLINE;
use crate::eval::typval::ScopeDictItem;
use crate::eval::vars::{new_var_scope, release_var_scope, vars_clear};
use crate::ex_docmd::state::CMDMOD;
use crate::ex_getln::{text_locked, text_locked_msg};
use crate::global_cell::GlobalCell;
use crate::message::set_keep_msg;
use crate::mouse::reset_dragwin;
use crate::normal::reset_visual_and_resel;
use crate::option::defs::{OptVal, OptionSetFlags};
use crate::option::set_option_value;
use crate::option::vars::{P_CH, p_ch, p_tpm};
use crate::options::OPT_CMDHEIGHT;
use crate::os::libc::int64_t;
use crate::startup::starting;
use crate::tag::state::POSTPONED_SPLIT_TAB;
use crate::types::{ApiDict, Integer, Object, key_value_pair};
use crate::types::{Failed, Handle, OptInt, Tabpage, VAR_SCOPE};
use crate::ui::state::{COLUMNS, ROWS};
use crate::window::state::{SKIP_WIN_FIX_SCROLL, TABPAGE_MOVE_DISALLOWED};
use crate::winfloat::{win_config_float, win_float_update_statusline};
use crate::winlayer::graph::{
    FIRST_TABPAGE, FIRSTWIN, LASTUSED_TABPAGE, LASTWIN, PREVWIN, TOPFRAME,
};
use crate::winlayer::{WinId, forget_tabpage, register_tabpage, tabs};
use slot::SlotBox;
use std::ffi::CString;

pub fn unuse_tabpage(tabpage: TabPage) {
    stash_tabpage(tabpage);
}

/// Store the layout the globals currently describe in `tabpage`. To be used before
/// [`adopt_tabpage`].
pub(crate) fn stash_tabpage(tabpage: TabPage) {
    tabpage.set_tp_topframe(TOPFRAME.get());
    tabpage.set_tp_firstwin(FIRSTWIN.get());
    tabpage.set_tp_lastwin(LASTWIN.get());
    tabpage.set_tp_curwin(Win::current_or_none().map(Win::id));
    // The tab's own 'cmdheight', for `adopt_tabpage` to put back. Resizing
    // the command line keeps it in step for the current tab too; this
    // catches a no-display context switch, which bypasses that.
    tabpage.set_tp_ch_used(p_ch());
}

pub fn use_tabpage(tabpage: TabPage) {
    adopt_tabpage(tabpage);
}

/// Point the layout globals at `tabpage`. May want to call [`stash_tabpage`] first.
pub(crate) fn adopt_tabpage(tabpage: TabPage) {
    tabpage.make_current();
    TOPFRAME.set(tabpage.tp_topframe());
    FIRSTWIN.set(tabpage.tp_firstwin());
    LASTWIN.set(tabpage.tp_lastwin());
    tabpage
        .current_window()
        .expect("a live tab page has a current window")
        .make_current();
    // The tab's own 'cmdheight'. Adjusting the layout to it (`OptionSet`,
    // frame sizes) is the caller's business: see `enter_tab`.
    P_CH.set(tabpage.tp_ch_used());
}

impl TabPage {
    /// The tab page's `t:` dictionary, `None` before it has one.
    pub(crate) fn vars(self) -> Option<crate::eval::typval::DictRef> {
        self.read().tp_winvar.di_tv.dict_handle()
    }

    /// Whether `:tcd` gave the tab page a directory of its own.
    pub(crate) fn has_localdir(self) -> bool {
        self.read().tp_localdir.is_some()
    }
}

/// Allocate a `Tabpage` and fill in its defaults.
pub(crate) fn alloc_tabpage() -> TabPage {
    static LAST_TP_HANDLE: GlobalCell<c_int> = GlobalCell::new(0);
    // What upstream's `xcalloc(1, sizeof(tabpage_T))` zero bytes stand for.
    let owned = SlotBox::new(Tabpage {
        handle: Handle::NONE,
        tp_next: None,
        tp_topframe: None,
        tp_curwin: None,
        tp_prevwin: None,
        tp_firstwin: None,
        tp_lastwin: None,
        tp_old_rows_avail: 0,
        tp_old_columns: 0,
        tp_ch_used: 0,
        tp_did_tabclosedpre: false,
        tp_diff: Vec::new(),
        tp_diff_gen: 0,
        tp_diffbuf: [None; 8],
        tp_diff_invalid: 0,
        tp_diff_update: 0,
        tp_snapshot: [None; 3],
        tp_winvar: ScopeDictItem::EMPTY,
        tp_localdir: None,
        tp_prevdir: None,
    });
    // `owned` keeps it alive until the registry takes it over two lines
    // below.
    let mut tp = TabPage::owned_by(&owned);
    LAST_TP_HANDLE.set(LAST_TP_HANDLE.get() + 1);
    tp.set_handle(Handle::new(LAST_TP_HANDLE.get()));
    let tp = register_tabpage(tp.handle(), owned);

    // Init t: variables.
    // The tab page's `t:` scope.
    tp.edit().tp_winvar = new_var_scope(VAR_SCOPE);
    tp.set_tp_diff_invalid(1);
    tp.set_tp_ch_used(p_ch());
    tp
}

pub fn free_tabpage(tabpage: TabPage) {
    free_tab(tabpage);
}

/// Free `tabpage` and everything hanging off it.
pub(crate) fn free_tab(tabpage: TabPage) {
    // The allocation, out of the registry from here on. `tabpage` is still the
    // address to work through; `owned` is only who gives the memory back.
    // Every tab page reaching here was registered by `alloc_tabpage`.
    let owned = forget_tabpage(tabpage).expect("a tab page being freed is a registered one");
    for idx in 0..SNAP_COUNT {
        drop_snapshot(tabpage, idx);
    }
    if let Some(vars) = tabpage.vars() {
        vars_clear(&vars);
    }
    release_var_scope(&mut tabpage.edit().tp_winvar);
    if LASTUSED_TABPAGE.get() == Some(tabpage.id()) {
        LASTUSED_TABPAGE.set(None);
    }
    // The free: `tabpage_S`'s destructor runs -- the diff blocks go with it
    // -- and the memory goes back.
    drop(owned);
}

/// An autocommand made another tab page current while the current one was
/// being left, so it was not left. Nothing is said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Abandoned;

/// Why [`new_tabpage`] opened no tab page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoTabPage {
    /// Refused out loud: a locked layout.
    Refused(Failed),
    /// See [`Abandoned`]: nothing is said.
    Abandoned,
}

impl From<WinError> for NoTabPage {
    fn from(refusal: WinError) -> Self {
        Self::Refused(refusal.into())
    }
}

pub(crate) fn win_new_tabpage(
    after: c_int,
    filename: Option<&CStr>,
    enter: bool,
    first: Option<&mut Option<Win>>,
) -> Result<TabPage, NoTabPage> {
    let (newtp, opened) = new_tabpage(after, filename, enter)?;
    if let Some(first) = first {
        *first = Some(opened);
    }
    Ok(newtp)
}

/// Create a tab page with one window in it, showing the current buffer as
/// after `:split`, and answer it along with the window it opened.
///
/// Does not trigger `WinNewPre`: the window structures are not completely set
/// up yet and the event could dereference null pointers.
///
/// **The answer may already have been freed by autocommands.** `after` puts
/// the new tab page after tab page `after`, or after the current one when it
/// is zero; `filename` is passed to the `TabNew` autocommand.
pub(crate) fn new_tabpage(
    after: c_int,
    filename: Option<&CStr>,
    enter: bool,
) -> Result<(TabPage, Win), NoTabPage> {
    let old_curtab = TabPage::current();
    if layout_locked(CmdIdx::tabnew) {
        return Err(NoTabPage::Refused(Failed));
    }
    let newtp = alloc_tabpage();

    // Remember the current windows in this tab page, avoiding the side effects
    // of `stash_tabpage` when not entering.
    if enter {
        if leave_tab(Some(Buf::current()), true).is_err() {
            // Through the registry, which holds it: upstream's `xfree` of
            // the bare block.
            free_tab(newtp);
            return Err(NoTabPage::Abandoned);
        }
    } else {
        let cur = TabPage::current();
        stash_tabpage(cur);
        // Save this to tell whether room must be made for the tabline.
        cur.set_tp_old_rows_avail(rows_avail());
        FIRSTWIN.set(None);
        LASTWIN.set(None);
    }

    let localdir = old_curtab.read().tp_localdir.clone();
    newtp.edit().tp_localdir = localdir;
    newtp.make_current();

    // Create a new empty window.
    let result = win_alloc_firstwin(old_curtab.current_window());
    debug_assert!(result.is_ok(), "result.is_ok()");
    let opened = Win::current();

    // Make the new tab page the new topframe.
    if after == 1 {
        // New tab page becomes the first one.
        newtp.set_tp_next(FIRST_TABPAGE.get());
        FIRST_TABPAGE.set(Some(newtp.id()));
    } else {
        let mut tp = old_curtab;
        if after > 0 {
            // Put the new tab page before tab page `after`.
            let mut n = 2;
            tp = first_tab();
            while let Some(next) = tp.next().filter(|_| n < after) {
                n += 1;
                tp = next;
            }
        }
        newtp.set_tp_next(tp.tp_next());
        tp.set_tp_next(Some(newtp.id()));
    }
    newtp.set_tp_curwin(Some(opened.id()));
    newtp.set_tp_lastwin(Some(opened.id()));
    newtp.set_tp_firstwin(newtp.tp_lastwin());

    win_init_size();
    let firstw = first_win();
    firstw.set_w_winrow(tabline_rows());
    firstw.set_w_prev_winrow(firstw.w_winrow());
    comp_scroll(Win::current());
    newtp.set_tp_topframe(TOPFRAME.get());
    update_last_status(false);
    resize_terminal(Buf::current());

    let name = filename;
    if enter {
        redraw_all(UPD_NOT_VALID);
        check_tabpage_windows(old_curtab);
        LASTUSED_TABPAGE.set(Some(old_curtab.id()));
        enter_window(Win::current());
        fire(AutoEvent::WinNew, Buf::current());
        fire(AutoEvent::WinEnter, Buf::current());
        fire_named(AutoEvent::TabNew, name, Some(Buf::current()));
        fire(AutoEvent::TabEnter, Buf::current());
    } else {
        stash_tabpage(TabPage::current());
        adopt_tabpage(old_curtab);
        REDRAW_TABLINE.set(true); // the tabline may have been added, or changed
        if TabPage::current().tp_old_rows_avail() != rows_avail() {
            new_screen_rows();
        }
        // Trigger autocommands in the context of the new window, letting
        // the switch handle things like resetting `VIsual_active`.
        in_window(newtp, || {
            fire(AutoEvent::WinNew, Buf::current());
            fire_named(AutoEvent::TabNew, name, Some(Buf::current()));
        });
    }
    Ok((newtp, opened))
}

/// Run `body` with `tabpage`'s current window as the current one, and switch back
/// afterwards -- a scope rather than a guard, since the transpiled code has no
/// unwinding path either.
fn in_window(tabpage: TabPage, body: impl FnOnce()) {
    let win = tabpage
        .current_window()
        .expect("a live tab page has a current window");
    let (switch, entered) = CtxSwitch::to_win(win, Some(tabpage), CtxSwitchFlags::NO_DISPLAY);
    debug_assert!(entered, "the window was switched to");
    body();
    switch.restore();
}

/// `ROWS - 'cmdheight' - tabline - global statusline`: the rows a tab page's
/// windows may use.
fn rows_avail() -> int64_t {
    (OptInt::from(ROWS.get())
        - p_ch()
        - OptInt::from(tabline_rows())
        - OptInt::from(global_stl_rows())) as int64_t
}

/// Open a new tab page if `:tab cmd` was used. It edits the same buffer, as
/// with `:split`. `None` when no `:tab` asked for one; otherwise whether it
/// was created.
pub(crate) fn may_open_tabpage() -> Option<Result<(), NoTabPage>> {
    let n = match CMDMOD.with(|m| m.cmod_tab) {
        0 => POSTPONED_SPLIT_TAB.get(),
        tab => tab,
    };
    if n == 0 {
        return None;
    }
    CMDMOD.with_mut(|m| m.cmod_tab = 0);
    POSTPONED_SPLIT_TAB.set(0);
    let status = new_tabpage(n, None, true).map(drop);
    if status.is_ok() {
        fire(AutoEvent::TabNewEntered, Buf::current());
    }
    Some(status)
}

pub fn make_tabpages(maxcount: c_int) -> c_int {
    let count = maxcount.min(number_as_int(p_tpm()));

    // Don't execute autocommands while creating the tab pages: `curwin` and
    // `CURBUF` are not set up yet.
    block_autocmds();
    let mut todo = count - 1;
    while todo > 0 {
        if new_tabpage(0, None, true).is_err() {
            break;
        }
        todo -= 1;
    }
    unblock_autocmds();
    count - todo
}

pub(crate) fn valid_tabpage(tpc: TabId) -> bool {
    valid_tab(tpc).is_some()
}

/// The tab page `tpc` names, if it is still on the tab page list.
///
/// Takes an id deliberately: the question is asked about a tab page
/// autocommands may already have closed, and the answer is the bridge back to
/// a value the rest of the family may dereference.
pub(crate) fn valid_tab(tpc: TabId) -> Option<TabPage> {
    tabs().find(|tp| tp.id() == tpc)
}

pub fn valid_tabpage_win(tpc: TabPage) -> c_int {
    let Some(tp) = valid_tab(tpc.id()) else {
        return 0; // shouldn't happen
    };
    c_int::from(windows_in_tab(tp).any(|wp| valid_win_any_tab(wp.id())))
}

pub fn close_tabpage(tab: TabPage) {
    close_tab(tab);
}

/// Close tab page `tab`, which must have no windows left in it. There must be
/// another tab page or this will crash.
fn close_tab(tab: TabPage) {
    let id = tab.id();
    let ptp = if FIRST_TABPAGE.get() == Some(id) {
        FIRST_TABPAGE.set(tab.tp_next());
        first_tab()
    } else {
        let found = tabs().find(|ptp| ptp.tp_next() == Some(id));
        debug_assert!(found.is_some(), "ptp != NULL");
        let prev = found.expect("another tab page precedes this one");
        prev.set_tp_next(tab.tp_next());
        prev
    };
    goto_tab(ptp, false, false);
    free_tab(tab);
}

/// Tab page `n`, the first being 1; the current one for zero. `None` when
/// there is no such tab page.
pub fn find_tabpage(n: c_int) -> Option<TabPage> {
    if n == 0 {
        Some(TabPage::current())
    } else {
        nth_tabpage(n)
    }
}

/// Tab page `nr`, the first being 1, with no alias for zero: `None` for a
/// number no tab page has, 0 and negatives included.
pub(crate) fn nth_tabpage(nr: c_int) -> Option<TabPage> {
    tabs().nth(usize::try_from(nr).ok()?.checked_sub(1)?)
}

pub(crate) fn tabpage_index(ftp: Option<TabPage>) -> c_int {
    let mut i = 1;
    for tp in tabs() {
        if Some(tp) == ftp {
            break;
        }
        i += 1;
    }
    i
}

/// The index of `tabpage`, the first being 1. The number of tab pages plus one when
/// it is not on the list.
pub(crate) fn tab_index(tabpage: TabPage) -> c_int {
    tabpage_index(Some(tabpage))
}

/// Prepare for leaving the current tab page, `new_curbuf` being what is going
/// to be the new `CURBUF` (`None` when that is not known yet).
///
/// [`Abandoned`] when autocommands changed `CURTAB`, in which case the tab
/// page is not left. Careful: after `Ok` a new tab page must be entered very
/// soon.
fn leave_tab(new_curbuf: Option<Buf>, trigger_leave_autocmds: bool) -> Result<(), Abandoned> {
    let tp = TabPage::current();
    leave_window(Win::current());
    reset_visual_and_resel(); // stop Visual mode
    if trigger_leave_autocmds {
        if new_curbuf != Buf::current_or_none() {
            fire(AutoEvent::BufLeave, Buf::current());
            if !tp.is_current() {
                return Err(Abandoned);
            }
        }
        fire(AutoEvent::WinLeave, Buf::current());
        if !tp.is_current() {
            return Err(Abandoned);
        }
        fire(AutoEvent::TabLeave, Buf::current());
        if !tp.is_current() {
            return Err(Abandoned);
        }
    }
    reset_dragwin();
    tp.set_tp_curwin(Win::current_or_none().map(Win::id));
    tp.set_tp_prevwin(PREVWIN.get());
    tp.set_tp_firstwin(FIRSTWIN.get());
    tp.set_tp_lastwin(LASTWIN.get());
    tp.set_tp_old_rows_avail(rows_avail());
    if tp.tp_old_columns() != -1 as int64_t {
        tp.set_tp_old_columns(int64_t::from(COLUMNS.get()));
    }
    FIRSTWIN.set(None);
    LASTWIN.set(None);
    Ok(())
}

/// Start using tab page `tabpage`. Only to be used after [`leave_tab`], or after
/// freeing the current tab page.
fn enter_tab(
    tabpage: TabPage,
    old_curbuf: Buf,
    trigger_enter_autocmds: bool,
    trigger_leave_autocmds: bool,
) {
    let old_off = tabpage
        .tp_firstwin()
        .and_then(WinId::get)
        .expect("a live tab page has a first window")
        .w_winrow();
    let next_prevwin = tabpage.tp_prevwin();
    let old_curtab = TabPage::current();
    let prev_p_ch = p_ch();
    adopt_tabpage(tabpage);

    if old_curtab.raw() != TabPage::current_raw() {
        check_tabpage_windows(old_curtab);
        if p_ch() != prev_p_ch {
            // `adopt_tabpage` loaded the new tab's own 'cmdheight': fire
            // `OptionSet` and move the command line, but leave the frame
            // sizes, which are already right for this tab.
            let new_ch = p_ch();
            P_CH.set(prev_p_ch);
            COMMAND_FRAME_HEIGHT.set(false);
            set_cmdheight(new_ch);
            COMMAND_FRAME_HEIGHT.set(true);
        }
    }

    // The TabEnter event would ideally come first, but there is no valid
    // current window yet, which would break some commands. This triggers
    // autocommands, and so may make `tabpage` invalid.
    let flags = WEE_CURWIN_INVALID
        | if trigger_enter_autocmds {
            WEE_TRIGGER_ENTER_AUTOCMDS
        } else {
            0
        }
        | if trigger_leave_autocmds {
            WEE_TRIGGER_LEAVE_AUTOCMDS
        } else {
            0
        };
    // The tab page's own current window, which `adopt_tabpage` just made the
    // editor's.
    enter_ext(
        tabpage
            .current_window()
            .expect("a live tab page has a current window"),
        flags,
    );
    PREVWIN.set(next_prevwin);

    update_last_status(false); // a status line may appear or disappear
    win_float_update_statusline();
    comp_positions(); // recompute `w_winrow` for all windows
    DIFF_NEED_SCROLLBIND.set(true);
    // A click in a window is not usable for a following drag.
    reset_dragwin();

    // The tabline may have appeared or disappeared, so the frames may need
    // resizing; the same when the editor was resized.
    if TabPage::current().tp_old_rows_avail() != rows_avail() || old_off != first_win().w_winrow() {
        new_screen_rows();
    }
    if TabPage::current().tp_old_columns() != int64_t::from(COLUMNS.get()) {
        if starting.get() == 0 {
            new_screen_cols(); // update window widths
            TabPage::current().set_tp_old_columns(int64_t::from(COLUMNS.get()));
        } else {
            TabPage::current().set_tp_old_columns(-1); // update window widths later
        }
    }
    LASTUSED_TABPAGE.set(Some(old_curtab.id()));

    // Apply autocommands after updating the display, once 'lines' and 'columns'
    // have been set correctly.
    if trigger_enter_autocmds {
        fire(AutoEvent::TabEnter, Buf::current());
        if old_curbuf.raw() != Buf::current_raw() {
            fire(AutoEvent::BufEnter, Buf::current());
        }
    }
    redraw_all(UPD_NOT_VALID);
}

/// `:set cmdheight=n`, without the frame resizing.
fn set_cmdheight(n: OptInt) {
    let _ = set_option_value(OPT_CMDHEIGHT, OptVal::Number(n), OptionSetFlags::NONE);
}

/// Tell an external UI that the windows and inline floats of `old_curtab` are
/// invisible now and the floats of `CURTAB` visible.
///
/// External floats are independent of tab pages, which is implemented by
/// always moving them to `CURTAB`.
fn check_tabpage_windows(old_curtab: TabPage) {
    let mut cur = old_curtab.tp_firstwin().and_then(WinId::get);
    while let Some(wp) = cur {
        let next_wp = wp.next();
        if wp.w_floating() {
            if wp.config_external() {
                win_remove(wp, Some(old_curtab));
                win_append(Some(lastwin_nofloating(None)), wp, None);
            } else {
                drop_grid(wp);
            }
        }
        wp.set_w_pos_changed(true);
        cur = next_wp;
    }
    for wp in windows() {
        if wp.w_floating() && !wp.config_external() {
            config_float(wp);
        }
        wp.set_w_pos_changed(true);
    }
}

/// Re-place a floating window under its own configuration.
fn config_float(window: Win) {
    let config = window.config();
    win_config_float(window, config);
}

pub fn goto_tabpage(n: c_int) {
    goto_tab_number(n);
}

/// Go to tab page `n`, as `:tab N` and `Ngt` ask it: zero is the next one,
/// negative counts backwards, and 9999 is the last.
pub(crate) fn goto_tab_number(n: c_int) {
    if text_locked() {
        // Not allowed when editing the command line.
        text_locked_msg();
        return;
    }
    // If there is only one it can't work.
    if first_tab().next().is_none() {
        if n > 1 {
            beep();
        }
        return;
    }

    let tp = if n == 0 {
        // No count: go to the next tab page, wrapping around the end.
        TabPage::current().next().unwrap_or_else(first_tab)
    } else if n < 0 {
        // "gT": go to the previous tab page, wrapping around the end. "N gT"
        // repeats this N times.
        let mut ttp = TabPage::current();
        let mut tp = ttp;
        for _ in n..0 {
            let target = Some(ttp.id());
            tp = first_tab();
            while let Some(next) = tp.next().filter(|_| tp.tp_next() != target) {
                tp = next;
            }
            ttp = tp;
        }
        tp
    } else if n == 9999 {
        // Go to the last tab page.
        tabs().last().expect("at least one tab page")
    } else {
        // Go to tab page `n`.
        let Some(tp) = nth_tabpage(n) else {
            beep();
            return;
        };
        tp
    };
    goto_tab(tp, true, true);
}

pub fn goto_tabpage_tp(
    tabpage: TabPage,
    trigger_enter_autocmds: bool,
    trigger_leave_autocmds: bool,
) {
    goto_tab(tabpage, trigger_enter_autocmds, trigger_leave_autocmds);
}

/// Go to tab page `tabpage`. Note: does not update the GUI tab.
pub(crate) fn goto_tab(
    tabpage: TabPage,
    trigger_enter_autocmds: bool,
    trigger_leave_autocmds: bool,
) {
    // Don't repeat a message in another tab page.
    set_keep_msg(None, 0);

    SKIP_WIN_FIX_SCROLL.set(true);
    let new_curbuf = tabpage.current_window().and_then(Win::buffer_or_none);
    if !tabpage.is_current() && leave_tab(new_curbuf, trigger_leave_autocmds).is_ok() {
        let target = valid_tab(tabpage.id()).unwrap_or_else(TabPage::current);
        enter_tab(
            target,
            Buf::current(),
            trigger_enter_autocmds,
            trigger_leave_autocmds,
        );
    }
    SKIP_WIN_FIX_SCROLL.set(false);
}

pub fn goto_tabpage_lastused() -> bool {
    goto_last_used_tab()
}

/// Go to the last accessed tab page, if there still is one.
pub(crate) fn goto_last_used_tab() -> bool {
    let Some(tp) = last_used_tab() else {
        return false;
    };
    goto_tab(tp, true, true);
    true
}

pub fn goto_tabpage_win(tabpage: TabPage, window: Win) {
    let (tp, wp) = (tabpage, window);
    goto_tab_win(tp, wp);
}

/// Enter window `wp` in tab page `tabpage`, updating the GUI tab as well.
pub(crate) fn goto_tab_win(tabpage: TabPage, window: Win) {
    goto_tab(tabpage, true, true);
    if tabpage.is_current()
        && let Some(wp) = valid_win(window.id())
    {
        enter(wp, true);
    }
}

pub fn tabpage_move(nr: c_int) {
    debug_assert!(TabPage::current_or_none().is_some(), "curtab != NULL");
    if first_tab().next().is_none() || TABPAGE_MOVE_DISALLOWED.get() != 0 {
        return;
    }

    let mut n = 1;
    let mut tp = first_tab();
    while let Some(next) = tp.next().filter(|_| n < nr) {
        n += 1;
        tp = next;
    }
    let cur = TabPage::current();
    let id = cur.id();
    if tp.is_current() || (nr > 0 && tp.next().is_some() && tp.tp_next() == Some(id)) {
        return;
    }
    let old_nr = tabpage_index(Some(cur));
    let tp_dst = tp;

    // Remove the current tab page from the list of tab pages.
    if FIRST_TABPAGE.get() == Some(id) {
        FIRST_TABPAGE.set(cur.tp_next());
    } else {
        let Some(prev) = tabs().find(|tp2| tp2.tp_next() == Some(id)) else {
            return; // "cannot happen"
        };
        prev.set_tp_next(cur.tp_next());
    }

    // Re-insert it at the position asked for.
    if nr <= 0 {
        cur.set_tp_next(FIRST_TABPAGE.get());
        FIRST_TABPAGE.set(Some(id));
    } else {
        cur.set_tp_next(tp_dst.tp_next());
        tp_dst.set_tp_next(Some(id));
    }
    // The tabline needs redrawing; the tab page contents do not change.
    REDRAW_TABLINE.set(true);

    if has_event(AutoEvent::TabMoved) {
        let new_nr = tabpage_index(Some(cur));
        let data = Object::dict(ApiDict::from(vec![
            key_value_pair {
                key: c"tabnr_old".into(),
                value: Object::Integer(Integer::from(old_nr)),
            },
            key_value_pair {
                key: c"tabnr_new".into(),
                value: Object::Integer(Integer::from(new_nr)),
            },
        ]));
        // `<amatch>` is the number the tab page had.
        let prev_idx = CString::new(old_nr.to_string()).expect("digits hold no NUL");
        aucmd_defer(
            AutoEvent::TabMoved,
            Some(&prev_idx),
            None,
            AUGROUP_ALL,
            Buf::current(),
            Some(&data),
        );
    }
}
