//! Making folds from a level for each line.
//!
//! The folds in changed lines could all be deleted and made anew, but a change
//! that does not matter for them would then open or close them.
//!
//! The level of a line may be worked out by a script, that can look at the
//! folds and even change them. So nothing here keeps hold of a fold while it
//! asks: a fold is known by the indices that lead to it, and when there is none
//! any more, the update ends ([`Lost`]).

use crate::lines::Shift;
use crate::tree::{Fold, Folds, Span, State};
use pos::LineNr;

/// The most folds that a line can be in.
pub const MAX_LEVEL: i32 = 20;

/// Where the levels come from, as far as that matters here.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Method {
    /// The indent of a line.
    Indent,
    /// An expression.
    Expr,
    /// Text in the line that starts or ends a fold.
    Marker,
    /// Syntax items.
    Syntax,
    /// Whether there are changes nearby.
    Diff,
}

impl Method {
    /// Can a change matter to folds below it?
    fn has_effect_below(self) -> bool {
        matches!(self, Self::Marker | Self::Expr | Self::Syntax)
    }
}

/// The level of a line. [`Host::measure`] gets that of the line above, and
/// changes it.
#[derive(Copy, Clone, Debug)]
pub struct Line {
    /// How many folds the line is in, or -1 if that depends on other lines.
    pub level: i32,
    /// The level of the next line, if that has none of its own.
    pub next_level: i32,
    /// How many folds start at the line, whatever the line above is in.
    pub starts: i32,
    /// The level of the outermost fold that ends with the line, or more than
    /// [`MAX_LEVEL`].
    pub end: i32,
    /// The `end` of the line above.
    pub previous_end: i32,
}

/// Who knows the levels.
pub trait Host {
    /// Lend the folds. That is never asked for again before `f` is done.
    fn with_folds<R>(&self, f: impl FnOnce(&mut Folds) -> R) -> R;

    /// Work out the level of `lnum`.
    fn measure(&self, lnum: LineNr, line: &mut Line);

    /// How many lines there are.
    fn line_count(&self) -> LineNr;

    /// Is it time to stop?
    fn is_interrupted(&self) -> bool;

    /// The folds in these lines are not right yet, those above are.
    fn set_stale(&self, lines: Span);

    /// The level of the line above the one that is measured next, which is
    /// stale. The line is relative to the fold that is worked on. `None` when
    /// this is over.
    fn set_previous(&self, previous: Option<(LineNr, i32)>);
}

/// What [`update`] did.
#[derive(Clone, Debug, Default)]
pub struct Update {
    /// There are other folds than before.
    pub changed: bool,
    /// A fold got the state of one that was opened or closed by hand.
    pub by_hand: bool,
    /// The last line that the update looked at, if it is not the one it was
    /// asked for.
    pub last: Option<LineNr>,
}

/// Make the folds right for the lines in `span`, which may have changed.
pub fn update(method: Method, span: Span, host: &impl Host) -> Update {
    host.set_stale(span);
    let mut updater = Updater {
        host,
        method,
        path: Vec::new(),
        lnum: span.first,
        offset: 0,
        measured: LineNr::ZERO,
        line: Line {
            level: 0,
            next_level: -1,
            starts: 0,
            end: MAX_LEVEL + 1,
            previous_end: MAX_LEVEL + 1,
        },
        result: Update::default(),
    };
    updater.measure_first();
    let asked = match method {
        Method::Syntax => updater
            .end_of_fold()
            .map_or(span.last, |end| end.max(span.last)),
        _ => span.last,
    };
    if let Ok(last) = updater.update(asked) {
        updater.result.last = (last != asked).then_some(last);
    }
    updater.result
}

/// The folds are no longer what they were when the update began.
#[derive(Debug)]
struct Lost;

#[derive(Debug)]
struct Updater<'a, H> {
    host: &'a H,
    method: Method,
    /// The indices that lead to the fold that the line is in.
    path: Vec<usize>,
    /// The line, relative to that fold.
    lnum: LineNr,
    /// What it is relative to.
    offset: i32,
    /// The line that `line` is about. It is behind `lnum` if lines between
    /// them have no level.
    measured: LineNr,
    line: Line,
    result: Update,
}

impl<H: Host> Updater<'_, H> {
    /// Work with the folds that are next to each other where `path` leads.
    fn with_folds<R>(&mut self, f: impl FnOnce(&mut Folds, &mut Update) -> R) -> Result<R, Lost> {
        let (path, result) = (&self.path, &mut self.result);
        self.host.with_folds(|folds| {
            let mut list = folds;
            for &i in path {
                list = &mut list.0.get_mut(i).ok_or(Lost)?.nested;
            }
            Ok(f(list, result))
        })
    }

    fn measure(&mut self) {
        self.host.measure(self.lnum + self.offset, &mut self.line);
    }

    /// Find the level of the first line, or of one above it.
    fn measure_first(&mut self) {
        let is_first = self.lnum <= LineNr::ONE;
        if self.method == Method::Marker {
            if !is_first {
                // That needs the level behind the line above.
                self.lnum -= 1;
                let level = self.host.with_folds(|folds| folds.depth_at(self.lnum));
                self.line.level = level;
                self.measure();
                self.line.level = if self.line.level > level {
                    level - (self.line.level - self.line.next_level)
                } else {
                    self.line.next_level
                };
                self.lnum += 1;
            }
            self.measure();
            return;
        }
        if !is_first && matches!(self.method, Method::Expr | Method::Indent) {
            self.lnum -= 1;
        }
        self.line.level = -1;
        while !self.host.is_interrupted() {
            self.line.next_level = -1;
            self.measure();
            if self.line.level >= 0 {
                break;
            }
            self.lnum -= 1;
        }
    }

    /// The line below the fold over the first line that has its level. A fold
    /// that syntax makes is only right when all of it is updated.
    fn end_of_fold(&self) -> Option<LineNr> {
        let depth = usize::try_from(self.line.level).ok()?.checked_sub(1)?;
        self.host.with_folds(|folds| {
            let (folds, lnum) = folds.list_at(self.lnum, depth)?;
            let fold = &folds.0[folds.find(lnum).ok()?];
            Some(fold.last() + 1 + (self.lnum - lnum))
        })
    }

    /// Update the folds from the current line to `last`, or further if
    /// needed. Gives the last line.
    fn update(&mut self, mut last: LineNr) -> Result<LineNr, Lost> {
        let mut first = self.lnum;
        if first > last && last < self.host.line_count() {
            last = first;
        }
        while !self.host.is_interrupted() {
            if self.lnum > self.host.line_count() {
                break;
            }
            if self.lnum > last {
                match self.end_below(first, last) {
                    Some(below) => last = below,
                    None => break,
                }
            }
            if self.line.level > 0 {
                self.host.set_stale(Span {
                    first: self.lnum,
                    last,
                });
                last = self.update_list(1, first, last, State::Level)?;
                first = self.lnum;
            } else {
                if self.lnum == self.host.line_count() {
                    break;
                }
                self.lnum += 1;
                self.line.level = self.line.next_level;
                self.measure();
            }
        }
        let rest = Span { first, last };
        self.with_folds(|folds, result| result.changed |= folds.clear(rest))?;
        Ok(last)
    }

    /// All lines down to `last` are done. If there is a fold that goes on below
    /// and that may not be right, give its last line.
    fn end_below(&self, first: LineNr, last: LineNr) -> Option<LineNr> {
        if !self.method.has_effect_below() {
            return None;
        }
        self.host.with_folds(|folds| {
            let over = |lnum| folds.find(lnum).ok().map(|i| &folds.0[i]);
            let cut = over(last).filter(|fold| first <= last && fold.last() > last);
            let old = over(self.lnum).filter(|fold| self.line.level == 0 && fold.top < self.lnum);
            if let Some(fold) = cut.or(old) {
                return Some(fold.last());
            }
            let differs =
                self.method == Method::Syntax && folds.depth_at(self.lnum) != self.line.level;
            differs.then_some(self.lnum)
        })
    }

    /// Make the fold of `level` that starts at the current line, which is in at
    /// least that many, and the ones in it. The current line is the one below
    /// it then, or the one below `last`.
    ///
    /// The folds next to it from `first` to there that are no more are
    /// deleted. `state` is that of the fold around it. Gives the last line,
    /// which is another one if more lines turn out to need an update.
    fn update_list(
        &mut self,
        level: i32,
        mut first: LineNr,
        mut last: LineNr,
        state: State,
    ) -> Result<LineNr, Lost> {
        let top = self.lnum;
        let has_effect_below = self.method.has_effect_below();
        let line_count = self.host.line_count() - self.offset;
        // The index of the fold, when there is one.
        let mut fold = None;
        if self.method == Method::Marker
            && self.line.level > 0
            && self.line.starts <= self.line.level - level
        {
            // The line goes on with the fold above.
            fold = self.with_folds(|folds, _| {
                let i = folds.find_or_below(first - 1);
                let fold = folds.0.get(i)?;
                (fold.top < first).then_some(i)
            })?;
        }
        let mut at = level;
        let mut is_last = false;
        self.measured = self.lnum;
        while !self.host.is_interrupted() {
            let line = self.line;
            at = line.level.min(MAX_LEVEL);
            if self.lnum > top
                && (level > at.saturating_sub(line.starts) || level >= line.previous_end)
            {
                // The fold ends above this line.
                at = 0;
            }
            if self.lnum > last
                && !is_last
                && let Some(i) = fold
            {
                // Go on until the folds are as the levels say.
                if !has_effect_below {
                    break;
                }
                let lnum = self.lnum;
                let below =
                    self.with_folds(|folds, _| Some(Below::new(folds.0.get(i)?, lnum, at, level)))?;
                match below.ok_or(Lost)? {
                    Below::Right => break,
                    Below::Longer => is_last = true,
                    Below::Deeper(nested) => last = nested.unwrap_or(last),
                }
            }
            if fold.is_none()
                && (at != level
                    || self.measured >= last
                    || line.starts != 0
                    || line.previous_end <= MAX_LEVEL
                    || self.lnum == line_count)
            {
                let start = Start {
                    first,
                    top,
                    last,
                    lnum: self.lnum,
                    // The lines from `top` to `lnum` are in the fold if this
                    // one is, or else up to the line above.
                    reach: if at < level {
                        self.lnum - 1
                    } else {
                        self.measured
                    },
                    is_start: line.starts != 0 && at == level,
                    is_joined: line.starts == 0 && line.previous_end > MAX_LEVEL,
                    state,
                };
                let (i, is_cut) = self.with_folds(|folds, result| start.run(folds, result))?;
                fold = Some(i);
                is_last |= is_cut && has_effect_below;
            }
            if at < level || self.lnum > line_count {
                break;
            }
            if at > level
                && let Some(i) = fold
            {
                last = self.update_nested(i, level, first, last)?;
                first = self.lnum;
            } else if !self.go_on(line_count) {
                break;
            }
        }
        let Some(i) = fold else {
            return Ok(last);
        };
        let end = End {
            first,
            last,
            below: self.lnum,
            line_count,
            goes_on: at >= level,
            has_effect_below,
        };
        self.with_folds(|folds, result| end.run(folds, i, result))?
    }

    /// Do [`update_list`](Self::update_list) for what is in the fold at `i`.
    fn update_nested(
        &mut self,
        i: usize,
        level: i32,
        first: LineNr,
        last: LineNr,
    ) -> Result<LineNr, Lost> {
        let fold = self.with_folds(|folds, _| folds.0.get(i).map(|fold| (fold.top, fold.state)))?;
        let (top, state) = fold.ok_or(Lost)?;
        let top = top.get();
        let last = last.max(self.lnum);
        self.lnum = self.measured - top;
        self.offset += top;
        self.path.push(i);
        let last = self.update_list(level + 1, first - top, last - top, state);
        self.path.pop();
        self.lnum += top;
        self.measured += top;
        self.offset -= top;
        last.map(|last| last + top)
    }

    /// Go to the next line, and find its level or that of the first one below
    /// it that has one. False if there is none.
    fn go_on(&mut self, line_count: LineNr) -> bool {
        self.lnum = self.measured;
        let next = self.lnum + 1;
        while !self.host.is_interrupted() {
            self.host.set_previous(Some((self.lnum, self.line.level)));
            self.lnum += 1;
            if self.lnum > line_count {
                break;
            }
            self.line.level = self.line.next_level;
            self.measure();
            if self.line.level >= 0 || self.line.previous_end <= MAX_LEVEL {
                break;
            }
        }
        self.host.set_previous(None);
        if self.lnum > line_count {
            return false;
        }
        self.measured = self.lnum;
        self.lnum = next;
        true
    }
}

/// What the fold being made is like at a line below the changed ones.
#[derive(Debug, PartialEq, Eq)]
enum Below {
    /// As the levels say.
    Right,
    /// It did not reach that far.
    Longer,
    /// There are folds in it that are no more. The last line of the one there,
    /// or of the one below.
    Deeper(Option<LineNr>),
}

impl Below {
    /// `at` is the level of the line, `level` that of the fold.
    fn new(fold: &Fold, lnum: LineNr, at: i32, level: i32) -> Self {
        let inner = lnum - fold.top.get();
        let depth = if at >= level {
            fold.nested.depth_at(inner)
        } else {
            0
        };
        if at < level + depth {
            let nested = fold.nested.0.get(fold.nested.find_or_below(inner));
            return Self::Deeper(nested.map(|nested| nested.last() + fold.top.get()));
        }
        if fold.last() < lnum {
            Self::Longer
        } else {
            Self::Right
        }
    }
}

/// Where a fold has to start.
#[derive(Debug)]
struct Start {
    /// The first line that has no right folds yet.
    first: LineNr,
    /// The line that the fold starts at.
    top: LineNr,
    /// The last changed line.
    last: LineNr,
    /// The current line.
    lnum: LineNr,
    /// The last line that is known to be in the fold.
    reach: LineNr,
    /// Is the current line one that starts a fold of this level?
    is_start: bool,
    /// Is it one fold with the one above, if there is nothing in between?
    is_joined: bool,
    /// The state of the fold around it.
    state: State,
}

impl Start {
    /// Find the fold that there was, and have it start at `top`, or make one.
    /// Gives its index, and whether its end is not that of an old one.
    fn run(&self, folds: &mut Folds, result: &mut Update) -> (usize, bool) {
        let joined = i32::from(self.is_joined);
        loop {
            let i = match self.find(folds, joined) {
                Ok(i) => i,
                Err(i) => {
                    result.changed = true;
                    let state = self.state_at(folds, i, result);
                    let new = Fold::new(self.top, self.last - self.top + 1, state);
                    folds.0.insert(i, new);
                    return (i, true);
                }
            };
            let fold = &mut folds.0[i];
            if fold.last() + joined < self.top {
                // It is above.
                result.changed = true;
                if fold.top >= self.first {
                    folds.0.remove(i);
                } else {
                    fold.end_at(self.first - 1);
                }
                continue;
            }
            return self.adapt(folds, i, result);
        }
    }

    /// The fold that has a line from `first` to `reach`, or where a new one
    /// goes.
    fn find(&self, folds: &Folds, joined: i32) -> Result<usize, usize> {
        let starts_by = |i: usize, lnum| folds.0.get(i).is_some_and(|fold| fold.top <= lnum);
        folds
            .find(self.first)
            .or_else(|i| {
                if starts_by(i, self.top) {
                    Ok(i)
                } else {
                    Err(i)
                }
            })
            .or_else(|_| folds.find(self.top - joined))
            .or_else(|i| {
                if starts_by(i, self.reach) {
                    Ok(i)
                } else {
                    Err(i)
                }
            })
    }

    /// The state of a new fold at `i`: that of the one above, or else of the
    /// one around it.
    fn state_at(&self, folds: &Folds, i: usize, result: &mut Update) -> State {
        match i.checked_sub(1) {
            _ if self.state == State::Open => {
                result.by_hand = true;
                State::Open
            }
            Some(above) => folds.0[above].state,
            None => {
                result.by_hand |= self.state != State::Level;
                self.state
            }
        }
    }

    /// Have the fold at `i` start at `top`.
    fn adapt(&self, folds: &mut Folds, mut i: usize, result: &mut Update) -> (usize, bool) {
        let fold = &mut folds.0[i];
        let mut is_cut = false;
        if fold.top == self.top {
        } else if fold.top >= self.first {
            result.changed = true;
            if fold.top > self.top {
                let count = fold.top - self.top;
                let all = Span {
                    first: LineNr::ZERO,
                    last: LineNr::MAX,
                };
                fold.nested.change_lines(all, Shift::By(count), 0);
                fold.len += count;
                fold.top = self.top;
            } else {
                fold.start_at(self.top);
            }
            fold.small = None;
        } else if self.is_start || self.top != self.first {
            // It starts above, where it is right. This is another one.
            result.changed = true;
            let (first, last) = if self.top == self.first {
                (self.lnum, self.lnum)
            } else {
                (self.first, self.top)
            };
            let offset = fold.top.get();
            fold.nested.clear(Span {
                first: first - offset,
                last: last - offset,
            });
            folds.split(
                i,
                Span {
                    first,
                    last: last - 1,
                },
            );
            i += 1;
            is_cut = true;
        }
        if self.is_joined
            && folds.0[i].top == self.first
            && let Some(above) = i.checked_sub(1)
            && folds.0[above].last() + 1 == self.first
        {
            result.changed = true;
            folds.merge(above);
            i = above;
        }
        (i, is_cut)
    }
}

/// Where a fold has to end.
#[derive(Debug)]
struct End {
    /// The first line that the folds in it are not right at.
    first: LineNr,
    /// The last changed line.
    last: LineNr,
    /// The line below those that were looked at.
    below: LineNr,
    line_count: LineNr,
    /// Is that line in the fold?
    goes_on: bool,
    has_effect_below: bool,
}

impl End {
    /// Have the fold at `i` end there, and delete or cut what it has lines in
    /// common with. Gives the last line that needs an update.
    fn run(&self, folds: &mut Folds, i: usize, result: &mut Update) -> Result<LineNr, Lost> {
        let below = self.below;
        let mut last = self.last;
        let fold = folds.0.get_mut(i).ok_or(Lost)?;
        if fold.last() + 1 < below {
            fold.len = below - fold.top;
            fold.small = None;
            result.changed = true;
        } else if fold.last() >= self.line_count {
            fold.len = self.line_count - fold.top + 1;
        }
        let offset = fold.top.get();
        result.changed |= fold.nested.clear(Span {
            first: self.first - offset,
            last: below - 1 - offset,
        });
        if !self.goes_on && fold.last() + 1 != below {
            result.changed = true;
            let end = fold.last();
            if self.has_effect_below {
                // What is below may be another fold, or this one after all. Then
                // the ones in it have their state from before.
                last = last.max(end);
                fold.len = below - fold.top;
            } else if end <= last {
                fold.end_at(below - 1);
            } else {
                fold.nested.clear(Span {
                    first: below - offset,
                    last: last - offset,
                });
                folds.split(i, Span { first: below, last });
            }
        }
        while let Some(next) = folds.0.get_mut(i + 1).filter(|next| next.top <= below) {
            if next.last() < below {
                result.changed = true;
                folds.0.remove(i + 1);
                continue;
            }
            if next.top < below {
                result.changed = true;
                next.start_at(below);
            }
            if self.goes_on {
                result.changed = true;
                folds.merge(i);
            }
            break;
        }
        Ok(last.max(below - 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fold(top: i32, len: i32, nested: Vec<Fold>) -> Fold {
        let mut fold = Fold::new(LineNr::new(top), len, State::Open);
        fold.nested = Folds(nested);
        fold
    }

    fn below(fold: &Fold, lnum: i32, at: i32) -> Below {
        Below::new(fold, LineNr::new(lnum), at, 1)
    }

    #[test]
    fn a_line_below_the_changes() {
        let flat = fold(1, 3, Vec::new());
        assert_eq!(below(&flat, 4, 1), Below::Longer);
        assert_eq!(below(&flat, 3, 1), Below::Right);
        assert_eq!(below(&flat, 3, 0), Below::Deeper(None));
        let nested = fold(1, 5, vec![fold(2, 2, Vec::new())]);
        let end = Some(LineNr::new(4));
        assert_eq!(below(&nested, 3, 1), Below::Deeper(end));
        assert_eq!(below(&nested, 5, 0), Below::Deeper(None));
    }
}
