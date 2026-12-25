//! How small a frame can get, and which frames keep their size.

use crate::tree::{Axis, Content, FrameIx, Tree};

/// Which window counts for more than the minimum.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Favored {
    /// The current window: it keeps one row and column, even when others may
    /// have none.
    Current,
    /// No window.
    Nobody,
    /// This one is about to be the current window, and is to have 'winwidth' and
    /// 'winheight'.
    Next(FrameIx),
}

impl Tree {
    /// The size that `frame` can not go below along `axis`.
    ///
    /// Sums stop at the largest number: 'winwidth' can be anything.
    #[must_use]
    pub fn min_size(&self, axis: Axis, frame: FrameIx, favored: Favored) -> i32 {
        let children = match &self.frames[frame.0].content {
            Content::Window(window) => {
                let limits = self.limits(axis);
                let mut around = window.border(axis);
                if axis == Axis::Height {
                    around += window.winbar;
                }
                if favored == Favored::Next(frame) {
                    return limits.wanted.saturating_add(around);
                }
                let keeps_one = limits.minimum == 0
                    && favored == Favored::Current
                    && self.current == Some(frame);
                return limits.minimum.saturating_add(around) + i32::from(keeps_one);
            }
            Content::Branch(_, children) => children,
        };
        let sizes = children
            .iter()
            .map(|&child| self.min_size(axis, child, favored));
        if self.shares(axis, frame) {
            sizes.fold(0, i32::saturating_add)
        } else {
            sizes.fold(0, i32::max)
        }
    }

    /// How much `frame` can give away along `axis`.
    pub(crate) fn spare(&self, axis: Axis, frame: FrameIx) -> i32 {
        self.size(axis, frame) - self.min_size(axis, frame, Favored::Current)
    }

    /// Whether 'winfixwidth' or 'winfixheight' keep `frame` at its size.
    ///
    /// Of the frames that share the room all have to be fixed. Of those that all
    /// have the size of the whole, one is enough.
    #[must_use]
    pub fn is_fixed(&self, axis: Axis, frame: FrameIx) -> bool {
        match &self.frames[frame.0].content {
            Content::Window(_) => self.is_fixed_window(axis, frame),
            Content::Branch(layout, children) => {
                let mut fixed = children.iter().map(|&child| self.is_fixed(axis, child));
                if layout.shares() == axis {
                    fixed.all(|fixed| fixed)
                } else {
                    fixed.any(|fixed| fixed)
                }
            }
        }
    }

    /// Whether `frame` holds a window that is to keep its size.
    pub(crate) fn is_fixed_window(&self, axis: Axis, frame: FrameIx) -> bool {
        self.window(frame).is_some_and(|window| match axis {
            Axis::Width => window.fixed_width,
            Axis::Height => window.fixed_height,
        })
    }
}
