//! The glyphs on the client's screen: the one [`Glyphs`] table the decoder
//! interns into and the painter reads.

#![forbid(unsafe_code)]

use cells::{Glyph, Glyphs, MAX_GLYPH_SIZE};
use globalcell::GlobalCell;

/// The glyphs that do not fit in a cell.
static GLYPHS: GlobalCell<Glyphs> = GlobalCell::new(Glyphs::new());

/// The glyph for `text`; see [`Glyphs::intern`] for what it may hold.
pub(crate) fn intern(text: &[u8]) -> Glyph {
    Glyph::inline(text).unwrap_or_else(|| GLYPHS.with_mut(|glyphs| glyphs.intern(text)))
}

/// Empty the table if it is running out of places. Every glyph still held
/// is stale then, so the screen has to have just been cleared.
pub(crate) fn clear_if_full() {
    GLYPHS.with_mut(|glyphs| {
        if glyphs.is_nearly_full() {
            glyphs.clear();
        }
    });
}

/// A glyph's text, copied out of the table.
#[derive(Debug)]
pub(crate) struct Text {
    bytes: [u8; MAX_GLYPH_SIZE],
    len: usize,
}

impl Text {
    pub(crate) fn of(glyph: Glyph) -> Self {
        let mut text = Self {
            bytes: [0; MAX_GLYPH_SIZE],
            len: 0,
        };
        match glyph.inline_text() {
            Some(inline) => text.copy(inline),
            None => GLYPHS.with(|glyphs| text.copy(glyphs.text(&glyph))),
        }
        text
    }

    fn copy(&mut self, from: &[u8]) {
        self.bytes[..from.len()].copy_from_slice(from);
        self.len = from.len();
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glyph_reads_back_as_the_text_it_was_made_of() {
        for text in ["", "a", "漢", "👨\u{200d}👩"] {
            assert_eq!(
                Text::of(intern(text.as_bytes())).as_bytes(),
                text.as_bytes()
            );
        }
    }
}
