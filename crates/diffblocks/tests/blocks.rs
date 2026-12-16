//! Blocks of differences, from the output of a diff to what is shown.

use diffblocks::{
    Blocks, Direction, Edit, Engine, Hunk, Inline, LineKind, MAX_SIDES, Rules, Sides, Span, Texts,
    Top, read_hunks,
};
use pos::LineNr;
use unicode::WordSet;

struct Files(Vec<Vec<Vec<u8>>>);

impl Files {
    fn new(texts: &[&[&str]]) -> Self {
        let lines = |text: &&[&str]| text.iter().map(|line| line.as_bytes().to_vec()).collect();
        Self(texts.iter().map(lines).collect())
    }

    /// Compare the first text with the others.
    fn compare(&self, rules: Rules) -> Blocks {
        let written = |side: usize| {
            let mut out = Vec::new();
            self.0[side]
                .iter()
                .for_each(|line| rules.write_line(line, &mut out));
            out
        };
        let mut blocks = Blocks::default();
        for side in 1..self.0.len() {
            let hunks = Engine::default().hunks(rules, &written(0), &written(side));
            blocks.merge(self.sides(), 0, side, hunks.expect("small texts"));
        }
        blocks
    }

    /// Delete lines and insert others, and tell `blocks`.
    fn edit(&mut self, blocks: &mut Blocks, side: usize, first: i32, deleted: i32, new: &[&str]) {
        let at = LineNr::new(first).index();
        let end = LineNr::new(first + deleted).index();
        let lines = new.iter().map(|line| line.as_bytes().to_vec());
        self.0[side].splice(at..end, lines);
        let inserted = i32::try_from(new.len()).expect("few lines");
        let edit = Edit {
            first: LineNr::new(first),
            last: LineNr::new(first + deleted - 1),
            amount: i32::MAX,
            amount_after: inserted - deleted,
        };
        blocks.change_lines(self, Rules::default(), side, edit);
    }
}

impl Texts for Files {
    fn sides(&self) -> Sides {
        (0..self.0.len()).collect()
    }
    fn line_count(&self, side: usize) -> LineNr {
        LineNr::new(i32::try_from(self.0[side].len()).expect("few lines"))
    }
    fn with_line<R>(&self, side: usize, lnum: LineNr, f: impl FnOnce(&[u8]) -> R) -> R {
        f(&self.0[side][lnum.index()])
    }
    fn words(&self, _side: usize) -> WordSet {
        WordSet::ASCII
    }
}

/// The first line and the number of lines of each block, for the first `sides`.
fn spans(blocks: &Blocks, sides: usize) -> Vec<Vec<(i32, i32)>> {
    let span = |span: &Span| (span.first.get(), span.count);
    blocks
        .iter()
        .map(|block| block.spans()[..sides].iter().map(span).collect())
        .collect()
}

/// For each line a `.`, `C` or `A`, and before that how much filler there is.
fn shown(blocks: &mut Blocks, files: &Files, rules: Rules, limit: Option<i32>) -> Vec<String> {
    let sides = 0..files.0.len();
    sides
        .map(|side| {
            let last = files.line_count(side) + 1;
            let mut out = String::new();
            for lnum in LineNr::ONE.through(last) {
                let status = blocks.status(files, rules, limit, side, lnum);
                if status.filler != 0 {
                    out += &status.filler.to_string();
                }
                if lnum < last {
                    out.push(match status.line {
                        LineKind::Same => '.',
                        LineKind::Changed => 'C',
                        LineKind::Added => 'A',
                    });
                }
            }
            out
        })
        .collect()
}

/// The changed parts of a line, with `+` before what was added. `+` alone when
/// the whole line was.
fn inside(files: &Files, rules: Rules, inline: Inline, side: usize, lnum: i32) -> Vec<String> {
    let mut blocks = files.compare(rules);
    let lnum = LineNr::new(lnum);
    // With a choice, what was added is at the end.
    let engine = || Engine {
        indent_heuristic: true,
        ..Engine::default()
    };
    let looked = blocks.look_inside(files, rules, inline, engine, side, lnum);
    let (changes, is_added) = looked.expect("small texts");
    if is_added {
        return vec!["+".to_owned()];
    }
    files.with_line(side, lnum, |line| {
        (0..changes.len())
            .map(|number| {
                let range = changes.range(number, &blocks);
                let end = range.end.as_usize().min(line.len());
                let start = range.start.as_usize().min(end);
                let text = String::from_utf8_lossy(&line[start..end]);
                format!("{}{text}", if range.is_added { "+" } else { "" })
            })
            .collect()
    })
}

fn hunk(from: (i32, i32), to: (i32, i32)) -> Hunk {
    let span = |(first, count)| Span {
        first: LineNr::new(first),
        count,
    };
    Hunk {
        from: span(from),
        to: span(to),
    }
}

#[test]
fn output_of_diff_programs_is_read() {
    let read = |text: &str| read_hunks(text.as_bytes()).collect::<Vec<_>>();
    assert_eq!(
        read("2c2\n< a\n---\n> b\n4a5,6\n> x\n> y\n8,9d9\n"),
        [
            hunk((2, 1), (2, 1)),
            hunk((5, 0), (5, 2)),
            hunk((8, 2), (10, 0))
        ]
    );
    let unified = "--- a\n+++ b\n@@ -2 +2,3 @@\n-a\n+b\n@@ -5,0 +8 @@ text\n@@ -7,2 +8,0 @@\n";
    let hunks = [
        hunk((2, 1), (2, 3)),
        hunk((6, 0), (8, 1)),
        hunk((7, 2), (9, 0)),
    ];
    assert_eq!(read(unified), hunks);
    // Without the names, or with something else before that.
    assert_eq!(read(&unified[12..]), hunks);
    assert_eq!(read(&format!("diff a b\n{unified}")), hunks);
    // What is no hunk is passed over.
    assert_eq!(
        read("5,2c1\n2x3\n2c\n3c3\n3c4\n4c3\n4c4"),
        [hunk((3, 1), (3, 1)), hunk((4, 1), (4, 1))]
    );
    assert_eq!(read("2147483647a1\n2147483647c1\n99999999999d1\n"), []);
    assert_eq!(read("@@ -1,2 +0,0 @@"), [hunk((1, 2), (1, 0))]);
    assert_eq!(read(""), []);
}

#[test]
fn hunks_of_several_texts_are_merged() {
    let sides: Sides = (0..3).collect();
    let mut blocks = Blocks::default();
    blocks.merge(sides, 0, 1, [hunk((2, 1), (2, 2)), hunk((6, 2), (7, 0))]);
    assert_eq!(spans(&blocks, 2), [[(2, 1), (2, 2)], [(6, 2), (7, 0)]]);
    // The first reaches both blocks, the second none.
    blocks.merge(sides, 0, 2, [hunk((3, 4), (3, 1)), hunk((10, 0), (7, 1))]);
    assert_eq!(
        spans(&blocks, 3),
        [[(2, 6), (2, 5), (2, 3)], [(10, 0), (9, 0), (7, 1)]]
    );
}

#[test]
fn lines_are_shown_with_room_for_the_others() {
    let files = Files::new(&[
        &["a", "b", "c", "d"],
        &["a", "x", "y", "c", "d", "e"],
        &["b", "c", "d"],
    ]);
    let mut blocks = files.compare(Rules::default());
    assert_eq!(
        shown(&mut blocks, &files, Rules::default(), None),
        ["CC1..1", "CCC..A", "C2..1"]
    );
    let far = |lnum, distance| blocks.is_far_from(0, LineNr::new(lnum), distance);
    assert!(!far(2, 0) && far(3, 0) && !far(3, 1) && far(4, 0) && !far(4, 1));
}

#[test]
fn a_block_is_split_where_lines_are_alike() {
    let files = Files::new(&[
        &["x", "let total = a;", "y"],
        &["x", "// the sum", "let total = a + b;", "y"],
    ]);
    let rules = Rules::default();
    let mut blocks = files.compare(rules);
    assert_eq!(shown(&mut blocks, &files, rules, Some(2)), [".C1.", ".CC."]);
    let shape = blocks.shape();
    assert_eq!(shown(&mut blocks, &files, rules, Some(3)), [".1C.", ".AC."]);
    assert_eq!(spans(&blocks, 2), [[(2, 0), (2, 1)], [(2, 1), (3, 1)]]);
    assert_ne!(blocks.shape(), shape);
}

#[test]
fn blocks_follow_edits() {
    let same = ["a", "b", "c", "d", "e", "f"];
    let mut files = Files::new(&[&same, &same, &same]);
    let mut blocks = files.compare(Rules::default());
    assert!(blocks.is_empty());

    files.edit(&mut blocks, 0, 2, 0, &["new", "newer"]);
    assert_eq!(spans(&blocks, 3), [[(2, 2), (2, 0), (2, 0)]]);
    files.edit(&mut blocks, 1, 5, 1, &[]);
    assert_eq!(
        spans(&blocks, 3),
        [[(2, 2), (2, 0), (2, 0)], [(7, 1), (5, 0), (5, 1)]]
    );
    // Over the end of one block and the start of the next.
    files.edit(&mut blocks, 0, 3, 5, &[]);
    assert_eq!(files.0[0], [b"a".to_vec(), b"new".to_vec(), b"f".to_vec()]);
    assert_eq!(spans(&blocks, 3), [[(2, 1), (2, 3), (2, 4)]]);
    // The block gets smaller when lines are the same again.
    files.edit(&mut blocks, 0, 2, 0, &["b"]);
    files.edit(&mut blocks, 0, 3, 1, &[]);
    files.edit(&mut blocks, 2, 5, 1, &[]);
    files.edit(&mut blocks, 0, 3, 0, &["c", "d"]);
    assert!(blocks.is_empty(), "{:?}", spans(&blocks, 3));
}

#[test]
fn an_edit_can_replace_more_than_it_deletes() {
    let mut files = Files::new(&[&["a", "b", "c", "d", "e"], &["a", "x", "c", "y", "e"]]);
    let mut blocks = files.compare(Rules::default());
    assert_eq!(blocks.len(), 2);
    files.edit(&mut blocks, 0, 1, 4, &["1", "2", "3"]);
    assert_eq!(spans(&blocks, 2), [[(1, 0), (2, 3)], [(4, 1), (4, 1)]]);
}

#[test]
fn rules_say_what_is_equal() {
    let none = Rules::default();
    let (case, amount, white, end, blank) = (
        Rules {
            ignore_case: true,
            ..none
        },
        Rules {
            ignore_white_amount: true,
            ..none
        },
        Rules {
            ignore_white: true,
            ..none
        },
        Rules {
            ignore_white_at_end: true,
            ..none
        },
        Rules {
            ignore_blank_lines: true,
            ..none
        },
    );
    let equal_with = |a: &str, b: &str| {
        let rules = [none, case, amount, white, end, blank];
        rules.map(|rules| {
            let answer = rules.are_equal(a.as_bytes(), b.as_bytes());
            assert_eq!(answer, rules.are_equal(b.as_bytes(), a.as_bytes()));
            u8::from(answer)
        })
    };
    assert_eq!(equal_with("a b", "a b"), [1, 1, 1, 1, 1, 1]);
    assert_eq!(equal_with("a b", "A b"), [0, 1, 0, 0, 0, 0]);
    assert_eq!(equal_with("é", "É"), [0, 1, 0, 0, 0, 0]);
    assert_eq!(equal_with("a b", "a \t b"), [0, 0, 1, 1, 0, 0]);
    assert_eq!(equal_with("ab", "a b"), [0, 0, 0, 1, 0, 0]);
    assert_eq!(equal_with("a b", "a b  "), [0, 0, 1, 1, 1, 0]);
    assert_eq!(equal_with("a b", "  "), [0, 0, 0, 0, 0, 1]);
    assert_eq!(equal_with("e", "e\u{301}"), [0, 0, 0, 0, 0, 0]);
}

#[test]
fn lines_without_case_keep_their_length() {
    let rules = Rules {
        ignore_case: true,
        ..Rules::default()
    };
    let written = |line: &[u8]| {
        let mut out = Vec::new();
        rules.write_line(line, &mut out);
        assert_eq!(out.len(), line.len() + 1);
        out
    };
    assert_eq!(
        written("AbÉ\u{301}ß\nX".as_bytes()),
        "abé\u{301}ß\0x\n".as_bytes()
    );
    // U+212A is two bytes shorter as a `k`.
    assert_eq!(written("\u{212a}".as_bytes()), "\u{212a}\n".as_bytes());
    // Different bytes that are no characters stay different.
    assert_eq!(written(b"\xe9\xe8"), b"\xe9\xe8\n");
}

#[test]
fn changes_are_found_inside_lines() {
    let rules = Rules::default();
    let files = Files::new(&[
        &["one two three four", "same"],
        &["one 2 three five", "same"],
    ]);
    let inside = |inline, side| inside(&files, rules, inline, side, 1);
    assert_eq!(inside(Inline::None, 0), [""]);
    assert_eq!(inside(Inline::Simple, 0), ["two three four"]);
    assert_eq!(inside(Inline::Simple, 1), ["2 three five"]);
    assert_eq!(inside(Inline::Words, 0), ["two", "four"]);
    assert_eq!(inside(Inline::Words, 1), ["2", "five"]);
    assert_eq!(inside(Inline::Chars, 0), ["two", "our"]);
    assert_eq!(inside(Inline::Chars, 1), ["2", "ive"]);
}

#[test]
fn a_gap_of_punctuation_is_part_of_the_change() {
    let files = Files::new(&[&["call(one, two, x)"], &["call(three, four, x)"]]);
    let inside = |side| inside(&files, Rules::default(), Inline::Words, side, 1);
    assert_eq!(inside(0), ["one, two"]);
    assert_eq!(inside(1), ["three, four"]);
}

#[test]
fn lines_that_others_do_not_have_are_added() {
    // Without white space the end of a line is nothing to compare.
    let rules = Rules {
        ignore_white: true,
        ..Rules::default()
    };
    let (old, new): (&[&str], &[&str]) = (&["x", "old", "y"], &["x", "old!", "  more", "y"]);
    let files = Files::new(&[old, new]);
    let inside = |files: &Files, side, lnum| inside(files, rules, Inline::Words, side, lnum);
    assert_eq!(inside(&files, 1, 2), ["+!"]);
    assert_eq!(inside(&files, 1, 3), ["+"]);
    // A text without any lines there does not matter, whichever it is.
    let none: &[&str] = &["x", "y"];
    for (texts, side) in [
        ([none, old, new], 2),
        ([old, none, new], 2),
        ([old, new, none], 1),
    ] {
        let files = Files::new(&texts);
        assert_eq!(inside(&files, side, 2), ["+!"]);
        assert_eq!(inside(&files, side, 3), ["+"]);
    }
}

#[test]
fn changes_are_gone_when_blocks_are() {
    let mut files = Files::new(&[&["a", "bc"], &["a", "bd"]]);
    let rules = Rules::default();
    let mut blocks = files.compare(rules);
    let two = LineNr::new(2);
    let look = |files: &Files, blocks: &mut Blocks| {
        let looked = blocks.look_inside(files, rules, Inline::Chars, Engine::default, 0, two);
        looked.expect("small texts").0
    };
    let changes = look(&files, &mut blocks);
    assert_eq!(changes.range(0, &blocks).start.get(), 1);
    blocks.forget_inside(0, two);
    assert_eq!(changes.range(0, &blocks).start.get(), i32::MAX);
    let changes = look(&files, &mut blocks);
    files.edit(&mut blocks, 1, 1, 0, &["new"]);
    assert_eq!(changes.start(0, &blocks).get(), i32::MAX);
}

#[test]
fn texts_are_lined_up() {
    let files = Files::new(&[&["a", "b", "c", "d", "e"], &["a", "1", "2", "3", "c", "e"]]);
    let blocks = files.compare(Rules::default());
    assert_eq!(spans(&blocks, 2), [[(2, 1), (2, 3)], [(4, 1), (6, 0)]]);
    let n = LineNr::new;
    let counterpart = |from, lnum, current| {
        let other = 1 - from;
        blocks.counterpart(from, other, n(lnum), n(current)).get()
    };
    assert_eq!(
        [1, 2, 3, 4, 5].map(|l| counterpart(0, l, 1)),
        [1, 2, 5, 6, 6]
    );
    assert_eq!(
        [1, 2, 4, 5, 6].map(|l| counterpart(1, l, 1)),
        [1, 2, 3, 3, 5]
    );
    // The cursor is in the line that the other text does not have.
    assert_eq!(counterpart(1, 6, 4), 4);

    assert_eq!(blocks.beside(0, 1, n(2)), Some(n(2)));
    assert_eq!(blocks.beside(0, 1, n(4)), Some(n(6)));
    assert_eq!(blocks.beside(0, 1, n(6)), None);
    assert!(blocks.is_below_all(0, n(6)) && !blocks.is_below_all(0, n(5)));

    let jump = |lnum, direction, count| blocks.jump(0, n(lnum), direction, count).get();
    assert_eq!(jump(1, Direction::Down, 1), 2);
    assert_eq!(jump(1, Direction::Down, 9), 4);
    assert_eq!(jump(5, Direction::Up, 1), 4);
    assert_eq!(jump(5, Direction::Up, 2), 2);
    assert_eq!(jump(2, Direction::Up, 1), 2);

    let top = |from, line, filler| {
        let top = Top {
            line: n(line),
            filler,
        };
        let top = blocks.top_beside(files.sides(), from, 1 - from, top)?;
        Some((top.line.get(), top.filler))
    };
    assert_eq!(top(0, 1, 0), Some((1, 0)));
    assert_eq!(top(1, 3, 0), Some((3, 2)));
    assert_eq!(top(1, 4, 0), Some((3, 1)));
    assert_eq!(top(0, 3, 1), Some((4, 0)));
    assert_eq!(top(0, 6, 0), None);
}

#[test]
fn parts_are_put_together() {
    let sides: Sides = (0..2).collect();
    let mut blocks = Blocks::default();
    blocks.merge(sides, 0, 1, [hunk((1, 1), (1, 2))]);
    let above = blocks.take();
    blocks.merge(sides, 0, 1, [hunk((2, 1), (2, 0))]);
    let mut starts = [LineNr::ZERO; MAX_SIDES];
    (starts[0], starts[1]) = (LineNr::new(5), LineNr::new(6));
    blocks.put_above(above, starts);
    assert_eq!(spans(&blocks, 2), [[(1, 1), (1, 2)], [(6, 1), (7, 0)]]);
}

/// A diff program can answer anything, but has to be survived.
#[test]
fn senseless_hunks_do_no_harm() {
    let files = Files::new(&[&["a", "b"], &["a"], &["b", "c", "d"]]);
    let rules = Rules::default();
    let numbers = [0, 1, 2, 3, 1 << 30, i32::MAX - 1, i32::MAX];
    let mut state = 1u64;
    let mut pick = |from: &[i32]| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        from[usize::try_from(state >> 40).expect("24 bits") % from.len()]
    };
    for _ in 0..20_000 {
        let mut blocks = Blocks::default();
        for side in 1..3 {
            let mut output = String::new();
            for _ in 0..3 {
                let [a, b, c, d] = [0; 4].map(|_| pick(&numbers));
                output += &format!("@@ -{a},{b} +{c},{d} @@\n");
            }
            blocks.merge(files.sides(), 0, side, read_hunks(output.as_bytes()));
        }
        for side in 0..3 {
            for lnum in LineNr::ONE.through(files.line_count(side) + 1) {
                blocks.status(&files, rules, Some(40), side, lnum);
                let looked =
                    blocks.look_inside(&files, rules, Inline::Chars, Engine::default, side, lnum);
                looked.expect("small texts");
                let top = Top {
                    line: lnum,
                    filler: 0,
                };
                for other in 0..3 {
                    blocks.top_beside(files.sides(), side, other, top);
                    blocks.counterpart(side, other, lnum, lnum);
                    blocks.beside(side, other, lnum);
                }
                blocks.is_far_from(side, lnum, 6);
            }
        }
    }
}
