//! What a screen cell holds.
//!
//! A cell holds one grapheme cluster, which is usually short. A [`Glyph`] is
//! four bytes: the cluster's own when there are at most four of them, and
//! otherwise a marker byte of `0xFF` -- which no UTF-8 lead byte can be, so
//! the two cases never collide -- and the cluster's place in a [`Glyphs`]
//! table. The empty glyph is the right half of a double-width cell.
//!
//! The table's keys are one packed run of NUL-terminated byte strings rather
//! than fixed-size entries, so a place in it is a byte offset. Upstream
//! generates it from the same `map.c` macro as every other set, with
//! `MH_KEY_DECL`/`MH_KEY_SET` overridden for the packed layout; only the key
//! layout differs, so the probe sequence and the growth policy are
//! [`denseset`]'s [`ProbeTable`].

#![forbid(unsafe_code)]

use denseset::{MapKey, ProbeTable};
use unicode::{Codepoint, MB_MAXCHAR, arabic, char_at, char_len, char_span, encode_char};

/// The most bytes a glyph's text takes, a NUL after it included.
pub const MAX_GLYPH_SIZE: usize = 32;

/// First byte of a glyph whose text is in the table.
const INTERNED: u8 = 0xff;

/// How long the packed run may get before the table should be cleared. A
/// place in it is 24 bits, whose last value is [`Glyph::INVALID`]'s; this
/// leaves a screenful of new glyphs plenty of room.
const NEARLY_FULL: usize = 1 << 21;

/// The content of one screen cell: a grapheme cluster, or nothing.
///
/// Two glyphs of one table are equal exactly when their texts are.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Glyph([u8; 4]);

impl Glyph {
    /// No text: the right half of a double-width cell.
    pub const EMPTY: Glyph = Glyph([0; 4]);

    /// Equal to no glyph a table hands out: "not drawn yet".
    pub const INVALID: Glyph = Glyph([INTERNED; 4]);

    /// One ASCII character.
    #[inline(always)]
    pub const fn ascii(c: u8) -> Glyph {
        Glyph([c, 0, 0, 0])
    }

    /// One codepoint. NUL is the empty glyph; one too large for four bytes
    /// of UTF-8, which nothing decodes from valid text, is U+FFFD.
    pub fn from_char(c: Codepoint) -> Glyph {
        let c = if c.get() >= 0x20_0000 {
            Codepoint::new(0xfffd)
        } else {
            c
        };
        let mut bytes = [0; 4];
        encode_char(c, &mut bytes);
        Glyph(bytes)
    }

    /// `text` as a glyph that needs no table, when it is short enough.
    #[inline(always)]
    pub fn inline(text: &[u8]) -> Option<Glyph> {
        if text.len() > 4 {
            return None;
        }
        let mut bytes = [0; 4];
        bytes[..text.len()].copy_from_slice(text);
        Some(Glyph(bytes))
    }

    /// The interned glyph at byte `at` of its table's packed run.
    fn interned(at: u32) -> Glyph {
        let [a, b, c, high] = at.to_le_bytes();
        debug_assert!(high == 0 && at < 0xff_ffff, "a glyph's place is 24 bits");
        Glyph([INTERNED, a, b, c])
    }

    /// Whether the text is in the table rather than in the glyph.
    #[inline(always)]
    pub const fn is_interned(self) -> bool {
        self.0[0] == INTERNED
    }

    /// The four bytes of a glyph that holds its text, NUL-padded; `None` for
    /// an interned one.
    #[inline(always)]
    pub const fn inline_bytes(self) -> Option<[u8; 4]> {
        if self.is_interned() {
            None
        } else {
            Some(self.0)
        }
    }

    /// The text of a glyph that holds it; `None` for an interned one.
    #[inline(always)]
    pub fn inline_text(&self) -> Option<&[u8]> {
        if self.is_interned() {
            return None;
        }
        // The bytes after the text are NUL and the text holds none, so its
        // length is where the number's high zeros start: no loop over a cell.
        let len = (u32::BITS - self.to_bits().leading_zeros()).div_ceil(8);
        Some(&self.0[..len as usize])
    }

    /// The ASCII character this is, NUL for the empty glyph; `None` for any
    /// other text.
    #[inline(always)]
    pub const fn as_ascii(self) -> Option<u8> {
        // One comparison of the whole glyph, not one a byte.
        if self.to_bits() < 0x80 {
            Some(self.0[0])
        } else {
            None
        }
    }

    /// The glyph as a number, for a screen that keeps its cells as opaque
    /// handles: 0 is [`Glyph::EMPTY`], and [`u32::MAX`] is
    /// [`Glyph::INVALID`].
    #[inline(always)]
    pub const fn to_bits(self) -> u32 {
        u32::from_le_bytes(self.0)
    }

    /// The glyph [`Glyph::to_bits`] made `bits` of.
    #[inline(always)]
    pub const fn from_bits(bits: u32) -> Glyph {
        Glyph(bits.to_le_bytes())
    }

    /// The place [`Glyph::interned`] was given.
    fn place(self) -> usize {
        let [_, a, b, c] = self.0;
        usize::from(a) | usize::from(b) << 8 | usize::from(c) << 16
    }
}

/// The text before the first NUL of `bytes`.
fn until_nul(bytes: &[u8]) -> &[u8] {
    let len = bytes.iter().position(|&b| b == 0);
    &bytes[..len.unwrap_or(bytes.len())]
}

/// The clusters too long for a [`Glyph`] to hold, each stored once.
#[derive(Debug, Default)]
pub struct Glyphs {
    table: ProbeTable,
    /// The packed run: every text followed by its NUL.
    run: Vec<u8>,
}

impl Glyphs {
    /// Nothing interned and nothing allocated.
    pub const fn new() -> Self {
        Glyphs {
            table: ProbeTable::new(),
            run: Vec::new(),
        }
    }

    /// The glyph for `text`, which holds no NUL, does not start with `0xFF`,
    /// and is shorter than [`MAX_GLYPH_SIZE`].
    ///
    /// The length is checked in a debug build only, as upstream's `assert()`
    /// is (`v0.12.4:src/nvim/grid.c:85`): a longer text is interned whole,
    /// and a buffer it is copied to needs the room for it.
    #[inline]
    pub fn intern(&mut self, text: &[u8]) -> Glyph {
        debug_assert!(text.len() < MAX_GLYPH_SIZE, "a glyph's text is too long");
        match Glyph::inline(text) {
            Some(glyph) => glyph,
            None => self.intern_long(text),
        }
    }

    /// [`Glyphs::intern`] of a text that does not fit in the glyph.
    #[inline(never)]
    fn intern_long(&mut self, text: &[u8]) -> Glyph {
        if self.table.make_room() {
            self.rehash();
        }
        // A live bucket names the byte offset of a text in the run.
        let run = &self.run;
        let bucket = self.table.find(text.map_hash(), true, |at| {
            until_nul(&run[at as usize..]) == text
        });
        if let Some(at) = self.table.entry(bucket) {
            return Glyph::interned(at);
        }
        let at = u32::try_from(self.run.len()).expect("the table is cleared long before 2^32");
        self.run.extend_from_slice(text);
        self.run.push(0);
        self.table.occupy(bucket, at);
        Glyph::interned(at)
    }

    /// Re-point every bucket at its text after the index was resized: a walk
    /// over the run, by each text's length and its NUL.
    fn rehash(&mut self) {
        let run = &self.run;
        let mut at = 0;
        while at < run.len() {
            let text = until_nul(&run[at..]);
            let place = u32::try_from(at).expect("the table is cleared long before 2^32");
            self.table.rehash(text.map_hash(), place, |at| {
                until_nul(&run[at as usize..]) == text
            });
            at += text.len() + 1;
        }
    }

    /// The text of `glyph`, empty for the empty glyph.
    ///
    /// A glyph kept across a [`Glyphs::clear`] is stale: it reads as
    /// whatever is at its place now, or as the empty glyph past the end.
    #[inline]
    pub fn text<'a>(&'a self, glyph: &'a Glyph) -> &'a [u8] {
        match glyph.inline_text() {
            Some(text) => text,
            None => {
                debug_assert!(glyph.place() < self.run.len(), "a stale glyph");
                self.run.get(glyph.place()..).map_or(&[], until_nul)
            }
        }
    }

    /// Whether the table should be cleared, before the places in it run out.
    /// Everything drawn with it must then be drawn again.
    pub fn is_nearly_full(&self) -> bool {
        self.run.len() > NEARLY_FULL
    }

    /// Forget every text. The glyphs already handed out are stale.
    pub fn clear(&mut self) {
        self.table.clear();
        self.run.clear();
    }

    /// Replace each Arabic character of `row`, the cells of a line, with the
    /// form it takes between the characters either side of it.
    pub fn shape_arabic(&mut self, row: &mut [Glyph]) {
        // Quickly skip over text that cannot need shaping.
        let Some(start) = row.iter().position(|glyph| self.in_arabic_block(glyph)) else {
            return;
        };

        let mut before = Codepoint::NUL;
        let (mut base, mut mark) = self.first_two(row[start]);
        for i in start..row.len() {
            let after = row.get(i + 1).copied().unwrap_or_default();
            let (after_base, after_mark) = self.first_two(after);
            // The Arabic block proper, U+0600..U+06FF.
            if base.get() & 0xff00 == 0x600 {
                let mut new_mark = mark;
                let new_base = arabic::shape(base, &mut new_mark, after_base, after_mark, before);
                if (new_base, new_mark) != (base, mark) {
                    row[i] = self.reshape(row[i], (base, mark), (new_base, new_mark));
                }
            }
            before = base;
            (base, mark) = (after_base, after_mark);
        }
    }

    /// Whether `glyph` starts in the Arabic block: its lead byte is 0xD8 or
    /// 0xD9.
    fn in_arabic_block(&self, glyph: &Glyph) -> bool {
        // Asked of every cell of every line: the byte is in the glyph unless
        // it is interned.
        let first = match glyph.inline_bytes() {
            Some([first, ..]) => Some(first),
            None => self.text(glyph).first().copied(),
        };
        first.is_some_and(|b| b & 0xfe == 0xd8)
    }

    /// The first two codepoints of `glyph`, NUL where there is none: the
    /// character and the combining mark on it, which shaping needs.
    fn first_two(&self, glyph: Glyph) -> (Codepoint, Codepoint) {
        let text = self.text(&glyph);
        let base = char_at(text);
        if base.is_nul() {
            return (base, Codepoint::NUL);
        }
        (base, char_at(&text[char_len(text)..]))
    }

    /// `glyph` with its leading codepoints `old` replaced by `new`, and
    /// whatever combining characters follow them kept.
    fn reshape(
        &mut self,
        glyph: Glyph,
        old: (Codepoint, Codepoint),
        new: (Codepoint, Codepoint),
    ) -> Glyph {
        // Two codepoints, then at most the text there was.
        let mut shaped = [0; 2 * MB_MAXCHAR + MAX_GLYPH_SIZE];
        let mut len = encode_char(new.0, &mut shaped);
        if !new.1.is_nul() {
            len += encode_char(new.1, &mut shaped[len..]);
        }

        let replaced = old.0.utf8_len() + if old.1.is_nul() { 0 } else { old.1.utf8_len() };
        let tail = self.text(&glyph).get(replaced..).unwrap_or(&[]);
        let mut rest = tail.len();
        if rest + len + 1 > MAX_GLYPH_SIZE {
            // Too long: discard one codepoint. That is always enough, because
            // the base cannot grow by more than two bytes (base Arabic to
            // extended Arabic).
            rest = char_span(tail, rest - 1).start;
        }
        shaped[len..len + rest].copy_from_slice(&tail[..rest]);
        self.intern(&shaped[..len + rest])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A text's place is the byte offset it was packed at, the same text
    /// interned again answers the same glyph, and growing the index moves
    /// none of them.
    #[test]
    fn places_are_packing_order_and_survive_growth() {
        let mut glyphs = Glyphs::new();
        let texts: Vec<Vec<u8>> = (1..=40u8)
            .map(|i| vec![b'a' + i % 26, i, 0xcc, 0x80, i])
            .collect();
        for _ in 0..2 {
            let mut at = 0;
            for text in &texts {
                let glyph = glyphs.intern(text);
                assert!(glyph.is_interned());
                assert_eq!(glyph.place(), at);
                assert_eq!(glyphs.text(&glyph), text);
                at += text.len() + 1;
            }
            assert_eq!(glyphs.run.len(), at);
        }
        glyphs.clear();
        assert_eq!(glyphs.intern(&texts[7]).place(), 0);
    }

    #[test]
    fn a_short_text_is_the_glyph() {
        let mut glyphs = Glyphs::new();
        for text in ["", "x", "\u{e9}", "漢", "\u{1f600}"] {
            let glyph = glyphs.intern(text.as_bytes());
            assert!(!glyph.is_interned(), "{text:?}");
            assert_eq!(glyphs.text(&glyph), text.as_bytes());
            let first = text.chars().next().map_or(Codepoint::NUL, Codepoint::from);
            assert_eq!(glyph, Glyph::from_char(first));
        }
        assert!(glyphs.run.is_empty());
        assert_eq!(Glyph::ascii(b'x').as_ascii(), Some(b'x'));
        assert_eq!(Glyph::EMPTY.as_ascii(), Some(0));
        assert_eq!(Glyph::inline(b"ab").and_then(Glyph::as_ascii), None);
    }

    #[test]
    fn the_place_fills_the_three_bytes_after_the_marker() {
        let glyph = Glyph::interned(0x01_02_03);
        assert_eq!(glyph.0, [0xff, 3, 2, 1]);
        assert_eq!(glyph.place(), 0x01_02_03);
        assert_eq!(glyph.inline_text(), None);
        assert_eq!(Glyph::from_bits(glyph.to_bits()), glyph);
        assert_eq!(Glyph::EMPTY.to_bits(), 0);
        assert_eq!(Glyph::INVALID.to_bits(), u32::MAX);
    }

    /// A glyph at its longest that shaping makes longer loses its last
    /// combining character, whole.
    #[test]
    fn shaping_a_full_glyph_drops_its_last_mark() {
        let mut glyphs = Glyphs::new();
        let long = format!("\u{628}{}a", "\u{64e}".repeat(14));
        assert_eq!(long.len(), MAX_GLYPH_SIZE - 1);
        let mut row = [glyphs.intern(long.as_bytes())];
        glyphs.shape_arabic(&mut row);
        // Two bytes of beh become three; the `a` goes.
        let shaped = format!("\u{fe8f}{}", "\u{64e}".repeat(14));
        assert_eq!(glyphs.text(&row[0]), shaped.as_bytes());
    }
}
