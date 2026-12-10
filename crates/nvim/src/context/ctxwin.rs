//! The pool of hidden windows a [`CtxSwitch`] puts a buffer in when no
//! window shows it (upstream's `ctx_win[]`, formerly the "autocommand
//! window").
//!
//! [`ctx_win_prep`] takes a free slot (growing the pool when switches nest),
//! points its window at the buffer and enters it; [`ctx_win_rest`] takes the
//! window back off the window list, wherever the switched code moved it,
//! and frees the slot. The window itself is kept for the next switch.
//!
//! The order of the impure calls in both is load-bearing: `block_autocmds`
//! brackets the window surgery so no `BufEnter`/`WinEnter` escapes it,
//! `p_acd` and `REDRAWING_DISABLED` bracket `win_enter` so it cannot `chdir`
//! or redraw, and slots are re-read by index after every call that might
//! have grown the vector.
//!
//! [`CtxSwitch`]: super::CtxSwitch

#![forbid(unsafe_code)]

use crate::autocmd::{block_autocmds, unblock_autocmds};
use crate::global_cell::GlobalCell;
use crate::guard::Suppress;
use crate::memory::XString;
use crate::option::vars::{P_ACD, p_acd};
use crate::os::state::GLOBALDIR;
use crate::types::Integer;
use crate::ui::ui_call_win_hide;
use crate::ui_compositor::ui_comp_remove_grid;
use crate::window::{
    close_tabpage, goto_tabpage_tp, valid_tabpage_win, win_alloc_ctx_win, win_append, win_enter,
    win_goto, win_init_empty, win_remove,
};
use crate::winfloat::win_config_float;
use crate::winlayer::{
    Buf, TabPage, Win, hide_window, last_window, register_window, tabs, windows_in_tab,
};

/// A slot of the pool: upstream's `CtxWin`.
#[derive(Debug)]
pub(crate) struct CtxWin {
    /// The slot's window, `None` until `win_alloc_ctx_win` makes it. The
    /// slot owns it -- it is unregistered while idle, so no id finds it --
    /// and nothing closes it but the exit path, so the handle stays good.
    win: Option<Win>,
    /// A switch is standing in it.
    used: bool,
}

/// The pool, one slot per nesting level: a grow-only vector of slots, each
/// either free or holding the window a switch is standing in.
///
/// Reached a slot at a time, by index: `win_alloc_ctx_win` writes back into
/// a slot while [`ctx_win_claim`] is still choosing one, and the switched
/// code then runs with a slot marked in use, so nothing holds a borrow of
/// the vector across a call.
static CTX_WIN_VEC: GlobalCell<Vec<CtxWin>> = GlobalCell::new(Vec::new());

/// How many slots the pool has.
pub(crate) fn ctx_win_count() -> usize {
    CTX_WIN_VEC.with(Vec::len)
}

/// The window slot `idx` holds, if any; `idx` must be below
/// [`ctx_win_count`].
pub(crate) fn ctx_window(idx: usize) -> Option<Win> {
    CTX_WIN_VEC.with(|slots| slots[idx].win)
}

/// Give slot `idx` its window: `win_alloc_ctx_win`'s write-back.
pub(crate) fn set_ctx_window(idx: usize, win: Win) {
    CTX_WIN_VEC.with_mut(|slots| slots[idx].win = Some(win));
}

/// Whether slot `idx` is in use.
fn slot_used(idx: usize) -> bool {
    CTX_WIN_VEC.with(|slots| slots[idx].used)
}

/// Mark slot `idx` in use, or free.
fn set_slot_used(idx: usize, used: bool) {
    CTX_WIN_VEC.with_mut(|slots| slots[idx].used = used);
}

/// Whether `win` is one of the pool's windows currently in use.
///
/// `win` is only ever *compared*, never dereferenced, so a caller may hand
/// it an address the switched code has already freed -- exactly as
/// `win_valid` is.
pub(crate) fn is_ctx_win(win: Win) -> bool {
    CTX_WIN_VEC.with(|slots| slots.iter().any(|slot| slot.used && slot.win == Some(win)))
}

/// A slot [`ctx_win_claim`] marked in use, and its window.
#[derive(Debug)]
pub(super) struct Claim {
    pub(super) slot: usize,
    pub(super) win: Win,
    /// The window was reused, so it has to go back on the window list; a
    /// fresh one is put there by its allocation.
    need_append: bool,
}

/// What the hidden window's entry held aside, for [`ctx_win_rest`]'s caller
/// to give back: `w_localdir`, `tp_localdir` and `globaldir` all have to be
/// unset, or `win_enter_ext` chdir()s.
#[derive(Debug, Default)]
pub(super) struct StashedDirs {
    pub(super) tp_localdir: Option<XString>,
    pub(super) globaldir: Option<XString>,
}

/// Take a free slot of the pool, growing it when every slot is in use (a
/// switch made from inside another one), and give the slot a window if it
/// has none yet.
pub(super) fn ctx_win_claim() -> Claim {
    let mut slot = 0;
    while slot < ctx_win_count() && slot_used(slot) {
        slot += 1;
    }
    if slot == ctx_win_count() {
        CTX_WIN_VEC.with_mut(|slots| {
            slots.push(CtxWin {
                win: None,
                used: false,
            });
        });
    }

    // The slot may have been pushed empty either just now or by an earlier
    // nesting level that has since given it back.
    let mut need_append = true;
    if ctx_window(slot).is_none() {
        win_alloc_ctx_win(slot);
        need_append = false;
    }
    let win = ctx_window(slot).expect("the slot was given a window above");
    set_slot_used(slot, true);
    Claim {
        slot,
        win,
        need_append,
    }
}

/// Point the claimed window at `buffer`, put it in the current tab page and
/// enter it, all without autocommands, `chdir` or redraw.
///
/// The window's directory state is cleared first; what the tab page and
/// the editor held is answered, for the restore to give back.
pub(super) fn ctx_win_prep(claim: &Claim, buffer: Buf) -> StashedDirs {
    let win = claim.win;
    win.set_w_buffer(buffer);
    win.set_w_s(buffer.syntax_block());
    buffer.set_b_nwindows(buffer.b_nwindows() + 1);
    win_init_empty(win);

    win.edit().w_localdir = None;
    let stashed = StashedDirs {
        tp_localdir: TabPage::current().edit().tp_localdir.take(),
        globaldir: GLOBALDIR.take(),
    };

    block_autocmds();
    if claim.need_append {
        // Findable by handle again *before* it goes on a list, not after:
        // the list links are handles, so a window that is on one has to be
        // in the registry or the walk stops at it. `ctx_win_rest` takes it
        // back out, after the `win_remove`.
        register_window(win);
        win_append(last_window(), win, None);
        let config = win.config();
        win_config_float(win, config);
    }
    // `p_acd` off keeps `win_enter_ext` out of `do_autochdir`;
    // `REDRAWING_DISABLED` keeps it from redrawing or setting the window
    // title.
    let save_acd = p_acd();
    P_ACD.set(false);
    let redraw_off = Suppress::redraw();
    win_enter(win, false);
    drop(redraw_off);
    P_ACD.set(save_acd);
    unblock_autocmds();
    win.make_current();
    stashed
}

/// Take the hidden window of `slot` off the window list -- entering it
/// first, wherever the switched code moved it -- and free the slot.
///
/// The window is left current but unregistered: the caller restores the
/// current window, and its directory state, next. Answers the window.
pub(super) fn ctx_win_rest(slot: usize) -> Win {
    let cw_win = ctx_window(slot);
    let slot_win = cw_win.expect("a slot in use has its window");
    // Go to `cw_win`. It cannot have been closed, but the switched code may
    // have moved it to another tab page.
    block_autocmds();
    if Win::current_or_none() != cw_win {
        'found: for tp in tabs() {
            for wp in windows_in_tab(tp) {
                if Some(wp) == cw_win {
                    if !tp.is_current() {
                        goto_tabpage_tp(tp, true, true);
                    }
                    win_goto(wp);
                    // Nothing steps the walk after those two: the `break`
                    // leaves both loops before either iterator reads a link
                    // the tab switch could have moved.
                    break 'found;
                }
            }
        }
    }

    Buf::current().set_b_nwindows(Buf::current().b_nwindows() - 1);
    win_remove(Win::current(), None);
    // The hidden window, held as an address across its own deregistration:
    // it is still current and still perfectly alive, but `Win::current()`
    // answers from the registry and would say there is no current window
    // until the caller makes another one current.
    let current = Win::current();
    // The window is given back, not freed, so it goes out of the registry
    // rather than being forgotten by a free path.
    hide_window(current.handle());
    if current.grid_alloc().is_allocated() {
        ui_comp_remove_grid(current.grid_alloc());
        ui_call_win_hide(Integer::from(current.grid_alloc().handle()));
        current.grid_alloc().free();
    }

    // The window is given back, not freed: it is used again.
    set_slot_used(slot, false);

    if valid_tabpage_win(TabPage::current()) == 0 {
        close_tabpage(TabPage::current());
    }
    unblock_autocmds();
    slot_win
}
