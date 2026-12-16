//! Keeping folds where their lines are.

use crate::tree::{Fold, Folds, Span};
use pos::LineNr;

/// What happens to changed lines.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Shift {
    /// They go down this many lines, or up.
    By(i32),
    /// They are deleted.
    Deleted,
}

impl Folds {
    /// The lines in `span` change, and all lines below go down by `below`, or
    /// up.
    pub fn change_lines(&mut self, span: Span, shift: Shift, below: i32) {
        self.change(span, span.first, shift, below);
    }

    /// A line comes above `lnum`, and it belongs to what is above it: a fold
    /// that ends there grows.
    pub fn add_line(&mut self, lnum: LineNr) {
        let span = Span {
            first: lnum - 1,
            last: LineNr::MAX,
        };
        self.change(span, lnum, Shift::By(1), 0);
    }

    /// [`change_lines`](Self::change_lines), but a fold that starts in front
    /// of `top` does not go along.
    fn change(&mut self, span: Span, top: LineNr, shift: Shift, below: i32) {
        let Span { first, last } = span;
        let mut i = self.find_or_below(first);
        while let Some(fold) = self.0.get_mut(i) {
            let offset = fold.top.get();
            // The change, as it is for the folds in this one.
            let inner = Span {
                first: first - offset,
                last: last - offset,
            };
            let rest = Span {
                first: LineNr::ZERO,
                ..inner
            };
            if fold.top > last {
                // Below the change.
                if below == 0 {
                    break;
                }
                fold.top += below;
            } else if fold.top >= top && fold.last() <= last {
                // In the change.
                match shift {
                    Shift::Deleted => {
                        self.0.remove(i);
                        continue;
                    }
                    Shift::By(count) => fold.top += count,
                }
            } else if fold.top < top {
                // It starts above the change.
                fold.nested.change_lines(inner, shift, below);
                fold.len = match shift {
                    _ if fold.last() > last => fold.len + below,
                    Shift::Deleted => first - fold.top,
                    Shift::By(count) => fold.len + count,
                };
            } else {
                // It starts in the change and ends below it.
                match shift {
                    Shift::Deleted => {
                        let gone = fold.top - top;
                        fold.nested.change_lines(rest, shift, below + gone);
                        fold.len -= last - fold.top + 1;
                        fold.top = first;
                    }
                    Shift::By(count) => {
                        fold.nested.change_lines(rest, shift, below - count);
                        fold.len += below - count;
                        fold.top += count;
                    }
                }
            }
            i += 1;
        }
    }

    /// Cut the fold at `i` in two: one that ends above `span` and one that
    /// starts below it. No fold in it may have a line in `span`.
    pub(crate) fn split(&mut self, i: usize, span: Span) {
        let fold = &mut self.0[i];
        let offset = span.last + 1 - fold.top;
        let first = fold.nested.find_or_below(LineNr::new(offset));
        let mut nested = fold.nested.0.split_off(first);
        for child in &mut nested {
            child.top -= offset;
        }
        let mut below = Fold::new(span.last + 1, fold.len - offset, fold.state);
        below.nested = Self(nested);
        fold.small = None;
        fold.len = span.first - fold.top;
        self.0.insert(i + 1, below);
    }

    /// Have no folds in `span`: those that reach into it are cut off. True if
    /// there were some.
    pub(crate) fn clear(&mut self, span: Span) -> bool {
        let Span { first, last } = span;
        if last < first {
            return false;
        }
        let mut changed = false;
        loop {
            let i = self.find_or_below(first);
            let Some(fold) = self.0.get_mut(i).filter(|fold| fold.top <= last) else {
                return changed;
            };
            changed = true;
            let offset = fold.top.get();
            if fold.top < first {
                fold.nested.clear(Span {
                    first: first - offset,
                    last: last - offset,
                });
                if fold.last() > last {
                    self.split(i, span);
                } else {
                    fold.len = first - fold.top;
                }
            } else if fold.last() > last {
                fold.start_at(last + 1);
                return true;
            } else {
                self.0.remove(i);
            }
        }
    }

    /// Lines move down, to below `dest`. The lines between them and `dest`
    /// move up.
    ///
    /// A fold that loses the lines at one of its ends gets shorter. One that
    /// has lines in `span` and others does not get lines that go elsewhere.
    pub fn move_lines(&mut self, span: Span, dest: LineNr) {
        let Span { first, last } = span;
        let count = last - first + 1;
        let distance = dest - last;
        let start = match self.find(first - 1) {
            Ok(i) => {
                let fold = &mut self.0[i];
                let offset = fold.top.get();
                let inner = Span {
                    first: first - offset,
                    last: last - offset,
                };
                if fold.last() > dest {
                    fold.nested.move_lines(inner, dest - offset);
                    return;
                }
                if fold.last() > last {
                    fold.nested.change_lines(inner, Shift::Deleted, -count);
                    fold.len -= count;
                } else {
                    fold.end_at(first - 1);
                }
                i + 1
            }
            Err(i) => i,
        };
        if let Some(fold) = self.0.get_mut(start)
            && fold.top <= last
            && fold.last() > dest
        {
            // The lines that it starts with stay, others of it go.
            let offset = fold.top.get();
            let jumped = Span {
                first: last + 1 - offset,
                last: dest - offset,
            };
            fold.nested.change_lines(jumped, Shift::Deleted, -distance);
            fold.len -= distance;
            fold.top += distance;
            return;
        }
        // The folds in the lines that move, and those that they move past.
        let moved = self.0[start..].partition_point(|fold| fold.top <= last);
        let both = self.0[start..].partition_point(|fold| fold.top <= dest);
        for (i, fold) in self.0[start..start + both].iter_mut().enumerate() {
            let (end, shift) = if i < moved {
                (last, distance)
            } else {
                (dest, -count)
            };
            if fold.last() > end {
                fold.end_at(end);
            }
            fold.top += shift;
        }
        self.0[start..start + both].rotate_left(moved);
    }

    /// Make one fold of the one at `i` and the next, that starts right below.
    pub(crate) fn merge(&mut self, i: usize) {
        let below = self.0.remove(i + 1);
        self.0[i].append(below);
    }
}

impl Fold {
    /// Take away the lines below `lnum`.
    pub(crate) fn end_at(&mut self, lnum: LineNr) {
        self.len = lnum + 1 - self.top;
        self.nested.clear(Span {
            first: LineNr::new(self.len),
            last: LineNr::MAX,
        });
    }

    /// Take away the lines above `lnum`.
    pub(crate) fn start_at(&mut self, lnum: LineNr) {
        let count = lnum - self.top;
        let gone = Span {
            first: LineNr::ZERO,
            last: LineNr::new(count - 1),
        };
        self.nested.change_lines(gone, Shift::Deleted, -count);
        self.len -= count;
        self.top = lnum;
    }

    /// Add the lines of `below`, that starts right below this.
    fn append(&mut self, below: Self) {
        let Folds(mut nested) = below.nested;
        if !nested.is_empty()
            && let Ok(i) = self.nested.find(LineNr::new(self.len - 1))
            && nested[0].top == LineNr::ZERO
        {
            self.nested.0[i].append(nested.remove(0));
        }
        for child in &mut nested {
            child.top += self.len;
        }
        self.nested.0.append(&mut nested);
        self.len += below.len;
    }
}
