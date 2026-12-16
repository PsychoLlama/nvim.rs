//! The tree of changes that a text went through.
//!
//! A change is what one undo takes back: some [`Edit`]s, each with the lines
//! that were there before. Making a change after an undo does not throw away
//! what was undone, but starts a new branch. So the changes are a tree, and any
//! state that the text ever had can be gone back to.
//!
//! This crate knows which changes there are and where in the tree the text is.
//! It never sees the text. Who uses a [`Tree`] puts the lines back, and tells:
//!
//! 1. Before lines change: [`Tree::start`] a change, unless the last one is still
//!    [open](Tree::is_closed), and [`Tree::record`] the lines.
//! 2. When the user is done with it: [`Tree::close`].
//! 3. To go back or forward: choose a change with [`Tree::step_back`],
//!    [`Tree::step_forward`] or [`Tree::seek`], swap the lines of its edits with
//!    those in the text, and say so with [`Tree::set_moved`].
//!
//! Lines are of any type `L`, and with each change goes a `T`, for what else is
//! to be put back.
//!
//! ```
//! use pos::LineNr;
//! use undotree::{Edit, Goal, Tree};
//!
//! let mut tree: Tree<&str, ()> = Tree::default();
//! for (time, line) in [(10, "one"), (20, "two")] {
//!     // The first line is replaced, so the next line stays number 2.
//!     tree.start(1000, time, ());
//!     let edit = Edit::new(LineNr::ZERO, vec![line]);
//!     tree.record(edit, LineNr::new(2), LineNr::ZERO, LineNr::ONE);
//!     tree.close(LineNr::ONE).unwrap();
//! }
//!
//! // Undo the second change.
//! assert!(tree.step_back(true));
//! let change = tree.change(tree.current()).unwrap();
//! assert_eq!(change.number(), 2);
//! assert_eq!(change.edits.newest_first().next().unwrap().lines, ["two"]);
//! tree.set_moved(tree.current(), true);
//! assert_eq!(tree.number(), 1);
//!
//! // There is nothing that far back.
//! assert!(tree.seek(Goal::Changes(-1), 30).is_ok());
//! assert!(tree.seek(Goal::Number(3), 30).is_err());
//! ```
//!
//! Original: `src/nvim/undo.c`, Vim/Neovim, Vim license.

mod change;
mod edit;
mod link;
mod record;
mod restore;
mod seek;
mod step;
mod tree;

pub use change::Change;
pub use edit::{Edit, Edits};
pub use link::{Link, Links};
pub use record::Fault;
pub use restore::{Defect, Parts};
pub use seek::{Goal, NotFound, Path, Progress};
pub use tree::{KeptLine, Tree, Visit};
