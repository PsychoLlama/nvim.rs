//! Folds: ranges of lines that nest, and that are drawn as one line when they
//! are closed.
//!
//! [`Folds`] is the tree of them for one view of a text. It follows the text
//! when lines come, go ([`Folds::change_lines`]) and move
//! ([`Folds::move_lines`]), says what is closed ([`Folds::look`]), and opens,
//! closes, makes and deletes folds by hand. The line numbers of a fold are
//! relative to the one around it, so that only the folds over a change and
//! those behind it on the same level have to be touched.
//!
//! [`update`] makes the tree follow from a level for each line, that a
//! [`Host`] knows. Only the changed lines are asked for, and folds that stay
//! keep their state.
//!
//! What gives a line its level, what is drawn for a closed fold and the
//! options are the caller's.

#![forbid(unsafe_code)]

mod lines;
mod state;
mod tree;
mod update;

pub use lines::Shift;
pub use state::{At, Changed, Motion, View};
pub use tree::{Fold, Folds, Span, State};
pub use update::{Host, Line, MAX_LEVEL, Method, Update, update};
