//! How many cells text takes.
//!
//! Almost everything is one cell. The exceptions are the East Asian wide and
//! fullwidth characters (two), the *ambiguous-width* characters, which are
//! one or two by the font, and anything unprintable, which is shown as a
//! `<xx>` or `<xxxx>` escape and so takes four or six.
//!
//! Emoji are the awkward case. Unicode calls most of them ambiguous, but a
//! terminal draws them two cells wide -- and a character followed by VS-16
//! (`U+FE0F`) asks for emoji presentation and widens too, which is why the
//! readers of text look at the *next* character and
//! [`WidthRules::char_cells`] cannot.
//!
//! A cluster can widen too: a SpacingMark (a Devanagari matra, Thai SARA AM)
//! or a halfwidth katakana sound mark after a one-cell base gives the
//! cluster a second cell, though it is still one unit.
//!
//! The readers are written once over the kinds of text a caller can hold
//! ([`unicode::text::Text`]: a slice, or the bytes of a C string).

#![forbid(unsafe_code)]

use crate::MAX_GLYPH_SIZE;
use unicode::text::{
    Joins, Prefix, Text, VS16, announced, char_at_in, char_info_in, char_len_in, cluster_len_in,
    cut_short, joins_with, next_cluster_in, promised_len_in, sequence_value_in, standard,
};
use unicode::utf8proc::{UTF8PROC_BOUNDCLASS_SPACINGMARK, utf8proc_get_property};
use unicode::{
    Codepoint, GRAPHEME_STATE_INIT, WidthClass, is_composing_first, is_emojilike, width_class,
};

/// What Unicode leaves to the program that draws the text.
///
/// The questions are asked only when the answer turns on them, and asked
/// again for every character: an implementation reads its settings rather
/// than holding a copy.
pub trait WidthRules: Copy {
    /// How many cells an unprintable ASCII byte takes: two shown as `^X`,
    /// four as `<xx>`.
    fn escape_cells(self) -> u8;

    /// Whether the font draws an East Asian ambiguous character wide.
    fn ambiguous_wide(self) -> bool;

    /// Whether emoji are drawn as pictures, two cells wide.
    fn emoji_wide(self) -> bool;

    /// The width chosen for `c` over Unicode's, if one was.
    fn chosen_cells(self, c: Codepoint) -> Option<u8>;

    /// The pairs drawn as one character where Unicode breaks between them (a
    /// shaped lam and its alef); [`standard`](unicode::text::standard) for
    /// none.
    fn joins(self) -> impl Joins;

    /// How many cells the byte `b` takes, zero for one that is part of a
    /// longer character.
    #[inline(always)]
    fn byte_cells(self, b: u8) -> u8 {
        byte_cells(b, self.escape_cells())
    }

    /// How many cells `c` takes on its own; an ASCII character is one, a
    /// control character included.
    ///
    /// "On its own" is the limit of this answer: a character whose width
    /// depends on what follows it -- an emoji base plus VS-16 -- needs
    /// [`WidthRules::cells_in`].
    fn char_cells(self, c: Codepoint) -> u8 {
        if c.get() < 0x80 {
            return 1;
        }
        if !is_printable(c) {
            debug_assert!(c.get() <= 0xffff, "c <= 0xFFFF");
            // Shown as <xx> or <xxxx>.
            return if c.get() > 0xff { 6 } else { 4 };
        }
        if let Some(cells) = self.chosen_cells(c) {
            return cells;
        }
        match width_class(c) {
            WidthClass::Narrow => 1,
            WidthClass::Wide => 2,
            WidthClass::Ambiguous => 1 + u8::from(self.ambiguous_wide()),
            WidthClass::Emoji => 1 + u8::from(self.emoji_wide()),
        }
    }

    /// How many cells the character at `i` occupies. Where the text ends that
    /// is 1: nothing to print still occupies the cell the cursor sits in.
    #[inline(always)]
    fn cells_in<T: Text>(self, t: T, i: usize) -> u8 {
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
            self.byte_cells(u8::try_from(c).unwrap_or(0))
        } else {
            self.char_cells(Codepoint::new(c))
        };
        // Only a cluster can widen a one-cell character, and a cluster needs a
        // byte at or above 0x80 after the base: plain text never leaves here.
        if cells == 1
            && t.byte(i + len) >= 0x80
            && cluster_widens(self, t, i, len, Codepoint::new(c))
        {
            return 2;
        }
        cells
    }

    /// The total width of the text from `i` to its end: each cluster's cells,
    /// an unprintable byte as wide as its escape.
    #[inline]
    fn string_cells_in<T: Text>(self, t: T, mut i: usize) -> usize {
        let mut cells = 0;
        while !t.ends_at(i) {
            cells += usize::from(self.shown_cells_in(t, i, t.byte(i)));
            i += cluster_len_in(t, i, self.joins());
        }
        cells
    }

    /// `strwidth()`'s count of the text from `i` to its end: a cluster's
    /// cells, but one cell for an ASCII byte (a Tab or a control character
    /// included) and for a byte that is not UTF-8. Walks clusters as drawing
    /// does, so an undecodable byte breaks the cluster before it.
    #[inline]
    fn strwidth_in<T: Text>(self, t: T, mut i: usize) -> usize {
        let mut cells = 0;
        let mut info = char_info_in(t, i);
        while !t.ends_at(i) {
            cells += if info.value < 0x80 {
                1
            } else {
                usize::from(self.cells_in(t, i))
            };
            (i, info) = next_cluster_in(t, i, info, self.joins());
        }
        cells
    }

    /// How many cells the character at `at` occupies, out of a buffer `size`
    /// bytes long from the text's start: upstream's `utf_ptr2cells_len`.
    ///
    /// Upstream's shape, kept exactly: a sequence with a bad continuation
    /// byte inside the buffer answers 1 (upstream's comment calls that
    /// "truncated"), and a sequence the buffer's end cuts short is decoded
    /// out of the bytes past it -- a NUL there makes it the illegal byte it
    /// then is, drawn as `<xx>`. A VS-16 widens the character only when it is
    /// complete inside the buffer.
    fn partial_cells_in<T: Text>(self, t: T, at: usize, size: usize) -> u8 {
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
            return self.byte_cells(u8::try_from(c).unwrap_or(0));
        }
        let cells = self.char_cells(c);
        let next = at + len;
        if size > next
            && promised_len_in(Prefix::new(t, next, size), 0) == announced(t, next)
            && cells == 1
            && emoji_widens(self, c)
            && char_at_in(t, next).get() == VS16
        {
            return 2;
        }
        // The spacing marks of the cluster, read no further than the buffer.
        let bounded = Prefix::new(t, 0, size);
        if cells == 1 && bounded.byte(next) >= 0x80 && cluster_widens(self, bounded, at, len, c) {
            return 2;
        }
        cells
    }

    /// The display width of the characters that start in the first `len`
    /// bytes of the text -- one that starts inside the bound is counted whole
    /// -- stopping where the text ends: upstream's `vim_strnsize`.
    fn display_width_in<T: Text>(self, t: T, len: usize) -> usize {
        let mut at = 0;
        let mut cells = 0;
        while at < len && !t.ends_at(at) {
            let first = t.byte(at);
            // Two ASCII bytes: the first is a character of its own, and the
            // answer `cluster_len_in` would give without the second look.
            let step = if first < 0x80 && t.byte(at + 1) < 0x80 {
                1
            } else {
                cluster_len_in(t, at, self.joins())
            };
            cells += usize::from(self.shown_cells_in(t, at, first));
            at += step;
        }
        cells
    }

    /// [`WidthRules::cells_in`], an unprintable ASCII byte `first` at `i` as
    /// wide as its escape.
    #[inline(always)]
    fn shown_cells_in<T: Text>(self, t: T, i: usize, first: u8) -> u8 {
        if first < 0x80 {
            self.byte_cells(first)
        } else {
            self.cells_in(t, i)
        }
    }
}

/// [`WidthRules::byte_cells`], for a walk that asked for
/// [`WidthRules::escape_cells`] once.
#[inline(always)]
pub fn byte_cells(b: u8, escape_cells: u8) -> u8 {
    match b {
        b' '..=b'~' => 1,
        0..0x80 => escape_cells,
        _ => 0,
    }
}

/// Whether `c` displays as itself. Below U+0100 that is fixed: the C0 and C1
/// controls and DEL are not, everything else is.
#[inline]
pub fn is_printable(c: Codepoint) -> bool {
    match u8::try_from(c) {
        Ok(byte) => byte > 0 && byte & 0x60 != 0 && byte != 0x7f,
        Err(_) => c.get() >= 0x100 && unicode::is_printable(c),
    }
}

/// Whether `c`, one cell wide on its own, is an emoji-like character that a
/// VS-16 after it widens to two -- the half of that question that does not
/// need the next character.
#[inline]
fn emoji_widens<R: WidthRules>(rules: R, c: Codepoint) -> bool {
    is_emojilike(utf8proc_get_property(c.get())) && rules.emoji_wide()
}

/// Does the cluster whose one-cell base `base` takes the `len` (at least
/// two) bytes at `i` need a second cell? Upstream's `utf_ClusterInfo_impl`
/// answers yes for two kinds:
///
/// - an emoji-like base followed by VS-16 where emoji are wide (emoji
///   presentation);
/// - a cluster holding a SpacingMark, or one of the halfwidth katakana sound
///   marks U+FF9E/U+FF9F (Grapheme_Extend, not SpacingMark, but just as
///   wide). Such a mark does not break the cluster (UAX #29 GB9a) but has
///   advance width of its own (Unicode core spec D55): क + ि, ท + ำ and
///   ｶ + ﾞ are two cells, though the cursor still treats them as one unit.
///
/// A mark past what a [`Glyph`](crate::Glyph) holds of the cluster (`MAX_GLYPH_SIZE`,
/// less the terminator and the space a leading composing character is
/// drawn on) does not count: the grid would not draw it.
#[inline(never)]
fn cluster_widens<R: WidthRules, T: Text>(
    rules: R,
    t: T,
    i: usize,
    len: usize,
    base: Codepoint,
) -> bool {
    if emoji_widens(rules, base) && char_at_in(t, i + len).get() == VS16 {
        return true;
    }
    let limit = MAX_GLYPH_SIZE - 1 - usize::from(is_composing_first(base));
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
        if code < 0 || !joins_with(prev, Codepoint::new(code), Some(&mut state), rules.joins()) {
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

/// Might the character at `i` be drawn at a width the rules did not predict?
/// An ambiguous-width character takes what the font gives it, an emoji what
/// the terminal does, and a VS-16 after any character turns it into an emoji.
#[inline]
pub fn width_may_vary_in<T: Text>(t: T, i: usize) -> bool {
    // Nothing to print, or a lone ASCII character: neither can move.
    if t.ends_at(i) || t.ends_at(i + 1) {
        return false;
    }
    let info = char_info_in(t, i);
    if info.value >= 0x80 {
        let prop = utf8proc_get_property(info.value);
        if prop.ambiguous_width || is_emojilike(prop) {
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

/// The [`WidthRules`] of a terminal nobody has configured: ambiguous
/// characters narrow, emoji wide, control characters as `^X`, and clusters
/// as Unicode has them.
#[derive(Clone, Copy, Debug)]
pub struct DefaultRules;

impl WidthRules for DefaultRules {
    fn escape_cells(self) -> u8 {
        2
    }

    fn ambiguous_wide(self) -> bool {
        false
    }

    fn emoji_wide(self) -> bool {
        true
    }

    fn chosen_cells(self, _: Codepoint) -> Option<u8> {
        None
    }

    fn joins(self) -> impl Joins {
        standard
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode::text::CBytes;

    /// Every answer the other way round from [`DefaultRules`].
    #[derive(Clone, Copy)]
    struct Contrary;

    impl WidthRules for Contrary {
        fn escape_cells(self) -> u8 {
            4
        }
        fn ambiguous_wide(self) -> bool {
            true
        }
        fn emoji_wide(self) -> bool {
            false
        }
        fn chosen_cells(self, c: Codepoint) -> Option<u8> {
            (c == Codepoint::from('\u{e9}')).then_some(2)
        }
        fn joins(self) -> impl Joins {
            unicode::arabic::is_lam_alef
        }
    }

    #[test]
    fn the_rules_decide_what_unicode_leaves_open() {
        let cases: [(&str, u8, u8); 7] = [
            ("a", 1, 1),
            ("漢", 2, 2),
            ("±", 1, 2),
            ("\u{1f5e8}", 2, 1),
            ("\u{e9}", 1, 2),
            // A heart and VS-16: a picture where emoji are.
            ("\u{2764}\u{fe0f}", 2, 1),
            // Shown as <85>, whatever the rules.
            ("\u{85}", 4, 4),
        ];
        for (text, plain, contrary) in cases {
            assert_eq!(DefaultRules.cells_in(text.as_bytes(), 0), plain, "{text:?}");
            assert_eq!(Contrary.cells_in(text.as_bytes(), 0), contrary, "{text:?}");
        }
        assert_eq!(DefaultRules.string_cells_in("a\x01b".as_bytes(), 0), 4);
        assert_eq!(Contrary.string_cells_in("a\x01b".as_bytes(), 0), 6);
        // `strwidth()` counts a control character as one.
        assert_eq!(Contrary.strwidth_in("a\x01b".as_bytes(), 0), 3);
        let lam_alef = "\u{644}\u{627}".as_bytes();
        assert_eq!(DefaultRules.string_cells_in(lam_alef, 0), 2);
        assert_eq!(Contrary.string_cells_in(lam_alef, 0), 1);
    }

    /// A spacing mark takes a second cell, though it is in the cluster.
    #[test]
    fn a_spacing_mark_widens_its_cluster() {
        for text in ["क\u{93f}", "ท\u{e33}", "ｶ\u{ff9e}"] {
            assert_eq!(DefaultRules.cells_in(text.as_bytes(), 0), 2, "{text:?}");
            assert_eq!(
                DefaultRules.string_cells_in(text.as_bytes(), 0),
                2,
                "{text:?}"
            );
        }
    }

    /// A character that starts inside the bound counts whole, and the end of
    /// a C string ends the text.
    #[test]
    fn a_display_width_counts_the_character_the_bound_cuts() {
        let text = "a漢b\0c".as_bytes();
        for (len, cells) in [(0, 0), (1, 1), (2, 3), (4, 3), (5, 4), (99, 4)] {
            assert_eq!(
                DefaultRules.display_width_in(CBytes(text), len),
                cells,
                "{len}"
            );
        }
    }

    #[test]
    fn a_width_may_vary_where_fonts_disagree() {
        for text in ["±", "\u{1f600}", "a\u{fe0f}"] {
            assert!(width_may_vary_in(text.as_bytes(), 0), "{text:?}");
        }
        for text in ["", "a", "ab", "漢", "\u{5d0}"] {
            assert!(!width_may_vary_in(text.as_bytes(), 0), "{text:?}");
        }
    }
}
