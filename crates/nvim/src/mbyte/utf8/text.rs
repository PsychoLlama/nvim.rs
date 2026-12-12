//! Display widths, written once over the kinds of text a caller can hold
//! (`unicode::text::Text`: a slice, or the bytes of a C string).
//!
//! The readers that only decode -- lengths, codepoints, cluster boundaries --
//! are the `unicode` crate's. These are the ones that need the editor: how
//! many screen cells a character takes is 'isprint', `setcellwidths()`,
//! 'ambiwidth' and 'emoji' on top of what Unicode says.

#![forbid(unsafe_code)]

use crate::arabic::arabic_combine;
use crate::charset::char2cells;
use crate::mbyte::Codepoint;
use crate::mbyte::{emoji_widens, prop_is_emojilike, utf_char2cells};
use unicode::text::{
    Prefix, Text, VS16, announced, char_at_in, char_info_in, char_len_in, cluster_len_in,
    cut_short, next_cluster_in, promised_len_in, sequence_value_in,
};
use unicode::utf8proc::utf8proc_get_property;

/// How many cells the character at `i` occupies. Where the text ends that is
/// 1: nothing to print still occupies the cell the cursor sits in.
#[inline(always)]
pub(super) fn cells_in<T: Text>(t: T, i: usize) -> i32 {
    let first = t.byte(i);
    if first < 0x80 {
        return 1;
    }
    let len = announced(t, i);
    let c = if cut_short(t, i) {
        -1
    } else {
        sequence_value_in(t, i, len)
    };
    // An illegal byte, an incomplete sequence, or an overlong encoding of
    // NUL: all displayed as <xx>.
    if c <= 0 {
        return 4;
    }
    // An ASCII answer from a multibyte lead byte means an overlong sequence,
    // which is displayed the way that ASCII character is.
    if c < 0x80 {
        return char2cells(Codepoint::new(c));
    }
    let cells = utf_char2cells(Codepoint::new(c));
    if cells == 1 && emoji_widens(Codepoint::new(c)) && char_at_in(t, i + len).get() == VS16 {
        return 2;
    }
    cells
}

/// The total width of the text from `i` to its end.
#[inline]
pub(super) fn string_cells_in<T: Text>(t: T, mut i: usize) -> usize {
    let mut cells = 0;
    while !t.ends_at(i) {
        // A width is never negative, and a cluster is never empty here.
        cells += cells_in(t, i).unsigned_abs() as usize;
        i += cluster_len_in(t, i, arabic_combine);
    }
    cells
}

/// `strwidth()`'s count of the text from `i` to its end: a cluster's cells,
/// but one cell for an ASCII byte (a Tab or a control character included)
/// and for a byte that is not UTF-8. Walks clusters as drawing does, so an
/// undecodable byte breaks the cluster before it.
#[inline]
pub(super) fn strwidth_in<T: Text>(t: T, mut i: usize) -> usize {
    let mut cells = 0;
    let mut info = char_info_in(t, i);
    while !t.ends_at(i) {
        cells += if info.value < 0x80 {
            1
        } else {
            // A width is never negative.
            cells_in(t, i).unsigned_abs() as usize
        };
        (i, info) = next_cluster_in(t, i, info, arabic_combine);
    }
    cells
}

/// Might the character at `i` be drawn at a width the grid did not predict?
/// An ambiguous-width character answers whatever `'ambiwidth'` says, an
/// emoji whatever `'emoji'` says, and a VS-16 after any character turns it
/// into an emoji.
#[inline]
pub(super) fn ambiguous_width_in<T: Text>(t: T, i: usize) -> bool {
    // Nothing to print, or a lone ASCII character: neither can move.
    if t.ends_at(i) || t.ends_at(i + 1) {
        return false;
    }
    let info = char_info_in(t, i);
    if info.value >= 0x80 {
        let prop = utf8proc_get_property(info.value);
        if prop.ambiguous_width || prop_is_emojilike(prop) {
            return true;
        }
    }
    // VS-16, compared a byte at a time: the first byte that differs stops
    // the comparison, and a NUL differs from all three.
    let after = i + usize::try_from(info.len).expect("a length is positive");
    b"\xef\xb8\x8f"
        .iter()
        .enumerate()
        .all(|(k, &want)| t.byte(after + k) == want)
}

/// How many cells the character at `at` occupies, out of a buffer `size`
/// bytes long from the text's start: `utf_ptr2cells_len`'s answer.
///
/// Upstream's shape, kept exactly: a sequence with a bad continuation byte
/// inside the buffer answers 1 (upstream's comment calls that "truncated"),
/// and a sequence the buffer's end cuts short is decoded out of the bytes
/// past it -- a NUL there makes it the illegal byte it then is, drawn as
/// `<xx>`. A VS-16 widens the character only when it is complete inside the
/// buffer.
pub(super) fn partial_cells_in<T: Text>(t: T, at: usize, size: usize) -> i32 {
    let first = t.byte(at);
    if size <= at || first < 0x80 {
        return 1;
    }
    let lead_len = announced(t, at);
    let len = promised_len_in(Prefix::new(t, at, size), 0);
    if len < lead_len {
        return 1;
    }
    let c = char_at_in(t, at);
    // An illegal byte is displayed as <xx>.
    if char_len_in(t, at) == 1 || c == 0 {
        return 4;
    }
    if c < 0x80 {
        return char2cells(c);
    }
    let cells = utf_char2cells(c);
    let next = at + len;
    if size > next
        && promised_len_in(Prefix::new(t, next, size), 0) == announced(t, next)
        && cells == 1
        && emoji_widens(c)
        && char_at_in(t, next).get() == VS16
    {
        return 2;
    }
    cells
}

/// The total width of the first `size` bytes of the text, stopping early at
/// a NUL, each character measured by [`partial_cells_in`].
pub(super) fn partial_string_cells_in<T: Text>(t: T, size: usize) -> usize {
    let mut cells = 0;
    let mut at = 0;
    while at < size && t.byte(at) != 0 {
        cells += partial_cells_in(t, at, size).unsigned_abs() as usize;
        at += cluster_len_in(Prefix::new(t, at, size), 0, arabic_combine);
    }
    cells
}

/// The display width of the characters that start in the first `len` bytes
/// of the text -- one that starts inside the bound is counted whole --
/// stopping where the text ends: `vim_strnsize`'s answer. A byte below 0x80
/// is as wide as `'isprint'`'s table says.
pub(super) fn display_width_in<T: Text>(t: T, mut len: i32) -> i32 {
    let mut at = 0;
    let mut size = 0;
    while !t.ends_at(at) && {
        len -= 1;
        len >= 0
    } {
        let first = t.byte(at);
        // Two ASCII bytes: the first is a character of its own, and the
        // answer `cluster_len_in` would give without the second look.
        let l = if first < 0x80 && t.byte(at + 1) < 0x80 {
            1
        } else {
            cluster_len_in(t, at, arabic_combine)
        };
        size += if first >= 0x80 {
            cells_in(t, at)
        } else {
            crate::charset::byte2cells(first)
        };
        at += l;
        len -= i32::try_from(l).expect("a cluster is short") - 1;
    }
    size
}
