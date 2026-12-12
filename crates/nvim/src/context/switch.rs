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

use crate::buffer::{BCO_ENTER, BCO_NOHELP};
use crate::option::buf_copy_options;
use crate::window::leave_window;

use super::ctxwin::{ctx_win_claim, ctx_win_prep, ctx_win_rest};
use super::dirs::SavedDirs;
use crate::autocmd::{block_autocmds, unblock_autocmds};
use crate::buffer::{BufRef, buf_is_prompt, current_buf};
use crate::cursor::{check_cursor, check_pos};
use crate::eval::vars::vars_clear;
use crate::global_cell::GlobalCell;
use crate::normal::{set_visual_active, visual_active, with_visual_anchor};
use crate::option::vars::p_acd;
use crate::pos::equalpos;
use crate::types::{BufferRef, CdCause, Handle, Key, Pos};
use crate::window::{
    entering_window, goto_tabpage_tp, unuse_tabpage, update_cwd, use_tabpage, valid_tab, valid_win,
    win_find_by_handle, win_valid,
};
use crate::winlayer::graph::PREVWIN;
use crate::winlayer::{Buf, TabId, TabPage, Win, WinId, first_window, window, windows};

crate::flag_set! {
    /// What a [`CtxSwitch`] keeps, blocks or checks besides the switch
    /// itself: upstream's `CtxSwitchFlags`.
    pub(crate) struct CtxSwitchFlags;

    /// Put the working directory back when the switch ends: undo the
    /// incidental `chdir` entering the target caused ('autochdir', its
    /// `:lcd`/`:tcd`). An explicit `:cd`/`:tcd`/`:lcd`/`:bcd` made while
    /// switched persists instead. Semantically every switch wants this; it
    /// is a flag only because saving the directory costs a `getcwd()`, which
    /// internal switches that run no user code skip.
    const KEEP_CWD = 1;
    /// Restore the target's whole directory state when the switch ends,
    /// undoing even an explicit `:cd`/`:tcd`/`:bcd` made while switched. An
    /// `:lcd` in the hidden window of a hidden-buffer target is discarded
    /// either way.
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
/// and the window the outermost one left: [`ctx_saved_curwin`]. Also whether
/// an explicit directory change happened inside the innermost switch:
/// [`ctx_did_chdir`].
#[derive(Debug, Default)]
struct OuterSwitch {
    depth: u32,
    curwin: Handle,
    did_chdir: bool,
}

static OUTER_SWITCH: GlobalCell<OuterSwitch> = GlobalCell::new(OuterSwitch {
    depth: 0,
    curwin: Handle::NONE,
    did_chdir: false,
});

/// Record an explicit (user) directory change (`:cd`/`:tcd`/`:lcd`,
/// `chdir()`, `nvim_set_current_dir()`): a switch standing around it keeps
/// it instead of going back to the directory it saved, and re-derives the
/// working directory from the restored window when it ends.
pub(crate) fn ctx_did_chdir() {
    OUTER_SWITCH.with_mut(|outer| outer.did_chdir = true);
}

/// Take the explicit-change mark for a switch starting now, leaving it clear
/// for the switched code.
fn take_did_chdir() -> bool {
    OUTER_SWITCH.with_mut(|outer| core::mem::take(&mut outer.did_chdir))
}

/// Whether an explicit directory change happened since the innermost
/// switch began.
pub(super) fn did_chdir() -> bool {
    OUTER_SWITCH.with(|outer| outer.did_chdir)
}

/// Set the explicit-change mark.
pub(super) fn set_did_chdir(did_chdir: bool) {
    OUTER_SWITCH.with_mut(|outer| outer.did_chdir = did_chdir);
}

/// The window the outermost buffer switch that changed the current window
/// left, while one stands: the window the user is really in, for a redraw
/// that happens inside a switch to put back for its duration.
pub(crate) fn ctx_saved_curwin() -> Option<Win> {
    let curwin = OUTER_SWITCH.with(|outer| outer.curwin);
    win_find_by_handle(curwin)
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
    /// A buffer target; `hidden` is the pool slot of the hidden window it
    /// borrowed, when no window showed the buffer.
    Buf { hidden: Option<usize> },
    /// No target: only the directory state was saved.
    Dirs,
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
    /// The window and buffer the switch made current.
    new_curwin: Handle,
    new_curbuf: BufferRef,
    /// The directory state to put back.
    dirs: SavedDirs,
    /// The explicit-change mark of the code around the switch, given back
    /// (or-ed) when it ends.
    did_chdir: bool,
    /// Counted in [`OUTER_SWITCH`].
    counted: bool,
}

impl CtxSwitch {
    /// The state every constructor saves before it moves: where to come
    /// back to, and the Visual mode when the switch leaves the window
    /// (`same_win` false).
    fn begin(flags: CtxSwitchFlags, switched: Switched, same_win: bool, did_chdir: bool) -> Self {
        let mut cs = CtxSwitch {
            flags,
            switched,
            curwin: Win::current_or_none().map_or(Handle::NONE, Win::handle),
            curwin_xtab: curwin_outside_curtab(),
            prevwin: PREVWIN.get().map_or(Handle::NONE, WinId::handle),
            same_win,
            visual_active: false,
            prompt_insert: current_prompt_insert(),
            target: None,
            new_curwin: Handle::NONE,
            new_curbuf: BufferRef::new(),
            dirs: SavedDirs::default(),
            did_chdir,
            counted: false,
        };
        if !same_win {
            // A Visual selection belongs to the window it was made in, and
            // redrawing it from another may fail.
            cs.visual_active = visual_active();
            set_visual_active(false);
        }
        cs
    }

    /// Record the window and buffer the switch made current.
    fn entered(&mut self) {
        self.new_curwin = Win::current().handle();
        self.new_curbuf = BufRef::of_opt(current_buf()).record();
    }

    /// Make `win` the current window, after making `tab` the current tab
    /// page when one is given (`None`: stay on this one).
    ///
    /// Answers the switch and whether it reached `win`: `false` when the
    /// window was gone by the time the tab page was entered. Either way the
    /// value has to be dropped to switch back.
    pub(crate) fn to_win(win: Win, tab: Option<TabPage>, flags: CtxSwitchFlags) -> (Self, bool) {
        let did_chdir = take_did_chdir();
        let target = flags.has(CtxSwitchFlags::VALIDATE).then(|| Target {
            win: win.id(),
            old_pos: win.w_cursor(),
        });
        // The directory snapshot is taken before anything moves.
        let mut dirs = SavedDirs::default();
        dirs.save(flags, win, tab.unwrap_or_else(TabPage::current), None);
        let same_win = win.is_current();
        let mut cs = Self::begin(flags, Switched::Win { curtab: None }, same_win, did_chdir);
        cs.target = target;
        cs.dirs = dirs;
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
        cs.entered();
        if flags.has(CtxSwitchFlags::VALIDATE) {
            check_cursor(Win::current());
        }
        (cs, true)
    }

    /// Make `buffer` the current buffer: in the current window when it
    /// shows `buffer`, else in a window of the current tab page that does,
    /// else in a hidden window of the pool. Never changes the tab page, and
    /// never fails.
    ///
    /// The switched code runs in the buffer's own directory (`:bcd`),
    /// unless 'autochdir' is set (which wins over `:bcd`, as on entering a
    /// buffer).
    pub(crate) fn to_buf(buffer: Buf, flags: CtxSwitchFlags) -> Self {
        let did_chdir = take_did_chdir();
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
        // The directory snapshot is for a window that shows the buffer; a
        // hidden window takes its own below.
        let mut dirs = SavedDirs::default();
        if let Some(win) = win {
            dirs.save(flags, win, TabPage::current(), Some(buffer));
        }

        // No window shows `buffer`: claim a hidden one now, before anything
        // is saved, as the pool may allocate a window.
        let claim = win.is_none().then(ctx_win_claim);

        let mut cs = Self::begin(
            flags,
            Switched::Buf { hidden: None },
            same_buffer,
            did_chdir,
        );
        cs.target = target;
        cs.dirs = dirs;
        if flags.has(CtxSwitchFlags::NO_EVENTS) {
            block_autocmds();
        }

        let hidden = match (win, claim) {
            (Some(win), _) => {
                win.make_current();
                None
            }
            (None, Some(claim)) => {
                // Hidden buffer: a window of the pool, entered by
                // assignment rather than `win_enter`.
                ctx_win_prep(&claim, buffer);
                cs.dirs.stash_for_hidden(flags, claim.win, buffer);
                // Leave the window we entered "from" (paired with the
                // restore's `entering_window`).
                leave_window(Win::current());
                // We will soon enter `buffer` and may have to copy buffer
                // options.
                buf_copy_options(buffer, BCO_ENTER | BCO_NOHELP);
                PREVWIN.set(Win::current_or_none().map(Win::id));
                claim.win.make_current();
                Some(claim.slot)
            }
            (None, None) => unreachable!("a window is claimed when none shows the buffer"),
        };
        cs.switched = Switched::Buf { hidden };

        buffer.make_current();
        cs.entered();
        // 'autochdir' overrides `:bcd` (see `enter_buffer`).
        if !p_acd() {
            cs.dirs.enter_buffer_dir(flags, hidden.is_some());
        }

        cs.counted = cs.new_curwin != cs.curwin;
        if cs.counted {
            let curwin = cs.curwin;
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
        cs
    }

    /// Switch nowhere: only save the directory state, to undo every
    /// directory change made until the value is dropped. `flags` must have
    /// [`CtxSwitchFlags::KEEP_DIRS`] (`vim._with{keepcwd}` without a target).
    pub(crate) fn dirs_only(flags: CtxSwitchFlags) -> Self {
        assert!(
            flags.has(CtxSwitchFlags::KEEP_DIRS),
            "a switch with no target only keeps the directories"
        );
        let did_chdir = take_did_chdir();
        // "Switch" to the current window, i.e. stay put.
        let win = Win::current();
        let target = flags.has(CtxSwitchFlags::VALIDATE).then(|| Target {
            win: win.id(),
            old_pos: win.w_cursor(),
        });
        let mut dirs = SavedDirs::default();
        dirs.save(flags, win, TabPage::current(), None);
        let mut cs = Self::begin(flags, Switched::Dirs, true, did_chdir);
        cs.target = target;
        cs.dirs = dirs;
        if flags.has(CtxSwitchFlags::NO_EVENTS) {
            block_autocmds();
        }
        cs.entered();
        if flags.has(CtxSwitchFlags::VALIDATE) {
            check_cursor(Win::current());
        }
        cs
    }

    /// The switch stayed in the window that was already current.
    pub(crate) const fn same_win(&self) -> bool {
        self.same_win
    }

    /// The switch entered its buffer target's own directory (`:bcd`): a
    /// name relative to the working directory from before the switch means
    /// another file now.
    pub(crate) const fn entered_dir(&self) -> bool {
        self.dirs.entered()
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
    fn restore_buf_shown(&self) {
        // Put back the buffer `curwin` was editing, if it changed and we
        // are still the same window with a valid buffer.
        let new_curbuf = BufRef::of_record(self.new_curbuf);
        if Win::current().handle() == self.new_curwin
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

    /// Undo a buffer switch made in the hidden window of pool slot `slot`.
    fn restore_buf_hidden(&mut self, slot: usize) {
        let cw_win = ctx_win_rest(slot);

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

        let persist = !self.flags.has(CtxSwitchFlags::KEEP_DIRS);
        self.dirs.restore_locals(
            self.new_curwin,
            BufRef::of_record(self.new_curbuf),
            Some(cw_win),
            Some(TabPage::current()),
            persist,
        );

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
        let (buffer_switch, hidden) = match self.switched {
            Switched::Win { curtab } => {
                self.restore_win(curtab);
                (false, false)
            }
            Switched::Buf { hidden: Some(slot) } => {
                self.restore_buf_hidden(slot);
                (true, true)
            }
            Switched::Buf { hidden: None } => {
                self.restore_buf_shown();
                (true, false)
            }
            // Only the directory state was saved.
            Switched::Dirs => (false, false),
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
        // Whatever the target kind; nothing happens when nothing was saved.
        self.dirs.restore(
            self.flags,
            hidden,
            self.new_curwin,
            BufRef::of_record(self.new_curbuf),
        );
        // After an explicit change, re-apply the restored context's own
        // directory. A hidden window's restore has seen to it already.
        if !hidden && did_chdir() {
            update_cwd(CdCause::Window);
        }
        if self.did_chdir {
            ctx_did_chdir();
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
