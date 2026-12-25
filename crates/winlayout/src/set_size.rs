//! Giving a frame another size at the cost of the frames around it.

use crate::minimum::Favored;
use crate::tree::{Axis, FrameIx, Tree};

impl Tree {
    /// Give `frame` the size `size` along `axis`, or as near to it as there is
    /// room for.
    ///
    /// With `from_start` the top or left edge stays: the frames after it give
    /// first, then those before it. Without, the other edge stays. When its row
    /// or column has not enough, that grows first.
    ///
    /// A frame that starts at the top can also take rows from the command line.
    pub fn set_size(&mut self, axis: Axis, frame: FrameIx, size: i32, from_start: bool) {
        if self.size(axis, frame) == size {
            return;
        }
        let Some(parent) = self.parent(frame) else {
            // The width is the screen's. The height can come from the command
            // line.
            if axis == Axis::Height && size > 0 {
                self.resize_top_with_cmdline(size, false);
            }
            return;
        };
        if !self.shares(axis, parent) {
            // Those beside it have the same size, so it is the parent's.
            let least = self.min_size(axis, parent, Favored::Current);
            self.set_size(axis, parent, size.max(least), from_start);
            return;
        }

        let mut room = self.room(axis, parent, frame, from_start);
        if size > room.all() && !self.fills_screen(axis, frame) {
            // Let the parent grow, and look again.
            let target = size
                .saturating_add(self.min_size(axis, parent, Favored::Nobody))
                .saturating_sub(self.limits(axis).minimum)
                .saturating_sub(1);
            self.set_size(axis, parent, target, from_start);
            room = self.room(axis, parent, frame, from_start);
        }
        let size = size.min(room.all());

        // How much to take from other frames, or to give them.
        let mut take = size - self.size(axis, frame);
        let mut reserved = room.reserved;
        if size > room.all() - reserved {
            // The windows that are to keep their size have to give as well.
            reserved = room.all() - size;
        }
        let others = room.frames - self.size(axis, frame);
        let few = match axis {
            Axis::Width => others < reserved,
            Axis::Height => others <= reserved,
        };
        let mut beside = self.children(parent).iter().filter(|&&at| at != frame);
        if take < 0 && (few || beside.all(|&at| self.is_fixed_window(axis, at))) {
            // Only such windows are left to take what this one gives.
            reserved = 0;
        }
        if take > 0 && room.cmdline > 0 {
            let rows = room.cmdline.min(take);
            take -= rows;
            let top = self.top();
            self.put_size(axis, top, self.size(axis, top) + rows);
        }

        self.resize(axis, frame, size, false, false);

        let givers = [from_start, !from_start].map(|after| self.beside(frame, after));
        for giver in givers.into_iter().flatten() {
            if take == 0 {
                break;
            }
            let old = self.size(axis, giver);
            let least = self.min_size(axis, giver, Favored::Current);
            let new = if reserved > 0 && self.is_fixed_window(axis, giver) {
                if reserved >= old {
                    reserved -= old;
                    continue;
                }
                let new = reserved.max(old - take).max(least);
                reserved = 0;
                new
            } else {
                least.max(old - take)
            };
            take -= old - new;
            self.resize(axis, giver, new, false, false);
        }
    }

    /// Whether `frame` spans the screen across `axis`. Then its row or column is
    /// all there is along `axis`.
    fn fills_screen(&self, axis: Axis, frame: FrameIx) -> bool {
        let screen = self.settings.screen;
        match axis {
            Axis::Width => {
                let rows = screen.rows - self.settings.cmdline.height - self.rows_around();
                self.size(Axis::Height, frame) >= rows
            }
            Axis::Height => self.size(Axis::Width, frame) == screen.columns,
        }
    }

    /// How large `frame` can get in `parent`.
    fn room(&self, axis: Axis, parent: FrameIx, frame: FrameIx, from_start: bool) -> Room {
        let mut frames = 0;
        let mut reserved = 0;
        for &child in self.children(parent) {
            if child == frame {
                frames += self.size(axis, child);
                continue;
            }
            frames += self.spare(axis, child);
            if self.is_fixed_window(axis, child) {
                reserved += self.size(axis, child);
            }
        }
        // Only the frame at the bottom of the screen reaches the command line.
        let reaches = axis == Axis::Height && from_start && self.fills_screen(axis, frame);
        let cmdline = if reaches {
            let last = self
                .window(self.last())
                .expect("the last frame has a window");
            let below = last.row + last.height + last.border(axis);
            let screen = self.settings.screen;
            let end = screen.rows - self.settings.cmdline.height - screen.global_status;
            (end - below).max(0)
        } else {
            0
        };
        Room {
            frames,
            cmdline,
            reserved,
        }
    }
}

/// How large a frame can get.
#[derive(Debug)]
struct Room {
    /// With what the frames beside it can do without.
    frames: i32,
    /// Rows between the windows and the command line.
    cmdline: i32,
    /// What the fixed windows beside it have.
    reserved: i32,
}

impl Room {
    fn all(&self) -> i32 {
        self.frames + self.cmdline
    }
}
