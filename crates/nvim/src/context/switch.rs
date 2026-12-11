//! A temporary switch of the current window, tab page or buffer.
//!
//! [`CtxSwitch`] is upstream's `CtxSwitch` + `ctx_switch()`/`ctx_restore()`:
//! [`CtxSwitch::to_win`] makes a window (and its tab page) current,
//! [`CtxSwitch::to_buf`] makes a buffer current -- in the current window if
//! it shows the buffer, else in a window of the current tab page that does,
//! else in a hidden window of the [`ctxwin`](super::ctxwin) pool -- and
//! dropping the value switches back. [`CtxSwitchFlags`] says what else the
//! switch keeps or blocks.
//!
//! The value holds handles, never borrows: the switched code may close the
//! window it was given, the one it came from, or delete the buffer, and the
//! restore looks each of them up again and falls back when one is gone.
//!
//! The restore is `Drop`, so it also runs on an early return and when a Lua
//! error unwinds through the switched region. Where the order of the
//! restore against other work matters -- an error reported after switching
//! back, a cursor validated before -- the caller drops the value at that
//! point, or calls [`CtxSwitch::restore`], which reads the same.

#![forbid(unsafe_code)]

use super::ctxwin::{StashedDirs, ctx_win_claim, ctx_win_prep, ctx_win_rest};
use crate::autocmd::{block_autocmds, unblock_autocmds};
use crate::buffer::{BufRef, buf_is_prompt, current_buf, do_autochdir};
use crate::cursor::{check_cursor, check_pos};
use crate::eval::vars::vars_clear;
use crate::global_cell::GlobalCell;
use crate::memory::XString;
use crate::normal::{set_visual_active, visual_active, with_visual_anchor};
use crate::option::vars::p_acd;
use crate::os::fs::{current_dir, os_chdir};
use crate::os::state::GLOBALDIR;
use crate::pos::equalpos;
use crate::types::{BufferRef, Handle, Key, Pos};
use crate::window::{
    entering_window, goto_tabpage_tp, unuse_tabpage, use_tabpage, valid_tab, valid_win,
    win_find_by_handle, win_fix_current_dir, win_valid,
};
use crate::winlayer::graph::PREVWIN;
use crate::winlayer::{Buf, TabId, TabPage, Win, WinId, first_window, window, windows};
use core::ffi::CStr;

crate::flag_set! {
    /// What a [`CtxSwitch`] keeps, blocks or checks besides the switch
    /// itself: upstream's `CtxSwitchFlags`.
    pub(crate) struct CtxSwitchFlags;

    /// Put the working directory back when the switch ends: undo the
    /// `chdir` that entering the target window caused (its `:lcd`/`:tcd`,
    /// or 'autochdir'). Only for switches that run user code: finding out
    /// whether the directory can move costs a `getcwd()`.
    const KEEP_CWD = 1;
    /// Restore the target's whole directory state when the switch ends,
    /// undoing even an explicit `:cd`/`:tcd` made while switched.
    ///
    /// Not implemented: it arrives with the buffer-local directory
    /// (`:bcd`), and [`CtxSwitch`] refuses it until then.
    const KEEP_DIRS = 2;
    /// Leave the display alone: no redraw, and another tab page is only
    /// half entered (`use_tabpage`, not `goto_tabpage_tp`).
    const NO_DISPLAY = 4;
    /// Block autocommands until the switch ends.
    const NO_EVENTS = 8;
    /// Check the cursor (and the Visual area) around the switch, and redraw
    /// the target window's status line if its cursor moved.
    const VALIDATE = 16;
}

/// How many buffer switches that changed the current window are standing,
/// and the window the outermost one left: [`ctx_saved_curwin`].
#[derive(Debug, Default)]
struct OuterSwitch {
    depth: u32,
    curwin: Handle,
}

static OUTER_SWITCH: GlobalCell<OuterSwitch> = GlobalCell::new(OuterSwitch {
    depth: 0,
    curwin: Handle::NONE,
});

/// The window the outermost buffer switch that changed the current window
/// left, while one stands: the window the user is really in, for a redraw
/// that happens inside a switch to put back for its duration.
pub(crate) fn ctx_saved_curwin() -> Option<Win> {
    let curwin = OUTER_SWITCH.with(|outer| outer.curwin);
    win_find_by_handle(curwin)
}

/// The working directory a [`CtxSwitchFlags::KEEP_CWD`] switch goes back to.
#[derive(Debug)]
struct KeptCwd {
    cwd: XString,
    /// 'autochdir' already lands where `cwd` says, so the restore applies
    /// it rather than changing to `cwd`.
    apply_acd: bool,
    /// The buffer's short name, saved for 'autochdir' to put back.
    save_sfname: Option<XString>,
}

/// The window a [`CtxSwitchFlags::VALIDATE`] switch went to, and its cursor
/// before.
#[derive(Debug)]
struct Target {
    win: WinId,
    old_pos: Pos,
}

/// What the switch changed, and so how it is undone.
#[derive(Debug)]
enum Switched {
    /// A window target; `curtab` is the tab page to go back to when the
    /// switch changed it.
    Win { curtab: Option<TabId> },
    /// A buffer target.
    Buf {
        /// The window and buffer the switch made current.
        new_curwin: Handle,
        new_curbuf: BufferRef,
        /// The hidden window it borrowed, when no window showed the buffer.
        hidden: Option<Hidden>,
    },
}

/// A hidden window of the pool, borrowed by a buffer switch.
#[derive(Debug)]
struct Hidden {
    slot: usize,
    dirs: StashedDirs,
}

/// Another window, tab page or buffer made current until this value is
/// dropped: upstream's `CtxSwitch`, `ctx_switch()` being the constructors
/// and `ctx_restore()` the `Drop`.
#[derive(Debug)]
#[must_use = "dropping a CtxSwitch switches back at once"]
pub(crate) struct CtxSwitch {
    flags: CtxSwitchFlags,
    switched: Switched,
    /// The window (and the previous window) to go back to.
    curwin: Handle,
    /// `curwin` was not on the current tab page's list: an expression
    /// evaluated for a window of another tab page (its 'statusline', its
    /// 'foldexpr') makes that window current without entering its tab page.
    /// The restore then looks it up in every tab page.
    curwin_xtab: bool,
    prevwin: Handle,
    /// The switch stayed in the current window, so the Visual area was left
    /// alone.
    same_win: bool,
    visual_active: bool,
    /// The current buffer's `b_prompt_insert`, when it is a prompt buffer.
    prompt_insert: Key,
    target: Option<Target>,
    kept_cwd: Option<KeptCwd>,
    /// Counted in [`OUTER_SWITCH`].
    counted: bool,
}

impl CtxSwitch {
    /// Make `win` the current window, after making `tab` the current tab
    /// page when one is given (`None`: stay on this one).
    ///
    /// Answers the switch and whether it reached `win`: `false` when the
    /// window was gone by the time the tab page was entered. Either way the
    /// value has to be dropped to switch back.
    pub(crate) fn to_win(win: Win, tab: Option<TabPage>, flags: CtxSwitchFlags) -> (Self, bool) {
        assert!(
            !flags.has(CtxSwitchFlags::KEEP_DIRS),
            "KEEP_DIRS is not implemented yet"
        );
        let target = flags.has(CtxSwitchFlags::VALIDATE).then(|| Target {
            win: win.id(),
            old_pos: win.w_cursor(),
        });
        let kept_cwd = if flags.has(CtxSwitchFlags::KEEP_CWD) {
            keep_cwd(win, tab)
        } else {
            None
        };
        let mut cs = CtxSwitch {
            flags,
            switched: Switched::Win { curtab: None },
            curwin: Win::current_or_none().map_or(Handle::NONE, Win::handle),
            curwin_xtab: curwin_outside_curtab(),
            prevwin: PREVWIN.get().map_or(Handle::NONE, WinId::handle),
            same_win: win.is_current(),
            visual_active: false,
            prompt_insert: current_prompt_insert(),
            target,
            kept_cwd,
            counted: false,
        };
        if !cs.same_win {
            // A Visual selection belongs to the window it was made in.
            cs.visual_active = visual_active();
            set_visual_active(false);
        }
        if flags.has(CtxSwitchFlags::NO_EVENTS) {
            block_autocmds();
        }
        if let Some(tab) = tab {
            cs.switched = Switched::Win {
                curtab: Some(TabPage::current().id()),
            };
            if flags.has(CtxSwitchFlags::NO_DISPLAY) {
                unuse_tabpage(TabPage::current());
                use_tabpage(tab);
            } else {
                goto_tabpage_tp(tab, false, false);
            }
        }
        let Some(win) = valid_win(win.id()) else {
            return (cs, false);
        };
        win.make_current();
        win.buffer().make_current();
        if flags.has(CtxSwitchFlags::VALIDATE) {
            check_cursor(Win::current());
        }
        (cs, true)
    }

    /// Make `buffer` the current buffer: in the current window when it
    /// shows `buffer`, else in a window of the current tab page that does,
    /// else in a hidden window of the pool. Never changes the tab page, and
    /// never fails.
    pub(crate) fn to_buf(buffer: Buf, flags: CtxSwitchFlags) -> Self {
        assert!(
            !flags.has(CtxSwitchFlags::KEEP_DIRS),
            "KEEP_DIRS is not implemented yet"
        );
        let same_buffer = buffer == Buf::current();

        // A window already showing `buffer` is preferred: making it current
        // has the fewest side effects. Only the current tab page is
        // searched.
        let win: Option<Win> = if same_buffer {
            Some(Win::current())
        } else {
            windows().find(|wp| wp.w_buffer() == buffer)
        };
        let target = win
            .filter(|_| flags.has(CtxSwitchFlags::VALIDATE))
            .map(|win| Target {
                win: win.id(),
                old_pos: win.w_cursor(),
            });
        let kept_cwd = win
            .filter(|_| flags.has(CtxSwitchFlags::KEEP_CWD))
            .and_then(|win| keep_cwd(win, None));

        // No window shows `buffer`: claim a hidden one now, before anything
        // is saved, as the pool may allocate a window.
        let claim = win.is_none().then(ctx_win_claim);

        let curwin = Win::current().handle();
        let curwin_xtab = curwin_outside_curtab();
        let prevwin = PREVWIN.get().map_or(Handle::NONE, WinId::handle);
        let prompt_insert = current_prompt_insert();
        if flags.has(CtxSwitchFlags::NO_EVENTS) {
            block_autocmds();
        }

        let hidden = match (win, claim) {
            (Some(win), _) => {
                win.make_current();
                None
            }
            (None, Some(claim)) => Some(Hidden {
                slot: claim.slot,
                dirs: ctx_win_prep(&claim, buffer),
            }),
            (None, None) => unreachable!("a window is claimed when none shows the buffer"),
        };

        buffer.make_current();
        let new_curwin = Win::current().handle();
        let new_curbuf = BufRef::of_opt(current_buf()).record();

        let saved_visual_active = visual_active();
        if !same_buffer {
            // The Visual area's positions mean nothing in another buffer.
            set_visual_active(false);
        }

        let counted = new_curwin != curwin;
        if counted {
            OUTER_SWITCH.with_mut(|outer| {
                if outer.depth == 0 {
                    outer.curwin = curwin;
                }
                outer.depth += 1;
            });
        }
        if flags.has(CtxSwitchFlags::VALIDATE) {
            check_cursor(Win::current());
        }

        CtxSwitch {
            flags,
            switched: Switched::Buf {
                new_curwin,
                new_curbuf,
                hidden,
            },
            curwin,
            curwin_xtab,
            prevwin,
            same_win: same_buffer,
            visual_active: saved_visual_active,
            prompt_insert,
            target,
            kept_cwd,
            counted,
        }
    }

    /// The switch stayed in the window that was already current.
    pub(crate) const fn same_win(&self) -> bool {
        self.same_win
    }

    /// Switch back now: the same as dropping the value, spelled out where
    /// the order of the restore against what follows matters.
    pub(crate) fn restore(self) {
        drop(self);
    }

    /// Undo a window switch.
    fn restore_win(&self, curtab: Option<TabId>) {
        if let Some(back) = curtab.and_then(valid_tab) {
            if self.flags.has(CtxSwitchFlags::NO_DISPLAY) {
                // `unuse_tabpage` writes the current window back into the
                // tab page it is leaving; that is the wrong window here,
                // because the switch only half entered this one.
                let leaving = TabPage::current();
                let old_tp_curwin = leaving.tp_curwin();
                unuse_tabpage(leaving);
                leaving.set_tp_curwin(old_tp_curwin);
                use_tabpage(back);
            } else {
                goto_tabpage_tp(back, false, false);
            }
        }
        self.restore_curwin(None);
    }

    /// Make the saved window current again, or `fallback` when it has been
    /// closed meanwhile, and put the previous window back.
    fn restore_curwin(&self, fallback: Option<Win>) {
        // The saved window may have been closed meanwhile; it is looked up
        // again, in the current tab page unless it was outside it.
        let saved = if self.curwin_xtab {
            window(self.curwin)
        } else {
            win_find_by_handle(self.curwin)
        };
        if let Some(win) = saved.or(fallback) {
            win.make_current();
            win.buffer().make_current();
        }
        PREVWIN.set(win_find_by_handle(self.prevwin).map(Win::id));
    }

    /// Undo a buffer switch made in a window that already showed the buffer.
    fn restore_buf_shown(&self, new_curwin: Handle, new_curbuf: BufferRef) {
        // Put back the buffer `curwin` was editing, if it changed and we
        // are still the same window with a valid buffer.
        let new_curbuf = BufRef::of_record(new_curbuf);
        if Win::current().handle() == new_curwin
            && !new_curbuf.is(Buf::current_or_none())
            && let Some(new_curbuf) = new_curbuf.get()
            && new_curbuf.ml().ml_mfp.is_some()
        {
            if Win::current().w_s() == Buf::current().syntax_block() {
                Win::current().set_w_s(new_curbuf.syntax_block());
            }
            Buf::current().set_b_nwindows(Buf::current().b_nwindows() - 1);
            new_curbuf.make_current();
            Win::current().set_w_buffer(new_curbuf);
            Buf::current().set_b_nwindows(Buf::current().b_nwindows() + 1);
        }
        // Even when the saved window is gone: then the switched-to window
        // stays current, with its buffer put back.
        self.restore_curwin(None);
    }

    /// Undo a buffer switch made in a hidden window of the pool.
    fn restore_buf_hidden(&self, hidden: &mut Hidden) {
        let cw_win = ctx_win_rest(hidden.slot);

        // The original window may have disappeared; the first one is then
        // as good as any. There being neither is the editor tearing itself
        // down, and nothing to enter.
        self.restore_curwin(first_window());
        // May need to restore insert mode for a prompt buffer.
        entering_window(Win::current());
        if buf_is_prompt(current_buf()) {
            Buf::current().set_b_prompt_insert(self.prompt_insert);
        }

        // Free the hidden window's `w:` variables, keeping the hashtab for
        // the next borrower.
        let vars = cw_win.read().w_winvar.di_tv.dict_handle();
        if let Some(vars) = vars {
            vars_clear(&vars);
        }

        // A `:lcd` inside the hidden window has to be undone *before*
        // `tp_localdir` and `globaldir` come back.
        if cw_win.read().w_localdir.is_some() {
            win_fix_current_dir();
        }
        TabPage::current().edit().tp_localdir = hidden.dirs.tp_localdir.take();
        GLOBALDIR.set(hidden.dirs.globaldir.take());

        // The buffer's contents may have changed; the cursor is checked
        // after the Visual mode is given back.
        if Win::current().w_topline() > Buf::current().line_count() {
            Win::current().set_w_topline(Buf::current().line_count());
            Win::current().set_w_topfill(0);
        }
    }
}

impl Drop for CtxSwitch {
    fn drop(&mut self) {
        let buffer_switch = match &mut self.switched {
            Switched::Win { curtab } => {
                let curtab = *curtab;
                self.restore_win(curtab);
                false
            }
            Switched::Buf {
                new_curwin,
                new_curbuf,
                hidden,
            } => {
                let (new_curwin, new_curbuf) = (*new_curwin, *new_curbuf);
                if let Some(mut hidden) = hidden.take() {
                    self.restore_buf_hidden(&mut hidden);
                } else {
                    self.restore_buf_shown(new_curwin, new_curbuf);
                }
                true
            }
        };
        // A switch that stayed in the window left the Visual mode alone, so
        // whatever the switched code did to it stands.
        if !self.same_win {
            set_visual_active(self.visual_active);
        }
        if buffer_switch {
            // Just in case lines got deleted.
            check_cursor(Win::current());
            if visual_active() {
                with_visual_anchor(|anchor| check_pos(Buf::current(), anchor));
            }
        }

        if self.flags.has(CtxSwitchFlags::NO_EVENTS) {
            unblock_autocmds();
        }
        if let Some(kept) = self.kept_cwd.take() {
            restore_cwd(kept);
        }
        if let Some(target) = self.target.take() {
            // The target window may have been closed meanwhile.
            if let Some(win) = valid_win(target.win)
                && !equalpos(target.old_pos, win.w_cursor())
            {
                win.set_w_redr_status(true);
            }
            check_cursor(Win::current());
            if visual_active() {
                with_visual_anchor(|anchor| check_pos(Buf::current(), anchor));
            }
        }
        if self.counted {
            OUTER_SWITCH.with_mut(|outer| {
                outer.depth = outer
                    .depth
                    .checked_sub(1)
                    .expect("a counted switch is standing");
                if outer.depth == 0 {
                    outer.curwin = Handle::NONE;
                }
            });
        }
    }
}

/// Whether the current window is outside the current tab page: see
/// [`CtxSwitch::curwin_xtab`].
fn curwin_outside_curtab() -> bool {
    Win::current_or_none().is_some_and(|win| !win_valid(win.id()))
}

/// The current buffer's `b_prompt_insert` when it is a prompt buffer, for a
/// hidden-window restore to give back.
fn current_prompt_insert() -> Key {
    if buf_is_prompt(current_buf()) {
        Buf::current().b_prompt_insert()
    } else {
        Key::default()
    }
}

/// The working directory to go back to after a switch to `win` (in `tab`,
/// `None` for the current tab page), when entering it could move it.
///
/// Getting and setting the directory can be slow, so it is only saved when
/// the current or the target window or tab page has a local directory, or
/// 'autochdir' is set.
fn keep_cwd(win: Win, tab: Option<TabPage>) -> Option<KeptCwd> {
    let other_tab = tab.filter(|tab| !tab.is_current());
    let may_move = !win.is_current()
        && (Win::current().read().w_localdir.is_some()
            || win.read().w_localdir.is_some()
            || other_tab
                .is_some_and(|tab| TabPage::current().has_localdir() || tab.has_localdir())
            || p_acd());
    if !may_move {
        return None;
    }
    let cwd = current_dir()?;
    let mut kept = KeptCwd {
        cwd,
        apply_acd: false,
        save_sfname: None,
    };
    if p_acd() {
        // 'autochdir' will move the working directory itself when the
        // window is entered; `apply_acd` records that it has already landed
        // where the saved one says, so the restore can skip it.
        let buf = Buf::current();
        let held = buf.read();
        let short = held.name.short();
        if short.is_some() && buf.read().name.shown().map(CStr::as_ptr) == short.map(CStr::as_ptr) {
            kept.save_sfname = short.map(XString::from_cstr);
        }
        drop(held);
        do_autochdir();
        if let Some(autocwd) = current_dir() {
            kept.apply_acd = kept.cwd.as_cstr() == autocwd.as_cstr();
        }
    }
    Some(kept)
}

/// Go back to the directory [`keep_cwd`] saved.
fn restore_cwd(kept: KeptCwd) {
    if kept.apply_acd {
        do_autochdir();
    } else {
        // As upstream, a directory gone meanwhile is left behind quietly.
        let _ = os_chdir(kept.cwd.as_cstr());
        if let Some(short) = kept.save_sfname {
            Buf::current().edit().name.set_short(Some(short));
        }
    }
}
