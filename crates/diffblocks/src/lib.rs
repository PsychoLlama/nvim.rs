//! What differs between up to eight texts.
//!
//! One of the texts is compared with each of the others, by the diff engine of
//! [`xdiff`] ([`Engine`]) or by a program whose output is read ([`read_hunks`]).
//! [`Blocks`] merges the [`Hunk`]s that come out of that to a list of
//! [`Block`]s: places where not all the texts are the same, with the lines that
//! each text has there.
//!
//! The list answers what to show for a line ([`Blocks::status`]), what has
//! changed inside it ([`Blocks::look_inside`]) and which line of another text
//! belongs next to it ([`Blocks::beside`]). When a text is edited, the list is
//! kept in step ([`Blocks::change_lines`]) until the texts are compared again.
//!
//! ```
//! use diffblocks::{Blocks, Engine, Hunk, LineKind, MAX_SIDES, Rules, Sides, Texts};
//! use pos::LineNr;
//! use unicode::WordSet;
//!
//! struct Files(Vec<Vec<&'static str>>);
//!
//! impl Texts for Files {
//!     fn sides(&self) -> Sides {
//!         (0..self.0.len()).collect()
//!     }
//!     fn line_count(&self, side: usize) -> LineNr {
//!         LineNr::from_index(self.0[side].len() - 1)
//!     }
//!     fn with_line<R>(&self, side: usize, lnum: LineNr, f: impl FnOnce(&[u8]) -> R) -> R {
//!         f(self.0[side][lnum.index()].as_bytes())
//!     }
//!     fn words(&self, _side: usize) -> WordSet {
//!         WordSet::ASCII
//!     }
//! }
//!
//! let files = Files(vec![vec!["one", "two", "four"], vec!["one", "2", "three", "four"]]);
//! let rules = Rules::default();
//! let hunks = Engine::default().hunks(rules, b"one\ntwo\nfour\n", b"one\n2\nthree\nfour\n")?;
//!
//! let mut blocks = Blocks::default();
//! blocks.merge(files.sides(), 0, 1, hunks);
//! // "two" is not the same in both, and there is a line less.
//! let status = blocks.status(&files, rules, None, 0, LineNr::new(2));
//! assert_eq!(status.line, LineKind::Changed);
//! let status = blocks.status(&files, rules, None, 0, LineNr::new(3));
//! assert_eq!((status.line, status.filler), (LineKind::Same, 1));
//! assert_eq!(blocks.beside(1, 0, LineNr::new(2)), Some(LineNr::new(2)));
//! # Ok::<(), diffblocks::EngineError>(())
//! ```

#![forbid(unsafe_code)]

mod align;
mod beside;
mod block;
mod edit;
mod engine;
mod hunk;
mod inline;
mod rules;
mod status;
mod texts;
mod token;

pub use beside::{Direction, Top};
pub use block::{Block, Blocks, Span};
pub use edit::Edit;
pub use engine::{Engine, EngineError};
pub use hunk::{Hunk, read_hunks};
pub use inline::{Inline, LineChanges, Range};
pub use rules::Rules;
pub use status::{LineKind, Status};
pub use texts::{MAX_SIDES, Sides, Texts};
