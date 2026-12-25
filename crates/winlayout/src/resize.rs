//! Giving a frame another size, with everything in it. The frames around it are
//! left as they are.

use crate::minimum::Favored;
use crate::tree::{Axis, FrameIx, Step, Tree};

impl Tree {
    /// Give `frame` the size `size` along `axis`, and share the difference
    /// between the frames in it.
    ///
    /// The last frame is the first to grow or shrink, or the first one with
    /// `from_start`. With `keep_fixed`, windows that are to keep their size are
    /// left out.
    ///
    /// The frame ends up larger than `size` when that does not hold what is in
    /// it.
    pub fn resize(
        &mut self,
        axis: Axis,
        frame: FrameIx,
        mut size: i32,
        from_start: bool,
        keep_fixed: bool,
    ) {
        if self.window(frame).is_some() {
            self.resize_window(axis, frame, size);
        } else if self.shares(axis, frame) {
            let mut givers = self.givers(axis, frame, from_start, keep_fixed);
            givers.reverse(); // to pop from
            let Some(first) = givers.pop() else {
                return;
            };
            let extra = size - self.size(axis, frame);
            if extra > 0 {
                let grown = self.size(axis, first) + extra;
                self.resize(axis, first, grown, from_start, keep_fixed);
            } else if extra < 0 {
                let mut giver = Some(first);
                let mut missing = -extra;
                while let Some(child) = giver {
                    missing -= self.take(axis, child, missing, from_start, keep_fixed);
                    if missing <= 0 {
                        break;
                    }
                    giver = givers.pop();
                    if giver.is_none() {
                        // Nothing left to take from: the frame stays larger.
                        size += missing;
                    }
                }
            }
        } else {
            // All frames in it get the size. If one of them can not get that
            // small, all others follow it.
            'retry: loop {
                for child in self.children(frame).to_vec() {
                    self.resize(axis, child, size, from_start, keep_fixed);
                    if self.size(axis, child) > size {
                        size = self.size(axis, child);
                        continue 'retry;
                    }
                }
                break;
            }
        }
        self.put_size(axis, frame, size);
    }

    /// Give the top the size `size` along `axis`. Windows that are to keep their
    /// size do, unless it can not be done without them.
    pub fn resize_top(&mut self, axis: Axis, size: i32) {
        let top = self.top();
        self.resize(axis, top, size, false, true);
        let fits = self.size(axis, top) == size
            && (self.shares(axis, top)
                || self
                    .children(top)
                    .iter()
                    .all(|&child| self.size(axis, child) == size));
        if !fits {
            self.resize(axis, top, size, false, false);
        }
    }

    /// Take up to `missing` from `child`, and answer how much that was.
    fn take(
        &mut self,
        axis: Axis,
        child: FrameIx,
        missing: i32,
        from_start: bool,
        keep_fixed: bool,
    ) -> i32 {
        let old = self.size(axis, child);
        let new = (old - missing).max(self.min_size(axis, child, Favored::Current));
        self.resize(axis, child, new, from_start, keep_fixed);
        match axis {
            // What it really gave: a frame with a 'winfixwidth' window in it may
            // stay wider than asked (neovim #42783).
            Axis::Width => old - self.size(axis, child),
            Axis::Height => old - new,
        }
    }

    /// The frames in `frame` in the order in which they grow or shrink.
    fn givers(
        &self,
        axis: Axis,
        frame: FrameIx,
        from_start: bool,
        keep_fixed: bool,
    ) -> Vec<FrameIx> {
        let children = self.children(frame).iter().copied();
        let mut givers: Vec<_> = children
            .filter(|&child| !keep_fixed || !self.is_fixed(axis, child))
            .collect();
        if !from_start {
            givers.reverse();
        }
        givers
    }

    /// The frame of a window gets the size `size`: the window has what the
    /// borders leave.
    pub(crate) fn resize_window(&mut self, axis: Axis, frame: FrameIx, size: i32) {
        if self.at_far_edge(axis, frame) {
            // The edge of the screen needs no separator.
            self.step(
                frame,
                match axis {
                    Axis::Width => Step::NoSeparatorRight,
                    Axis::Height => Step::NoSeparatorBelow,
                },
            );
        }
        let window = self.window(frame).expect("the frame holds a window");
        // Splitting a tiny window asks for less than nothing for a moment.
        let inner = (size - window.border(axis)).max(0);
        match axis {
            Axis::Width => self.step(frame, Step::Width(inner)),
            Axis::Height if window.height != inner => self.step(frame, Step::Height(inner)),
            Axis::Height => {}
        }
        self.put_size(axis, frame, size);
    }
}
