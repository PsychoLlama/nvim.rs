//! The attributes that text is shown with, by number.
//!
//! A cell of a screen carries a number, not colours: an index into an
//! [`AttrTable`], which hands the numbers out. The same attributes get the same
//! number, so each combination is told to a user interface once. Number 0 is no
//! attributes at all.
//!
//! ```
//! use attrtable::{AttrTable, Source};
//! use cells::{HlAttrFlags, HlAttrs};
//!
//! let mut table = AttrTable::new();
//! let comment = HlAttrs { rgb_fg_color: 0x808080, ..HlAttrs::NONE };
//! let wrong = HlAttrs { rgb_ae_attr: HlAttrFlags::UNDERCURL, ..HlAttrs::NONE };
//! let comment = table.insert(comment, Source::Unknown)?.id;
//! let wrong = table.insert(wrong, Source::Unknown)?.id;
//!
//! let both = table.combine(comment, wrong)?;
//! assert!(both.is_new);
//! let attrs = table.get(both.id).expect("just made");
//! assert_eq!(attrs.rgb_fg_color, 0x808080);
//! assert_eq!(attrs.rgb_ae_attr, HlAttrFlags::UNDERCURL);
//! // A screen asks per cell, so the answer is remembered.
//! assert_eq!(table.combined(comment, wrong), Some(both.id));
//! # Ok::<(), attrtable::Full>(())
//! ```
//!
//! Colours have names too: [`color`] knows those of X11, for a terminal that
//! shows any colour, and [`palette`] those of a terminal with a numbered few.

#![forbid(unsafe_code)]

mod blend;
pub mod color;
mod combine;
mod memo;
mod names;
pub mod palette;
mod table;

pub use blend::{Blended, Normal};
pub use combine::combine;
pub use table::{Added, AttrTable, Full, MAX_ATTRS, Pairing, Source};
