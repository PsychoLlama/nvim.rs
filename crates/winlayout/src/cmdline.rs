//! The command line below the tree, which gives and takes rows.

use crate::minimum::Favored;
use crate::tree::{Axis, Cmdline, FrameIx, Step, Tree};

/// The windows can not get small enough for the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoRoom;

impl Tree {
    /// Take the rows for the command line's new height from the frames at the
    /// bottom, or give them back.
    ///
    /// # Errors
    ///
    /// When the frames do not have that many. The command line gets what there
    /// is.
    pub fn fit_cmdline(&mut self) -> Result<(), NoRoom> {
        let mut answer = Ok(());
        let height = Axis::Height;

        // The frame at the bottom that is as wide as the screen.
        let mut frame = self.last();
        while self.size(Axis::Width, frame) != self.settings.screen.columns
            && let Some(parent) = self.parent(frame)
        {
            frame = parent;
        }
        let mut frames = vec![frame];
        frames.extend(self.beside(frame, false));
        // Not a window that is to keep its height, if there is another.
        let last = frames.len() - 1;
        let fixed = frames[..last]
            .iter()
            .take_while(|&&frame| self.is_fixed_window(height, frame))
            .count();
        let mut frames = frames.drain(fixed..);

        let line = self.settings.cmdline;
        let mut fitted = line.fitted;
        if line.resizes_windows {
            let mut frame = frames.next();
            while line.height > fitted {
                let Some(giver) = frame else {
                    self.settings.cmdline.height = fitted;
                    answer = Err(NoRoom);
                    break;
                };
                let rows = (line.height - fitted).min(self.spare(height, giver));
                self.grow_with_parents(giver, -rows);
                fitted += rows;
                frame = frames.next();
            }
            if self.settings.cmdline.height < fitted
                && let Some(taker) = frame
            {
                self.grow_with_parents(taker, fitted - line.height);
            }
        }
        self.place();
        let line = &mut self.settings.cmdline;
        line.row = self.settings.screen.rows - line.height;
        line.fitted = line.height;
        line.minimum = line.height;
        answer
    }

    /// Add `rows` to `frame` and to all frames that it is in.
    fn grow_with_parents(&mut self, frame: FrameIx, rows: i32) {
        let height = Axis::Height;
        self.resize(height, frame, self.size(height, frame) + rows, false, false);
        let mut at = frame;
        while let Some(parent) = self.parent(at) {
            self.put_size(height, parent, self.size(height, parent) + rows);
            at = parent;
        }
    }

    /// Give the top the height `rows`. The difference comes from the command
    /// line, or goes there.
    pub(crate) fn resize_top_with_cmdline(&mut self, rows: i32, from_start: bool) {
        let height = Axis::Height;
        let top = self.top();
        let Cmdline {
            height: old,
            minimum,
            ..
        } = self.settings.cmdline;
        let wanted = old
            .saturating_add(self.size(height, top))
            .saturating_sub(rows);
        let new = wanted.max(minimum);
        if new != old {
            self.settings.cmdline.height = new;
            let new = new.min(self.settings.screen.rows - self.min_rows() + 1);
            self.settings.cmdline.height = new;
            if new != old || self.rows_taken() != self.settings.screen.rows - new {
                let fits = self.fit_cmdline();
                self.settings.cmdline.minimum = minimum;
                self.step(top, Step::Cmdline(self.settings.cmdline, fits));
            }
        }
        let left = self.settings.screen.rows - self.settings.cmdline.height - self.rows_around();
        self.resize(height, top, rows.min(left), from_start, false);
    }

    /// The fewest rows that all of the screen can do with.
    fn min_rows(&self) -> i32 {
        self.min_size(Axis::Height, self.top(), Favored::Current)
            + self.rows_around()
            + i32::from(self.settings.cmdline.height > 0)
    }

    /// The tab line and the status line of all windows.
    pub(crate) fn rows_around(&self) -> i32 {
        self.settings.screen.tabline + self.settings.screen.global_status
    }

    fn rows_taken(&self) -> i32 {
        self.rows_around() + self.size(Axis::Height, self.top())
    }
}
