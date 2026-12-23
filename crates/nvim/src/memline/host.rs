//! The editor as the memline's host: lending a buffer's memline to the
//! line store, and doing afterwards what the store asked for meanwhile.
//!
//! The store ([`::memline::MemLine`]) is told nothing of buffers. What it
//! has to say while it works -- a line is going in or out, the tree is
//! damaged -- it says to a [`BufHost`], which only takes notes: the memline
//! is lent for the length of the call, and a message can redraw, which
//! reads lines. [`BufHost::finish`] acts on the notes once the loan is
//! over: the buffer's previous line count, the deleted bytes its watchers
//! are owed, and the internal errors, in upstream's words.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use ::memline::{Action, Cached, Fault, Host, ReplaceError};

use super::lines::{DeletedCounts, book_deleted, deleted_counts};
use super::{LOWEST_MARKED, LineError, ML_DEL_MESSAGE, MlFlags, ml_replace_buf_text};
use crate::buffer_updates::has_callbacks;
use crate::cstr;
use crate::global_cell::GlobalCell;
use crate::memfile::BlockId;
use crate::message::state::NO_LINES_MSG;
use crate::message::{iemsg, set_keep_msg};
use crate::message_fmt::msg_cstr;
use crate::path::shortened;
use crate::siemsg;
use crate::statusline::trans_bufname;
use crate::types::LineNr;
use crate::winlayer::{Buf, MlRef};
use i18n::gettext;

/// Suppresses a second complaint about a line that cannot be read from the
/// redraw the first one triggers, which reads the same line.
static ML_GET_RECURSIVE: GlobalCell<bool> = GlobalCell::new(false);

/// What a buffer's memline said during one call into it.
pub(crate) struct BufHost {
    buffer: Buf,
    /// The damage found, in the order it was found.
    faults: Vec<Fault>,
    /// The line count before the first line went in or out.
    count_before: Option<LineNr>,
    /// What the deleted lines held.
    deleted: Option<DeletedCounts>,
}

impl BufHost {
    pub(crate) fn new(buffer: Buf) -> Self {
        BufHost {
            buffer,
            faults: Vec::new(),
            count_before: None,
            deleted: None,
        }
    }

    /// Add `text`, which is going, to what the watchers are owed.
    fn book(&mut self, text: &[u8]) {
        let Some(counts) = deleted_counts(self.buffer, text, text.len()) else {
            return;
        };
        match &mut self.deleted {
            Some(sum) => sum.merge(counts),
            None => self.deleted = Some(counts),
        }
    }

    /// Whether the memline said nothing: there is nothing to finish.
    #[inline]
    fn is_idle(&self) -> bool {
        self.faults.is_empty() && self.count_before.is_none() && self.deleted.is_none()
    }

    /// Act on what was said, the memline no longer lent. Answers whether a
    /// message went out, which may have redrawn and so read other lines.
    pub(crate) fn finish(self) -> bool {
        self.settle(true)
    }

    /// [`Self::finish`] without the messages.
    fn finish_quietly(self) {
        self.settle(false);
    }

    fn settle(self, loud: bool) -> bool {
        let buffer = self.buffer;
        // The first change records the count the buffer had.
        if let Some(count) = self.count_before
            && buffer.b_prev_line_count() == 0
        {
            buffer.set_b_prev_line_count(count.get());
        }
        book_deleted(buffer, self.deleted);
        if !loud {
            return false;
        }
        let mut said = false;
        for fault in self.faults {
            said |= report(buffer, fault);
        }
        said
    }
}

impl Host for BufHost {
    fn fault(&mut self, fault: Fault) {
        self.faults.push(fault);
    }

    fn appending(&mut self, after: LineNr, count: LineNr) {
        self.count_before.get_or_insert(count);
        if LOWEST_MARKED.get() != LineNr::ZERO && LOWEST_MARKED.get() > after {
            LOWEST_MARKED.set(after + 1);
        }
    }

    fn deleting(&mut self, lnum: LineNr) {
        note_deleting(lnum);
    }

    fn deleted(&mut self, text: &[u8], count: LineNr) {
        self.count_before.get_or_insert(count);
        self.book(text);
    }

    fn replacing(&mut self, text: &[u8]) {
        if !has_callbacks(self.buffer) {
            return;
        }
        self.book(text);
    }
}

/// Line `lnum` is asked to go: the lowest marked line moves up with it.
fn note_deleting(lnum: LineNr) {
    if LOWEST_MARKED.get() != LineNr::ZERO && LOWEST_MARKED.get() > lnum {
        LOWEST_MARKED.set(LOWEST_MARKED.get() - 1);
    }
}

/// Say what is wrong with `buffer`'s tree. Answers whether it was said: a
/// line that cannot be read is not complained about again from the redraw
/// the complaint causes.
fn report(buffer: Buf, fault: Fault) -> bool {
    match fault {
        Fault::InvalidLnum(lnum) => {
            if ML_GET_RECURSIVE.get() {
                return false;
            }
            ML_GET_RECURSIVE.set(true);
            siemsg!("E315: ml_get: Invalid lnum: {}", i64::from(lnum));
            ML_GET_RECURSIVE.set(false);
        }
        Fault::LineNotFound(lnum) => {
            if ML_GET_RECURSIVE.get() {
                return false;
            }
            ML_GET_RECURSIVE.set(true);
            let name = trans_bufname(buffer);
            // The missing space before "in buffer" is upstream's.
            let name = cstr::owned(&shortened(cstr::until_nul(&name), 1));
            let name = msg_cstr(&name);
            siemsg!(
                "E316: ml_get: Cannot find line {}in buffer {} {name}",
                i64::from(lnum),
                buffer.handle()
            );
            ML_GET_RECURSIVE.set(false);
        }
        Fault::PointerBlockId(1) => iemsg(gettext(c"E317: Pointer block id wrong")),
        Fault::PointerBlockId(2) => iemsg(gettext(c"E317: Pointer block id wrong 2")),
        Fault::PointerBlockId(3) => iemsg(gettext(c"E317: Pointer block id wrong 3")),
        Fault::PointerBlockId(_) => iemsg(gettext(c"E317: Pointer block id wrong 4")),
        Fault::TooManyBlocks => iemsg(gettext(c"E318: Updated too many blocks?")),
        Fault::CannotWriteLine(lnum) => siemsg!("E320: Cannot find line {}", i64::from(lnum)),
        Fault::PastTheEnd(by) => {
            siemsg!("E322: Line number out of range: {} past the end", by);
        }
        Fault::LineCountWrong(block) => siemsg!("E323: Line count wrong in block {}", block),
    }
    true
}

/// Lend `buffer`'s memline to `call` with a host to talk to, and finish the
/// host once the loan is over.
#[inline]
pub(crate) fn with_memline<T>(
    buffer: Buf,
    call: impl FnOnce(&mut super::state::MemLine, &mut BufHost) -> T,
) -> T {
    let mut host = BufHost::new(buffer);
    let mut held = buffer.ml();
    let out = call(&mut held, &mut host);
    drop(held);
    host.finish();
    out
}

/// Find the data block holding line `lnum` of `buffer`, locking it and
/// leaving the path from the root in the block stack
/// ([`::memline::MemLine::find_line`]).
pub(crate) fn ml_find_line(buffer: Buf, lnum: LineNr, action: Action) -> Option<BlockId> {
    with_memline(buffer, |ml, host| ml.find_line(lnum, action, host))
}

/// Unpack line `lnum` of `buffer` into the line cache: the line in the data
/// block holding it, or the replacement a pending `ml_replace` left.
///
/// `will_change` says the caller is about to write into the line, which
/// dirties the block and books the old text as deleted.
///
/// Never fails: the failure paths cache the `???` placeholder.
pub(crate) fn fetch_line(buffer: Buf, lnum: LineNr, will_change: bool) {
    let (mut held, cached) = fetch_line_held(buffer, lnum);
    if will_change && cached == Cached::Line {
        held.locked_has_moved();
        book_deleted_line(buffer, held);
    }
}

/// [`fetch_line`] for a read, answering the loan of the memline still
/// held: the caller lends the cached line out of it ([`Buf::lend_line`])
/// instead of asking the memline again -- a search and a `Lines` read do
/// this once per line.
#[inline]
pub(crate) fn fetch_line_lent<'a>(buffer: Buf, lnum: LineNr) -> MlRef<'a> {
    fetch_line_held(buffer, lnum).0
}

/// The fetch behind [`fetch_line`] and [`fetch_line_lent`], answered with
/// the loan still held. A line the cache or the locked block has -- a run
/// of reads through one block -- needs no host.
#[inline]
fn fetch_line_held<'a>(buffer: Buf, lnum: LineNr) -> (MlRef<'a>, Cached) {
    let mut held = buffer.ml();
    if let Some(cached) = held.fetch_in_reach(lnum) {
        return (held, cached);
    }
    fetch_line_by_walk(buffer, held, lnum)
}

/// [`fetch_line_held`] through the tree, which may have something to say.
#[cold]
#[inline(never)]
fn fetch_line_by_walk<'a>(buffer: Buf, mut held: MlRef<'a>, lnum: LineNr) -> (MlRef<'a>, Cached) {
    let mut host = BufHost::new(buffer);
    let cached = held.fetch(lnum, &mut host);
    if host.is_idle() {
        return (held, cached);
    }
    drop(held);
    if !host.finish() {
        // Nothing was said, so nothing was read: the cache is as it was.
        return (buffer.ml(), cached);
    }
    // A message went out, and the redraw it causes reads lines of its own:
    // fetch again, without saying it twice.
    let mut host = BufHost::new(buffer);
    let mut held = buffer.ml();
    let cached = held.fetch(lnum, &mut host);
    if host.is_idle() {
        return (held, cached);
    }
    drop(held);
    host.finish_quietly();
    (buffer.ml(), cached)
}

/// Book the cached line, which the caller is about to change, as deleted
/// text (`ml_add_deleted_len_buf`).
#[inline]
fn book_deleted_line(buffer: Buf, held: MlRef<'_>) {
    let text = buffer.lend_line(held, false);
    let counts = deleted_counts(buffer, &text, text.len());
    drop(text);
    book_deleted(buffer, counts);
}

/// Write the line `ml_replace` left in the line cache back into its data
/// block, and forget it.
pub(crate) fn ml_flush_line(buffer: Buf) {
    let ml = buffer.ml();
    let idle = ml.cached_lnum() == LineNr::ZERO || !ml.is_open();
    drop(ml);
    if idle {
        return; // nothing to do
    }
    with_memline(buffer, |ml, host| ml.flush_line(host));
}

/// Insert `line` as a new line just after `lnum` (or as line 1, if `lnum` is
/// 0). `line` holds the text and the NUL standing for its line break.
///
/// `flags` are [`ML_APPEND_MARK`](super::ML_APPEND_MARK) and
/// [`ML_APPEND_NEW`](super::ML_APPEND_NEW).
pub(crate) fn ml_append_int(
    buffer: Buf,
    lnum: LineNr,
    line: &[u8],
    flags: c_int,
) -> Result<(), LineError> {
    ml_append_held(buffer, buffer.ml(), lnum, line, flags)
}

/// [`ml_append_int`] with the memline already lent: a file read appends
/// every line through here on one loan.
#[inline]
pub(crate) fn ml_append_held(
    buffer: Buf,
    mut ml: MlRef<'_>,
    lnum: LineNr,
    line: &[u8],
    flags: c_int,
) -> Result<(), LineError> {
    let mut host = BufHost::new(buffer);
    let out = ml.append(lnum, line, flags, &mut host);
    drop(ml);
    host.finish();
    out
}

/// Delete line `lnum`.
///
/// `flags` is [`ML_DEL_MESSAGE`], which asks for "--No lines in buffer--" if
/// the buffer ends up empty.
pub(crate) fn ml_delete_int(buffer: Buf, lnum: LineNr, flags: c_int) -> Result<(), LineError> {
    // If the file becomes empty the last line is replaced by an empty one.
    if buffer.line_count() == LineNr::ONE {
        note_deleting(lnum);
        if flags & ML_DEL_MESSAGE != 0 {
            set_keep_msg(Some(gettext(NO_LINES_MSG)), 0);
        }
        let replaced = ml_replace_buf_text(buffer, LineNr::ONE, b"");
        buffer.set_ml_flags(buffer.ml_flags() | MlFlags::EMPTY);
        return replaced.map_err(LineError::from);
    }
    with_memline(buffer, |ml, host| ml.delete(lnum, host))
}

/// Put `lines` in the place of the `count` lines of `buffer` from `first` on
/// ([`::memline::MemLine::replace_lines`]). The watchers' deleted bytes are
/// booked; undo, marks and redraw are the caller's.
pub(crate) fn ml_replace_lines(
    buffer: Buf,
    first: LineNr,
    count: usize,
    lines: &[Vec<u8>],
) -> Result<(), ReplaceError> {
    with_memline(buffer, |ml, host| {
        ml.replace_lines(first, count, lines, host)
    })
}
