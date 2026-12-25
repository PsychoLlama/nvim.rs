//! Making windows the same size.

use crate::minimum::Favored;
use crate::tree::{Axis, FrameIx, Step, Tree};

/// A part of the screen.
#[derive(Clone, Copy, Debug)]
struct Area {
    row: i32,
    column: i32,
    width: i32,
    height: i32,
}

impl Area {
    /// Where it starts along `axis`, and how long it is.
    fn along(self, axis: Axis) -> (i32, i32) {
        match axis {
            Axis::Width => (self.column, self.width),
            Axis::Height => (self.row, self.height),
        }
    }

    /// The part of it from `start` on, `size` long.
    fn part(self, axis: Axis, start: i32, size: i32) -> Area {
        match axis {
            Axis::Width => Area {
                column: start,
                width: size,
                ..self
            },
            Axis::Height => Area {
                row: start,
                height: size,
                ..self
            },
        }
    }
}

/// What is asked of [`Tree::equalize`].
#[derive(Debug)]
struct Request {
    next: Option<FrameIx>,
    only_around_next: bool,
    only: Option<Axis>,
}

/// What a row or column has to give out, the minimum sizes not counted.
#[derive(Debug, Default)]
struct Share {
    room: i32,
    /// For this many windows.
    windows: i32,
    /// What the next current window gets.
    next_size: i32,
    /// The sizes of the frames that keep theirs, by their place in the row or
    /// column. None do when there is no room to choose.
    fixed: Vec<Option<i32>>,
}

impl Tree {
    /// Share the screen equally between the windows, along both axes or `only`
    /// one.
    ///
    /// `next` holds the window that is about to be the current one, and gets
    /// 'winwidth' and 'winheight' if there is room.
    ///
    /// With `only_around_next` the frames at the top of the tree are left alone
    /// when they have their size already and `next` is not in them.
    ///
    /// Answers whether a window changed its size or place.
    pub fn equalize(
        &mut self,
        next: Option<FrameIx>,
        only_around_next: bool,
        only: Option<Axis>,
    ) -> bool {
        let top = self.top();
        let area = Area {
            row: self.settings.screen.tabline,
            column: 0,
            width: self.settings.screen.columns,
            height: self.size(Axis::Height, top),
        };
        let request = Request {
            next,
            only_around_next,
            only,
        };
        self.equalize_in(&request, top, area)
    }

    fn equalize_in(&mut self, request: &Request, frame: FrameIx, area: Area) -> bool {
        let axis = match (self.window(frame), self.shares(Axis::Width, frame)) {
            (Some(_), _) => return self.put_window(frame, area),
            (None, true) => Axis::Width,
            (None, false) => Axis::Height,
        };
        self.put_size(Axis::Width, frame, area.width);
        self.put_size(Axis::Height, frame, area.height);

        let skipped = request.only.is_some_and(|only| only != axis);
        let (mut start, mut left) = area.along(axis);
        let mut share = if skipped {
            Share::default()
        } else {
            self.share(axis, frame, request.next, start, left)
        };
        let mut changed = false;
        let children = self.children(frame).to_vec();
        for (at, &child) in children.iter().enumerate() {
            let has_next = request.next.is_some_and(|next| self.holds(child, next));
            let size = if at + 1 == children.len() {
                // All that remains, so that nothing is lost to rounding.
                left
            } else if skipped {
                self.size(axis, child)
            } else if let Some(size) = share.fixed.get(at).copied().flatten() {
                size
            } else {
                self.give(axis, child, request.next, has_next, &mut share)
            };
            let leave = request.only_around_next
                && skipped
                && self.parent(frame).is_none()
                && size == self.size(axis, child)
                && !has_next;
            if !leave {
                changed |= self.equalize_in(request, child, area.part(axis, start, size));
            }
            start += size;
            left -= size;
        }
        changed
    }

    /// The window in `frame` gets `area`.
    fn put_window(&mut self, frame: FrameIx, area: Area) -> bool {
        let window = self.window(frame).expect("the caller found a window");
        let same = (window.row, window.column) == (area.row, area.column)
            && self.size(Axis::Width, frame) == area.width
            && self.size(Axis::Height, frame) == area.height;
        if same {
            return false;
        }
        self.step(frame, Step::Row(area.row));
        self.resize_window(Axis::Height, frame, area.height);
        self.step(frame, Step::Column(area.column));
        self.resize_window(Axis::Width, frame, area.width);
        true
    }

    /// Take the size of `child` out of `share`: its part for each of its
    /// windows, on top of its minimum.
    fn give(
        &self,
        axis: Axis,
        child: FrameIx,
        next: Option<FrameIx>,
        has_next: bool,
        share: &mut Share,
    ) -> i32 {
        let least = self.min_size(axis, child, Favored::Nobody);
        // The next current window is counted apart.
        let windows = self.windows_in(axis, child, least) - i32::from(has_next);
        let mut size = if share.windows == 0 {
            share.room
        } else {
            (windows * share.room + share.windows / 2) / share.windows
        };
        share.room -= size;
        share.windows -= windows;
        if has_next {
            let with_next = self.min_size(axis, child, favor(next));
            share.next_size -= self.limits(axis).wanted - (with_next - least);
            if axis == Axis::Width {
                share.next_size = share.next_size.max(0);
            }
            size += share.next_size;
        }
        size + least
    }

    /// What `frame` has to give out in the `length` cells from `start`.
    fn share(
        &self,
        axis: Axis,
        frame: FrameIx,
        next: Option<FrameIx>,
        start: i32,
        length: i32,
    ) -> Share {
        let limits = self.limits(axis);
        let edge = self.edge(axis, start, length);
        let least = self.min_size(axis, frame, Favored::Nobody);
        let mut windows = self.windows_in(axis, frame, least + edge);
        let has_next = next.is_some_and(|next| self.holds(frame, next));
        let children = self.children(frame);
        let mut fixed = vec![None; children.len()];

        let mut room = length - self.min_size(axis, frame, favor(next));
        let next_size = if room < 0 {
            // Not even enough for 'winwidth' or 'winheight'. The next current
            // window gets all there is.
            let next_size = limits.wanted + room;
            room = 0;
            next_size
        } else {
            let mut next_is_fixed = false;
            for (at, &child) in children.iter().enumerate() {
                if !self.is_fixed(axis, child) {
                    continue;
                }
                // It keeps its size if that is possible.
                let least = self.min_size(axis, child, Favored::Nobody);
                let mut size = self.size(axis, child);
                if next.is_some_and(|next| self.holds(child, next)) {
                    room += self.min_size(axis, child, favor(next)) - least;
                    next_is_fixed = true;
                    size = size.max(limits.wanted);
                } else {
                    let edge = if at + 1 == children.len() { edge } else { 0 };
                    windows -= self.windows_in(axis, child, least + edge);
                }
                room -= size - least;
                if room < 0 {
                    size += room;
                    room = 0;
                }
                fixed[at] = Some(size);
            }
            if next_is_fixed || !has_next {
                0
            } else if windows > 1 && (room + (windows - 2)) / (windows - 1) > limits.wanted {
                // All windows can be larger than 'winwidth' or 'winheight'.
                let others = windows - 1;
                let all = room + limits.wanted + others * limits.minimum + others;
                let next_size = all / windows;
                room -= next_size - limits.wanted;
                next_size
            } else {
                limits.wanted
            }
        };
        Share {
            room,
            windows: windows - i32::from(has_next),
            next_size,
            fixed,
        }
    }

    /// How many windows fit in `size` cells of `frame`, each with its minimum.
    fn windows_in(&self, axis: Axis, frame: FrameIx, size: i32) -> i32 {
        // One for the separator or status line.
        let each = self.limits(axis).minimum.saturating_add(1);
        if axis == Axis::Width {
            return size / each;
        }
        let winbar = |frame| self.first_window(frame).map_or(0, |window| window.winbar);
        if !self.shares(axis, frame) {
            return size / (each + winbar(frame));
        }
        if self.settings.screen.global_winbar {
            return size / (each + 1);
        }
        // The frames that are there first.
        let mut left = size;
        let mut windows = 0;
        for &child in self.children(frame) {
            let cost = each + winbar(child);
            if left < cost {
                break;
            }
            left -= cost;
            windows += 1;
        }
        // The others would have no window bar.
        windows + left / each
    }

    /// The cell that the last window in a row or column does not need: the edge
    /// of the screen has no separator, and may have no status line.
    fn edge(&self, axis: Axis, start: i32, length: i32) -> i32 {
        let screen = self.settings.screen;
        let end = start + length;
        i32::from(match axis {
            Axis::Width => end == screen.columns,
            Axis::Height => {
                (end >= self.settings.cmdline.row && screen.no_last_status)
                    || screen.global_status > 0
            }
        })
    }
}

fn favor(next: Option<FrameIx>) -> Favored {
    next.map_or(Favored::Nobody, Favored::Next)
}
