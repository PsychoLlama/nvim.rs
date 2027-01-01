//! `:move` and `:copy` -- relocating a range of lines within the buffer.
//!
//! [`do_move`] is the harder one: it has to move the lines, then fix up every
//! mark, extmark and fold that pointed into either the source or the
//! destination, and it does that by adjusting the ranges rather than replaying
//! the move.  [`ex_copy`] is `:copy`/`:t`, which only ever appends.
//!
//! Original: `src/nvim/ex_cmds.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use super::CmdModFlags;
use super::LineCopy;
use super::say;
use crate::buffer_updates::buf_updates_send_changes;
use crate::change::{appended_lines_mark, changed_lines};
use crate::cursor::check_pos;
use crate::ex_docmd::cmdmod_has;
use crate::ex_docmd::state::GLOBAL_BUSY;
use crate::extmark::{BCount, EXTMARK_NOOP, EXTMARK_UNDO, extmark_move_region};
use crate::guard::Suppress;
use crate::mark::LineShift;
use crate::mark::mark_adjust_nofold;
use crate::memline::ML_DEL_MESSAGE;
use crate::memline::{ml_append_cstr, ml_delete_flags};
use crate::message::emsg;
use crate::message_fmt::report_msg;
use crate::normal::{visual_active, with_visual_anchor};
use crate::option::vars::p_report;
use crate::os::libc::int64_t;
use crate::types::ColNr;
use crate::types::{Failed, LineNr, OptInt};
use crate::undo::u_save;
use crate::winlayer::Buf;
use crate::winlayer::{Win, tab_windows};
use ::folds::Span;
use core::ffi::c_ulong;
use i18n::tr_plural;
use i18n::{gettext, ngettext};

/// `:move` -- move lines `line1`..`line2` to sit after line `dest`.
///
/// Answers `Err` for failure.
pub fn do_move(line1: LineNr, line2: LineNr, dest: LineNr) -> Result<(), Failed> {
    if dest >= line1 && dest < line2 {
        emsg(gettext(c"E134: Cannot move a range of lines into itself"));
        return Err(Failed);
    }

    // Do nothing if we are not actually moving any lines.  This will prevent
    // the 'modified' flag from being set without cause.  The cursor still
    // moves as if the lines had, to stay backwards compatible.
    if dest == line1 - 1 || dest == line2 {
        Win::current()
            .cursor()
            .set_lnum(last_moved_line(line1, line2, dest));
        return Ok(());
    }

    // Upstream's -1 for an offset it cannot answer goes into the
    // extmark arithmetic as it did there.
    let offset = |lnum| {
        Buf::current()
            .find_line_or_offset(lnum, None, true)
            .map_or(-1, |at| at as BCount)
    };
    let (start_byte, end_byte, dest_byte) = (offset(line1), offset(line2 + 1), offset(dest + 1));
    let extent_byte = end_byte - start_byte;
    let num_lines = line2 - line1 + 1;

    // First we copy the old text to its new location -- webb
    // Also copy the flag that ":global" command uses.
    u_save(dest, dest + 1)?;

    // How many lines the copies added before `line1`.
    let mut extra = 0;
    let mut copy = LineCopy::new();
    for l in line1.through(line2) {
        copy.fill_line(l + extra);
        let _ = ml_append_cstr(LineNr::new(dest + l.get() - line1), copy.as_cstr());
        if dest < line1 {
            extra += 1;
        }
    }

    // Now we must be careful adjusting our marks so that we don't overlap our
    // mark_adjust() calls.
    //
    // We adjust the marks within the old text so that they refer to the
    // last lines of the file (temporarily), because we know no other marks
    // will be set there since these line numbers did not exist until we added
    // our new lines.
    //
    // Then we adjust the marks on lines between the old and new text positions
    // (either forwards or backwards).
    //
    // And Finally we adjust the marks we put at the end of the file back to
    // their final destination at the new text position -- webb

    // The last line in the file now that the copies are in.
    let last_line = Buf::current().line_count();
    mark_adjust_nofold(
        LineShift::move_by(line1, line2, last_line - line2),
        EXTMARK_NOOP,
    );
    folds_frozen(|| {
        changed_lines(
            Buf::current(),
            last_line - num_lines + 1,
            ColNr::ZERO,
            last_line + 1,
            num_lines,
            false,
        );
    });

    let (line_off, byte_off) = if dest >= line2 {
        mark_adjust_nofold(
            LineShift::move_by(line2 + 1, dest, -num_lines),
            EXTMARK_NOOP,
        );
        move_folds_in_windows(line1, line2, dest);
        set_op_range(dest - num_lines + 1, dest);
        (-num_lines, -extent_byte)
    } else {
        mark_adjust_nofold(
            LineShift::move_by(dest + 1, line1 - 1, num_lines),
            EXTMARK_NOOP,
        );
        move_folds_in_windows(dest + 1, line1 - 1, line2);
        set_op_range(dest + 1, dest + num_lines);
        (0, 0)
    };

    mark_adjust_nofold(
        LineShift::move_by(
            last_line - num_lines + 1,
            last_line,
            -(last_line - dest - extra),
        ),
        EXTMARK_NOOP,
    );
    folds_frozen(|| {
        changed_lines(
            Buf::current(),
            last_line - num_lines + 1,
            ColNr::ZERO,
            last_line + 1,
            -extra,
            false,
        );
    });

    // Now we delete the original text -- webb
    u_save(line1 + extra - 1, line2 + extra + 1)?;
    for _ in line1.through(line2) {
        let _ = ml_delete_flags(line1 + extra, ML_DEL_MESSAGE);
    }

    if GLOBAL_BUSY.get() == 0 && OptInt::from(num_lines) > p_report() {
        let moved = ngettext(
            c"%ld line moved",
            c"%ld lines moved",
            c_ulong::from(num_lines.unsigned_abs()),
        );
        let _: bool = report_msg(0, || tr_plural!(moved, int64_t::from(num_lines)));
    }

    extmark_move_region(
        Buf::current(),
        (line1 - 1).get(),
        ColNr::ZERO,
        start_byte,
        line2 - line1 + 1,
        ColNr::ZERO,
        extent_byte,
        (dest + line_off).get(),
        ColNr::ZERO,
        dest_byte + byte_off,
        EXTMARK_UNDO,
    );

    // Leave the cursor on the last of the moved lines.
    Win::current()
        .cursor()
        .set_lnum(last_moved_line(line1, line2, dest));

    // Two events for one move, as `on_bytes` got: the lines leave, then come
    // back at their new place. The tick goes up between them.
    let count = int64_t::from(num_lines);
    buf_updates_send_changes(Buf::current(), line1, 0, count);
    if line1 < dest {
        let end = (dest + num_lines + 1).min(Buf::current().line_count() + 1);
        changed_lines(Buf::current(), line1, ColNr::ZERO, end, 0, false);
    } else {
        changed_lines(
            Buf::current(),
            dest + 1,
            ColNr::ZERO,
            line1 + num_lines,
            0,
            false,
        );
    }
    buf_updates_send_changes(Buf::current(), dest + line_off + 1, count, 0);

    Ok(())
}

/// Where `:move` leaves the cursor: on the last line it moved.
fn last_moved_line(line1: LineNr, line2: LineNr, dest: LineNr) -> LineNr {
    if dest >= line1 {
        dest
    } else {
        dest + (line2 - line1) + 1
    }
}

/// Run `f` with the fold update held off.
///
/// `:move` repairs the folds itself with `move_folds_in_windows`, so the
/// `changed_lines` calls that only shuffle line numbers past each other must
/// not have a fold update run over the half-moved buffer.
fn folds_frozen<R>(f: impl FnOnce() -> R) -> R {
    let _frozen = Suppress::fold_update();
    f()
}

/// Move the folds of `line1`..`line2` to `dest` in every window showing the
/// current buffer -- a window on another tab page holds folds of its own.
fn move_folds_in_windows(line1: LineNr, line2: LineNr, dest: LineNr) {
    let lines = Span {
        first: line1,
        last: line2,
    };
    for win in tab_windows() {
        if win.w_buffer().is_current() {
            win.with_folds(|folds| folds.move_lines(lines, dest));
        }
    }
}

/// Set the `'[` and `']` marks around what the command touched, unless
/// `:lockmarks` asked for them to be left alone.
pub(super) fn set_op_range(start: LineNr, end: LineNr) {
    if cmdmod_has(CmdModFlags::LOCKMARKS) {
        return;
    }
    Buf::current().edit().b_op_start.lnum = start;
    Buf::current().edit().b_op_start.col = ColNr::ZERO;
    Buf::current().edit().b_op_end.lnum = end;
    Buf::current().edit().b_op_end.col = ColNr::ZERO;
}

/// `:copy` and `:t` -- copy lines `line1`..`line2` to below line `n`.
pub fn ex_copy(mut line1: LineNr, mut line2: LineNr, n: LineNr) {
    let count = line2 - line1 + 1;
    set_op_range(n + 1, n + count);

    // There are three situations:
    //   1. destination is above line1
    //   2. destination is between line1 and line2
    //   3. destination is below line2
    //
    // n = destination (when starting)
    // curwin->w_cursor.lnum = destination (while copying)
    // line1 = start of source (while copying)
    // line2 = end of source (while copying)
    if u_save(n, n + 1).is_err() {
        return;
    }

    Win::current().cursor().set_lnum(n);
    let mut copy = LineCopy::new();
    while line1 <= line2 {
        // Need to make a copy because the line will be unlocked within
        // `ml_append`.
        copy.fill_line(line1);
        let at = Win::current().cursor().lnum();
        let _ = ml_append_cstr(at, copy.as_cstr());
        let cursor = Win::current().cursor();

        // Situation 2: skip the lines already copied.
        if line1 == n {
            line1 = cursor.lnum();
        }
        line1 += 1;
        if cursor.lnum() < line1 {
            line1 += 1;
        }
        if cursor.lnum() < line2 {
            line2 += 1;
        }
        cursor.set_lnum(cursor.lnum() + 1);
    }

    appended_lines_mark(n, count);
    if visual_active() {
        with_visual_anchor(|anchor| check_pos(Buf::current(), anchor));
    }
    say::more(count);
}
