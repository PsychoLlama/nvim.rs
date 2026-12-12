//! Walking the tree: `:undo`, `:redo`, `:earlier`/`:later`, and the
//! entry-swapping that actually changes the buffer.
//!
//! Three layers, and only the middle one touches text:
//!
//! - [`u_undo`], [`u_redo`] and [`undo_time`] choose *which* header to move
//!   to — one step along the current branch here, or, in [`time`], the header
//!   nearest a target sequence number, timestamp or file write anywhere in
//!   the tree;
//! - [`u_undoredo`] ([`entry`]) applies one header, swapping every entry's
//!   saved lines with the buffer lines they cover so that applying the same
//!   header again moves back;
//! - [`u_undo_end`] reports what happened.
//!
//! Every header is named by an [`UndoLink`] and reached through the buffer's
//! store ([`Buf::header`](crate::winlayer::Buf::header)), looked up afresh
//! at each step.

#![forbid(unsafe_code)]

mod entry;
mod time;

use super::*;
use crate::drawscreen::UPD_NOT_VALID;
use crate::input::cmdatom::atom_did_global_op;
use crate::memline::MlFlags;
use crate::memory::XString;
use crate::message_fmt::msg_cstr;
use crate::normal::{visual_active, with_visual_anchor};
use crate::option::defs::CpoFlag;
use crate::option::defs::ShmFlag;
use crate::option::{cpo_has, shortmess};
use crate::os::libc::int64_t;
use crate::smsg_keep;
use crate::undo::node::UndoLink;
use crate::undo::u_entry_resized;
use crate::winlayer::{Buf, windows};
use core::ffi::CStr;

pub(crate) use entry::u_undoredo;
pub use time::undo_time;

// ---------------------------------------------------------------------------
// One step: `u`, CTRL-R

/// `u` — undo, or, with `'cpoptions'` containing `u`, repeat the previous
/// undo-or-redo the other way, as the original vi did.
pub fn u_undo(count: c_int) {
    let count = count_after_sync(count);
    if cpo_has(CpoFlag::UNDO) {
        UNDO_UNDOES.set(!UNDO_UNDOES.get());
    } else {
        UNDO_UNDOES.set(true);
    }
    u_doit(count, false, true);
}

/// CTRL-R — redo, or, with `'cpoptions'` containing `u`, repeat the previous
/// undo-or-redo.
pub fn u_redo(count: c_int) {
    if !cpo_has(CpoFlag::UNDO) {
        UNDO_UNDOES.set(false);
    }
    u_doit(count, false, true);
}

/// Undo, then delete the branch that was undone, so that the change is gone
/// rather than reachable again with CTRL-R. Moves the cursor as a plain undo
/// would. Answers whether anything was undone.
pub fn u_undo_and_forget(count: c_int, do_buf_event: bool) -> bool {
    let count = count_after_sync(count);
    UNDO_UNDOES.set(true);
    u_doit(count, true, do_buf_event);

    let buf = Buf::current();
    let forgotten = buf.b_u_curhead();
    if !buf.has_header(forgotten) {
        return false; // nothing was undone
    }

    u_forget_header(buf, forgotten); // The undone branch.
    true
}

/// Forget header `link` and its branch (the changes above it). The
/// alternate branch it displaced takes its place as the redo branch; without
/// one the tree is at a leaf, with nothing to redo.
fn u_forget_header(buffer: Buf, link: UndoLink) {
    let Some((parent, alt, alt_prev, seq)) = buffer
        .header(link)
        .map(|uh| (uh.next, uh.alt_next, uh.alt_prev, uh.seq))
    else {
        return;
    };
    if let Some(mut uh) = buffer.header_mut(alt) {
        uh.alt_prev = alt_prev;
    }
    if let Some(mut uh) = buffer.header_mut(alt_prev) {
        uh.alt_next = alt;
    }
    if let Some(mut uh) = buffer.header_mut(parent) {
        uh.prev = alt;
    }
    if buffer.b_u_oldhead() == link {
        buffer.set_b_u_oldhead(alt);
    }
    // Detached: freeing the branch must not touch the alternate one.
    if let Some(mut uh) = buffer.header_mut(link) {
        uh.alt_next = UndoLink::NONE;
        uh.alt_prev = UndoLink::NONE;
    }
    // At the parent, with the alternate branch to redo.
    buffer.set_b_u_newhead(parent);
    buffer.set_b_u_curhead(alt);
    buffer.set_b_u_seq_cur(buffer.header(parent).map_or(0, |uh| uh.seq));
    if buffer.b_u_seq_last() == seq {
        buffer.set_b_u_seq_last(buffer.b_u_seq_last() - 1);
    }
    buffer.set_b_u_synced(true);
    buffer.free_undo_branch(link, None);
}

/// Prune the newest undo entry when it changed nothing (a `u_save` not
/// followed by an edit), and the newest header with it when no entry is
/// left, restoring the redo branch it displaced. Undoing the entry would
/// only have put identical lines back.
#[expect(
    dead_code,
    reason = "the multicursor insert commit drops an unchanged session's step"
)]
pub(crate) fn u_forget_unchanged(buffer: Buf) {
    let link = buffer.b_u_newhead();
    if buffer.has_header(buffer.b_u_curhead()) {
        return; // Not at a leaf.
    }
    let line_count = buffer.line_count();
    let Some((top, lines)) = buffer.header(link).and_then(|uh| {
        let at = uh.entries.len().checked_sub(1)?;
        // Lines were added or deleted: the entry has changes.
        if u_entry_resized(&uh, at, line_count) {
            return None;
        }
        let entry = &uh.entries[at];
        Some((entry.top, entry.lines.clone()))
    }) else {
        return;
    };
    let mut buffer_lines = buffer.lines();
    for (i, saved) in lines.iter().enumerate() {
        let lnum = top + 1 + i32::try_from(i).expect("an entry's size fits a line number");
        if **saved != *buffer_lines.line(lnum) {
            return; // The lines differ from the buffer: it has changes.
        }
    }
    let Some(mut uh) = buffer.header_mut(link) else {
        return;
    };
    let at = uh.entries.len() - 1;
    uh.entries.pop();
    if uh.getbot == Some(at) {
        uh.getbot = None;
    }
    let empty = uh.entries.is_empty();
    drop(uh);
    if empty {
        u_forget_header(buffer, link); // A state with no changes.
    }
}

/// Syncs a pending change before undoing it, and answers the count to use:
/// an unsynced buffer means we are inside a macro, where vi undoes exactly
/// one change however the command was counted. Twice in one macro and the
/// result stops being vi-compatible either way.
fn count_after_sync(count: c_int) -> c_int {
    if Buf::current().b_u_synced() {
        return count;
    }
    u_sync(true);
    1
}

/// Undoes or redoes — whichever `UNDO_UNDOES` says — `startcount` times.
pub(crate) fn u_doit(startcount: c_int, quiet: bool, do_buf_event: bool) {
    if let Err(err) = undo_allowed(Buf::current()) {
        err.report();
        return;
    }
    // Multicursor: undo and redo are global, not per cursor; they do not
    // cascade.
    atom_did_global_op();
    U_NEWCOUNT.set(0);
    let empty = Buf::current().ml_flags().has(MlFlags::EMPTY);
    U_OLDCOUNT.set(if empty { -1 } else { 0 });
    msg_ext_set_kind(c"undo");

    let mut count = startcount;
    let mut first = true;
    while count != 0 {
        count -= 1;
        // The change warning goes first so that FileChangedRO fires before
        // anything else: it may reload the file, and that moves
        // `b_u_curhead` and more.
        change_warning(Buf::current(), 0);
        let buf = Buf::current();
        if UNDO_UNDOES.get() {
            if buf.b_u_curhead().is_none() {
                let value = buf.b_u_newhead();
                buf.edit().b_u_curhead = value; // the first undo
            } else if get_undolevel(buf) > 0 {
                // Multi-level undo: on to the next one.
                buf.set_b_u_curhead(buf.header_link(buf.b_u_curhead(), |uh| uh.next));
            }
            if buf.b_u_numhead() == 0 || buf.b_u_curhead().is_none() {
                // Nothing to undo: park `b_u_curhead` at the end.
                buf.set_b_u_curhead(buf.b_u_oldhead());
                beep_flush();
                if first {
                    if !shortmess(ShmFlag::UNDO) {
                        msg(gettext(c"Already at oldest change"), 0);
                    }
                    return;
                }
                break;
            }
            u_undoredo(true, do_buf_event);
        } else {
            if buf.b_u_curhead().is_none() || get_undolevel(buf) <= 0 {
                beep_flush();
                if first {
                    if !shortmess(ShmFlag::UNDO) {
                        msg(gettext(c"Already at newest change"), 0);
                    }
                    return;
                }
                break;
            }
            u_undoredo(false, do_buf_event);
            // Advance for the next redo, and mark the end of the redoable
            // changes with `b_u_newhead`.
            if let Some(prev) = buf.header(buf.b_u_curhead()).map(|uh| uh.prev) {
                if prev.is_none() {
                    buf.set_b_u_newhead(buf.b_u_curhead());
                }
                buf.set_b_u_curhead(prev);
            }
        }
        first = false;
    }
    u_undo_end(UNDO_UNDOES.get(), false, quiet);
}

// ---------------------------------------------------------------------------
// Reporting

/// How much to report and the word for it: the number of lines gained or
/// lost, or — when the move left the line count alone — the number of
/// changes, which is a guess but better than nothing.
fn undo_report(oldcount: c_int, newcount: c_int) -> (c_int, &'static CStr) {
    match oldcount {
        -1 => (oldcount, c"more line"),
        n if n < 0 => (oldcount, c"more lines"),
        1 => (oldcount, c"line less"),
        n if n > 1 => (oldcount, c"fewer lines"),
        _ if newcount == 1 => (newcount, c"change"),
        _ => (newcount, c"changes"),
    }
}

/// Reports what a move through the tree did, and redraws what has to be.
pub(crate) fn u_undo_end(did_undo: bool, absolute: bool, quiet: bool) {
    if FDO_FLAGS.get() & OPT_FDO_FLAG_UNDO as c_uint != 0 && KEY_TYPED.get() {
        fold_open_cursor();
    }
    // No messages until :global has finished, and none while 'lazyredraw'
    // holds them back.
    if quiet || GLOBAL_BUSY.get() != 0 || !messaging() || shortmess(ShmFlag::UNDO) {
        return;
    }

    let buf = Buf::current();
    if buf.ml_flags().has(MlFlags::EMPTY) {
        U_NEWCOUNT.set(U_NEWCOUNT.get() - 1);
    }
    U_OLDCOUNT.set(U_OLDCOUNT.get() - U_NEWCOUNT.get());
    let (count, what) = undo_report(U_OLDCOUNT.get(), U_NEWCOUNT.get());
    U_OLDCOUNT.set(count);

    // Which header's timestamp and sequence number to name. For ":undo N" an
    // "after #N" message reads better than a "before" one.
    let current = buf.b_u_curhead();
    let above = buf.header_link(current, |uh| uh.next);
    let (target, did_undo) = if !buf.has_header(current) {
        (buf.b_u_newhead(), did_undo)
    } else if absolute && above.is_some() {
        (above, false)
    } else if did_undo {
        (current, true)
    } else {
        (above, did_undo)
    };
    let target = buf.header(target).map(|uh| (uh.seq, uh.time));
    // Already the empty string when there is no header to date.
    let when = target.map_or_else(XString::new, |(_, time)| undo_time_text(time, 80));

    // What is concealed may have changed, so every window on this buffer with
    // 'conceallevel' set has to be redrawn in full.
    for wp in windows() {
        if wp.buffer() == buf && wp.wo_cole() > 0 {
            wp.redraw_later(UPD_NOT_VALID);
        }
    }
    if visual_active() {
        with_visual_anchor(|visual| check_pos(buf, visual));
    }

    let amount = int64_t::from(count).abs();
    let what = gettext(what).to_string_lossy();
    let which = if did_undo { c"before" } else { c"after" };
    let side = gettext(which).to_string_lossy();
    let seq = target.map_or(0, |(seq, _)| int64_t::from(seq));
    let when = msg_cstr(when.as_cstr());
    smsg_keep!(0, "{amount} {what}; {side} #{seq}  {when}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_names_lines_when_the_count_changed_and_changes_otherwise() {
        assert_eq!(undo_report(-1, 0), (-1, c"more line"));
        assert_eq!(undo_report(-3, 0), (-3, c"more lines"));
        assert_eq!(undo_report(1, 0), (1, c"line less"));
        assert_eq!(undo_report(4, 0), (4, c"fewer lines"));
        assert_eq!(undo_report(0, 1), (1, c"change"));
        assert_eq!(undo_report(0, 3), (3, c"changes"));
    }
}
