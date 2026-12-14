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
use crate::grid::schar::MAX_SCHAR_SIZE;
use crate::mbyte::Codepoint;
use crate::mbyte::{
    GRAPHEME_STATE_INIT, emoji_widens, iscomposing, prop_is_emojilike, utf_char2cells,
    utf_iscomposing_first,
};
use unicode::text::{
    Prefix, Text, VS16, announced, char_at_in, char_info_in, char_len_in, cluster_len_in,
    cut_short, next_cluster_in, promised_len_in, sequence_value_in,
};
use unicode::utf8proc::{UTF8PROC_BOUNDCLASS_SPACINGMARK, utf8proc_get_property};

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
    let cells = if c < 0x80 {
        char2cells(Codepoint::new(c))
    } else {
        utf_char2cells(Codepoint::new(c))
    };
    // Only a cluster can widen a one-cell character, and a cluster needs a
    // byte at or above 0x80 after the base: plain text never leaves here.
    if cells == 1 && t.byte(i + len) >= 0x80 && cluster_widens(t, i, len, Codepoint::new(c)) {
        return 2;
    }
    cells
}

/// Does the cluster whose one-cell base `base` takes the `len` (at least
/// two) bytes at `i` need a second cell? Upstream's `utf_ClusterInfo_impl`
/// answers yes for two kinds:
///
/// - an emoji-like base followed by VS-16 under 'emoji' (emoji
///   presentation);
/// - a cluster holding a SpacingMark, or one of the halfwidth katakana sound
///   marks U+FF9E/U+FF9F (Grapheme_Extend, not SpacingMark, but just as
///   wide). Such a mark does not break the cluster (UAX #29 GB9a) but has
///   advance width of its own (Unicode core spec D55): क + ि, ท + ำ and
///   ｶ + ﾞ are two cells, though the cursor still treats them as one unit.
///
/// A mark past what a `ScreenChar` holds of the cluster (`MAX_SCHAR_SIZE`,
/// less the terminator and the space a leading composing character is
/// drawn on) does not count: the grid would not draw it.
#[inline(never)]
fn cluster_widens<T: Text>(t: T, i: usize, len: usize, base: Codepoint) -> bool {
    if emoji_widens(base) && char_at_in(t, i + len).get() == VS16 {
        return true;
    }
    let limit = MAX_SCHAR_SIZE - 1 - usize::from(utf_iscomposing_first(base));
    let mut state = GRAPHEME_STATE_INIT;
    let mut prev = base;
    let mut cluster_len = len;
    let mut next = i + len;
    // A text's end, a NUL among them, reads as ASCII.
    while t.byte(next) >= 0x80 {
        let next_len = announced(t, next);
        let code = sequence_value_in(t, next, next_len);
        // An undecodable byte ends the cluster, as does a character that
        // does not compose.
        if code < 0 || !iscomposing(prev, Codepoint::new(code), Some(&mut state)) {
            return false;
        }
        cluster_len += next_len;
        if is_wide_mark(code) && cluster_len < limit {
            return true;
        }
        prev = Codepoint::new(code);
        next += next_len;
    }
    false
}

/// A composing character that takes a cell of its own: a SpacingMark, or a
/// halfwidth katakana voiced/semi-voiced sound mark.
#[inline(always)]
fn is_wide_mark(code: i32) -> bool {
    i32::from(utf8proc_get_property(code).boundclass) == UTF8PROC_BOUNDCLASS_SPACINGMARK
        || (code & !1) == 0xff9e
}

/// The total width of the text from `i` to its end: each cluster's cells,
/// an unprintable byte as wide as `strtrans()` spells it (`^I`, `<80>`).
#[inline]
pub(super) fn string_cells_in<T: Text>(t: T, mut i: usize) -> usize {
    let mut cells = 0;
    while !t.ends_at(i) {
        let first = t.byte(i);
        // A width is never negative, and a cluster is never empty here.
        cells += if first < 0x80 {
            crate::charset::byte2cells(first).unsigned_abs() as usize
        } else {
            cells_in(t, i).unsigned_abs() as usize
        };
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
    // The spacing marks of the cluster, read no further than the buffer.
    let bounded = Prefix::new(t, 0, size);
    if cells == 1 && bounded.byte(next) >= 0x80 && cluster_widens(bounded, at, len, c) {
        return 2;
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
