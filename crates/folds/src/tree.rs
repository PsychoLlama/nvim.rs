//! The folds themselves, and how to find, make and delete one.

use crate::state::{Inherited, View};
use pos::LineNr;

/// Whether a fold is open.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// It was opened by hand.
    Open,
    /// It was closed by hand.
    Closed,
    /// That depends on how deep it is ([`View::level`]). So do the folds in
    /// it, whatever they say.
    Level,
}

/// A range of lines, with the folds in it.
#[derive(Clone, Debug)]
pub struct Fold {
    /// The first line, relative to that of the fold around it.
    pub(crate) top: LineNr,
    /// How many lines.
    pub(crate) len: i32,
    pub(crate) nested: Folds,
    pub(crate) state: State,
    /// Whether it has too few rows to be closed ([`View::min_rows`]). `None`
    /// is for not known, and then it is not known for the nested ones either.
    pub(crate) small: Option<bool>,
}

impl Fold {
    pub(crate) fn new(top: LineNr, len: i32, state: State) -> Self {
        Self {
            top,
            len,
            nested: Folds::default(),
            state,
            small: None,
        }
    }

    /// The last line.
    pub(crate) fn last(&self) -> LineNr {
        self.top + self.len - 1
    }

    /// The folds in it. Their lines are relative to this one.
    pub fn nested(&self) -> &Folds {
        &self.nested
    }

    /// Whether it is open.
    pub fn state(&self) -> State {
        self.state
    }

    /// Its lines, when the fold around it starts at `offset`. That is 0 for
    /// one that is in no other.
    pub fn span(&self, offset: i32) -> Span {
        Span {
            first: self.top + offset,
            last: self.last() + offset,
        }
    }
}

/// A range of lines.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Span {
    /// The first line.
    pub first: LineNr,
    /// The last line.
    pub last: LineNr,
}

/// Folds next to each other, from top to bottom. They have no line in common.
#[derive(Clone, Debug, Default)]
pub struct Folds(pub(crate) Vec<Fold>);

impl Folds {
    /// No folds.
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Are there none?
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The outermost folds, from top to bottom.
    pub fn iter(&self) -> impl Iterator<Item = &Fold> {
        self.0.iter()
    }

    /// The index of the fold over `lnum`, or else that of the first one below
    /// it, which may be one behind the last.
    #[inline]
    pub(crate) fn find(&self, lnum: LineNr) -> Result<usize, usize> {
        let below = self.0.partition_point(|fold| fold.top <= lnum);
        match below.checked_sub(1) {
            Some(i) if lnum <= self.0[i].last() => Ok(i),
            _ => Err(below),
        }
    }

    /// [`find`](Self::find), whichever it is.
    pub(crate) fn find_or_below(&self, lnum: LineNr) -> usize {
        self.find(lnum).unwrap_or_else(|below| below)
    }

    /// How many folds `lnum` is in.
    pub fn depth_at(&self, lnum: LineNr) -> i32 {
        let (mut folds, mut lnum, mut depth) = (self, lnum, 0);
        while let Ok(i) = folds.find(lnum) {
            let fold = &folds.0[i];
            lnum -= fold.top.get();
            depth += 1;
            folds = &fold.nested;
        }
        depth
    }

    /// How many folds are in each other where that is most.
    pub fn max_depth(&self) -> i32 {
        let depths = self.0.iter().map(|fold| 1 + fold.nested.max_depth());
        depths.max().unwrap_or(0)
    }

    /// The folds next to the one over `lnum` that is in `depth` others, and
    /// `lnum` as it is for those.
    pub(crate) fn list_at(&mut self, lnum: LineNr, depth: usize) -> Option<(&mut Self, LineNr)> {
        let (mut folds, mut lnum) = (self, lnum);
        for _ in 0..depth {
            let i = folds.find(lnum).ok()?;
            let fold = &mut folds.0[i];
            lnum -= fold.top.get();
            folds = &mut fold.nested;
        }
        Some((folds, lnum))
    }

    /// Take out a fold. The ones in it come in its place, unless `recursive`.
    pub(crate) fn remove_at(&mut self, i: usize, recursive: bool) {
        let fold = self.0.remove(i);
        if recursive {
            return;
        }
        let nested = fold.nested.0.into_iter().map(|mut child| {
            child.top += fold.top.get();
            if fold.state == State::Level {
                child.state = State::Level;
            }
            if fold.small.is_none() {
                child.small = None;
            }
            child
        });
        self.0.splice(i..i, nested);
    }

    /// Make a closed fold of `span`, in the innermost fold that it fits in.
    /// The folds that start in it are put in it, and it grows to have all of
    /// them.
    ///
    /// True if the folds do not all follow [`View::level`] now.
    pub fn create(&mut self, span: Span, level: i64) -> bool {
        let Span {
            mut first,
            mut last,
        } = span;
        let mut inherited = Inherited::default();
        let mut is_in_closed = false;
        let mut depth = 0;
        let mut folds = &mut *self;
        let i = loop {
            let i = match folds.find(first) {
                // It goes next to one that it reaches out of.
                Ok(i) if folds.0[i].last() < last => break i,
                Ok(i) => i,
                Err(i) => break i,
            };
            let fold = &mut folds.0[i];
            is_in_closed |= inherited.is_closed(fold, depth, level);
            first -= fold.top.get();
            last -= fold.top.get();
            depth += 1;
            folds = &mut fold.nested;
        };
        let count = folds.0[i..].partition_point(|fold| fold.top <= last);
        // The state that it has until it is closed below.
        let state = folds.0.get(i).map_or(State::Open, |fold| fold.state);
        let mut nested: Vec<Fold> = folds.0.drain(i..i + count).collect();
        if let [top, ..] = &nested[..] {
            first = first.min(top.top);
        }
        if let [.., bottom] = &nested[..] {
            last = last.max(bottom.last());
        }
        for child in &mut nested {
            child.top -= first.get();
        }
        let mut new = Fold::new(first, last - first + 1, state);
        new.nested = Self(nested);
        folds.0.insert(i, new);

        // It has to be closed. The ones that it is in are open by their level
        // and would open it, so they get a state of their own.
        let follows = inherited.by_level;
        let by_hand = !follows || (!is_in_closed && i64::from(depth) < level);
        if follows && by_hand {
            self.close(span.first, false, level);
        }
        let depth = usize::try_from(depth).expect("a depth is not negative");
        if let Some((folds, lnum)) = self.list_at(span.first, depth)
            && let Ok(i) = folds.find(lnum)
        {
            folds.0[i].state = State::Closed;
            folds.0[i].small = None;
        }
        by_hand
    }

    /// The innermost fold over `lnum` that is not in a closed one: how many it
    /// is in and its lines.
    ///
    /// `has_few_rows` as for [`look`](Self::look).
    pub fn pointed_at<E>(
        &mut self,
        lnum: LineNr,
        view: View,
        mut has_few_rows: impl FnMut(Span) -> Result<bool, E>,
    ) -> Result<Option<(usize, Span)>, E> {
        let mut inherited = Inherited::default();
        let mut found = None;
        let mut offset = 0;
        let mut folds = self;
        for depth in 0.. {
            let Ok(i) = folds.find(lnum - offset) else {
                break;
            };
            let fold = &mut folds.0[i];
            let span = fold.span(offset);
            found = Some((depth, span));
            let level = i32::try_from(depth).unwrap_or(i32::MAX);
            if inherited.is_drawn_closed(fold, level, view, || has_few_rows(span))? {
                break;
            }
            offset += fold.top.get();
            folds = &mut fold.nested;
        }
        Ok(found)
    }

    /// Delete the fold over `lnum` that is in `depth` others. The ones in it
    /// stay, unless `recursive`.
    pub fn delete(&mut self, lnum: LineNr, depth: usize, recursive: bool) {
        if let Some((folds, lnum)) = self.list_at(lnum, depth)
            && let Ok(i) = folds.find(lnum)
        {
            folds.remove_at(i, recursive);
        }
    }

    /// The lines of the fold over `lnum` that is in `depth` others, behind
    /// those of all that are in it if `recursive`.
    pub fn spans(&mut self, lnum: LineNr, depth: usize, recursive: bool) -> Vec<Span> {
        fn collect(fold: &Fold, offset: i32, recursive: bool, spans: &mut Vec<Span>) {
            if recursive {
                for child in fold.nested.iter() {
                    collect(child, offset + fold.top.get(), true, spans);
                }
            }
            spans.push(fold.span(offset));
        }
        let mut spans = Vec::new();
        if let Some((folds, relative)) = self.list_at(lnum, depth)
            && let Ok(i) = folds.find(relative)
        {
            collect(&folds.0[i], lnum - relative, recursive, &mut spans);
        }
        spans
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(spans: &[(i32, i32)]) -> Folds {
        let fold = |&(top, len)| Fold::new(LineNr::new(top), len, State::Open);
        Folds(spans.iter().map(fold).collect())
    }

    #[test]
    fn find_gives_the_fold_or_the_one_below() {
        let folds = list(&[(2, 3), (10, 1), (20, 5)]);
        let find = |lnum| folds.find(LineNr::new(lnum));
        assert_eq!(
            [find(2), find(4), find(10), find(24)],
            [Ok(0), Ok(0), Ok(1), Ok(2)]
        );
        assert_eq!(
            [find(1), find(5), find(11), find(25)],
            [Err(0), Err(1), Err(2), Err(3)]
        );
        assert_eq!(Folds::new().find(LineNr::ONE), Err(0));
    }

    #[test]
    fn a_line_and_a_depth_name_a_fold() {
        let mut folds = list(&[(2, 10), (20, 5)]);
        folds.0[0].nested = list(&[(1, 3), (6, 2)]);
        let mut top = |lnum, depth| {
            let (folds, lnum) = folds.list_at(LineNr::new(lnum), depth)?;
            let i = folds.find(lnum).ok()?;
            Some(folds.0[i].top.get())
        };
        assert_eq!(top(9, 0), Some(2));
        assert_eq!(top(9, 1), Some(6));
        assert_eq!(top(9, 2), None);
        assert_eq!(top(15, 0), None);
    }
}
