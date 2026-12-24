//! Changing the text of a buffer and keeping its marks in step.
//!
//! [`write_line`] and [`replace_in_line`] change part of one line, and
//! [`write_lines`] whole rows of them. Each writes the text, moves the
//! extmarks and records for undo what happened to those; `on_bytes` hears of
//! the change last, when all of them agree. [`change_line`] and
//! [`change_in_line`] also do what follows an edit: redraw and `on_lines`.
//!
//! The lines themselves are the caller's to save for undo, before.

#![forbid(unsafe_code)]

use ::memline::ReplaceError;

use super::changed_bytes;
use crate::extmark::{CURBUF_SPLICE_PENDING, EXTMARK_UNDO, Extent, extmark_splice_cols, splice_at};
use crate::memline::{MlFlags, ml_replace_buf_owned, ml_replace_lines};
use crate::memory::XString;
use crate::types::{ColNr, Failed, LineNr};
use crate::winlayer::Buf;

/// Text that went out at one place, and what came in there. The rows count
/// from the text as the splices before this one left it.
#[derive(Debug)]
pub(crate) struct Splice {
    /// The line it starts on.
    pub(crate) lnum: LineNr,
    pub(crate) col: ColNr,
    pub(crate) old: Extent,
    pub(crate) new: Extent,
}

/// Put `lines`, each NUL-terminated, in the place of the `count` lines of
/// `buffer` from `first` on, and move the extmarks as `splices` say.
///
/// `move_marks` is for the marks that name lines
/// ([`mark_adjust`](crate::mark::mark_adjust), without extmarks). It runs with
/// the lines in place and before anyone hears of them.
///
/// The caller has saved the lines for undo, and still has to call
/// `changed_lines`. An error may have written some of the lines; no mark has
/// moved then.
pub(crate) fn write_lines(
    buffer: Buf,
    first: LineNr,
    count: usize,
    lines: &[Vec<u8>],
    splices: Vec<Splice>,
    move_marks: impl FnOnce(),
) -> Result<(), ReplaceError> {
    ml_replace_lines(buffer, first, count, lines)?;
    move_marks();
    splice_lines(buffer, splices);
    Ok(())
}

/// The extmarks' part of [`write_lines`], for an edit that got its text into
/// the buffer another way: all of it is there already, and the marks that name
/// lines have moved.
///
/// When no line is left the last splice also gets the empty line that stands
/// in, so that what the watchers hear adds up to the text there is.
pub(crate) fn splice_lines(buffer: Buf, mut splices: Vec<Splice>) {
    if buffer.ml_flags().has(MlFlags::EMPTY)
        && let Some(last) = splices.last_mut()
    {
        last.new.row += 1;
        last.new.byte += 1;
    }
    let added: i32 = splices.iter().map(|s| s.new.row - s.old.row).sum();
    let mut rows = buffer.line_count().get() - added;
    for splice in &splices {
        // The sign column counts the rows as they were before each splice.
        buffer.set_b_prev_line_count(rows);
        splice_at(buffer, splice.lnum, splice.col, splice.old, splice.new);
        rows += splice.new.row - splice.old.row;
    }
    buffer.set_b_prev_line_count(0);
    buffer.set_deleted_bytes2(0);
}

/// Put `line` in the place of line `lnum`, and move the extmarks along: the
/// two differ in the `old_len` bytes from column `at`, which are now `new_len`
/// bytes. Under [`Suppress::splice`](crate::guard::Suppress::splice) the marks
/// stay, for the caller to move.
///
/// The caller has saved the line for undo, and still has to call one of the
/// `changed_*` functions.
pub(crate) fn write_line(
    buffer: Buf,
    lnum: LineNr,
    line: XString,
    at: ColNr,
    old_len: usize,
    new_len: usize,
) -> Result<(), Failed> {
    ml_replace_buf_owned(buffer, lnum, line)?;
    if CURBUF_SPLICE_PENDING.get() == 0 {
        extmark_splice_cols(
            buffer,
            lnum.get() - 1,
            at,
            ColNr::from_index(old_len),
            ColNr::from_index(new_len),
            EXTMARK_UNDO,
        );
    }
    Ok(())
}

/// [`write_line`] on the current buffer, telling everyone who watches it
/// ([`changed_bytes`]).
pub(crate) fn change_line(
    lnum: LineNr,
    line: XString,
    at: ColNr,
    old_len: usize,
    new_len: usize,
) -> Result<(), Failed> {
    write_line(Buf::current(), lnum, line, at, old_len, new_len)?;
    changed_bytes(lnum, at);
    Ok(())
}

/// Replace the `old_len` bytes from column `at` of line `lnum` with `new`, and
/// move the extmarks along ([`write_line`]). Both are cut to what the line
/// holds.
pub(crate) fn replace_in_line(
    buffer: Buf,
    lnum: LineNr,
    at: ColNr,
    old_len: usize,
    new: &[u8],
) -> Result<(), Failed> {
    let (line, at, old_len) = {
        let mut lines = buffer.lines();
        let old = lines.line(lnum);
        let at = usize::try_from(at).unwrap_or(0).min(old.len());
        let old_len = old_len.min(old.len() - at);
        let mut line = XString::with_capacity(old.len() - old_len + new.len());
        line.push_bytes(&old[..at]);
        line.push_bytes(new);
        line.push_bytes(&old[at + old_len..]);
        drop(old);
        (line, at, old_len)
    };
    let at = ColNr::from_index(at);
    write_line(buffer, lnum, line, at, old_len, new.len())
}

/// [`replace_in_line`] on the current buffer, telling everyone who watches it
/// ([`changed_bytes`]).
pub(crate) fn change_in_line(
    lnum: LineNr,
    at: ColNr,
    old_len: usize,
    new: &[u8],
) -> Result<(), Failed> {
    replace_in_line(Buf::current(), lnum, at, old_len, new)?;
    changed_bytes(lnum, at);
    Ok(())
}
