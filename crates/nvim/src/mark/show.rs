//! `:marks` and `:delmarks`, and the row layout `:jumps` and `:changes`
//! share.
//!
//! `:marks` itself is Lua (`vim._core.marks`), which lists what
//! `getmarklist()` answers.

#![forbid(unsafe_code)]

use crate::buffer::{buflist_nr2name, find_buf};
use crate::charset::ptr2cells_at;
use crate::lua::executor::nlua_call_excmd;
use crate::mbyte::{c_cells_at, c_cluster_len};
use crate::memory::XString;
use crate::message::emsg;
use crate::message::{E_ARGREQ, E_INVARG};
use crate::message_fmt::msg_bytes;
use crate::os::cshim::gettext;
use crate::os::time::os_time;
use crate::semsg;
use crate::types::{ExArg, Timestamp};
use crate::ui::state::COLUMNS;
use crate::winlayer::Buf;
use core::ffi::{c_char, c_int};

use super::store::{UNSET_POS, mark_name, nth_name, slot};
use super::*;

/// `:marks [arg]`: list the marks (those named in `arg`), or the extmarks
/// of namespace `arg`. The body is Lua (`vim._core.marks`).
pub fn ex_marks(excmd: &mut ExArg) {
    let _ = nlua_call_excmd(c"vim._core.marks", c"ex_marks", excmd, None);
}

/// The numbers at the start of a `:marks`, `:jumps` or `:changes` row, laid
/// out as upstream's `snprintf` into `IObuff` lays them -- by hand, in a
/// stack buffer: the crate's `printf` makes two passes, which cost a
/// `:marks` loop twice what the listing itself does.
#[derive(Debug)]
pub(super) struct Row {
    bytes: [u8; 48],
    len: usize,
}

impl Row {
    pub(super) fn new() -> Row {
        Row {
            bytes: [0; 48],
            len: 0,
        }
    }

    pub(super) fn push(&mut self, byte: u8) {
        if let Some(at) = self.bytes.get_mut(self.len) {
            *at = byte;
            self.len += 1;
        }
    }

    /// `%<width>d` of `n`.
    pub(super) fn number(&mut self, n: c_int, width: usize) {
        let mut digits = [0u8; 11];
        let mut at = digits.len();
        let mut rest = n.unsigned_abs();
        loop {
            at -= 1;
            digits[at] = b'0' + u8::try_from(rest % 10).unwrap_or(0);
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        if n < 0 {
            at -= 1;
            digits[at] = b'-';
        }
        for _ in digits.len() - at..width {
            self.push(b' ');
        }
        for &digit in &digits[at..] {
            self.push(digit);
        }
    }

    pub(super) fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// `:delmarks[!] [marks]`
pub fn ex_delmarks(excmd: &mut ExArg) {
    // A copy, which the messages below quote from.
    let names = excmd.line.arg().to_vec();
    let forceit = excmd.forceit;
    let mut buf = Buf::current();
    let empty = names.is_empty();

    if empty && forceit {
        delmarks_all(buf);
        return;
    }
    if forceit {
        // `:delmarks!` takes no argument at all; naming one is E474 rather
        // than "clear these, forcefully".
        emsg(gettext(E_INVARG));
        return;
    }
    if empty {
        emsg(gettext(E_ARGREQ));
        return;
    }

    let timestamp = os_time();
    // The MarkSet payload's position, shared by every announcement here: a
    // deletion reports the mark at line 0, not where it used to be.
    let gone = UNSET_POS;

    let mut i = 0;
    while i < names.len() {
        let here = names[i];
        // Where the message points: the rest of the argument from here, which
        // is what upstream's `%s` prints.
        let rest = msg_bytes(&names[i..]);
        let lower = here.is_ascii_lowercase();
        let digit = here.is_ascii_digit();
        let upper = here.is_ascii_uppercase();
        if !(lower || digit || upper) {
            if !delmarks_one(&mut buf, here, timestamp) {
                semsg!("E475: Invalid argument: {rest}");
                return;
            }
            i += 1;
            continue;
        }
        // A range `x-y`: both ends must be in the same class, and the second
        // must not come before the first. The `-` form looks two bytes
        // ahead, which over a slice is a bounds check.
        let from = here;
        let to = if names.get(i + 1) == Some(&b'-') {
            let end = names.get(i + 2).copied().unwrap_or(0);
            let same_class = if lower {
                end.is_ascii_lowercase()
            } else if digit {
                end.is_ascii_digit()
            } else {
                end.is_ascii_uppercase()
            };
            if !same_class || end < from {
                semsg!("E475: Invalid argument: {rest}");
                return;
            }
            i += 2;
            end
        } else {
            from
        };
        for c in from..=to {
            if lower {
                let at = usize::from(c - b'a');
                if buf.read().b_namedm[at].is_set() {
                    do_markset_autocmd(mark_name(c), gone, buf);
                }
                // Only the line and the timestamp are cleared, not the whole
                // record: `:delmarks a` is not `clear_fmark`, and the shada
                // writer wants the stamp to say when.
                let mark = &mut buf.edit().b_namedm[at];
                mark.mark.lnum = LineNr::ZERO;
                mark.timestamp = timestamp;
            } else {
                // The fourth and fifth writings of the `NAMEDFM` index
                // formula; see `lookup::mark_global_index`.
                let n = if digit {
                    usize::from(c - b'0') + slot(NMARKS)
                } else {
                    usize::from(c - b'A')
                };
                let fnum = NAMEDFM.with(|table| {
                    let mark = &table[n].fmark;
                    mark.is_set().then_some(mark.fnum())
                });
                if let Some(fnum) = fnum {
                    // The event is announced against the mark's OWN buffer
                    // where it still exists, so an autocommand sees the file
                    // the mark was in.
                    let owner = find_buf(fnum).unwrap_or(buf);
                    do_markset_autocmd(mark_name(c), gone, owner);
                }
                NAMEDFM.with_mut(|table| {
                    let slot = &mut table[n];
                    slot.fmark.mark.lnum = LineNr::ZERO;
                    slot.fmark.set_fnum(None);
                    slot.fmark.timestamp = timestamp;
                    slot.fname = None;
                });
            }
        }
        i += 1;
    }
}

/// `:delmarks!` — every buffer-local mark, plus the tick family.
fn delmarks_all(buffer: Buf) {
    // Announced before the clearing, so an autocommand can still read the
    // buffer the mark was in. `'<`/`'>` are NOT announced and not cleared:
    // `clrallmarks` leaves the Visual range alone.
    for i in 0..NMARKS {
        if buffer.read().b_namedm[slot(i)].is_set() {
            do_markset_autocmd(mark_name(nth_name(b'a', i)), UNSET_POS, buffer);
        }
    }
    // Asked before the loop: the autocommands run with the buffer unlent.
    let marks = [
        ('"', buffer.read().b_last_cursor.is_set()),
        ('^', buffer.read().b_last_insert.is_set()),
        ('.', buffer.read().b_last_change.is_set()),
        ('[', buffer.b_op_start().lnum != LineNr::ZERO),
        (']', buffer.b_op_end().lnum != LineNr::ZERO),
    ];
    for (name, set) in marks {
        if set {
            do_markset_autocmd(name as c_char, UNSET_POS, buffer);
        }
    }
    clrallmarks(buffer, os_time());
}

/// One non-alphanumeric `:delmarks` name. `false` means the name is not a
/// mark at all, which is E474 in the caller.
fn delmarks_one(buffer: &mut Buf, name: u8, timestamp: Timestamp) -> bool {
    // `:` and a space are accepted and do nothing: the prompt mark is not the
    // user's to delete, and a space is how `:delmarks a b` separates names.
    let lnum = match name {
        b'"' => buffer.read().b_last_cursor.mark.lnum,
        b'^' => buffer.read().b_last_insert.mark.lnum,
        b'.' => buffer.read().b_last_change.mark.lnum,
        b'[' => buffer.b_op_start().lnum,
        b']' => buffer.b_op_end().lnum,
        b'<' => buffer.b_visual().vi_start.lnum,
        b'>' => buffer.b_visual().vi_end.lnum,
        b':' | b' ' => return true,
        _ => return false,
    };
    if lnum != LineNr::ZERO {
        do_markset_autocmd(mark_name(name), UNSET_POS, *buffer);
    }
    // The three fmark stores are released; the four positions are only
    // invalidated, because they own nothing.
    match name {
        b'"' => buffer.edit().b_last_cursor.clear(timestamp),
        b'^' => buffer.edit().b_last_insert.clear(timestamp),
        b'.' => buffer.edit().b_last_change.clear(timestamp),
        b'[' => buffer.edit().b_op_start.lnum = LineNr::ZERO,
        b']' => buffer.edit().b_op_end.lnum = LineNr::ZERO,
        b'<' => buffer.edit().b_visual.vi_start.lnum = LineNr::ZERO,
        _ => buffer.edit().b_visual.vi_end.lnum = LineNr::ZERO,
    }
    true
}

/// Return the line at mark "mp".  Truncate to fit in window.
pub(super) fn mark_line(pos: Pos, lead_len: c_int) -> XString {
    let buf = Buf::current();
    if pos.lnum == LineNr::ZERO || pos.lnum > buf.line_count() {
        return XString::from_cstr(c"-invalid-");
    }
    debug_assert!(COLUMNS.get() >= 0, "Columns >= 0");
    let mut lines = buf.lines();
    let line = lines.line(pos.lnum);
    let start = line
        .iter()
        .position(|&b| b != b' ' && b != b'\t')
        .unwrap_or(line.len());
    // Five bytes per column is the widest a displayed cell can be, so the
    // copy can never be shorter than what the truncation below keeps.
    let room = usize::try_from(COLUMNS.get()).unwrap_or(0) * 5;
    let s = &line[start..line.len().min(start + room)];
    // Truncate to the screen width, measured in CELLS rather than bytes so a
    // multi-byte or double-width character is not cut in half.
    let mut at = 0;
    let mut len: c_int = 0;
    while at < s.len() {
        let rest = &s[at..];
        len += if rest[0] >= 0x80 {
            c_cells_at(rest)
        } else {
            ptr2cells_at(rest)
        };
        if len >= COLUMNS.get() - lead_len {
            break;
        }
        at += c_cluster_len(rest).max(1);
    }
    let out = XString::from_bytes(&s[..at.min(s.len())]);
    drop(line);
    out
}

/// The name of the file a filemark is in — or, when it is in the current
/// buffer, the text at the mark. `None` when its buffer is gone.
pub fn fm_getname(fm: &FileMark, lead_len: c_int) -> Option<XString> {
    if fm.fnum() == Some(Buf::current().handle()) {
        return Some(mark_line(fm.mark, lead_len));
    }
    buflist_nr2name(fm.fnum(), 0, 1)
}

#[cfg(test)]
mod tests {
    use super::Row;

    fn row(fill: impl FnOnce(&mut Row)) -> String {
        let mut row = Row::new();
        fill(&mut row);
        String::from_utf8(row.bytes().to_vec()).unwrap()
    }

    /// What `%6d`, `%2d` and friends print: right-aligned, the sign counted,
    /// never cut when the number is wider than the field.
    #[test]
    fn numbers_are_laid_out_as_printf_pads_them() {
        assert_eq!(row(|r| r.number(42, 6)), "    42");
        assert_eq!(row(|r| r.number(0, 4)), "   0");
        assert_eq!(row(|r| r.number(-7, 4)), "  -7");
        assert_eq!(row(|r| r.number(1_234_567, 2)), "1234567");
        assert_eq!(row(|r| r.number(i32::MIN, 1)), "-2147483648");
    }

    #[test]
    fn a_full_row_stops_at_its_buffer() {
        let text = row(|r| {
            for _ in 0..10 {
                r.number(1_000_000, 6);
            }
        });
        assert_eq!(text.len(), 48);
    }
}
