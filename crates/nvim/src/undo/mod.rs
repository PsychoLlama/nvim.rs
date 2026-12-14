//! Undo and redo: the tree of changes a buffer has been through.
//!
//! A change the user makes is recorded against an *undo header*, which
//! names the lines it is about to destroy; the headers form a tree, since
//! changing something after an undo forks a new branch rather than throwing
//! the old one away. [`store`] owns the headers and says how one names
//! another, [`tree`] frees them, [`apply`] walks the tree and swaps text
//! back, and [`file`]/[`read`]/[`write`] put the whole thing on disk.
//!
//! Original: `src/nvim/undo.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::autocmd::{block_autocmds, unblock_autocmds};
use crate::buffer::{buf_is_dontwrite, buf_is_empty, buf_is_prompt};
use crate::buffer_updates::{buf_updates_changedtick, buf_updates_unload};
use crate::change::{
    change_warning, changed, changed_bytes, changed_lines, file_ff_differs, unchanged,
};
use crate::cursor::{
    check_cursor, check_cursor_col, check_cursor_lnum, check_pos, coladvance, getviscol,
};
use crate::drawscreen::redraw_win_line;
use crate::eval::funcs::get_buf_arg;
use crate::eval::typval::{tv_dict_alloc, tv_dict_alloc_ret, tv_list_alloc};
use crate::ex_docmd::expr_map_locked;
use crate::ex_docmd::state::GLOBAL_BUSY;
use crate::ex_getln::{text_locked, text_locked_msg};
use crate::extmark::{EXTMARK_MOVE, EXTMARK_NOOP, EXTMARK_SPLICE, EXTMARK_UNDO};
use crate::extmark::{extmark_apply_undo, extmark_splice_cols};
use crate::fold::fold_open_cursor;
use crate::formatted;
use crate::global_cell::GlobalCell;
use crate::guard::{SANDBOX, TEXTLOCK};
use crate::input::beep_flush;
use crate::input::cmdatom::atom_origin_pos;
use crate::input::state::{GOT_INT, KEY_TYPED};
use crate::insert::beginline;
use crate::mark::NMARKS;
use crate::mark::defs::{FileMark, SavedMark};
use crate::mark::{mark_adjust, setpcmark};
use crate::mbyte::c_cluster_len;
use crate::memline::MlFlags;
use crate::memline::{ml_delete, resolve_symlink};
use crate::memory::XString;
use crate::message::{
    emsg, iemsg, internal_error, messaging, msg, msg_end, msg_ext_set_kind, msg_start, msg_str,
    msg_str_hl, verb_msg, verbose_enter, verbose_leave,
};
use crate::option::vars::{FDO_FLAGS, p_fs, p_ul, p_verbose};
use crate::options::OPT_FDO_FLAG_UNDO;
use crate::os::cshim::{gettext, ngettext};
use crate::os::fs::{os_free_acl, os_get_acl, os_remove, os_set_acl};
use crate::os::input::fast_breakcheck;
use crate::os::libc::tm;
use crate::os::libc::{int64_t, time_t};
use crate::os::time::{os_localtime_r, os_strftime, os_time, os_time_raw, tm_zeroed};
use crate::path::{concat_fnames, full_name_save, tail_index, vim_ispathsep};
use crate::pos::clearpos;
use crate::sha256::Sha256;
use crate::spell::spell_check_window;
use crate::state::virtual_active;
use crate::types::Failed;
use crate::types::{ColNr, ExArg, LineNr, OptInt, Pos};
use crate::undo::node::{UndoEntry, UndoHeader, UndoLink};
use crate::winlayer::Win;
use core::ffi::{c_int, c_uint, c_ulong};
use core::ptr;

/// Constants the transpiler copied in from the headers this module includes.
mod header {
    use super::c_int;

    pub(super) const EOF: c_int = -1;

    /// The `UndoHeader::flags` bits.
    pub(super) const UH_CHANGED: c_int = 1;
    pub(super) const UH_EMPTYBUF: c_int = 2;
    pub(super) const UH_RELOAD: c_int = 4;
}
use header::*;

mod apply;
mod bufinfo;
mod error;
mod eval;
mod file;
pub mod format;
pub mod node;
mod read;
pub mod store;
mod tree;
mod write;
pub(crate) use error::{Corruption, UndoError, UndoFileError};

use crate::winlayer::{Buf, buffers};
use tree::*;

pub(crate) use apply::u_forget_unchanged;
pub use apply::{u_redo, u_undo, u_undo_and_forget, undo_time};
pub(crate) use bufinfo::BufInfo;
pub use eval::{ex_undolist, f_undofile, f_undotree, u_force_get_undo_header};
pub use file::{u_compute_hash, u_get_undo_file_name};
pub use read::u_read_undo;
pub use tree::{u_blockfree, u_clearall, u_clearallandblockfree, u_clearline, u_undoline};
pub use write::u_write_undo;

pub(crate) static NO_U_SYNC: GlobalCell<c_int> = GlobalCell::new(0 as c_int);
pub(crate) static U_SYNC_ONCE: GlobalCell<c_int> = GlobalCell::new(0 as c_int);

/// The length of an undo file's buffer hash, in bytes: a SHA-256 digest.
pub const UNDO_HASH_SIZE: c_int = 32;

/// Says something about an undo file, quietly.
///
/// A read or write the editor decided on by itself (`automatic`) reports
/// only under `'verbose'`, and inside a `verbose_enter`/`verbose_leave` pair;
/// one the user asked for by name reports outright.
pub(crate) fn verbosely(automatic: bool, say: impl FnOnce()) {
    if automatic && p_verbose() <= 0 {
        return;
    }
    if automatic {
        verbose_enter();
    }
    say();
    if automatic {
        verbose_leave();
    }
}

pub const NO_LOCAL_UNDOLEVEL: c_int = -123456;
static U_NEWCOUNT: GlobalCell<c_int> = GlobalCell::new(0);
static U_OLDCOUNT: GlobalCell<c_int> = GlobalCell::new(0);
static UNDO_UNDOES: GlobalCell<bool> = GlobalCell::new(false);
static LASTMARK: GlobalCell<c_int> = GlobalCell::new(0);
/// Undo could not record the lines a change is about to touch, so the change
/// must not be made.
///
/// The `u_save*` family answers the anonymous [`Failed`]; this is the name
/// that failure has for a caller who was about to change the buffer, and the
/// domain error of whatever is being edited absorbs it in turn with a `From`
/// impl (see `ops::delete::NotDeleted`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UndoFailed;

impl From<Failed> for UndoFailed {
    fn from(_: Failed) -> Self {
        UndoFailed
    }
}

/// Saves the lines a change about to be made to the cursor's line would
/// destroy.
///
/// Safe: as [`u_save`], over the cursor's line.
pub fn u_save_cursor() -> Result<(), Failed> {
    let cur: LineNr = Win::current().cursor().lnum();
    u_save((cur - 1).max(LineNr::ZERO), cur + 1)
}

/// [`u_save_buf`] for the current buffer.
///
/// Safe: the only promise is that the editor exists; `u_save_buf` validates
/// the line range itself and answers `Err` when it is out of range.
pub fn u_save(top: LineNr, bot: LineNr) -> Result<(), Failed> {
    u_save_buf(Buf::current(), top, bot)
}

/// Saves the lines strictly between `top` and `bot` — the lines a change
/// about to be made would destroy.
///
/// Safe: the line range is validated here, and `Err` is the answer for one
/// that is out of range.
pub fn u_save_buf(buffer: Buf, top: LineNr, bot: LineNr) -> Result<(), Failed> {
    if top >= bot || bot > buffer.line_count() + 1 {
        return Err(Failed);
    }
    if top + 2 == bot {
        // A single line: `U` can put it back.
        u_saveline(buffer, top + 1);
    }
    u_savecommon(buffer, top, bot, LineNr::ZERO, false)
}

/// Saves the line a `:substitute` is about to replace.
///
/// Safe: as [`u_save`].
pub fn u_savesub(lnum: LineNr) -> Result<(), Failed> {
    u_savecommon(Buf::current(), lnum - 1, lnum + 1, lnum + 1, false)
}

/// Saves the position a `:substitute` is about to insert a line at.
///
/// Safe: as [`u_savesub`].
pub fn u_inssub(lnum: LineNr) -> Result<(), Failed> {
    u_savecommon(Buf::current(), lnum - 1, lnum, lnum + 1, false)
}

/// Saves the `nlines` lines from `lnum` that are about to be deleted.
///
/// Safe: as [`u_save`].
pub fn u_savedel(lnum: LineNr, nlines: i32) -> Result<(), Failed> {
    let whole_buffer = nlines == Buf::current().line_count().get();
    u_savecommon(
        Buf::current(),
        lnum - 1,
        lnum + nlines,
        if whole_buffer { LineNr::new(2) } else { lnum },
        false,
    )
}

/// Whether `buffer` may be changed at all, and why not when it may not.
///
/// Safe: a [`Buf`] carries the whole of the promise this needs.
pub(crate) fn undo_allowed(buffer: Buf) -> Result<(), UndoError> {
    if buffer.b_p_ma() == 0 {
        return Err(UndoError::NotModifiable);
    }
    if SANDBOX.get() != 0 {
        return Err(UndoError::Sandbox);
    }
    if TEXTLOCK.get() != 0 || expr_map_locked() {
        return Err(UndoError::Textlock);
    }
    Ok(())
}

/// `'undolevels'` for `buffer`: its own, or the global one when it has none.
///
/// Safe: a [`Buf`] carries the whole of the promise this needs.
fn get_undolevel(buffer: Buf) -> OptInt {
    let local = buffer.b_p_ul();
    if local == OptInt::from(NO_LOCAL_UNDOLEVEL) {
        return p_ul();
    }
    local
}

/// Drops the shada payload hanging off a buffer's named marks.
///
/// The undo header takes a copy of the marks. Upstream drops the payload
/// because its copy is shallow and two owners of one allocation is one too
/// many; the copy here is deep, but the payload goes all the same, so what
/// a ShaDa file is written with stays upstream's.
#[inline]
fn drop_named_mark_extras(fmarks: &mut [FileMark; NMARKS as usize]) {
    for mark in fmarks {
        mark.extra = None;
    }
}

/// Records the lines between `top` and `bot` so that a change about to be
/// made to them can be undone.
///
/// `newbot`, when it is not zero, is the line the change will leave below
/// the region; zero means work it out afterwards. `reload` is a change the
/// editor is making on the user's behalf (a file reload), which skips the
/// "may this buffer be changed" question and marks the header.
pub fn u_savecommon(
    buffer: Buf,
    top: LineNr,
    bot: LineNr,
    newbot: LineNr,
    reload: bool,
) -> Result<(), Failed> {
    let b = buffer;
    // Every change to every buffer comes through here, so this is where a
    // refusal is said.
    if !reload {
        undo_allowed(buffer).map_err(|err| {
            err.report();
            Failed
        })?;
        if ptr::eq(buffer.raw(), Buf::current_raw()) {
            change_warning(buffer, 0);
        }
        if bot > b.line_count() + 1 {
            UndoError::LineCountChanged.report();
            return Err(Failed);
        }
    }
    let size: i32 = bot - top - 1;
    if b.b_u_synced() {
        // A boundary: this change starts an undo header of its own.
        if !start_new_header(b) {
            return Ok(());
        }
    } else {
        if get_undolevel(buffer) < 0 {
            return Ok(());
        }
        if size == 1 && extend_last_entry(b, top, bot, newbot) {
            return Ok(());
        }
        u_getbot(buffer);
    }
    record_entry(b, top, size, bot, newbot, reload)
}

/// Starts a new undo header for the change about to be made, trimming the
/// tree back to `'undolevels'` first.
///
/// Answers whether there is a header now: undo turned off for this buffer
/// makes none, and the branch the cursor was on goes instead.
fn start_new_header(b: Buf) -> bool {
    b.set_b_new_change(true);

    // The sequence number is the header's name, so it has to be handed out
    // and the header handed to the store *before* anything can link to it.
    let fresh = if get_undolevel(b) >= 0 {
        // `.max(0)`: a sequence number is a header's name and 0 means "no
        // link", so it has to be positive. `b_u_seq_last` comes out of the
        // undo file unvalidated and a corrupt one can make it negative.
        b.set_b_u_seq_last(b.b_u_seq_last().max(0) + 1);
        let header = Box::new(UndoHeader {
            seq: b.b_u_seq_last(),
            ..Default::default()
        });
        Some(b.adopt_header(header)).filter(|link| link.is_some())
    } else {
        None
    };

    let mut old_curhead = b.b_u_curhead();
    if let Some(next) = b.header(old_curhead).map(|uh| uh.next) {
        // We were somewhere up the branch; the change forks from here.
        b.set_b_u_newhead(next);
        b.set_b_u_curhead(UndoLink::NONE);
    }
    // Every header freed here is one the tree still holds; `old_curhead` is
    // cleared for us if it goes.
    while OptInt::from(b.b_u_numhead()) > get_undolevel(b) {
        let oldest = b.b_u_oldhead();
        let Some(alt_next) = b.header(oldest).map(|uh| uh.alt_next) else {
            break;
        };
        if oldest == old_curhead {
            b.free_undo_branch(oldest, Some(&mut old_curhead));
        } else if alt_next.is_none() {
            b.free_undo_header(oldest, Some(&mut old_curhead));
        } else {
            // The far end of the oldest header's alternate chain.
            let far = b
                .header_chain(oldest, |uh| uh.alt_next)
                .last()
                .unwrap_or(oldest);
            b.free_undo_branch(far, Some(&mut old_curhead));
        }
    }

    let Some(link) = fresh else {
        // Undo is off for this buffer, so the branch we forked from has
        // nothing left to lead back to.
        if b.has_header(old_curhead) {
            b.free_undo_branch(old_curhead, None);
        }
        b.set_b_u_synced(false);
        return false;
    };

    let next = b.b_u_newhead();
    let mut alt_prev = UndoLink::NONE;
    if let Some(old_alt_prev) = b.header(old_curhead).map(|uh| uh.alt_prev) {
        // The new header joins the run of alternates in front of the one we
        // forked from.
        alt_prev = old_alt_prev;
        if let Some(mut before) = b.header_mut(alt_prev) {
            before.alt_next = link;
        }
        if let Some(mut old_cur) = b.header_mut(old_curhead) {
            old_cur.alt_prev = link;
        }
        if b.b_u_oldhead() == old_curhead {
            b.set_b_u_oldhead(link);
        }
    }
    if let Some(mut newhead) = b.header_mut(next) {
        newhead.prev = link;
    }
    let seq = b.b_u_seq_last();
    b.set_b_u_seq_cur(seq);
    let win = Win::current();
    let now = os_time_raw();
    // The position before the change: undo restores it.
    let cursor = atom_origin_pos(b);
    let cursor_vcol = if virtual_active(win)
        && win.cursor().coladd() > 0
        && b == win.buffer()
        && cursor == win.w_cursor()
    {
        getviscol()
    } else {
        ColNr::NONE
    };
    b.set_b_u_time_cur(now + 1);
    let flags = if b.b_changed() != 0 { UH_CHANGED } else { 0 }
        | if b.ml_flags().has(MlFlags::EMPTY) {
            UH_EMPTYBUF
        } else {
            0
        };
    drop_named_mark_extras(&mut b.edit().b_namedm);
    let named_marks = b.read().b_namedm.each_ref().map(SavedMark::of);
    let visual = b.b_visual();
    if let Some(mut uh) = b.header_mut(link) {
        uh.next = next;
        uh.alt_next = old_curhead;
        uh.alt_prev = alt_prev;
        uh.time = now;
        uh.cursor = cursor;
        uh.cursor_vcol = cursor_vcol;
        uh.cursor_after = Pos::NOWHERE;
        uh.flags = flags;
        uh.named_marks = named_marks;
        uh.visual = visual;
    }
    b.set_b_u_newhead(link);
    if b.b_u_oldhead().is_none() {
        b.set_b_u_oldhead(link);
    }
    b.set_b_u_numhead(b.b_u_numhead() + 1);
    true
}

/// Folds a one-line change into an entry the newest header already holds,
/// when it covers the same line. Answers whether it did.
///
/// Only the ten newest entries are looked at: this is a fast path for typing,
/// not a search.
fn extend_last_entry(b: Buf, top: LineNr, bot: LineNr, newbot: LineNr) -> bool {
    if !u_get_headentry(b) {
        return false;
    }
    let newhead = b.b_u_newhead();
    let line_count = b.line_count();
    let Some(uh) = b.header(newhead) else {
        return false;
    };
    let count = uh.entries.len();
    // Newest first: the end of the vector is the head of upstream's list.
    for (i, at) in (0..count).rev().take(10).enumerate() {
        let entry = &uh.entries[at];
        // The entry has to still describe the buffer as it stands.
        let stale = u_entry_resized(&uh, at, line_count);
        // ... and the line must not already be inside a multi-line entry.
        let covered =
            entry.size() > 1 && top >= entry.top && top + 2 <= entry.top + entry.size() + 1;
        if stale || covered {
            return false;
        }
        if entry.size() == 1 && entry.top == top {
            drop(uh);
            if i > 0 {
                // Move it to the front of the list, so the next change to
                // the same line finds it first.
                u_getbot(b);
                b.set_b_u_synced(false);
            }
            let Some(mut uh) = b.header_mut(newhead) else {
                return true;
            };
            let mut at = at;
            if i > 0 {
                let moved = uh.entries.remove(at);
                uh.entries.push(moved);
                let last = uh.entries.len() - 1;
                uh.getbot = uh.getbot.map(|g| match g {
                    g if g == at => last,
                    g if g > at => g - 1,
                    g => g,
                });
                at = last;
            }
            set_entry_bottom(&mut uh, at, line_count, bot, newbot);
            return true;
        }
    }
    false
}

/// Whether lines were added or deleted since entry `at` of the newest
/// header `uh` was saved; `line_count` is the buffer's.
pub(crate) fn u_entry_resized(uh: &UndoHeader, at: usize, line_count: LineNr) -> bool {
    let entry = &uh.entries[at];
    if uh.getbot == Some(at) {
        entry.lcount != line_count
    } else {
        let below = if entry.bot == LineNr::ZERO {
            line_count + 1
        } else {
            entry.bot
        };
        entry.top + entry.size() + 1 != below
    }
}

/// Records where the change leaves the bottom of entry `at`'s region: the
/// line the caller named, the "to the end of the buffer" sentinel, or a
/// promise to work it out in `u_getbot`. `line_count` is the buffer's.
fn set_entry_bottom(
    uh: &mut UndoHeader,
    at: usize,
    line_count: LineNr,
    bot: LineNr,
    newbot: LineNr,
) {
    let Some(entry) = uh.entries.get_mut(at) else {
        return;
    };
    if newbot != LineNr::ZERO {
        entry.bot = newbot;
    } else if bot > line_count {
        // The change reaches the end of the buffer, and `bot` is the
        // sentinel for that rather than a line number.
        entry.bot = LineNr::ZERO;
    } else {
        entry.lcount = line_count;
        uh.getbot = Some(at);
    }
}

/// Builds the entry that holds the saved lines and hangs it off the newest
/// header.
///
/// The lines are copied before the entry joins the header, so a CTRL-C
/// during the copy leaves the header as it was; upstream had already pointed
/// `uh_getbot_entry` at the entry it then freed.
fn record_entry(
    b: Buf,
    top: LineNr,
    size: i32,
    bot: LineNr,
    newbot: LineNr,
    reload: bool,
) -> Result<(), Failed> {
    let newhead = b.b_u_newhead();
    let mut lines = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
    for i in 0..size {
        fast_breakcheck();
        if GOT_INT.get() {
            return Err(Failed);
        }
        lines.push(line_copy(b, top + 1 + i));
    }
    let entry = UndoEntry {
        top,
        lines,
        ..Default::default()
    };
    let line_count = b.line_count();
    let mut uh = b
        .header_mut(newhead)
        .expect("the newest header is the one this change is recorded against");
    uh.entries.push(entry);
    if reload {
        uh.flags |= UH_RELOAD;
    }
    let at = uh.entries.len() - 1;
    set_entry_bottom(&mut uh, at, line_count, bot, newbot);
    drop(uh);
    b.set_b_u_synced(false);
    UNDO_UNDOES.set(false);
    Ok(())
}

/// When `tt` was, as a `room`-byte buffer would hold it: a clock time for
/// anything older than a hundred seconds, and "N seconds ago" for the rest.
/// Empty when the clock time does not fit, as `strftime` answers it.
pub(crate) fn undo_time_text(tt: time_t, room: usize) -> XString {
    // `tt` may come from an undo file, so any time at all.
    let age = os_time_raw().saturating_sub(tt);
    if age < 100 {
        let seconds = int64_t::from(age);
        // A time in the future (a clock that moved back, an undo file from
        // a skewed machine) is a negative age, which upstream's `unsigned
        // long` cast wraps into a plural.
        let count: c_ulong = seconds.cast_unsigned();
        let template = ngettext(c"%ld second ago", c"%ld seconds ago", count);
        return XString::from_vec(formatted!(room, template.to_bytes(), seconds));
    }
    let mut when: tm = tm_zeroed();
    os_localtime_r(tt, &mut when);
    let format = if age < 60 * 60 * 12 {
        c"%H:%M:%S"
    } else {
        c"%Y/%m/%d %H:%M:%S"
    };
    let text = os_strftime(format, &when);
    if text.len() >= room {
        return XString::new();
    }
    XString::from_vec(text)
}

/// Closes the current undo header, so that the next change starts a new one.
///
/// `force` overrides the `NO_U_SYNC` block that a mapping or a script sets
/// while it is running.
///
/// Safe: `CURBUF` is set from startup to exit.
pub fn u_sync(force: bool) {
    u_sync_buf(Buf::current(), force);
}

/// [`u_sync`] for any buffer, current or not: a change made to a buffer
/// that is not current still leaves it unsynced.
pub(crate) fn u_sync_buf(b: Buf, force: bool) {
    if b.b_u_synced() || (!force && NO_U_SYNC.get() > 0) {
        return;
    }
    if get_undolevel(b) < 0 {
        b.set_b_u_synced(true);
        return;
    }
    u_getbot(b);
    b.set_b_u_curhead(UndoLink::NONE);
}

/// `:undojoin` — fold the next change into the header the last one made.
pub fn ex_undojoin(_excmd: &mut ExArg) {
    let b = Buf::current();
    if b.b_u_newhead().is_none() {
        return;
    }
    if b.b_u_curhead().is_some() {
        emsg(gettext(c"E790: undojoin is not allowed after undo"));
        return;
    }
    if !b.b_u_synced() || get_undolevel(b) < 0 {
        return;
    }
    b.set_b_u_synced(false);
}

/// Marks the whole tree as describing an unchanged buffer, which is what
/// writing the file out makes true.
pub fn u_unchanged(buffer: Buf) {
    u_unch_branch(buffer, buffer.b_u_oldhead());
    buffer.set_b_did_warn(false);
}

/// Moves the newest header's cursor to the first line that actually differs
/// from what it saved, so that undoing lands where the change was.
pub fn u_find_first_changed() {
    let b = Buf::current();
    let newhead = b.b_u_newhead();
    if b.b_u_curhead().is_some() {
        return;
    }
    // The head of upstream's entry list: the newest entry.
    let Some(size) = b.header(newhead).and_then(|uh| {
        uh.entries
            .last()
            .filter(|entry| entry.top == LineNr::ZERO && entry.bot == LineNr::ZERO)
            .map(UndoEntry::size)
    }) else {
        // No entry, or not a whole-buffer one: nothing to line up against.
        return;
    };
    let mut lnum: LineNr = LineNr::ONE;
    let mut found = false;
    while lnum < b.line_count() && lnum <= LineNr::new(size) {
        let at = usize::try_from(lnum - 1).expect("the loop counts up from one");
        let mut lines = b.lines();
        // The line first: reading it fills the buffer's line cache, which
        // the header's read would refuse.
        let text = lines.line(lnum);
        let differs = b.header(newhead).is_some_and(|uh| {
            uh.entries
                .last()
                .is_some_and(|entry| *text != *entry.lines[at])
        });
        if differs {
            found = true;
            break;
        }
        lnum += 1;
    }
    if (found || b.line_count() != LineNr::new(size))
        && let Some(mut uh) = b.header_mut(newhead)
    {
        clearpos(&mut uh.cursor);
        uh.cursor.lnum = lnum;
    }
}

/// Numbers the change the buffer currently sits on as the Nth file write, so
/// that `:earlier 1f` can find it again.
pub fn u_update_save_nr(buffer: Buf) {
    let b = buffer;
    b.set_b_u_save_nr_last(b.b_u_save_nr_last() + 1);
    b.set_b_u_save_nr_cur(b.b_u_save_nr_last());
    let above = if b.has_header(b.b_u_curhead()) {
        b.header_link(b.b_u_curhead(), |uh| uh.next)
    } else {
        b.b_u_newhead()
    };
    let save_nr = b.b_u_save_nr_last();
    if let Some(mut uh) = b.header_mut(above) {
        uh.save_nr = save_nr;
    }
}

/// Whether `buffer` holds changes that writing it out would save.
///
/// Safe: a [`Buf`] carries the whole of the promise this needs.
pub fn buf_is_changed(buffer: Buf) -> bool {
    if buf_is_prompt(Some(buffer)) {
        return buffer.b_modified_was_set();
    }
    !buf_is_dontwrite(Some(buffer)) && (buffer.b_changed() != 0 || file_ff_differs(buffer, true))
}

/// Whether any buffer at all holds unsaved changes.
///
/// Safe: the buffer list is the editor's own and lives from startup to exit.
pub fn any_buf_is_changed() -> bool {
    buffers().any(buf_is_changed)
}

/// [`buf_is_changed`] for the current buffer.
///
/// Safe: as [`buf_is_changed`], over the current buffer.
pub fn curbuf_is_changed() -> bool {
    buf_is_changed(Buf::current())
}

#[cfg(all(test, not(miri)))]
mod tests {
    use super::*;

    /// A timestamp from the future is a negative age, said as such, not a
    /// panic.
    #[test]
    fn a_time_in_the_future_is_a_negative_age() {
        let text = undo_time_text(os_time_raw() + 50, 80);
        let text = String::from_utf8(text.to_vec()).expect("ASCII");
        assert!(
            text.ends_with(" seconds ago") && text.starts_with('-'),
            "{text}"
        );
        // And a room too small for the clock time leaves nothing.
        assert!(
            undo_time_text(0, 5).is_empty(),
            "too little room for the clock time"
        );
    }
}

/// Drop named mark `idx` from the pending undo snapshot: the user moved the
/// mark after the change was recorded, so undo must not put it back. The
/// mark is then left to `mark_adjust`, so undo shifts it with its text, like
/// other marks the change did not touch (upstream 37c670e682, #5754).
pub(crate) fn u_update_named_mark(b: Buf, idx: usize) {
    let link = if b.b_u_curhead().is_some() {
        b.b_u_curhead()
    } else {
        b.b_u_newhead()
    };
    if let Some(mut uh) = b.header_mut(link) {
        uh.named_marks[idx].mark.lnum = LineNr::ZERO;
    }
}
