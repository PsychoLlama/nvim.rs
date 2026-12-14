//! Unloading, deleting and wiping a buffer -- `close_buffer()`.
//!
//! [`close_buffer`] is the one entry point for all three: fire
//! `BufUnload`/`BufDelete`/`BufWipeout`, free the memline, the undo tree, the
//! marks, the folds and the extmarks, and -- for a wipe -- unlink the buffer
//! from the list and free it.  Every one of those autocommands may have freed
//! the buffer in hand, which is why so much of this is written around
//! [`BufRef`] re-validation.  [`buf_freeall`] is the loaded-state teardown
//! the reload path shares.
//!
//! The rule the file follows: **nothing derived from `buf` or `win` survives
//! a call that fires an autocommand.**  A [`BufRef`] is taken before the
//! first one and re-`get`ed after each; the window is kept as a raw pointer
//! and re-checked with `win_valid_any_tab`, which only ever *compares* it.
//!
//! Original: `src/nvim/buffer.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::autocmd::defs::AutoEvent;
use crate::eval::typval::DO_NOT_FREE_CNT;
use crate::extmark::{EXTMARK_NO_UNDO, extmark_free_all};
use crate::mark::MARK_ADJUST_NORMAL;
use crate::mcursor::{mc_buf_clear, mc_buf_free};
use crate::memline::{MlFlags, ml_close};
use crate::message_fmt::msg_cstr_opt;
use crate::narrow::as_index;
use crate::winlayer::WinId;
use core::ffi::c_int;

use super::*;
use crate::autocmd::aubuflocal_remove;
use crate::autocmd::state::AUTOCMD_BUSY;
use crate::buffer_updates::{buf_free_callbacks, buf_updates_unload};
use crate::change::deleted_lines_mark;
use crate::diff::{diff_buf_delete, diffopt_hiddenoff};
use crate::drawscreen::state::UPDATING_SCREEN;
use crate::eval::typval::{DictItem, callback_free};
use crate::eval::vars::{release_var_scope, vars_clear};
use crate::guard::TEXTLOCK;
use crate::mapping::map_clear_mode;
use crate::mark::defs::{FileMark, FileMarkView};
use crate::mark::{NMARKS, mark_adjust_buf, set_last_cursor};
use crate::message::E_AUABORT;
use crate::normal::visual_active;
use crate::optionstr::OptString;
use crate::pos::MAXLNUM;
use crate::semsg;
use crate::startup::EXITING;
use crate::state::MAP_ALL_MODES;
use crate::syntax::syntax_clear;
use crate::terminal::close_buf_terminal;
use crate::types::TypVal;
use crate::types::{Callback, ColNr, Handle, LineNr, Pos, Timestamp};
use crate::undo::u_clearallandblockfree;
use crate::usercmd::{Table, uc_clear};
use crate::window::{free_wininfo, goto_tabpage_win, one_window};
use crate::winlayer::graph::{FIRSTBUF, LASTBUF, leave_curbuf};
use crate::winlayer::{Buf, TabPage, Win, defer_free_buffer, forget_buffer, tab_windows, windows};
use slot::SlotBox;

/// A mark that has never been set, as `CLEAR_FIELD()` leaves one: all zero,
/// which is *not* `INIT_FMARK` (that seeds `topline_offset` with `MAXLNUM`).
const ZERO_FMARK: FileMark = FileMark {
    mark: Pos {
        lnum: LineNr::ZERO,
        col: ColNr::ZERO,
        coladd: 0,
    },
    in_buffer: Handle::NONE,
    timestamp: 0 as Timestamp,
    view: FileMarkView {
        topline_offset: 0,
        skipcol: ColNr::ZERO,
    },
    extra: None,
};

// ---------------------------------------------------------------------------
// The neighbours, wrapped
//
// One safe wrapper per distinct neighbour, each taking the live buffer or
// window the callee needs; the call sites below are then ordinary code. They
// collapse as the callee modules are themselves rewritten.

/// The window `win` names, if autocommands have not closed it.
///
/// `win_valid_any_tab` walks the window lists comparing pointers and never
/// dereferences its argument, so asking about a possibly-freed window is a
/// safe operation -- and a hit means it is live.
fn valid_win(win: WinId) -> Option<Win> {
    tab_windows().find(|wp| wp.id() == win)
}

/// Whether `win` is the only non-floating window of its tab page.
fn is_only_window(win: Win) -> bool {
    one_window(win, None)
}

/// Make `win` in `tabpage` current again, without firing autocommands.
fn goto_win(tabpage: TabPage, win: Win) {
    goto_tabpage_win(tabpage, win);
}

/// Remember `win`'s cursor as the buffer's last position.
fn remember_last_cursor(win: Win) {
    set_last_cursor(win);
}

impl Win {
    /// Forget every mark and jump-list entry naming buffer `fnum` in `self`.
    fn forget_file(self, fnum: Option<Handle>) {
        self.forget_file_marks(fnum);
    }
}

fn detach_updates(buffer: Buf) {
    buf_updates_unload(buffer, false);
}

fn free_update_callbacks(buffer: Buf) {
    buf_free_callbacks(buffer);
}

fn diff_forget(buffer: Buf) {
    diff_buf_delete(buffer);
}

/// Whether `'diffopt'` contains `hiddenoff`.
fn diff_hidden_off() -> bool {
    diffopt_hiddenoff()
}

fn free_extmarks(buffer: Buf) {
    extmark_free_all(buffer);
}

fn free_user_commands(buffer: Buf) {
    uc_clear(Table::Buffer(buffer));
}

/// Drop every buffer-local mapping (`abbrev` picks the abbreviation table).
fn clear_mappings(buffer: Buf, abbrev: bool) {
    map_clear_mode(buffer, MAP_ALL_MODES, true, abbrev);
}

fn free_callback(cb: &mut Callback) {
    callback_free(cb);
}

/// Move every mark in `buffer` up by `count` lines from line 1 -- what an
/// emptied buffer needs so a reload starts from a clean slate.
fn forget_lines(buffer: Buf, count: i32) {
    let last = MAXLNUM;
    mark_adjust_buf(
        buffer,
        LineNr::ONE,
        LineNr::new(count),
        last.get(),
        -count,
        false,
        MARK_ADJUST_NORMAL,
        EXTMARK_NO_UNDO,
    );
}

fn free_undo(buffer: Buf) {
    u_clearallandblockfree(buffer);
}

/// Close the memline and delete the swap file.
fn close_memline(buffer: Buf) {
    ml_close(buffer, 1);
}

fn mark_lines_deleted(count: i32) {
    deleted_lines_mark(LineNr::ONE, count as c_int);
}

/// Free every buffer-local variable, `b:changedtick`'s item included: the
/// counter is the buffer's, and `buf_init_changedtick` puts the item back.
fn clear_buf_vars(buffer: Buf) {
    if let Some(dict) = buffer.read().b_bufvar.di_tv.dict_handle() {
        vars_clear(&dict);
    }
}

/// Hand `b:changedtick` to the dictionary before the buffer goes away, for the
/// script that is still holding a reference to it: a plain item, as upstream's
/// copy of the embedded one was.
fn rescue_changedtick(buffer: Buf) {
    let mut item = DictItem::boxed(b"changedtick");
    item.di_tv = TypVal::Number(buffer.b_changedtick());
    if let Some(dict) = buffer.read().b_bufvar.di_tv.dict_handle() {
        let _ = dict.edit().add_item(item);
    }
}

fn release_vars(buffer: Buf) {
    release_var_scope(&mut buffer.edit().b_bufvar);
}

fn forget_autocmds(buffer: Buf) {
    aubuflocal_remove(buffer);
}

/// Take the buffer's number out of the registry, so that nothing can look it
/// up again, and with it the allocation the registry owned.
///
/// The first thing [`free_buffer`] does, which is what lets the registry
/// promise that everything in it is live. Dropping what this answers is the
/// free; [`free_buffer`] holds it until the point the `xfree` used to be.
#[must_use = "dropping the answer is the free"]
fn forget_handle(buffer: Buf) -> SlotBox<Buffer> {
    // Every buffer reaching a free path was registered when it was given its
    // number, and a number is given exactly once.
    forget_buffer(buffer).expect("a buffer being freed is a registered buffer")
}

// ---------------------------------------------------------------------------
// What `close_buffer` has been asked to do

/// How far [`close_buffer`] goes, once `'bufhidden'` has had its say.
///
/// The three are cumulative: a wipe is a delete is an unload.
#[derive(Clone, Copy, Debug)]
struct Disposition {
    unload: bool,
    del: bool,
    wipe: bool,
}

impl Disposition {
    /// The `action` the caller asked for, forced further by `'bufhidden'` --
    /// and forced all the way for a terminal buffer, which can only be wiped.
    fn of(buffer: Buf, action: c_int) -> Self {
        let mut it = Disposition {
            unload: action != 0,
            del: action == DOBUF_DEL || action == DOBUF_WIPE,
            wipe: action == DOBUF_WIPE,
        };
        // The caller must take care of NOT deleting/freeing when 'bufhidden'
        // is "hide" (otherwise we could never free or delete a buffer).
        if buffer.terminal().is_none() {
            match buffer.read().b_p_bh.first_byte() {
                b'd' => (it.del, it.unload) = (true, true),
                b'w' => (it.del, it.unload, it.wipe) = (true, true, true),
                b'u' => it.unload = true,
                _ => {}
            }
        } else if it.unload || it.del || it.wipe {
            it = Disposition {
                unload: true,
                del: true,
                wipe: true,
            };
        }
        it
    }

    /// The `BFA_*` set [`buf_freeall`] takes for this disposition.
    fn free_flags(self, ignore_abort: bool) -> c_int {
        (if self.del { BFA_DEL } else { 0 })
            + (if self.wipe { BFA_WIPE } else { 0 })
            + (if ignore_abort { BFA_IGNORE_ABORT } else { 0 })
    }
}

// ---------------------------------------------------------------------------
// Refusing to unload

/// Whether `buffer` may be unloaded, with the error message when it may not.
///
/// A buffer is locked while it is halfway through a command that relies on
/// it, and cannot be unloaded from under a redraw that is showing it.
pub(crate) fn can_unload_buffer(buffer: Buf) -> bool {
    let mut can_unload = buffer.b_locked() == 0;

    if can_unload && UPDATING_SCREEN.get() {
        can_unload = !windows().any(|wp| wp.w_buffer() == buffer);
    }
    // Don't unload the buffer while it's still being saved
    if can_unload && buffer.b_saving() {
        can_unload = false;
    }

    if !can_unload {
        let held = buffer.read();
        let fname = if held.name.is_unnamed() {
            held.name.full()
        } else {
            held.name.shown()
        };
        let name = match fname {
            None => "[No Name]".into(),
            Some(_) => msg_cstr_opt(fname).to_string(),
        };
        drop(held);
        semsg!("E937: Attempt to delete a buffer that is in use: {name}");
    }
    can_unload
}

pub fn buf_close_terminal(buffer: Buf) {
    buffer.set_b_locked(buffer.b_locked() + 1);
    close_buf_terminal(buffer);
    buffer.set_b_locked(buffer.b_locked() - 1);
}

// ---------------------------------------------------------------------------
// Closing the link to a buffer

/// Close the link between `win` and `buffer`, and act on `action` once no window
/// is left showing it.
///
/// `action` is 0 (the buffer becomes hidden), `DOBUF_UNLOAD`, `DOBUF_DEL`
/// (also removed from the buffer list) or `DOBUF_WIPE` (really deleted);
/// `'bufhidden'` can force any of them.  With `abort_if_last`, refuse when
/// autocommands have left `win` the only window showing the buffer -- what
/// `:quit` needs.  With `ignore_abort`, keep going even while `aborting()`.
/// With `set_context`, remember `win`'s cursor in the buffer's file-position
/// list (and as `b_last_cursor` when it is the buffer's only window).
///
/// `b_nwindows` is decremented here only when this call gets to the end and
/// unloads `buffer` while `win` (still) shows it -- `win`'s `w_buffer` is then
/// cleared. Otherwise the count is left alone: a caller that still means to
/// switch `win`'s buffer or close `win` decrements it itself. If `win` was the
/// current window showing `buffer`, it is entered again should autocommands
/// leave it.
///
/// The answer is whether this call got to the end and unloaded `buffer`.
pub fn close_buffer(
    win: Option<Win>,
    buffer: Buf,
    action: c_int,
    abort_if_last: bool,
    ignore_abort: bool,
    set_context: bool,
) -> bool {
    close_buffer_inner(
        win,
        buffer,
        action,
        abort_if_last,
        ignore_abort,
        set_context,
    )
}

fn close_buffer_inner(
    win: Option<Win>,
    mut buffer: Buf,
    action: c_int,
    abort_if_last: bool,
    ignore_abort: bool,
    set_context: bool,
) -> bool {
    let mut how = Disposition::of(buffer, action);
    let win_id = win.map(Win::id);
    let is_curwin =
        current_win().is_some_and(|wp| Some(wp.id()) == win_id && wp.w_buffer() == buffer);
    let the_curtab = TabPage::current();
    // Upstream's CHECK_CURBUF sits here; it is a no-op outside
    // ABORT_ON_INTERNAL_ERROR builds.

    // Disallow deleting the buffer when it is locked (already being closed or
    // halfway a command that relies on it). Unloading is allowed.
    if (how.del || how.wipe) && !can_unload_buffer(buffer) {
        return false;
    }

    // `win`, while it is live; whether it still shows the buffer is asked
    // separately, since autocommands may switch it.
    let mut live_win = win_id.and_then(valid_win);
    if set_context && let Some(wp) = live_win.filter(|wp| wp.w_buffer() == buffer) {
        // Set b_last_cursor when closing the last window for the buffer.
        // Remember the last cursor position and window options of the buffer.
        // This used to be only for the current window, but then options like
        // 'foldmethod' may be lost with a ":only" command.
        if buffer.b_nwindows() == 1 {
            remember_last_cursor(wp);
        }
        let cursor = wp.w_cursor();
        let lnum = if cursor.lnum == LineNr::ONE {
            0
        } else {
            cursor.lnum.get()
        };
        buflist_setfpos(buffer, Some(wp), LineNr::new(lnum), cursor.col, true);
    }

    let bufref = BufRef::of(buffer);

    // When the buffer is no longer in a window, trigger BufWinLeave
    let shows = |live: Option<Win>, buffer: Buf| live.is_some_and(|wp| wp.w_buffer() == buffer);
    if shows(live_win, buffer) && buffer.b_nwindows() == 1 {
        let Ok(kept) = leave_last_window(buffer, bufref, win, &how, abort_if_last) else {
            return false;
        };
        buffer = kept;
        // autocmds may abort script processing
        if !ignore_abort && aborting_now() {
            return false;
        }
        live_win = live_win.and_then(|wp| valid_win(wp.id()));
    }

    // If the buffer was in curwin and the window has changed, go back to that
    // window, if it still exists.  This avoids that ":edit x" triggering a
    // "tabnext" BufUnload autocmd leaves a window behind without a buffer.
    if let Some(wp) = live_win.filter(|_| is_curwin) {
        restore_curwin(true, wp.id(), the_curtab);
    }

    // When a quickfix buffer is deleted from a window, clear the
    // 'winfixheight' option.
    if buf_is_quickfix(Some(buffer))
        && let Some(wp) = live_win.filter(|wp| wp.w_buffer() == buffer)
    {
        wp.set_wo_wfh(0);
    }

    // Remember if the buffer may be hidden soon, or is already hidden.
    let hiding_buf =
        buffer.b_nwindows() <= 0 || shows(live_win, buffer) && buffer.b_nwindows() == 1;

    if diff_hidden_off() && !how.unload && hiding_buf {
        diff_forget(buffer); // Clear 'diff' for hidden buffer.
    }

    // Return when another window is displaying the buffer or when not unloaded.
    if !hiding_buf || !how.unload {
        return false;
    }

    // Always remove the buffer when there is no file name.
    if buffer.read().name.full().is_none() {
        how.del = true;
    }

    // Free all things allocated for this buffer.  Also calls the "BufDelete"
    // autocommands when del_buf is true.  Abort if nothing was freed, or if
    // autocommands delete the buffer.
    if !buf_freeall(buffer, how.free_flags(ignore_abort)) {
        return false;
    }
    let buf = bufref
        .get()
        .expect("buf_freeall got to the end, so no autocommand deleted the buffer");

    // Defer clearing w_buffer until after operations that may invoke dict
    // watchers (e.g., buf_clear_file()), so callers like tabpagebuflist()
    // never see a window in the window list with a NULL buffer.
    live_win = live_win.and_then(|wp| valid_win(wp.id()));
    let clear_w_buf = live_win.filter(|wp| wp.w_buffer() == buf);
    if clear_w_buf.is_some() {
        // Autocommands may have opened (despite b_locked_split) or closed
        // windows for this buffer.  Decrement for the close we do here.
        buf.set_b_nwindows(buf.b_nwindows() - 1);
    }

    // Remove the buffer from the list.  Do not wipe out the buffer if it is
    // used in a window, or if autocommands wiped out all other buffers.
    let last_standing = buf.b_prev().is_none() && buf.b_next().is_none();
    if how.wipe && buf.b_nwindows() <= 0 && !last_standing {
        unlink_and_free(buf, clear_w_buf);
    } else {
        if how.del {
            // Free all internal variables and reset option values, to make
            // ":bdel" compatible with Vim 5.7.
            free_buffer_stuff(buf, BFF_CLEAR_WIN_INFO | BFF_INIT_CHANGEDTICK);

            // Make it look like a new buffer.
            buf.set_b_flags(BufFlags::CHECK_RO | BufFlags::NEVERLOADED);

            // Init the options when loaded again.
            buf.set_b_p_initialized(false);
        }
        // Dict watchers set b_locked, but must not switch windows either: that
        // could leave a window with no buffer.
        TEXTLOCK.set(TEXTLOCK.get() + 1);
        buf_clear_file(buf);
        TEXTLOCK.set(TEXTLOCK.get() - 1);
        if let Some(wp) = clear_w_buf {
            wp.set_w_buffer(Buf::NULL);
        }
        if how.del {
            buf.set_b_p_bl(0);
        }
    }
    // NOTE: at this point "curbuf" may be invalid!

    // When closing curbuf for curwin, the is_curwin checks should have kept
    // autocommands from switching windows, unless they closed curwin.
    // Otherwise callers may leave the window open to a NULL buffer!
    debug_assert!(
        live_win.and_then(|wp| valid_win(wp.id())).is_none()
            || !is_curwin
            || win_id == current_win().map(Win::id),
        "closing curbuf for curwin leaves curwin current",
    );
    true
}

/// The `b_nwindows == 1` arm: fire `BufWinLeave`, and `BufHidden` when the
/// buffer is only becoming hidden.
///
/// `Err` means the caller must give up, E855 said -- either an autocommand
/// deleted the buffer, or (with `abort_if_last`) it made `win` the only
/// window.  `Ok` carries the buffer back, re-validated.
fn leave_last_window(
    mut buffer: Buf,
    bufref: BufRef,
    win: Option<Win>,
    how: &Disposition,
    abort_if_last: bool,
) -> Result<Buf, Failed> {
    // When the buffer becomes hidden, but is not unloaded, trigger BufHidden
    // after BufWinLeave.
    let events: &[_] = if how.unload {
        &[AutoEvent::BufWinLeave]
    } else {
        &[AutoEvent::BufWinLeave, AutoEvent::BufHidden]
    };
    for &event in events {
        buffer.set_b_locked(buffer.b_locked() + 1);
        buffer.set_b_locked_split(buffer.b_locked_split() + 1);
        let fired = if event == AutoEvent::BufWinLeave {
            fire_named_win(event, buffer, win)
        } else {
            fire_named(event, buffer)
        };
        if fired && !bufref.valid() {
            // Autocommands deleted the buffer.
            err(E_AUABORT);
            return Err(Failed);
        }
        // Only an autocommand could have deleted it, and none ran.
        buffer = bufref
            .get()
            .expect("no autocommand ran, so the buffer is still there");
        buffer.set_b_locked(buffer.b_locked() - 1);
        buffer.set_b_locked_split(buffer.b_locked_split() - 1);
        if abort_if_last && win.is_some_and(is_only_window) {
            // Autocommands made this the only window.
            err(E_AUABORT);
            return Err(Failed);
        }
    }
    Ok(buffer)
}

/// Go back to the window the caller started in, if an autocommand left us
/// somewhere else and it still exists.
///
/// Takes the *identity* rather than the window: the caller means "the window
/// I was in, if it is still there", and an id cannot be mistaken for a value
/// that may be dereferenced.
fn restore_curwin(was_curwin: bool, the_curwin: WinId, tabpage: TabPage) {
    if !was_curwin || Win::current_or_none().map(Win::id) == Some(the_curwin) {
        return;
    }
    let Some(wp) = valid_win(the_curwin) else {
        return;
    };
    block_autocmds_now();
    goto_win(tabpage, wp);
    unblock_autocmds_now();
}

/// The wipe arm: forget the buffer everywhere, unlink it from the buffer list
/// and free it.
fn unlink_and_free(buffer: Buf, clear_w_buf: Option<Win>) {
    if let Some(wp) = clear_w_buf {
        wp.set_w_buffer(Buf::NULL);
    }
    let fnum = Some(buffer.handle());
    for wp in tab_windows() {
        wp.forget_file(fnum);
    }
    buffer.edit().name.clear();
    match buffer.prev() {
        None => FIRSTBUF.set(buffer.b_next()),
        Some(prev) => prev.edit().b_next = buffer.b_next(),
    }
    match buffer.next() {
        None => LASTBUF.set(buffer.b_prev()),
        Some(next) => next.edit().b_prev = buffer.b_prev(),
    }
    free_buffer(buffer);
}

/// Make buffer not contain a file.
///
pub fn buf_clear_file(buffer: Buf) {
    buffer.set_line_count(LineNr::ONE);
    unchanged_now(buffer, true, true);
    buffer.set_b_p_eof(0);
    buffer.set_b_start_eof(0);
    buffer.set_b_p_eol(1);
    buffer.set_b_start_eol(1);
    buffer.set_b_p_bomb(0);
    buffer.set_b_start_bomb(0);
    // Every caller has closed the memline already (`buf_freeall`), so there
    // is no memfile left to drop here.
    debug_assert!(
        buffer.ml().ml_mfp.is_none(),
        "a buffer cleared with its memline open"
    );
    buffer.ml().ml_mfp = None;
    // Upstream's `ml_flags = ML_EMPTY` also dropped the ownership of the
    // cached line, without freeing it; the memfile it pointed into is gone
    // either way.
    buffer.ml().forget_line();
    buffer.ml().ml_flags = MlFlags::EMPTY; // empty buffer
}

/// Clear the current buffer's contents.
pub fn buf_clear() {
    let buf = Buf::current();
    let line_count = buf.line_count();
    free_extmarks(buf); // delete any extmarks
    mc_buf_free(buf); // the cursors died with their extmarks
    while !Buf::current().ml_flags().has(MlFlags::EMPTY) {
        delete_line(LineNr::ONE);
    }
    mark_lines_deleted(line_count.get()); // prepare for display
}

// ---------------------------------------------------------------------------
// Freeing what belongs to the file

/// Free everything allocated for a buffer that belongs to the *file*: the
/// memline, the undo tree, the folds and the syntax state.
///
/// `flags` is the `BFA_*` set: `BFA_DEL`/`BFA_WIPE` say which of
/// `BufDelete`/`BufWipeout` to fire alongside `BufUnload`, `BFA_KEEP_UNDO`
/// keeps the undo tree, and `BFA_IGNORE_ABORT` keeps going while
/// `aborting()`.
///
/// Careful: gets here with `curwin` NULL when exiting.
///
/// The answer is whether it got to the end: `false` when autocommands
/// deleted the buffer, aborted, or made it the current buffer.
pub fn buf_freeall(buffer: Buf, flags: c_int) -> bool {
    let is_curbuf = buffer.raw() == Buf::current_raw();
    let is_curwin = current_win().is_some_and(|wp| wp.w_buffer() == buffer);
    let the_curwin = Win::current().id();
    let the_curtab = TabPage::current();

    let Some(buf) = announce_unload(buffer, flags) else {
        return false;
    };
    buf.set_b_locked(buf.b_locked() - 1);
    buf.set_b_locked_split(buf.b_locked_split() - 1);

    // If the buffer was in curwin and the window has changed, go back to that
    // window, if it still exists.  This avoids that ":edit x" triggering a
    // "tabnext" BufUnload autocmd leaves a window behind without a buffer.
    restore_curwin(is_curwin, the_curwin, the_curtab);

    // autocmds may abort script processing
    if flags & BFA_IGNORE_ABORT == 0 && aborting_now() {
        return false;
    }

    // It's possible that autocommands change curbuf to the one being deleted.
    // This might cause curbuf to be deleted unexpectedly.  But in some cases
    // it's OK to delete the curbuf, because a new one is obtained anyway.
    // Therefore only return if curbuf changed to the deleted buffer.
    if buf.raw() == Buf::current_raw() && !is_curbuf {
        return false;
    }

    // If curbuf, stop Visual mode just before freeing, but after the
    // autocommands that may restart it (vim 9.2.0252).
    if buf.raw() == Buf::current_raw() && visual_active() {
        end_visual();
    }
    diff_forget(buf); // Can't use 'diff' for unloaded buffer.

    // Remove any ownsyntax, unless exiting.
    if let Some(wp) = current_win().filter(|wp| wp.w_buffer() == buf) {
        reset_syntax(wp);
    }

    // No folds in an empty buffer.
    for win in tab_windows() {
        if win.w_buffer() == buf {
            clear_window_folds(win);
        }
    }

    // Autocommands may have opened another terminal. Block them this time.
    if buf.terminal().is_some() {
        block_autocmds_now();
        buf_close_terminal(buf);
        unblock_autocmds_now();
    }

    let count = buf.line_count();
    close_memline(buf); // close and delete the memline/memfile
    buf.ml().ml_line_count = LineNr::ZERO; // no lines in buffer
    mc_buf_clear(buf); // the cursor positions died with the text

    // Ensure marks are adjusted for cleared buffer in case buffer not on
    // disk: if it is reloaded the buffer will be empty.
    if buf_is_nofilename(Some(buf)) && !EXITING.get() {
        forget_lines(buf, count.get());
    }

    if flags & BFA_KEEP_UNDO == 0 {
        // free the memory allocated for undo and reset all undo information
        free_undo(buf);
    }
    syntax_clear(buf.syntax()); // reset syntax info
    buf.edit().b_flags -= BufFlags::READERR; // a read error is no longer relevant
    true
}

/// The autocommand half of [`buf_freeall`]: `BufUnload`, then `BufDelete` and
/// `BufWipeout` if the flags ask for them.
///
/// The buffer is pinned across all three (`b_locked`), but an autocommand can
/// still delete it -- `None` says so, and the caller returns without
/// unpinning, as upstream does.
fn announce_unload(buffer: Buf, flags: c_int) -> Option<Buf> {
    // Make sure the buffer isn't closed by autocommands.
    buffer.set_b_locked(buffer.b_locked() + 1);
    buffer.set_b_locked_split(buffer.b_locked_split() + 1);

    let bufref = BufRef::of(buffer);

    if buffer.terminal().is_some() {
        buf_close_terminal(buffer);
    }
    detach_updates(buffer);

    let loaded = buffer.ml().ml_mfp.is_some();
    if loaded && fire_named(AutoEvent::BufUnload, buffer) && !bufref.valid() {
        // Autocommands deleted the buffer.
        return None;
    }
    let mut buf = bufref.get()?;
    if flags & BFA_DEL != 0
        && buf.b_p_bl() != 0
        && fire_named(AutoEvent::BufDelete, buf)
        && !bufref.valid()
    {
        // Autocommands may delete the buffer.
        return None;
    }
    buf = bufref.get()?;
    if flags & BFA_WIPE != 0 && fire_named(AutoEvent::BufWipeout, buf) && !bufref.valid() {
        // Autocommands may delete the buffer.
        return None;
    }
    bufref.get()
}

// ---------------------------------------------------------------------------
// Freeing the buffer itself

/// Free the buffer structure and everything belonging to the *buffer* rather
/// than to the file, which must have been freed already.
fn free_buffer(buffer: Buf) {
    // The allocation, out of the registry from here on. `buffer` is still the
    // address to work through; `owned` is only who gives the memory back.
    let owned = forget_handle(buffer);
    note_buffer_freed();
    free_buffer_stuff(buffer, BFF_CLEAR_WIN_INFO);
    let vars = buffer.read().b_bufvar.di_tv.dict_handle();
    let shared = vars.is_some_and(|dict| dict.refcount() > DO_NOT_FREE_CNT);
    if shared {
        rescue_changedtick(buffer);
    }
    release_vars(buffer);
    forget_autocmds(buffer);
    buffer.edit().additional_data = None;
    buffer.edit().b_prompt_text = None;
    buffer.edit().b_wininfo = Vec::new();
    free_callback(&mut buffer.edit().b_prompt_callback);
    free_callback(&mut buffer.edit().b_prompt_interrupt);
    buffer.edit().b_last_cursor.clear(0);
    buffer.edit().b_last_insert.clear(0);
    buffer.edit().b_last_change.clear(0);
    buffer.edit().b_prompt_start.clear(0);
    for mark in buffer.edit().b_namedm.iter_mut().take(NMARKS as usize) {
        mark.clear(0);
    }
    for i in 0..as_index(buffer.b_changelistlen()) {
        buffer.edit().b_changelist[i].clear(0);
    }
    if AUTOCMD_BUSY.get() {
        // Do not free the buffer structure while autocommands are executing,
        // it's still needed. Free it when autocmd_busy is reset.
        buffer.edit().b_namedm = [ZERO_FMARK; NMARKS as usize];
        buffer.edit().b_changelist = [ZERO_FMARK; 100];
        defer_free_buffer(owned);
    } else {
        // The free: `Buffer`'s destructor runs and the memory goes back.
        drop(owned);
        if Buf::current_raw() == buffer.raw() {
            leave_curbuf(); // make clear it's not to be used
        }
    }
}

/// Free the `b_wininfo` list for buffer `buffer`.
pub(crate) fn clear_wininfo(buffer: Buf) {
    for mut entry in buffer.edit().b_wininfo.drain(..) {
        free_wininfo(&mut entry);
    }
}

/// Free what `:bdel` and a wipe-out drop: the window memory, the local
/// options, the variables, the user commands, the extmarks and the mappings.
pub(crate) fn free_buffer_stuff(buffer: Buf, free_flags: c_int) {
    if free_flags & BFF_CLEAR_WIN_INFO != 0 {
        clear_wininfo(buffer); // including window-local options
        free_buf_options(buffer, true);
        buffer.edit().b_s.b_langp = Vec::new();
    }
    clear_buf_vars(buffer); // free all internal variables
    if free_flags & BFF_INIT_CHANGEDTICK != 0 {
        buf_init_changedtick(buffer);
    }
    free_user_commands(buffer); // clear local user commands
    free_extmarks(buffer); // delete any extmarks
    mc_buf_free(buffer); // the cursors died with their extmarks
    buffer.edit().b_conceal_providers = 0;
    clear_mappings(buffer, false); // clear local mappings
    clear_mappings(buffer, true); // clear local abbrevs
    {
        let mut edit = buffer.edit();
        edit.b_start_fenc = None;
        // The buffer-local directory goes when the buffer is freed or
        // reused for another file -- not on a re-edit, which only frees
        // the text (`buf_freeall`).
        edit.b_localdir = None;
        edit.b_prevdir = None;
    }

    free_update_callbacks(buffer);
}

/// Wipe out `buffer` outright, with autocommands blocked unless `aucmd` says the
/// caller is already inside one.
///
pub fn wipe_buffer(buffer: Buf, aucmd: bool) {
    if !aucmd {
        block_autocmds_now();
    }
    close_buffer(None, buffer, DOBUF_WIPE, false, true, false);
    if !aucmd {
        unblock_autocmds_now();
    }
}
