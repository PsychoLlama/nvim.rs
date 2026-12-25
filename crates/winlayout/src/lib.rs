//! How a screen is shared between windows.
//!
//! The screen is a [`Tree`] of frames. A frame holds one window, or a row or a
//! column of more frames. Giving a frame another size takes the room from the
//! frames around it, or gives it to them.
//!
//! This crate works out the sizes and touches no window. Who uses it:
//!
//! 1. Builds a [`Tree`] of what is on the screen, with the [`Settings`] that
//!    bear on it.
//! 2. Asks for one change: [`Tree::resize`], [`Tree::set_size`],
//!    [`Tree::equalize`], [`Tree::drag_status_line`] and so on.
//! 3. Does the [`Tree::steps`] to the frames and windows, in order.
//!
//! Widths and heights follow the same rules with the axes exchanged. Where the
//! two differ, the code says so.
//!
//! ```
//! use winlayout::{Axis, Layout, Settings, Tree, Window};
//!
//! let mut tree = Tree::new(Settings::default());
//! let column = tree.add_branch(None, Layout::Column, 80, 24);
//! let window = Window { width: 80, height: 11, status: 1, ..Window::default() };
//! let top = tree.add_window(Some(column), 80, 12, window.clone());
//! let bottom = tree.add_window(Some(column), 80, 12, window);
//!
//! tree.set_size(Axis::Height, top, 16, true);
//! assert_eq!(tree.size(Axis::Height, top), 16);
//! assert_eq!(tree.size(Axis::Height, bottom), 8);
//! ```
//!
//! Original: `src/nvim/window.c`, Vim/Neovim, Vim license.

mod cmdline;
mod drag;
mod equal;
mod minimum;
mod resize;
mod set_size;
mod tree;

pub use cmdline::NoRoom;
pub use minimum::Favored;
pub use tree::{Axis, Cmdline, FrameIx, Layout, Limits, Screen, Settings, Step, Tree, Window};
