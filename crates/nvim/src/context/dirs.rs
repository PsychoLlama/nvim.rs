//! The working-directory side of a [`CtxSwitch`]: what it saves so that
//! the directory changes the switch causes can be undone, and how a
//! buffer target's own directory (`:bcd`) is entered for the switched
//! code.
//!
//! Upstream keeps these as `cs_*_localdir`/`cs_globaldir`/`cs_cwd` fields of
//! `CtxSwitch`, with four consumers ([`SavedDirs`] is the same record):
//!
//! 1. A hidden-buffer target always stashes the tab page's directory and
//!    `globaldir`, so the temporary window starts dir-neutral
//!    ([`SavedDirs::stash_for_hidden`]).
//! 2. [`CtxSwitchFlags::KEEP_CWD`] saves `globaldir` and the working
//!    directory, to undo what entering the target did ('autochdir', its
//!    `:lcd`/`:tcd`).
//! 3. [`CtxSwitchFlags::KEEP_DIRS`] also copies the target's window, buffer
//!    and tab page directories, to undo even an explicit `:cd`/`:bcd` made
//!    while switched.
//! 4. Entering a buffer target's `:bcd` saves `globaldir` and the working
//!    directory ([`SavedDirs::enter_buffer_dir`]).
//!
//! An explicit directory change made while switched ([`ctx_did_chdir`])
//! persists unless `KEEP_DIRS` says otherwise; the switch then re-derives
//! the restored window's directory instead of going back to the saved one.
//!
//! [`CtxSwitch`]: super::CtxSwitch
//! [`ctx_did_chdir`]: super::ctx_did_chdir

#![forbid(unsafe_code)]

use super::switch::{CtxSwitchFlags, did_chdir, set_did_chdir};
use crate::autocmd::{block_autocmds, unblock_autocmds};
use crate::buffer::{BufRef, do_autochdir};
use crate::fileio::shorten_fnames;
use crate::memory::XString;
use crate::option::vars::p_acd;
use crate::os::fs::{current_dir, os_chdir};
use crate::os::state::GLOBALDIR;
use crate::path::path_fnamecmp;
use crate::types::{CdCause, Handle};
use crate::window::{DirOwner, own_dir, set_own_dir, update_cwd, valid_tab};
use crate::winlayer::{Buf, TabId, TabPage, Win, window};

/// The directory state a switch saved, to put back when it ends.
#[derive(Debug, Default)]
pub(super) struct SavedDirs {
    /// `KEEP_DIRS`: the tab page that owns `tp_localdir`.
    tab: Option<TabId>,
    /// The target window's `w_localdir`.
    w_localdir: Option<XString>,
    /// The target buffer's `b_localdir`.
    b_localdir: Option<XString>,
    /// The tab page's `tp_localdir`.
    tp_localdir: Option<XString>,
    /// `globaldir`: where to return when no local directory applies.
    globaldir: Option<XString>,
    /// The working directory before the switch (`KEEP_CWD`/`KEEP_DIRS`, or
    /// when a buffer's directory was entered).
    cwd: Option<XString>,
    /// The buffer directory the switch entered, `None` when it did not
    /// change directory.
    entered_dir: Option<XString>,
    /// 'autochdir' lands where `cwd` says: the restore re-applies it rather
    /// than changing to `cwd`.
    apply_acd: bool,
}

/// Whether two directory names are the same directory, compared as names.
fn same_dir(a: &[u8], b: &[u8]) -> bool {
    path_fnamecmp(a, b) == 0
}

impl SavedDirs {
    /// Whether the switch entered its buffer target's own directory.
    pub(super) const fn entered(&self) -> bool {
        self.entered_dir.is_some()
    }

    /// A hidden window is about to show `buffer`: clear its directory, and
    /// take the tab page's and the global one aside so the temporary window
    /// starts clean (`win_enter` would `chdir` otherwise). With
    /// `KEEP_DIRS`, copy the buffer's own directory as well, so a `:bcd`
    /// made while switched can be undone.
    pub(super) fn stash_for_hidden(&mut self, flags: CtxSwitchFlags, cw_win: Win, buffer: Buf) {
        // A pooled window must not carry a stale directory.
        cw_win.edit().w_localdir = None;
        // Copied, not taken: KEEP_DIRS undoes a `:bcd` made in the switch.
        if flags.has(CtxSwitchFlags::KEEP_DIRS) {
            self.b_localdir = own_dir(DirOwner::Buffer(buffer));
        }
        self.tp_localdir = TabPage::current().edit().tp_localdir.take();
        self.globaldir = GLOBALDIR.take();
    }

    /// Save what [`restore`](Self::restore) needs to undo a switch to `win`
    /// (on `tab`, for `buffer` when that is the target):
    ///
    /// - `KEEP_CWD` or `KEEP_DIRS`: the working directory and `globaldir`,
    ///   so any directory change entering `win` causes ('autochdir', its
    ///   window or tab page directory) can be undone.
    /// - `KEEP_DIRS`: also copies of the target's window, buffer and tab
    ///   page directories.
    pub(super) fn save(
        &mut self,
        flags: CtxSwitchFlags,
        win: Win,
        tab: TabPage,
        buffer: Option<Buf>,
    ) {
        if !flags.has(CtxSwitchFlags::KEEP_CWD) && !flags.has(CtxSwitchFlags::KEEP_DIRS) {
            return;
        }

        // `globaldir` is where to return when no local directory applies
        // (`None`: the working directory is already there).
        self.globaldir = GLOBALDIR.with(Clone::clone);

        let keep_dirs = flags.has(CtxSwitchFlags::KEEP_DIRS);
        if keep_dirs {
            let target_buf = buffer.unwrap_or_else(|| win.buffer());
            self.tab = Some(tab.id());
            self.w_localdir = own_dir(DirOwner::Window(win));
            self.b_localdir = own_dir(DirOwner::Buffer(target_buf));
            self.tp_localdir = own_dir(DirOwner::TabPage(tab));
        }

        // Whenever the switch enters another window: what that window's
        // buffer will be is not known yet (`nvim_win_set_buf` replaces it
        // after the switch).
        if keep_dirs || !win.is_current() {
            self.cwd = current_dir();
        }

        // With 'autochdir', see whether it lands where we are: then the
        // restore applies it, else it goes back to the saved directory.
        if let Some(cwd) = &self.cwd
            && p_acd()
        {
            do_autochdir();
            if let Some(autocwd) = current_dir() {
                self.apply_acd = cwd.as_cstr() == autocwd.as_cstr();
            }
        }
    }

    /// Enter the current buffer's own directory (`:bcd`) for the switched
    /// code, without `DirChanged`. `hidden`: the switch borrowed a hidden
    /// window, which has taken `globaldir` aside already.
    pub(super) fn enter_buffer_dir(&mut self, flags: CtxSwitchFlags, hidden: bool) {
        let Some(localdir) = own_dir(DirOwner::Buffer(Buf::current())) else {
            return;
        };
        let Some(cwd) = current_dir() else {
            return;
        };
        if same_dir(&localdir, &cwd) {
            return; // E.g. `:write` of the current buffer: already there.
        }
        let keeps = flags.has(CtxSwitchFlags::KEEP_CWD) || flags.has(CtxSwitchFlags::KEEP_DIRS);
        if !hidden && !keeps {
            // Else saved already.
            self.globaldir = GLOBALDIR.with(Clone::clone);
        }
        if self.cwd.is_none() {
            self.cwd = Some(cwd);
        }
        self.entered_dir = Some(localdir);
        block_autocmds();
        update_cwd(CdCause::Buffer); // Apply the `:bcd` to the switched code.
        unblock_autocmds();
    }

    /// Whether the working directory is still the buffer directory
    /// [`enter_buffer_dir`](Self::enter_buffer_dir) entered.
    fn in_entered_dir(&self) -> bool {
        self.entered_dir
            .as_ref()
            .is_some_and(|entered| current_dir().is_some_and(|cwd| same_dir(entered, &cwd)))
    }

    /// Put back the directory scopes saved here. With `persist`, a scope
    /// explicitly changed while switched (`:bcd`/`:tcd`/`:cd`) keeps its
    /// new value instead.
    ///
    /// `new_curwin`/`new_curbuf` are the window and buffer the switch made
    /// current; `cw_win` the discarded hidden window of a hidden-buffer
    /// target -- given, the working directory is fixed as well; `tab` the
    /// tab page that owns the saved `tp_localdir`, `None` when it is gone.
    pub(super) fn restore_locals(
        &mut self,
        new_curwin: Handle,
        new_curbuf: BufRef,
        cw_win: Option<Win>,
        tab: Option<TabPage>,
        persist: bool,
    ) {
        let did_chdir = did_chdir();
        set_did_chdir(persist && did_chdir);

        // The target window: gone (or the hidden window, which is no
        // longer findable) drops the saved value.
        let w_localdir = self.w_localdir.take();
        if let Some(win) = window(new_curwin) {
            win.edit().w_localdir = w_localdir;
        }

        let b_localdir = self.b_localdir.take();
        if let Some(buffer) = new_curbuf.get()
            && !(persist && buffer.read().b_localdir.is_some())
        {
            set_own_dir(DirOwner::Buffer(buffer), b_localdir);
        }

        let tp_localdir = self.tp_localdir.take();
        if let Some(tab) = tab
            && !(persist && tab.read().tp_localdir.is_some())
        {
            tab.edit().tp_localdir = tp_localdir;
        }

        if let Some(cw_win) = cw_win {
            if let Some(cwd) = &self.cwd
                && (!did_chdir || self.in_entered_dir())
            {
                // Leave the entered directory. As upstream, a directory
                // gone meanwhile is left behind quietly.
                let _ = os_chdir(cwd.as_cstr());
                shorten_fnames(true);
            }
            self.cwd = None;
            self.entered_dir = None;
            // Correct the directory before `globaldir` comes back: the
            // first explicit change in the switch saved the pre-switch
            // directory in `globaldir` (`post_chdir`), which `update_cwd`
            // falls back to.
            if did_chdir || cw_win.read().w_localdir.is_some() {
                update_cwd(CdCause::Window);
            }
        }

        // Keep the `globaldir` an explicit change made while switched set
        // (the pre-switch directory, see `post_chdir`).
        let keep =
            persist && did_chdir && self.globaldir.is_none() && GLOBALDIR.with(Option::is_some);
        if !keep {
            GLOBALDIR.set(self.globaldir.take());
        }
    }

    /// Undo what [`save`](Self::save) and
    /// [`enter_buffer_dir`](Self::enter_buffer_dir) saved: every directory
    /// change made while switched, except an explicit one (which persists,
    /// unless `KEEP_DIRS`). The target window, buffer or tab page may have
    /// been closed meanwhile. A hidden-buffer target has had its
    /// directories put back already, by [`restore_locals`](Self::restore_locals).
    pub(super) fn restore(
        &mut self,
        flags: CtxSwitchFlags,
        hidden: bool,
        new_curwin: Handle,
        new_curbuf: BufRef,
    ) {
        if hidden {
            return;
        }

        let keep_dirs = flags.has(CtxSwitchFlags::KEEP_DIRS);
        if keep_dirs {
            let tab = self.tab.and_then(valid_tab);
            self.restore_locals(new_curwin, new_curbuf, None, tab, false);
        } else if self.cwd.is_some() && !did_chdir() {
            // Pairs with the directory restore below.
            GLOBALDIR.set(self.globaldir.take());
        }
        self.globaldir = None;

        // Go back to the saved directory, unless 'autochdir' applies (it
        // does not to an unnamed buffer). After an explicit change the
        // caller re-derives it instead.
        let did_acd = self.apply_acd && do_autochdir();
        if !did_acd
            && let Some(cwd) = self.cwd.as_ref()
            && (keep_dirs || !did_chdir() || self.in_entered_dir())
        {
            // An unchanged directory needs nothing: names already follow it.
            // Unless a buffer directory was entered: names then follow that
            // one, even when a raw chdir went back meanwhile.
            let moved = current_dir().is_none_or(|now| now.as_cstr() != cwd.as_cstr());
            if self.entered_dir.is_some() || moved {
                // As upstream, a directory gone meanwhile is left behind.
                let _ = os_chdir(cwd.as_cstr());
                // Buffer names are relative to the working directory: they
                // must follow it back.
                shorten_fnames(true);
            }
        }
        self.cwd = None;
        self.entered_dir = None;
    }
}
