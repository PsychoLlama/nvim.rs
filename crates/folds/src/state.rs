//! What is open and what is closed.

use crate::tree::{Fold, Folds, Span, State};
use pos::LineNr;

/// What decides about folds that are not opened or closed by hand, and about
/// small ones.
#[derive(Copy, Clone, Debug)]
pub struct View {
    /// Folds that are in this many others or more are closed.
    pub level: i64,
    /// A fold that takes no more rows than this is not drawn closed.
    pub min_rows: i64,
}

/// What [`Folds::look`] finds at a line.
#[derive(Copy, Clone, Debug, Default)]
pub struct At {
    /// How many folds the line is in. Those in a closed one do not count.
    pub level: i32,
    /// The level of the outermost fold that starts at the line, or else
    /// `level`.
    pub low_level: i32,
    /// The first line of the innermost fold that counts, or 0.
    pub first: LineNr,
    /// The closed fold over the line.
    pub closed: Option<Span>,
}

/// What opening or closing folds did.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Changed {
    /// The line is in no fold.
    NoFold,
    /// They were all like that.
    Nothing,
    /// At least one was opened or closed.
    Some,
}

/// Where to go from a line, with regard to folds.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Motion {
    /// To the first line of the innermost fold over it that is open, or of
    /// one further out when it is there already.
    Start,
    /// To the last line of it, in the same way.
    End,
    /// Up to the last line of the fold above.
    Previous,
    /// Down to the first line of the fold below.
    Next,
}

/// What the folds around one have to say about it.
#[derive(Debug, Default)]
pub(crate) struct Inherited {
    /// One of them is open or closed by its level. Then all in it are.
    pub(crate) by_level: bool,
    /// For one of them it is not known whether it is small, so what is noted
    /// about that in the ones in it is old.
    is_small_old: bool,
}

impl Inherited {
    /// Is `fold`, that is in `depth` others, closed? Its size does not count.
    pub(crate) fn is_closed(&mut self, fold: &Fold, depth: i32, level: i64) -> bool {
        self.by_level |= fold.state == State::Level;
        if self.by_level {
            i64::from(depth) >= level
        } else {
            fold.state == State::Closed
        }
    }

    /// Is it drawn closed? That needs the rows it takes, which is noted.
    pub(crate) fn is_drawn_closed<E>(
        &mut self,
        fold: &mut Fold,
        depth: i32,
        view: View,
        has_few_rows: impl FnOnce() -> Result<bool, E>,
    ) -> Result<bool, E> {
        let is_closed = self.is_closed(fold, depth, view.level);
        self.is_small_old |= fold.small.is_none();
        if !is_closed {
            return Ok(false);
        }
        if self.is_small_old {
            fold.small = None;
        }
        let is_small = match fold.small {
            Some(is_small) => is_small,
            None => {
                fold.nested.forget_sizes();
                // Each line takes a row or more.
                i64::from(fold.len) <= view.min_rows && has_few_rows()?
            }
        };
        fold.small = Some(is_small);
        Ok(!is_small)
    }
}

impl Folds {
    /// Look at what is folded at `lnum`.
    ///
    /// `has_few_rows` is asked about a closed fold with few lines: do those
    /// take no more than [`View::min_rows`] rows? The answer is kept until
    /// [`forget_sizes`](Self::forget_sizes) or a change to the fold. If that
    /// can not be told while the folds are borrowed, an error ends this, and
    /// it can be called again when the answer is known.
    #[inline]
    pub fn look<E>(
        &mut self,
        lnum: LineNr,
        view: View,
        mut has_few_rows: impl FnMut(Span) -> Result<bool, E>,
    ) -> Result<At, E> {
        let mut inherited = Inherited::default();
        let mut at = At::default();
        let mut offset = 0;
        let mut folds = self;
        while let Ok(i) = folds.find(lnum - offset) {
            let fold = &mut folds.0[i];
            let span = fold.span(offset);
            if at.low_level == 0 && span.first == lnum {
                at.low_level = at.level + 1;
            }
            at.first = span.first;
            if inherited.is_drawn_closed(fold, at.level, view, || has_few_rows(span))? {
                at.closed = Some(span);
            }
            at.level += 1;
            if at.closed.is_some() {
                break;
            }
            offset = span.first.get();
            folds = &mut fold.nested;
        }
        if at.low_level == 0 {
            at.low_level = at.level;
        }
        Ok(at)
    }

    /// Where `motion` goes from `lnum`, if anywhere.
    ///
    /// `has_few_rows` as for [`look`](Self::look).
    pub fn motion<E>(
        &mut self,
        lnum: LineNr,
        motion: Motion,
        view: View,
        mut has_few_rows: impl FnMut(Span) -> Result<bool, E>,
    ) -> Result<Option<LineNr>, E> {
        let mut inherited = Inherited::default();
        let mut found = None;
        let mut offset = 0;
        let mut folds = self;
        for depth in 0.. {
            let over = folds.find(lnum - offset);
            let next = over.map_or_else(|below| below, |i| i + 1);
            let previous = over.unwrap_or_else(|below| below).checked_sub(1);
            let is_closed = match over {
                Ok(i) => {
                    let fold = &mut folds.0[i];
                    let span = fold.span(offset);
                    inherited.is_drawn_closed(fold, depth, view, || has_few_rows(span))?
                }
                Err(_) => false,
            };
            let span = |i: usize| folds.0.get(i).map(|fold| fold.span(offset));
            let to = match motion {
                Motion::Next => span(next).map(|next| next.first),
                Motion::Previous => previous.and_then(span).map(|previous| previous.last),
                // Not in a closed one.
                _ if is_closed => None,
                Motion::Start => over.ok().and_then(span).map(|over| over.first),
                Motion::End => over.ok().and_then(span).map(|over| over.last),
            };
            found = to.filter(|&to| to != lnum).or(found);
            let Ok(i) = over else { break };
            if is_closed {
                break;
            }
            offset += folds.0[i].top.get();
            folds = &mut folds.0[i].nested;
        }
        Ok(found)
    }

    /// Open the outermost closed fold over `lnum`, and the ones in it if
    /// `recursive`.
    pub fn open(&mut self, lnum: LineNr, recursive: bool, level: i64) -> Changed {
        let mut changed = Changed::NoFold;
        self.settle(lnum, level, |fold| {
            changed = Changed::Nothing;
            if fold.state != State::Closed {
                return true;
            }
            changed = Changed::Some;
            fold.state = State::Open;
            if recursive {
                fold.nested.open_all();
            }
            false
        });
        changed
    }

    /// Close the innermost open fold over `lnum` that is in no closed one, or
    /// all over it if `recursive`.
    pub fn close(&mut self, lnum: LineNr, recursive: bool, level: i64) -> Changed {
        let mut changed = Changed::NoFold;
        let mut open = 0;
        self.settle(lnum, level, |fold| {
            if changed == Changed::NoFold {
                changed = Changed::Nothing;
            }
            if fold.state == State::Closed {
                return recursive;
            }
            changed = Changed::Some;
            if recursive {
                fold.state = State::Closed;
            }
            open += 1;
            true
        });
        if !recursive
            && let Some(depth) = usize::checked_sub(open, 1)
            && let Some((folds, lnum)) = self.list_at(lnum, depth)
            && let Ok(i) = folds.find(lnum)
        {
            folds.0[i].state = State::Closed;
        }
        changed
    }

    /// Call `visit` for the folds over `lnum`, from the outermost, as long as
    /// it answers true. None of them has [`State::Level`] then: that moves to
    /// the folds in them.
    fn settle(&mut self, lnum: LineNr, level: i64, mut visit: impl FnMut(&mut Fold) -> bool) {
        let mut inherited = Inherited::default();
        let (mut folds, mut lnum) = (self, lnum);
        for depth in 0.. {
            let Ok(i) = folds.find(lnum) else { break };
            let fold = &mut folds.0[i];
            let is_closed = inherited.is_closed(fold, depth, level);
            if inherited.by_level {
                fold.state = if is_closed {
                    State::Closed
                } else {
                    State::Open
                };
                for child in &mut fold.nested.0 {
                    child.state = State::Level;
                }
            }
            if !visit(fold) {
                break;
            }
            lnum -= fold.top.get();
            folds = &mut fold.nested;
        }
    }

    fn open_all(&mut self) {
        for fold in &mut self.0 {
            fold.state = State::Open;
            fold.nested.open_all();
        }
    }

    /// Have [`View::level`] decide about all folds.
    pub fn follow_level(&mut self) {
        for fold in &mut self.0 {
            fold.state = State::Level;
        }
    }

    /// Have `level` decide about folds that were opened by hand, that are in
    /// at least `level` others and that are not over `lnum`. True if there
    /// was one.
    pub fn close_others(&mut self, lnum: LineNr, level: i64) -> bool {
        let mut changed = false;
        for fold in self.0.iter_mut().filter(|fold| fold.state == State::Open) {
            if level <= 0 && !(fold.top..=fold.last()).contains(&lnum) {
                fold.state = State::Level;
                changed = true;
            } else {
                changed |= fold.nested.close_others(lnum - fold.top.get(), level - 1);
            }
        }
        changed
    }

    /// Forget how many rows the folds take.
    pub fn forget_sizes(&mut self) {
        for fold in &mut self.0 {
            fold.small = None;
        }
    }

    /// The same for those that have a line in `span`.
    pub fn forget_sizes_in(&mut self, span: Span) {
        let first = self.find_or_below(span.first);
        let folds = self.0[first..].iter_mut();
        for fold in folds.take_while(|fold| fold.top <= span.last) {
            fold.small = None;
        }
    }
}
