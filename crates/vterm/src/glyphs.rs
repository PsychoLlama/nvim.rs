//! [`GlyphTable`]: the emulator's own answers about text, for a host that
//! has none to give.
//!
//! Clusters and widths are Unicode's (`nvim-unicode`), with the two choices
//! Unicode leaves to the renderer as switches; a cell's glyph is the
//! cluster's bytes packed into the handle when four suffice, and an index
//! into the table's own store when they do not.

#![forbid(unsafe_code)]

use core::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use unicode::text::VS16;
use unicode::utf8proc::utf8proc_get_property;
use unicode::{Codepoint, char_at, char_len, is_emojilike, joins, width_class};

use crate::host::{Glyph, Glyphs};

/// The top byte of a glyph that is an index into the store. No packed
/// cluster has it: `0xff` is not a byte of any UTF-8 sequence.
const STORED: Glyph = 0xff00_0000;

/// Grapheme clusters by Unicode's rules, widths by its East Asian classes,
/// and an interner of its own.
///
/// It is shared (`Rc`) because a host that reads cells back needs the same
/// table the terminal wrote them through: hand a clone to
/// [`VTerm::new`](crate::VTerm::new) and keep one for [`GlyphTable::text`].
///
/// ```
/// use vterm::host::GlyphTable;
/// use vterm::{VTerm, VTermPos, ZERO_SCREEN_CELL};
///
/// let glyphs = GlyphTable::shared();
/// let mut term = VTerm::new(24, 80, Box::new(glyphs.clone()));
/// term.set_utf8(true);
/// term.obtain_screen();
/// term.screen_reset(true);
/// term.input_write("e\u{301}漢".as_bytes());
///
/// let mut cell = ZERO_SCREEN_CELL;
/// term.get_cell(VTermPos { row: 0, col: 0 }, &mut cell);
/// assert_eq!(glyphs.text(cell.schar), "e\u{301}".as_bytes());
/// term.get_cell(VTermPos { row: 0, col: 1 }, &mut cell);
/// assert_eq!((glyphs.text(cell.schar), cell.width), ("漢".as_bytes().to_vec(), 2));
/// ```
#[derive(Debug, Default)]
pub struct GlyphTable {
    /// Draw East Asian ambiguous characters two columns wide.
    ambiguous_wide: bool,
    /// Draw emoji as text, one column wide.
    emoji_narrow: bool,
    store: RefCell<Store>,
}

/// The clusters too long to pack, and where each one is.
#[derive(Debug, Default)]
struct Store {
    clusters: Vec<Box<[u8]>>,
    index: HashMap<Box<[u8]>, Glyph>,
}

impl GlyphTable {
    /// A table with the usual choices: ambiguous characters narrow, emoji
    /// wide.
    pub fn shared() -> Rc<GlyphTable> {
        Rc::new(GlyphTable::default())
    }

    /// A table that draws East Asian ambiguous characters wide or not, and
    /// emoji wide or not.
    pub fn with_widths(ambiguous_wide: bool, emoji_wide: bool) -> Rc<GlyphTable> {
        Rc::new(GlyphTable {
            ambiguous_wide,
            emoji_narrow: !emoji_wide,
            store: RefCell::default(),
        })
    }

    /// The cluster a cell's glyph stands for: empty for a blank cell and for
    /// the second half of a double-width one.
    pub fn text(&self, glyph: Glyph) -> Vec<u8> {
        if glyph == Glyph::MAX {
            return Vec::new();
        }
        if glyph & STORED == STORED {
            let at = usize::try_from(glyph & !STORED).expect("an index fits");
            return self
                .store
                .borrow()
                .clusters
                .get(at)
                .map_or_else(Vec::new, |cluster| cluster.to_vec());
        }
        let bytes = glyph.to_le_bytes();
        let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        bytes[..len].to_vec()
    }
}

impl Glyphs for Rc<GlyphTable> {
    fn joins(&self, prev: u32, next: u32, state: &mut i32) -> bool {
        joins(
            Codepoint::new(prev.cast_signed()),
            Codepoint::new(next.cast_signed()),
            Some(state),
        )
    }

    fn width(&self, bytes: &[u8]) -> usize {
        let first = char_at(bytes);
        let cells = width_class(first).cells(self.ambiguous_wide, !self.emoji_narrow);
        // A text-style emoji followed by VS16 is asked to be a picture.
        let widened = cells == 1
            && !self.emoji_narrow
            && is_emojilike(utf8proc_get_property(first.get()))
            && char_at(&bytes[char_len(bytes)..]).get() == VS16;
        cells + usize::from(widened)
    }

    fn intern(&self, bytes: &[u8]) -> Glyph {
        if bytes.len() <= 4 {
            let mut packed = [0u8; 4];
            packed[..bytes.len()].copy_from_slice(bytes);
            return Glyph::from_le_bytes(packed);
        }
        let mut store = self.store.borrow_mut();
        if let Some(&glyph) = store.index.get(bytes) {
            return glyph;
        }
        let at = Glyph::try_from(store.clusters.len()).expect("fewer clusters than glyphs");
        assert!(at < STORED, "the glyph table is full");
        let glyph = STORED | at;
        store.clusters.push(bytes.into());
        store.index.insert(bytes.into(), glyph);
        glyph
    }
}
