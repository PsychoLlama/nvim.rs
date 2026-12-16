//! A buffer's tree of changes, where the editor has a part in it: what is wrong
//! with it, throwing it away, and the line that `U` puts back.

#![forbid(unsafe_code)]

use super::*;
use crate::input::cmdatom::atom_did_global_op;
use crate::memline::ml_replace_buf_owned;
use crate::memory::XString;
use crate::narrow::len_as_int;
use crate::types::{ColNr, LineNr};
use crate::winlayer::{Buf, Win};
use ::undotree::{Fault, KeptLine};

/// Complains that the tree has come apart.
pub(crate) fn report_fault(fault: Fault) {
    iemsg(gettext(match fault {
        Fault::NoEdits => c"E439: Undo list corrupt",
        Fault::NoLine => c"E440: Undo line missing",
    }));
}

/// Works out where the last edit ends, and closes the newest change.
pub(crate) fn u_settle(buffer: Buf) {
    let line_count = buffer.line_count();
    // The tree goes back before the message, which may redraw.
    let settled = buffer.undo_mut().settle(line_count);
    settled.unwrap_or_else(report_fault);
}

/// Forgets every change the buffer went through, and the `U` line. The counters
/// stay.
pub fn u_clearall(buffer: Buf) {
    drop(buffer.undo_mut().take());
}

/// Remembers one line so `U` can put it back.
pub(crate) fn u_saveline(buffer: Buf, lnum: LineNr) {
    if lnum == buffer.undo().line.lnum || lnum < LineNr::ONE || lnum > buffer.line_count() {
        return;
    }
    let win = Win::current();
    let col = if win.w_buffer() == buffer && win.cursor().lnum() == lnum {
        win.cursor().col()
    } else {
        ColNr::ZERO
    };
    let text = Some(line_copy(buffer, lnum));
    buffer.undo_mut().line = KeptLine { lnum, col, text };
}

/// Forgets the line `U` would have put back.
pub fn u_clearline(buffer: Buf) {
    let mut undo = buffer.undo_mut();
    if undo.line.text.take().is_some() {
        undo.line.lnum = LineNr::ZERO;
    }
}

/// `U`: swap the current line against the one `u_saveline` kept.
pub fn u_undoline() {
    let buf = Buf::current();
    let lnum = buf.undo().line.lnum;
    if buf.undo().line.text.is_none() || lnum > buf.line_count() {
        beep_flush();
        return;
    }
    atom_did_global_op(); // Multicursor: `U` is a global operation.
    if u_savecommon(buf, lnum - 1, lnum + 1, LineNr::ZERO, false).is_err() {
        return;
    }
    let lnum = buf.undo().line.lnum;
    let Some(saved) = buf.undo_mut().line.text.take() else {
        return;
    };
    // What is in the buffer now becomes the line the next `U` puts back,
    // and the saved line goes in without a copy.
    let current = line_copy(buf, lnum);
    let (old_len, new_len) = (current.len(), saved.len());
    let _ = ml_replace_buf_owned(buf, lnum, saved);
    buf.undo_mut().line.text = Some(current);
    extmark_splice_cols(
        buf,
        (lnum - 1).get(),
        ColNr::ZERO,
        ColNr::new(len_as_int(old_len)),
        ColNr::new(len_as_int(new_len)),
        EXTMARK_UNDO,
    );
    changed_bytes(lnum, ColNr::ZERO);
    let win = Win::current();
    let KeptLine { lnum, col, .. } = buf.undo().line;
    if win.cursor().lnum() == lnum {
        buf.undo_mut().line.col = win.cursor().col();
    }
    win.cursor().set_col(col);
    win.cursor().set_lnum(lnum);
    check_cursor_col(win);
}

/// A fresh copy of line `lnum` of `buffer`.
pub(crate) fn line_copy(buffer: Buf, lnum: LineNr) -> XString {
    XString::from_bytes(&buffer.lines().line(lnum))
}
