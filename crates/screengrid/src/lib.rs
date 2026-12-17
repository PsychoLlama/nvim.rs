//! The cells of a screen, and what a program has to tell whoever shows them.
//!
//! A [`Grid`] is a rectangle of cells: a glyph, the number of its attributes,
//! and the column of the text it came from. A program draws one line at a
//! time into a [`Line`], and [`Grid::put`] copies it in, answering only the
//! [`Run`] of columns that changed.
//!
//! ```
//! use cells::Glyph;
//! use screengrid::{Blank, Cluster, Grid, Line, Put, Run, Vcols, Written};
//!
//! let mut grid = Grid::empty();
//! grid.resize(2, 10, false, Blank::Shown);
//! let mut line = Line::empty();
//! line.widen(10);
//!
//! let mut draw = |text: &str| {
//!     let mut written = Written::nothing(10);
//!     let ascii = |rest: &[u8]| Cluster { glyph: Glyph::ascii(rest[0]), cells: 1, len: 1 };
//!     line.put_text(&mut written, 0, 10, text.as_bytes(), 3, ascii);
//!     let span = grid.fit(0, 0, written.span().unwrap(), &mut line);
//!     grid.put(&line, &Put {
//!         row: 0,
//!         left: 0,
//!         span,
//!         blank_attr: 0,
//!         blank_vcols: Vcols::All(pos::ColNr::NONE),
//!         redraw_all: false,
//!         in_one: false,
//!     })
//! };
//! assert_eq!(draw("hello"), [None, Some(Run { start: 0, end: 5, clear_to: 5 })]);
//! assert_eq!(draw("help!"), [None, Some(Run { start: 3, end: 5, clear_to: 5 })]);
//! assert_eq!(draw("help!"), [None, None]);
//! ```
//!
//! A screen can be made of several grids, one above another. [`topmost`]
//! finds the one to show at a column and a [`Flat`] line takes the cells of
//! each in turn, cutting double-width characters where one grid covers half
//! of them and blending the see-through ones with what is below.
//!
//! What a glyph's text is, how wide it is and what an attribute number
//! stands for are the program's.

#![forbid(unsafe_code)]

mod flat;
mod grid;
mod line;
mod put;
mod span;
mod unsent;

pub use flat::{Area, Edges, Flat, Flattening, topmost};
pub use grid::{Blank, Cells, Grid};
pub use line::{Cluster, Line};
pub use put::{Put, Run, Vcols};
pub use span::{Span, Written};
pub use unsent::Unsent;

/// The number of a cell's attributes. 0 is none and a negative one is
/// [`UNSHOWN`].
pub type Attr = i32;

/// The attributes of a cell whose content has not been shown to anyone, so
/// that whatever is drawn there next counts as a change.
pub const UNSHOWN: Attr = -1;

/// What an empty cell holds. The right half of a double-width character is
/// not this but [`Glyph::EMPTY`](cells::Glyph::EMPTY).
pub const SPACE: cells::Glyph = cells::Glyph::ascii(b' ');
