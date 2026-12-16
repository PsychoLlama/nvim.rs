//! Walking the tree: `:undo`, `:redo`, `:earlier`/`:later`, and the
//! entry-swapping that actually changes the buffer.
//!
//! Three layers, and only the middle one touches text:
//!
//! - [`u_undo`], [`u_redo`] and [`undo_time`] have the tree choose *which*
//!   change to go over, one step along the branch or on the way to any state;
//! - [`u_undoredo`] ([`entry`]) applies one change, swapping every edit's
//!   saved lines with the buffer lines they cover so that applying the same
//!   change again moves back;
//! - [`u_undo_end`] reports what happened.
//!
//! The tree is looked up afresh at each step ([`Buf::undo`]).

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

    let mut undo = Buf::current().undo_mut();
    let forgotten = undo.current();
    let was_undone = undo.change(forgotten).is_some();
    if was_undone {
        undo.forget(forgotten); // The undone branch.
    }
    was_undone
}

/// Drop the newest edit when it changed nothing (a `u_save` not followed by an
/// edit), and the newest change with it when that was all. Undoing the edit
/// would only have put identical lines back.
pub(crate) fn u_forget_unchanged(buffer: Buf) {
    let line_count = buffer.line_count();
    let undo = buffer.undo();
    if undo.change(undo.current()).is_some() {
        return; // Not at a leaf.
    }
    let newest = undo.change(undo.newest());
    let Some((top, lines)) = newest.and_then(|change| {
        let edit = change.edits.last()?;
        // Lines were added or deleted: the edit has changes.
        (!change.is_resized(line_count)).then(|| (edit.top, edit.lines.clone()))
    }) else {
        return;
    };
    drop(undo);
    let mut buffer_lines = buffer.lines();
    for (i, saved) in lines.iter().enumerate() {
        let lnum = top + 1 + i32::try_from(i).expect("an edit's size fits a line number");
        if **saved != *buffer_lines.line(lnum) {
            return; // The lines differ from the buffer: it has changes.
        }
    }
    buffer.undo_mut().drop_last_edit();
}

/// Syncs a pending change before undoing it, and answers the count to use:
/// an unsynced buffer means we are inside a macro, where vi undoes exactly
/// one change however the command was counted. Twice in one macro and the
/// result stops being vi-compatible either way.
fn count_after_sync(count: c_int) -> c_int {
    if Buf::current().undo().is_closed() {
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
        // anything else: it may reload the file, and that changes the tree.
        change_warning(Buf::current(), 0);
        let buf = Buf::current();
        let is_undo = UNDO_UNDOES.get();
        let level = get_undolevel(buf);
        let is_step = if is_undo {
            buf.undo_mut().step_back(level > 0)
        } else {
            level > 0 && buf.undo().step_forward()
        };
        if !is_step {
            beep_flush();
            if first {
                let error = if is_undo {
                    UndoError::AtOldest
                } else {
                    UndoError::AtNewest
                };
                return error.report();
            }
            break;
        }
        u_undoredo(is_undo, do_buf_event);
        if !is_undo {
            buf.undo_mut().set_redone();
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

    // Which change's time and number to name. For ":undo N" an "after #N" message
    // reads better than a "before" one.
    let undo = buf.undo();
    let current = undo.change(undo.current());
    let above = undo.change(undo.above());
    let (target, did_undo) = if current.is_none() {
        (above, did_undo)
    } else if absolute && above.is_some() {
        (above, false)
    } else if did_undo {
        (current, true)
    } else {
        (above, false)
    };
    let target = target.map(|change| (change.number(), change.time));
    drop(undo);
    // Already the empty string when there is no change to date.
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
