//! A text that is changed, and everything that can be gone back to.

use pos::{ColNr, LineNr};
use std::collections::HashMap;
use undotree::{
    Change, Defect, Edit, Edits, Fault, Goal, KeptLine, Link, Links, NotFound, Parts, Progress,
    Tree,
};

type Lines = Vec<String>;

/// A text of lines with a tree of its changes.
struct Text {
    lines: Lines,
    tree: Tree<String, ()>,
    /// What the text was after each change.
    states: HashMap<i32, Lines>,
    limit: i64,
    clock: i64,
}

impl Text {
    fn new(lines: &[&str]) -> Self {
        let lines: Lines = lines.iter().map(|line| (*line).to_owned()).collect();
        Self {
            states: HashMap::from([(0, lines.clone())]),
            lines,
            tree: Tree::default(),
            limit: 1000,
            clock: 100,
        }
    }

    fn line_count(&self) -> LineNr {
        LineNr::from_index(self.lines.len()) - 1
    }

    /// Replace `count` lines below `top`.
    fn replace(&mut self, top: usize, count: usize, new: &[&str]) {
        if self.tree.is_closed() {
            self.tree.start(self.limit, self.clock, ());
        }
        let count_before = self.line_count();
        let top_line = LineNr::from_index(top) - 1;
        let is_known = count == 1
            && self
                .tree
                .record_again(top_line, LineNr::ZERO, count_before)
                .expect("the edits go with the text");
        if !is_known {
            if !self.tree.is_closed()
                && self
                    .tree
                    .change(self.tree.newest())
                    .is_some_and(|c| !c.edits.is_empty())
            {
                self.tree.settle(count_before).expect("a line");
            }
            let edit = Edit::new(top_line, self.lines[top..top + count].to_vec());
            let bot = LineNr::from_index(top + count);
            self.tree.record(edit, bot, LineNr::ZERO, count_before);
        }
        let new = new.iter().map(|line| (*line).to_owned());
        self.lines.splice(top..top + count, new);
    }

    /// The change is done.
    fn close(&mut self) {
        if !self.tree.is_closed() {
            self.tree.close(self.line_count()).expect("a line");
            self.states.insert(self.tree.number(), self.lines.clone());
        }
    }

    /// Swap the lines of the current change with those in the text.
    fn apply(&mut self, is_undo: bool) {
        let link = self.tree.current();
        let change = self.tree.change_mut(link).expect("a change to apply");
        let lines = &mut self.lines;
        let applied = change.edits.apply(|edit, _| {
            let top = usize::try_from(edit.top.get()).ok()?;
            let bot = match edit.bot {
                LineNr::ZERO => lines.len(),
                bot => bot.index(),
            };
            let old = core::mem::take(&mut edit.lines);
            edit.bot = LineNr::from_index(top + old.len());
            edit.lines = lines.get(top..bot)?.to_vec();
            lines.splice(top..bot, old);
            Some(())
        });
        applied.expect("the edits go with the text");
        self.tree.set_moved(link, is_undo);
    }

    fn undo(&mut self) -> bool {
        self.close();
        let is_undo = self.tree.step_back(true);
        if is_undo {
            self.apply(true);
        }
        is_undo
    }

    fn redo(&mut self) -> bool {
        self.close();
        let is_redo = self.tree.step_forward();
        if is_redo {
            self.apply(false);
            self.tree.set_redone();
        }
        is_redo
    }

    fn go(&mut self, goal: Goal) -> Result<i32, NotFound> {
        self.close();
        let path = self.tree.seek(goal, self.clock)?;
        while self.tree.next_undo(&path).is_some() {
            self.apply(true);
        }
        while let Some(link) = self.tree.next_redo(&path) {
            self.apply(false);
            match self.tree.advance(&path, link) {
                Progress::More => {}
                Progress::Done => break,
                Progress::Lost => panic!("the way was lost"),
            }
        }
        Ok(self.tree.number())
    }

    /// Put one line at the top, at `time`, as a change of its own.
    fn add(&mut self, line: &str, time: i64) {
        self.clock = time;
        self.replace(0, 0, &[line]);
        self.close();
    }

    fn joined(&self) -> String {
        self.lines.join(" ")
    }

    /// Check that the tree can be taken apart and made again.
    fn check(&self) {
        let tree = &self.tree;
        let changes: Vec<_> = tree.iter().map(|visit| visit.change.clone()).collect();
        assert_eq!(changes.len(), tree.len());
        let parts = Parts {
            changes,
            oldest: tree.oldest(),
            newest: match tree.current().is_none() {
                true => tree.newest(),
                // That is in the middle then.
                false => tree
                    .iter()
                    .filter(|v| v.change.links().newer.is_none())
                    .last()
                    .map_or(Link::NONE, |v| v.change.link()),
            },
            current: tree.current(),
            number: tree.number(),
            last_number: tree.last_number(),
            last_save: tree.last_save(),
            time: tree.time(),
            line: KeptLine::default(),
        };
        let again = Tree::restore(parts).expect("a tree");
        assert_eq!(again.len(), tree.len());
        assert_eq!(again.last_number(), tree.last_number());
    }
}

/// `1 - 2 - 3`, and then `4` after `1`. The text has the numbers of its changes.
fn branched() -> Text {
    let mut text = Text::new(&["0"]);
    text.add("1", 10);
    text.add("2", 20);
    text.add("3", 30);
    assert!(text.undo() && text.undo());
    text.add("4", 40);
    assert_eq!(text.joined(), "4 1 0");
    text
}

#[test]
fn undo_and_redo_go_along_a_branch() {
    let mut text = Text::new(&["a", "b"]);
    text.replace(1, 1, &["B", "c"]);
    text.close();
    text.replace(0, 2, &[]);
    text.close();
    assert_eq!(text.joined(), "c");
    assert!(text.undo());
    assert_eq!((text.joined(), text.tree.number()), ("a B c".into(), 1));
    assert!(text.undo());
    assert_eq!((text.joined(), text.tree.number()), ("a b".into(), 0));
    assert!(!text.undo());
    assert!(text.redo() && text.redo() && !text.redo());
    assert_eq!((text.joined(), text.tree.number()), ("c".into(), 2));
}

#[test]
fn undo_and_redo_can_take_turns() {
    let mut text = branched();
    assert!(text.tree.step_back(false));
    let current = text.tree.current();
    text.apply(true);
    assert_eq!(text.joined(), "1 0");
    assert!(text.tree.step_back(false));
    assert_eq!(text.tree.current(), current);
}

#[test]
fn typing_in_a_line_is_one_edit() {
    let mut text = Text::new(&["a", "b", "c"]);
    let edits = |text: &Text| {
        text.tree
            .change(text.tree.newest())
            .map_or(0, |c| c.edits.len())
    };
    text.replace(0, 1, &["A"]);
    text.replace(0, 1, &["AA"]);
    assert_eq!(edits(&text), 1);
    text.replace(2, 1, &["C"]);
    text.replace(0, 1, &["AAA"]);
    text.replace(2, 1, &["CC"]);
    assert_eq!(edits(&text), 2);
    // Lines moved, so the old edits do not say where this line is.
    text.replace(1, 0, &["new"]);
    text.replace(0, 1, &["AAAA"]);
    assert_eq!(edits(&text), 4);
    text.undo();
    assert_eq!(text.joined(), "a b c");
    text.redo();
    assert_eq!(text.joined(), "AAAA new b CC");
}

#[test]
fn an_edit_has_to_end_at_a_line() {
    let mut tree: Tree<&str, ()> = Tree::default();
    let n = LineNr::new;
    assert_eq!(tree.settle(n(1)), Err(Fault::NoEdits));
    let link = tree.start(10, 0, ());
    assert_eq!(tree.settle(n(1)), Err(Fault::NoEdits));
    tree.record(Edit::new(n(4), vec!["a"]), n(6), LineNr::ZERO, n(9));
    assert!(!tree.is_closed());
    // Nine lines, and then only two.
    assert_eq!(tree.settle(n(2)), Err(Fault::NoLine));
    assert!(tree.is_closed());
    let edits = &tree.change(link).expect("still there").edits;
    assert_eq!(edits.last().map(|edit| edit.bot), Some(n(5)));
}

#[test]
fn an_edit_that_cannot_be_applied_ends_it() {
    let edit = |line| Edit::new(LineNr::ZERO, vec![line]);
    let edits = Edits::from_newest_first(vec![edit(3), edit(2), edit(1)]);
    let lines = |edits: &Edits<i32>| {
        let lines = edits.newest_first().map(|edit| edit.lines[0]);
        lines.collect::<Vec<_>>()
    };
    let up_to = |last: i32| {
        let mut edits = edits.clone();
        let applied = edits.apply(|edit, is_last| {
            assert_eq!(is_last, edit.lines == [1]);
            (edit.lines[0] >= last).then(|| edit.lines[0] *= 10)
        });
        (applied.is_some(), lines(&edits))
    };
    assert_eq!(up_to(1), (true, vec![10, 20, 30]));
    assert_eq!(up_to(2), (false, vec![30]));
    assert_eq!(up_to(4), (false, vec![3, 2, 1]));
}

#[test]
fn changes_come_before_those_made_after_them() {
    let text = branched();
    let visits: Vec<_> = text
        .tree
        .iter()
        .map(|visit| (visit.change.number(), visit.depth))
        .collect();
    assert_eq!(visits, [(1, 1), (4, 2), (2, 2), (3, 3)]);
    let links = text.tree.change(Link::new(4)).expect("the last").links();
    assert_eq!(links.older, Link::new(1));
    assert_eq!(links.next_branch, Link::new(2));
    let back: Vec<_> = text
        .tree
        .back_from(Link::new(3))
        .map(Change::number)
        .collect();
    assert_eq!(back, [3, 2, 1]);
    text.check();
}

#[test]
fn any_state_can_be_gone_to() {
    let mut text = branched();
    for (number, lines) in [
        (3, "3 2 1 0"),
        (4, "4 1 0"),
        (0, "0"),
        (2, "2 1 0"),
        (1, "1 0"),
        (4, "4 1 0"),
    ] {
        assert_eq!(text.go(Goal::Number(number)), Ok(number));
        assert_eq!(text.joined(), lines);
        text.check();
    }
    assert_eq!(text.go(Goal::Number(5)), Err(NotFound::Number(5)));
    // Across branches, in the order that the changes were made.
    let numbers = [-1, -1, -1, 3, -9, 2, 9].map(|step| text.go(Goal::Changes(step)));
    assert_eq!(numbers, [3, 2, 1, 4, 0, 2, 4].map(Ok));
    assert_eq!(text.go(Goal::Changes(1)), Err(NotFound::AtNewest));
    assert_eq!(text.go(Goal::Changes(i32::MAX)), Err(NotFound::AtNewest));
    assert_eq!(text.go(Goal::Changes(i32::MIN)), Ok(0));
    assert_eq!(text.go(Goal::Changes(-1)), Ok(0));
}

#[test]
fn the_branch_that_was_gone_to_is_the_one_to_redo() {
    let mut text = branched();
    text.go(Goal::Number(3)).expect("a change");
    assert!(text.undo() && text.undo());
    assert!(text.redo() && text.redo());
    assert_eq!(text.joined(), "3 2 1 0");
}

#[test]
fn time_is_gone_back_by_seconds() {
    let mut text = branched();
    text.clock = 100;
    // It is 41 now, as far as the text is concerned. The change at 40 is nearest,
    // and going back is to before that.
    assert_eq!(text.go(Goal::Seconds(-5)), Ok(1));
    assert_eq!(text.joined(), "1 0");
    assert_eq!(text.go(Goal::Seconds(-15)), Ok(0));
    assert_eq!(text.go(Goal::Seconds(i32::MAX)), Ok(4));
    assert_eq!(text.go(Goal::Seconds(i32::MIN)), Ok(0));
    // With one time for all, every second is all the way.
    let mut text = Text::new(&["0"]);
    for line in ["1", "2", "3"] {
        text.add(line, 10);
    }
    assert_eq!(text.go(Goal::Seconds(-1)), Ok(0));
    assert_eq!(text.go(Goal::Seconds(1)), Ok(3));
}

#[test]
fn saves_are_counted() {
    let mut text = Text::new(&["0"]);
    text.add("1", 1);
    text.tree.set_saved();
    text.add("2", 2);
    text.add("3", 3);
    text.tree.set_saved();
    text.add("4", 4);
    assert_eq!((text.tree.save(), text.tree.last_save()), (2, 2));
    // What was not saved is the first to go.
    assert_eq!(text.go(Goal::Saves(-1)), Ok(3));
    assert_eq!(text.go(Goal::Saves(-1)), Ok(1));
    assert_eq!(text.tree.save(), 1);
    assert_eq!(text.go(Goal::Saves(-1)), Ok(0));
    assert_eq!(text.go(Goal::Saves(1)), Ok(1));
    assert_eq!(text.go(Goal::Saves(1)), Ok(3));
    assert_eq!(text.go(Goal::Saves(1)), Ok(4));
    assert_eq!(text.go(Goal::Saves(1)), Err(NotFound::AtNewest));
}

#[test]
fn the_oldest_changes_go() {
    let mut text = Text::new(&["0"]);
    text.limit = 2;
    for line in ["1", "2", "3", "4", "5"] {
        text.add(line, 1);
    }
    // One more than that: the new change does not count.
    assert_eq!(text.tree.len(), 3);
    assert_eq!(text.tree.oldest(), Link::new(3));
    while text.undo() {}
    assert_eq!(text.joined(), "2 1 0");

    // Once the first is gone, other branches go before the one that the text is on.
    let mut text = branched();
    text.limit = 2;
    text.add("5", 50);
    let numbers: Vec<_> = text
        .tree
        .iter()
        .map(|visit| visit.change.number())
        .collect();
    assert_eq!(numbers, [4, 5]);
    text.tree.skip_change();
    assert!(text.tree.is_empty() && text.tree.newest().is_none());
    assert!(!text.tree.is_closed());
}

#[test]
fn a_change_can_be_forgotten() {
    let mut text = branched();
    text.undo();
    text.tree.forget(Link::new(4));
    assert_eq!((text.tree.len(), text.tree.last_number()), (3, 3));
    assert_eq!(text.tree.current(), Link::new(2));
    assert!(text.redo() && text.redo());
    assert_eq!(text.joined(), "3 2 1 0");
    text.check();

    // A change that changed nothing.
    text.replace(0, 1, &["3"]);
    text.tree.drop_last_edit();
    assert_eq!((text.tree.len(), text.tree.number()), (3, 3));
    assert_eq!(text.tree.newest(), Link::new(3));
    text.check();
}

#[test]
fn a_tree_can_be_taken_out_and_put_back() {
    let mut text = branched();
    let tree = text.tree.take();
    assert!(text.tree.is_empty() && text.tree.is_closed());
    text.add("5", 50);
    assert_eq!(text.tree.number(), 5);
    assert!(text.undo() && !text.undo());
    text.tree = tree;
    assert!(text.undo());
    assert_eq!(text.joined(), "1 0");
}

#[test]
fn what_is_no_tree_is_refused() {
    let change = |number, [older, newer, next, previous]: [i32; 4]| {
        let links = Links {
            older: Link::new(older),
            newer: Link::new(newer),
            next_branch: Link::new(next),
            previous_branch: Link::new(previous),
        };
        Change::new(number, links, 0, ())
    };
    let restore = |changes, oldest, newest| {
        let parts = Parts {
            changes,
            oldest: Link::new(oldest),
            newest: Link::new(newest),
            current: Link::new(9),
            number: 1,
            last_number: 0,
            last_save: 0,
            time: 0,
            line: KeptLine {
                lnum: LineNr::ONE,
                col: ColNr::ZERO,
                text: Some(""),
            },
        };
        Tree::restore(parts).map(|tree| (tree.len(), tree.last_number(), tree.current()))
    };
    let good = || {
        vec![
            change(2, [1, 0, 3, 0]),
            change(1, [0, 2, 0, 0]),
            change(3, [1, 0, 0, 2]),
        ]
    };
    assert_eq!(restore(good(), 1, 2), Ok((3, 3, Link::NONE)));
    assert_eq!(restore(vec![], 4, 5), Ok((0, 0, Link::NONE)));
    // Links to itself or to what is not there are links to nothing.
    assert_eq!(
        restore(vec![change(1, [1, 7, 1, -4])], 1, 1),
        Ok((1, 1, Link::NONE))
    );

    assert_eq!(restore(good(), 2, 2), Err(Defect::Shape));
    assert_eq!(restore(good(), 1, 1), Err(Defect::Shape));
    assert_eq!(restore(good(), 1, 0), Err(Defect::Shape));
    let circle = vec![
        change(1, [2, 2, 0, 0]),
        change(2, [1, 1, 0, 0]),
        change(3, [0; 4]),
    ];
    assert_eq!(restore(circle, 1, 3), Err(Defect::Shape));
    assert_eq!(
        restore(vec![change(1, [0; 4]), change(2, [0; 4])], 1, 1),
        Err(Defect::Shape)
    );
    assert_eq!(
        restore(vec![change(1, [0; 4]), change(1, [0; 4])], 1, 1),
        Err(Defect::DuplicateNumber)
    );
    assert_eq!(restore(vec![change(-1, [0; 4])], 1, 1), Err(Defect::Shape));
}

/// Whatever is done, each number is always the same text.
#[test]
fn numbers_are_states() {
    let mut state = 1u64;
    let mut pick = |below: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        usize::try_from(state >> 40).expect("24 bits") % below
    };
    for case in 0..300 {
        let mut text = Text::new(&["a", "b", "c"]);
        text.limit = if case % 3 == 0 { 8 } else { 1000 };
        for step in 0..60 {
            let time = i64::try_from(pick(3)).expect("small");
            text.clock += time;
            match pick(8) {
                0..=2 => {
                    for _ in 0..=pick(3) {
                        let top = pick(text.lines.len());
                        let count = pick(text.lines.len() - top + 1).min(3);
                        let new = format!("{case}.{step}");
                        let is_empty = count == text.lines.len();
                        let new = vec![new.as_str(); pick(3) + usize::from(is_empty)];
                        text.replace(top, count, &new);
                    }
                    text.close();
                }
                3 => drop(text.undo()),
                4 => drop(text.redo()),
                5 => text.tree.set_saved(),
                6 => {
                    let number = i32::try_from(pick(step + 1)).expect("small");
                    let is_there = number == 0 || text.tree.change(Link::new(number)).is_some();
                    // Zero is before the oldest that is still there.
                    let is_whole = text.limit > 100 || number != 0;
                    let reached = text.go(Goal::Number(number));
                    assert_eq!(reached.is_ok(), is_there);
                    if is_there && is_whole {
                        assert_eq!(reached, Ok(number));
                    }
                }
                _ => {
                    let step = i32::try_from(pick(9)).expect("small") - 4;
                    let goal =
                        [Goal::Changes(step), Goal::Seconds(step), Goal::Saves(step)][pick(3)];
                    let before = text.tree.number();
                    let reached = text.go(goal);
                    if let (Goal::Changes(step), Ok(number)) = (goal, reached) {
                        assert!(number.cmp(&before) != 0.cmp(&step) || step == 0);
                    }
                    // The number can be too high after going back to a time.
                    let last = text.tree.last_number();
                    if last != 0 {
                        assert_eq!(text.go(Goal::Number(last)), Ok(last));
                    }
                }
            }
            let number = text.tree.number();
            if number != 0 || text.limit > 100 {
                assert_eq!(text.lines, text.states[&number], "case {case} step {step}");
            }
            text.check();
        }
    }
}
