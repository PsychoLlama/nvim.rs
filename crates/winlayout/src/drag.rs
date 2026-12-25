//! Moving the border between two frames, as the mouse does.

use crate::tree::{Axis, FrameIx, Tree};

impl Tree {
    /// Move the status line below `frame` down by `rows`, or up when negative.
    ///
    /// Below the last frame is the command line, which gives and takes as well.
    ///
    /// Answers whether there was room to move it at all.
    pub fn drag_status_line(&mut self, frame: FrameIx, rows: i32) -> bool {
        let axis = Axis::Height;
        let top = self.top();
        // Find the column that the status line divides, and the frame in it that
        // ends there.
        let mut column = frame;
        let mut above = frame;
        if let Some(parent) = self.parent(frame) {
            column = parent;
            if !self.shares(axis, parent) {
                above = column;
                column = self.parent(column).unwrap_or(top);
            }
        }
        while above != top && self.next(above).is_none() {
            // The last one in its column: skip the row that the column is in.
            above = self.parent(column).unwrap_or(top);
            column = self.parent(above).unwrap_or(top);
        }

        let below = self.beside(above, true);
        let mut room;
        if rows < 0 {
            room = self.spare(axis, above) + self.spares(axis, &self.beside(above, false));
        } else {
            let line = self.settings.cmdline;
            room = self.settings.screen.rows - line.row;
            if !below.is_empty() {
                // Only the last status line can take rows from it.
                room -= line.height + self.settings.screen.global_status;
            } else if line.minimum > 0 {
                room -= 1;
            }
            room = room.max(0) + self.spares(axis, &below);
        }
        self.drag(axis, above, rows, room)
    }

    /// Move the separator on the right of `frame` right by `columns`, or left
    /// when negative: [`Tree::drag_status_line`], but nothing gives way at the
    /// edge of the screen.
    pub fn drag_separator(&mut self, frame: FrameIx, columns: i32) -> bool {
        let axis = Axis::Width;
        let Some(mut row) = self.parent(frame) else {
            return false;
        };
        let mut before = frame;
        if !self.shares(axis, row) {
            before = row;
            let Some(parent) = self.parent(row) else {
                return false; // only a column of windows
            };
            row = parent;
        }
        while self.next(before).is_none() {
            // The last one in its row: skip the column that the row is in.
            let Some(column) = self.parent(row) else {
                return false; // at the edge of the screen
            };
            before = row;
            row = column;
            if let Some(parent) = self.parent(row) {
                before = row;
                row = parent;
            }
        }
        let after = self.beside(before, true);
        let room = if columns < 0 {
            self.spare(axis, before) + self.spares(axis, &self.beside(before, false))
        } else {
            self.spares(axis, &after)
        };
        self.drag(axis, before, columns, room)
    }

    fn spares(&self, axis: Axis, frames: &[FrameIx]) -> i32 {
        frames.iter().map(|&frame| self.spare(axis, frame)).sum()
    }

    /// Move the far edge of `frame` by `offset`, for which the frames on that
    /// side have `room`.
    fn drag(&mut self, axis: Axis, frame: FrameIx, offset: i32, room: i32) -> bool {
        let back = offset < 0;
        let mut missing = offset.saturating_abs().min(room);
        if missing <= 0 {
            return false;
        }
        let (grows, shrink) = if back {
            let mut shrink = vec![frame];
            shrink.extend(self.beside(frame, false));
            (self.next(frame), shrink)
        } else {
            (Some(frame), self.beside(frame, true))
        };
        if let Some(grows) = grows {
            self.resize_dragged(axis, grows, self.size(axis, grows) + missing, back);
        }
        for giver in shrink {
            let given = self.spare(axis, giver).min(missing);
            self.resize_dragged(axis, giver, self.size(axis, giver) - given, !back);
            missing -= given;
            if missing <= 0 {
                break;
            }
        }
        true
    }

    fn resize_dragged(&mut self, axis: Axis, frame: FrameIx, size: i32, from_start: bool) {
        if axis == Axis::Height && frame == self.top() {
            self.resize_top_with_cmdline(size, from_start);
        } else {
            self.resize(axis, frame, size, from_start, false);
        }
    }
}
