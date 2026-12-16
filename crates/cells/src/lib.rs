//! Text in screen cells: what one cell holds, and how many of them a piece
//! of text takes.
//!
//! A [`Glyph`] is the content of one cell, a grapheme cluster in four bytes.
//! A cluster longer than that is interned in a [`Glyphs`] table, which the
//! screen that holds the glyphs owns.
//!
//! ```
//! use cells::{Glyph, Glyphs};
//!
//! let mut glyphs = Glyphs::new();
//! let family = glyphs.intern("👨\u{200d}👩".as_bytes());
//! assert_eq!(glyphs.text(&family), "👨\u{200d}👩".as_bytes());
//! // Up to four bytes live in the glyph itself.
//! assert_eq!(glyphs.intern(b"x"), Glyph::ascii(b'x'));
//! ```
//!
//! What the text is dressed in is an [`HlAttrs`], which a screen keeps a
//! table of and a cell names by number.
//!
//! Unicode answers most of "how wide is it" and leaves the rest to the
//! program and its font. [`WidthRules`] is a program's answers, and its
//! provided methods are the measuring done with them. [`DefaultRules`] are a
//! terminal's where nobody has said otherwise.
//!
//! ```
//! use cells::{DefaultRules, WidthRules};
//!
//! assert_eq!(DefaultRules.cells_in("漢字".as_bytes(), 0), 2);
//! assert_eq!(DefaultRules.string_cells_in("a漢字".as_bytes(), 0), 5);
//! // A control character is measured the way it is shown, `^A`.
//! assert_eq!(DefaultRules.string_cells_in("\x01".as_bytes(), 0), 2);
//! ```

#![forbid(unsafe_code)]

mod attrs;
mod glyph;
mod overrides;
mod width;

pub use attrs::{HlAttrFlags, HlAttrs, RgbValue};
pub use glyph::{Glyph, Glyphs, MAX_GLYPH_SIZE};
pub use overrides::{Overlap, Override, Overrides};
pub use width::{DefaultRules, WidthRules, byte_cells, is_printable, width_may_vary_in};

/// The most rows a screen has. With [`MAX_COLUMNS`], small enough that the
/// number of its cells cannot overflow.
pub const MAX_ROWS: core::ffi::c_int = 1000;
/// The most columns a screen has.
pub const MAX_COLUMNS: core::ffi::c_int = 10000;
