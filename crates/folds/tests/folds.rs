//! Folds in a text, through what the crate makes public.

use core::cell::{Cell, RefCell};
use core::convert::Infallible;
use folds::{Changed, Folds, Host, Line, Method, Motion, Shift, Span, State, Update, View, update};
use pos::LineNr;

const ALL_OPEN: i64 = 99;

fn lnum(n: i32) -> LineNr {
    LineNr::new(n)
}

fn span(first: i32, last: i32) -> Span {
    Span {
        first: lnum(first),
        last: lnum(last),
    }
}

/// Folds over these lines, all open.
fn folds(spans: &[(i32, i32)]) -> Folds {
    let mut folds = Folds::new();
    for &(first, last) in spans {
        folds.create(span(first, last), ALL_OPEN);
        open_all(&mut folds);
    }
    folds
}

fn open_all(folds: &mut Folds) {
    for n in 1..100 {
        folds.open(lnum(n), true, ALL_OPEN);
    }
}

/// The lines of all folds, with those in one behind it in brackets.
fn shape(folds: &Folds) -> String {
    fn add(folds: &Folds, offset: i32, out: &mut String) {
        for (i, fold) in folds.iter().enumerate() {
            let Span { first, last } = fold.span(offset);
            let space = if i > 0 { " " } else { "" };
            *out += &format!("{space}{first}-{last}");
            if !fold.nested().is_empty() {
                out.push('(');
                add(fold.nested(), first.get(), out);
                out.push(')');
            }
        }
    }
    let mut out = String::new();
    add(folds, 0, &mut out);
    out
}

/// What is closed at each of the first `count` lines.
fn closed(folds: &mut Folds, count: i32, level: i64) -> String {
    let view = View { level, min_rows: 0 };
    let at = (1..=count).map(|n| {
        let Ok(at) = folds.look(lnum(n), view, |_| Ok::<_, Infallible>(false));
        match at.closed {
            Some(span) => format!("{}-{}", span.first, span.last),
            None => ".".to_owned(),
        }
    });
    let mut at: Vec<_> = at.collect();
    at.dedup();
    at.join(" ")
}

#[test]
fn folds_go_in_each_other() {
    let mut tree = folds(&[(3, 8), (4, 5), (10, 20), (12, 14), (16, 18), (13, 13)]);
    assert_eq!(shape(&tree), "3-8(4-5) 10-20(12-14(13-13) 16-18)");
    assert_eq!([tree.depth_at(lnum(13)), tree.depth_at(lnum(9))], [3, 0]);
    assert_eq!(tree.max_depth(), 3);
    // One around others, and one that starts in another but is longer.
    tree.create(span(2, 9), ALL_OPEN);
    open_all(&mut tree);
    tree.create(span(19, 22), ALL_OPEN);
    assert_eq!(
        shape(&tree),
        "2-9(3-8(4-5)) 10-22(10-20(12-14(13-13) 16-18))"
    );
}

#[test]
fn deleted_folds_leave_those_in_them_if_asked() {
    let view = View {
        level: ALL_OPEN,
        min_rows: 0,
    };
    let mut tree = folds(&[(2, 20), (5, 10), (6, 7)]);
    let Ok(found) = tree.pointed_at(lnum(8), view, |_| Ok::<_, Infallible>(false));
    assert_eq!(found, Some((1, span(5, 10))));
    let spans = tree.spans(lnum(8), 1, true);
    assert_eq!(spans, [span(6, 7), span(5, 10)]);
    tree.delete(lnum(8), 1, false);
    assert_eq!(shape(&tree), "2-20(6-7)");
    tree.delete(lnum(8), 0, true);
    assert!(tree.is_empty());
}

#[test]
fn changed_lines() {
    let change = |spans: &[(i32, i32)], lines: (i32, i32), shift, below| {
        let mut tree = folds(spans);
        tree.change_lines(span(lines.0, lines.1), shift, below);
        shape(&tree)
    };
    let last = LineNr::MAX.get();
    // Three lines above a fold.
    assert_eq!(change(&[(10, 14)], (5, last), Shift::By(3), 0), "13-17");
    let delete =
        |spans, first: i32, last| change(spans, (first, last), Shift::Deleted, first - last - 1);
    // All of one.
    assert_eq!(delete(&[(10, 14), (20, 21)], 10, 14), "15-16");
    // Some lines in it, at its end, at its start, and between two.
    assert_eq!(delete(&[(10, 14)], 12, 13), "10-12");
    assert_eq!(delete(&[(10, 14)], 13, 20), "10-12");
    assert_eq!(delete(&[(10, 14)], 8, 11), "8-10");
    assert_eq!(delete(&[(10, 12), (30, 33)], 15, 19), "10-12 25-28");
    // Lines of one in another.
    assert_eq!(delete(&[(10, 19), (12, 14)], 12, 13), "10-17(12-12)");
    assert_eq!(delete(&[(10, 19), (12, 14)], 9, 12), "9-15(9-10)");
    assert_eq!(delete(&[], 1, 10), "");
}

#[test]
fn a_line_that_is_added_belongs_to_the_one_above() {
    let mut tree = folds(&[(2, 4), (5, 6)]);
    tree.add_line(lnum(5));
    assert_eq!(shape(&tree), "2-5 6-7");
    tree.change_lines(span(6, LineNr::MAX.get()), Shift::By(1), 0);
    assert_eq!(shape(&tree), "2-5 7-8");
}

#[test]
fn moved_lines_keep_their_folds() {
    let mut tree = folds(&[(3, 8), (4, 5), (10, 20), (12, 14), (13, 13), (16, 18)]);
    tree.move_lines(span(12, 14), lnum(18));
    assert_eq!(shape(&tree), "3-8(4-5) 10-20(13-15 16-18(17-17))");
    tree.move_lines(span(3, 8), lnum(21));
    assert_eq!(shape(&tree), "4-14(7-9 10-12(11-11)) 16-21(17-18)");
    // Only the first lines of one. The others are in none then.
    tree.move_lines(span(13, 17), lnum(25));
    assert_eq!(shape(&tree), "4-12(7-9 10-12(11-11)) 24-25(25-25)");
}

#[test]
fn opening_and_closing() {
    let mut tree = folds(&[(2, 20), (5, 10), (6, 7)]);
    assert_eq!(closed(&mut tree, 21, 0), ".");
    assert_eq!(tree.close(lnum(1), false, 0), Changed::NoFold);
    assert_eq!(tree.close(lnum(8), false, 0), Changed::Some);
    assert_eq!(closed(&mut tree, 21, 0), ". 5-10 .");
    assert_eq!(tree.close(lnum(8), false, 0), Changed::Some);
    assert_eq!(closed(&mut tree, 21, 0), ". 2-20 .");
    assert_eq!(tree.close(lnum(8), false, 0), Changed::Nothing);
    assert_eq!(tree.open(lnum(8), false, 0), Changed::Some);
    assert_eq!(closed(&mut tree, 21, 0), ". 5-10 .");
    assert_eq!(tree.open(lnum(8), true, 0), Changed::Some);
    assert_eq!(tree.open(lnum(8), true, 0), Changed::Nothing);
    // By their level.
    tree.follow_level();
    assert_eq!(closed(&mut tree, 21, 2), ". 6-7 .");
    assert_eq!(closed(&mut tree, 21, 0), ". 2-20 .");
    // Those around one that opens get a state of their own.
    assert_eq!(tree.open(lnum(6), false, 0), Changed::Some);
    assert_eq!(closed(&mut tree, 21, 0), ". 5-10 .");
    assert!(!tree.close_others(lnum(3), 0));
    assert!(tree.close_others(lnum(1), 0));
    assert_eq!(closed(&mut tree, 21, 0), ". 2-20 .");
}

#[test]
fn a_new_fold_is_closed() {
    let mut tree = Folds::new();
    assert!(tree.create(span(2, 9), 0));
    assert_eq!(closed(&mut tree, 10, 0), ". 2-9 .");
    tree.follow_level();
    // In one that is open by its level.
    assert!(tree.create(span(4, 5), 5));
    assert_eq!(closed(&mut tree, 10, 5), ". 4-5 .");
}

#[test]
fn small_folds_are_not_closed() {
    let mut tree = folds(&[(2, 9), (4, 5)]);
    tree.close(lnum(4), true, 0);
    let view = View {
        level: 0,
        min_rows: 3,
    };
    // It is not known how many rows the two lines take.
    let asked = tree.look(lnum(4), view, Err);
    assert!(asked.is_ok_and(|at| at.closed == Some(span(2, 9))));
    tree.open(lnum(4), false, 0);
    let asked = tree.look(lnum(4), view, Err);
    assert_eq!(asked.err(), Some(span(4, 5)));
    let Ok(at) = tree.look(lnum(4), view, |_| Ok::<_, Infallible>(true));
    assert_eq!(at.closed, None);
    assert_eq!((at.level, at.low_level, at.first), (2, 2, lnum(4)));
    // Now it is, until the lines change.
    assert!(tree.look(lnum(4), view, Err).is_ok());
    tree.forget_sizes_in(span(5, 5));
    assert!(tree.look(lnum(4), view, Err).is_err());
}

#[test]
fn motions() {
    let mut tree = folds(&[(2, 20), (5, 10), (12, 14), (22, 23)]);
    let mut to = |n, motion, level| {
        let view = View { level, min_rows: 0 };
        let Ok(to) = tree.motion(lnum(n), motion, view, |_| Ok::<_, Infallible>(false));
        to.map(LineNr::get)
    };
    assert_eq!(to(7, Motion::Start, 9), Some(5));
    assert_eq!(to(5, Motion::Start, 9), Some(2));
    assert_eq!(to(2, Motion::Start, 9), None);
    assert_eq!(to(7, Motion::End, 9), Some(10));
    assert_eq!(to(10, Motion::End, 9), Some(20));
    assert_eq!(to(7, Motion::Next, 9), Some(12));
    assert_eq!(to(15, Motion::Next, 9), Some(22));
    assert_eq!(to(15, Motion::Previous, 9), Some(14));
    assert_eq!(to(21, Motion::Previous, 9), Some(20));
    assert_eq!(to(24, Motion::Next, 9), None);
}

/// A text where each line has a level.
struct Text {
    method: Method,
    folds: RefCell<Folds>,
    levels: RefCell<Vec<i32>>,
    /// The folds are gone when this line is measured.
    lost_at: Cell<i32>,
    stop_at: Cell<i32>,
    measured: Cell<i32>,
}

impl Host for Text {
    fn with_folds<R>(&self, f: impl FnOnce(&mut Folds) -> R) -> R {
        f(&mut self.folds.borrow_mut())
    }

    fn measure(&self, lnum: LineNr, line: &mut Line) {
        if lnum.get() == self.lost_at.get() {
            *self.folds.borrow_mut() = Folds::new();
        }
        self.measured.set(self.measured.get() + 1);
        let level = self.levels.borrow()[lnum.index()];
        let is_at_end = lnum == LineNr::ONE || lnum == self.line_count();
        line.level = if level < 0 && is_at_end { 0 } else { level };
    }

    fn line_count(&self) -> LineNr {
        LineNr::try_from(self.levels.borrow().len()).expect("a short text")
    }

    fn is_interrupted(&self) -> bool {
        self.measured.get() == self.stop_at.get()
    }

    fn set_stale(&self, _: Span) {}

    fn set_previous(&self, _: Option<(LineNr, i32)>) {}
}

impl Text {
    fn new(method: Method, levels: &[i32]) -> Self {
        let text = Self {
            method,
            folds: RefCell::default(),
            levels: RefCell::new(levels.to_vec()),
            lost_at: Cell::new(0),
            stop_at: Cell::new(-1),
            measured: Cell::new(0),
        };
        text.update(1, text.line_count().get());
        text
    }

    fn update(&self, first: i32, last: i32) -> Update {
        update(self.method, span(first, last), self)
    }

    /// The level of each line by the folds, which have to follow each other.
    fn depths(&self) -> Vec<i32> {
        let folds = self.folds.borrow();
        let lines = LineNr::ONE.through(self.line_count());
        lines.map(|lnum| folds.depth_at(lnum)).collect()
    }
}

#[test]
fn folds_follow_levels() {
    let text = Text::new(Method::Indent, &[0, 1, 2, 2, 1, 0, 1, -1, 1, 0, 3]);
    assert_eq!(
        shape(&text.folds.borrow()),
        "2-5(3-4) 7-9 11-11(11-11(11-11))"
    );
    // The line between two goes in.
    text.levels.borrow_mut()[5] = 1;
    assert!(text.update(6, 6).changed);
    assert_eq!(shape(&text.folds.borrow()), "2-9(3-4) 11-11(11-11(11-11))");
    assert!(!text.update(6, 6).changed);
    // And out, and another one.
    text.levels.borrow_mut()[5] = 0;
    text.levels.borrow_mut()[2] = 0;
    text.update(3, 6);
    assert_eq!(
        shape(&text.folds.borrow()),
        "2-2 4-5(4-4) 7-9 11-11(11-11(11-11))"
    );
}

#[test]
fn folds_that_stay_keep_their_state() {
    let text = Text::new(Method::Indent, &[0, 1, 2, 2, 1, 0, 1, 1]);
    text.folds.borrow_mut().open(lnum(3), true, 0);
    text.folds.borrow_mut().close(lnum(3), false, 0);
    text.levels.borrow_mut()[3] = 1;
    text.update(4, 4);
    let folds = &mut text.folds.borrow_mut();
    assert_eq!(closed(folds, 8, 0), ". 3-3 . 7-8");
    let states: Vec<_> = folds.iter().map(|fold| fold.state()).collect();
    assert_eq!(states, [State::Open, State::Level]);
}

#[test]
fn an_update_ends_when_the_folds_are_gone_or_it_is_stopped() {
    let levels = [0, 1, 2, 3, 3, 2, 1, 0, 1, 1];
    for lost_at in 1..=10 {
        let text = Text::new(Method::Indent, &levels);
        text.lost_at.set(lost_at);
        text.update(1, 10);
    }
    for stop_at in 0..12 {
        let text = Text::new(Method::Indent, &levels);
        text.measured.set(0);
        text.stop_at.set(stop_at);
        text.update(1, 10);
    }
}

/// Whatever lines change, the levels are those that were asked for.
#[test]
fn an_update_of_some_lines_is_enough() {
    let mut seed: u32 = 7;
    let mut random = |below: u32| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        i32::try_from((seed >> 16) % below).expect("a small number")
    };
    let methods = [Method::Indent, Method::Expr, Method::Syntax];
    for method in methods.into_iter().cycle().take(900) {
        let count = 1 + random(12);
        let levels: Vec<_> = (0..count).map(|_| random(4)).collect();
        let text = Text::new(method, &levels);
        assert_eq!(text.depths(), levels);
        for _ in 0..10 {
            let first = 1 + random(12).min(count - 1);
            let last = first + random(3).min(count - first);
            for lnum in lnum(first).through(lnum(last)) {
                text.levels.borrow_mut()[lnum.index()] = random(4);
            }
            let before = text.depths();
            text.update(first, last);
            assert_eq!(
                text.depths(),
                *text.levels.borrow(),
                "{before:?} {first} {last}"
            );
        }
    }
}
