//! The cells of a grid, and the lines that go into it.

use cells::Glyph;
use pos::ColNr;
use screengrid::{Blank, Cluster, Grid, Line, Put, Run, SPACE, Span, UNSHOWN, Unsent, Vcols};
use screengrid::{Cells, Written};

const WIDE: &str = "漢";

/// One glyph per character, and the right half after a wide one.
fn glyphs(text: &str) -> Vec<Glyph> {
    let mut out = Vec::new();
    for c in text.chars() {
        out.push(Glyph::inline(c.to_string().as_bytes()).unwrap());
        if !c.is_ascii() {
            out.push(Glyph::EMPTY);
        }
    }
    out
}

/// What cells hold: `_` for the right half of a character.
fn text(glyphs: &[Glyph]) -> String {
    let one = |glyph: &Glyph| match glyph.inline_text().unwrap() {
        b"" => "_".to_owned(),
        bytes => String::from_utf8(bytes.to_vec()).unwrap(),
    };
    glyphs.iter().map(one).collect()
}

fn cluster(rest: &[u8]) -> Cluster {
    let c = core::str::from_utf8(rest).unwrap().chars().next().unwrap();
    Cluster {
        glyph: Glyph::inline(c.to_string().as_bytes()).unwrap(),
        cells: if c.is_ascii() { 1 } else { 2 },
        len: c.len_utf8(),
    }
}

/// A grid with these rows, shown, with attributes 0 and columns from 0.
fn grid(rows: &[&str]) -> Grid {
    let cols = glyphs(rows[0]).len();
    let mut grid = Grid::empty();
    grid.resize(rows.len(), cols, false, Blank::Shown);
    for (row, content) in rows.iter().enumerate() {
        put(&mut grid, row, &line(content), Span::new(0..cols, cols));
    }
    grid
}

fn line(content: &str) -> Line {
    let mut line = Line::empty();
    line.widen(20);
    for (col, &glyph) in glyphs(content).iter().enumerate() {
        line.set(col, glyph, 0, ColNr::from_index(col));
    }
    line
}

fn at(row: usize, span: Span) -> Put {
    Put {
        row,
        left: 0,
        span,
        blank_attr: 0,
        blank_vcols: Vcols::All(ColNr::NONE),
        redraw_all: false,
        in_one: false,
    }
}

fn put(grid: &mut Grid, row: usize, line: &Line, span: Span) -> [Option<Run>; 2] {
    grid.put(line, &at(row, span))
}

fn run(start: usize, end: usize, clear_to: usize) -> Option<Run> {
    Some(Run {
        start,
        end,
        clear_to,
    })
}

fn row(grid: &Grid, row: usize) -> String {
    text(grid.cells(row, 0..grid.cols()).glyphs)
}

fn all(grid: &Grid) -> Vec<String> {
    (0..grid.rows()).map(|at| row(grid, at)).collect()
}

#[test]
fn resizing_keeps_what_fits() {
    let mut screen = grid(&["abc", "def"]);
    screen.scroll_up(0..2, 0..3, 1);
    screen.resize(3, 2, true, Blank::Unshown);
    assert_eq!(all(&screen), ["de", "  ", "  "]);
    assert_eq!((screen.attr(0, 0), screen.attr(2, 0)), (0, UNSHOWN));
    assert_eq!(screen.vcol(0, 1), ColNr::new(1));
    assert!(screen.is_unshown(2) && !screen.is_unshown(0));

    screen.free();
    assert!(!screen.is_allocated());
    assert_eq!((screen.rows(), screen.cols()), (3, 2), "the size is kept");
    screen.resize(1, 2, true, Blank::Shown);
    assert_eq!(all(&screen), ["  "], "there was nothing to keep");
}

#[test]
fn rows_scroll_within_their_region() {
    let rows = ["aaa", "bbb", "ccc", "ddd"];
    let mut screen = grid(&rows);
    screen.scroll_up(1..4, 0..3, 2);
    assert_eq!(all(&screen), ["aaa", "ddd", "   ", "   "]);
    assert!(!screen.is_unshown(1) && screen.is_unshown(2));

    let mut screen = grid(&rows);
    screen.scroll_down(0..3, 0..3, 1);
    assert_eq!(all(&screen), ["   ", "aaa", "bbb", "ddd"]);
    assert_eq!(screen.vcol(0, 2), ColNr::NONE);

    // Only some of the columns.
    let mut screen = grid(&rows);
    screen.scroll_up(0..4, 1..2, 1);
    assert_eq!(all(&screen), ["aba", "bcb", "cdc", "d d"]);
    assert_eq!((screen.attr(3, 0), screen.attr(3, 1)), (0, UNSHOWN));
    screen.scroll_down(0..4, 1..3, 2);
    assert_eq!(all(&screen), ["a  ", "b  ", "cba", "dcb"]);

    // Further than the region is high, the rest stays.
    let mut screen = grid(&rows);
    screen.scroll_down(1..3, 0..3, 9);
    assert_eq!(all(&screen), ["aaa", "   ", "   ", "ddd"]);
}

#[test]
fn only_changes_are_answered() {
    let mut screen = grid(&["hello     "]);
    let same = put(&mut screen, 0, &line("hello"), Span::new(0..5, 10));
    assert_eq!(same, [None, None]);
    let one = put(&mut screen, 0, &line("hallo"), Span::new(0..5, 10));
    assert_eq!(one, [None, run(1, 2, 2)]);
    let shorter = put(&mut screen, 0, &line("hal"), Span::new(0..3, 10));
    assert_eq!(shorter, [None, run(3, 3, 5)]);
    // Text that changed and blanks after it are one run.
    let both = put(&mut screen, 0, &line("x"), Span::new(0..1, 10));
    assert_eq!(both, [None, run(0, 1, 3)]);
    assert_eq!(row(&screen, 0), "x         ");

    let mut everything = at(0, Span::new(0..1, 4));
    everything.redraw_all = true;
    assert_eq!(screen.put(&line("x"), &everything), [None, run(0, 1, 4)]);

    // Cells that nobody was shown are changes, whatever they hold.
    screen.forget_shown_at(0, 2);
    let again = put(&mut screen, 0, &line("x"), Span::new(0..1, 10));
    assert_eq!(again, [None, run(2, 2, 3)]);
    screen.forget_shown();
    let again = put(&mut screen, 0, &line("x"), Span::new(0..1, 10));
    assert_eq!(again, [None, run(0, 1, 10)]);
}

#[test]
fn a_line_goes_where_its_left_column_is() {
    let mut screen = grid(&["..........", ".........."]);
    let mut there = at(1, Span::new(1..3, 4));
    there.left = 5;
    there.blank_attr = 7;
    assert_eq!(screen.put(&line("xab"), &there), [None, run(6, 8, 9)]);
    assert_eq!(all(&screen), ["..........", "......ab ."]);
    assert_eq!((screen.attr(1, 7), screen.attr(1, 8)), (0, 7));
}

#[test]
fn halves_of_wide_characters_do_not_stay_behind() {
    // Text over the left half: the right one becomes a space.
    let mut screen = grid(&[&format!("a{WIDE}b")]);
    assert_eq!(row(&screen, 0), format!("a{WIDE}_b"));
    let over = put(&mut screen, 0, &line("ax"), Span::new(0..2, 2));
    assert_eq!(over, [None, run(1, 3, 3)]);
    assert_eq!(row(&screen, 0), "ax b");

    // Blanks over the left half take the right one too.
    let mut screen = grid(&[&format!("a{WIDE}b")]);
    let over = put(&mut screen, 0, &line("a"), Span::new(0..1, 2));
    assert_eq!(over, [None, run(1, 1, 3)]);
    assert_eq!(row(&screen, 0), "a  b");

    // Text that starts on the right half cuts the character off.
    let mut screen = grid(&[&format!("a{WIDE}b")]);
    let mut half = line("__x");
    let span = screen.fit(0, 0, Span::new(2..3, 3), &mut half);
    assert_eq!(span.text(), 1..3);
    assert_eq!(put(&mut screen, 0, &half, span), [None, run(1, 3, 3)]);
    assert_eq!(row(&screen, 0), "a>xb");
    assert_eq!(screen.vcol(0, 1), ColNr::new(1));
}

#[test]
fn a_span_is_cut_to_the_grid() {
    let screen = grid(&["....."]);
    let mut line = line("abcdefgh");
    let span = screen.fit(0, 2, Span::new(1..8, 9), &mut line);
    assert_eq!((span.text(), span.blank()), (1..3, 3..3));
    let span = screen.fit(0, 2, Span::new(0..2, 9), &mut line);
    assert_eq!((span.text(), span.blank()), (0..2, 2..3));
    let span = screen.fit(0, 9, Span::new(1..2, 9), &mut line);
    assert!(span.text().is_empty() && span.blank().is_empty());
}

#[test]
fn mirrored_text_has_its_blanks_on_the_left() {
    let mut line = line(&format!("ab{WIDE}c"));
    let span = Span::new(0..5, 8);
    line.mirror(span.text(), 8);
    let span = span.mirrored(8);
    assert_eq!((span.blank(), span.text()), (0..3, 3..8));
    assert_eq!(text(&line.glyphs()[3..8]), format!("c{WIDE}_ba"));
    let vcols = line.vcols()[3..8].iter().map(|vcol| vcol.get());
    assert_eq!(vcols.collect::<Vec<_>>(), [4, 3, 2, 1, 0]);

    let mut screen = grid(&["........"]);
    let mut numbered = at(0, span.clone());
    numbered.blank_vcols = Vcols::After(ColNr::new(4));
    // The changes touch: one run.
    assert_eq!(screen.put(&line, &numbered), [None, run(0, 8, 8)]);
    let vcols: Vec<_> = (0..8).map(|col| screen.vcol(0, col).get()).collect();
    assert_eq!(vcols, [7, 6, 5, 4, 3, 2, 1, 0]);

    // Twice mirrored is as it was.
    line.mirror(span.text(), 8);
    assert_eq!(text(&line.glyphs()[0..5]), format!("ab{WIDE}_c"));
    assert_eq!(span.mirrored(8), Span::new(0..5, 8));
}

#[test]
fn blanks_far_from_mirrored_text_are_a_run_of_their_own() {
    let before = ["x.          ab"; 1];
    let span = Span::new(0..2, 14).mirrored(14);
    let mut line = line("              ");
    line.set(12, Glyph::ascii(b'a'), 0, ColNr::ZERO);
    line.set(13, Glyph::ascii(b'!'), 0, ColNr::ZERO);

    let mut screen = grid(&before);
    let two = put(&mut screen, 0, &line, span.clone());
    assert_eq!(two, [run(0, 0, 2), run(13, 14, 14)]);

    let mut screen = grid(&before);
    let mut together = at(0, span);
    together.in_one = true;
    assert_eq!(screen.put(&line, &together), [None, run(0, 14, 14)]);
}

#[test]
fn text_is_written_up_to_the_limit() {
    let mut line = Line::empty();
    line.widen(6);
    let mut written = Written::nothing(6);
    assert_eq!(written.span(), None);

    let end = line.put_text(&mut written, 1, 6, "a漢b\0c".as_bytes(), 3, cluster);
    assert_eq!(end, 5);
    assert_eq!(text(&line.glyphs()[1..5]), "a漢_b");
    assert_eq!(line.attrs()[1..5], [3; 4]);
    assert_eq!(written.span(), Some(Span::new(1..5, 5)));

    // No room for the second half.
    line.put_text(&mut written, 4, 6, "x漢".as_bytes(), 0, cluster);
    assert_eq!(text(&line.glyphs()[1..6]), "a漢_x>");
    // Over the right half of one that is there.
    line.put_text(&mut written, 3, 6, b"y", 0, cluster);
    assert_eq!(text(&line.glyphs()[1..6]), "a>yx>");
    // Nothing fits, nothing is written.
    let before = written.span();
    assert_eq!(line.put_text(&mut written, 6, 6, b"z", 0, cluster), 6);
    assert_eq!(written.span(), before);
}

#[test]
fn blanks_after_the_text_or_instead_of_it() {
    let mut written = Written::nothing(10);
    written.take_in(2..4);
    written.blank(4..8);
    assert_eq!(written.span(), Some(Span::new(2..4, 8)));
    // Nothing was written as far left as this.
    let mut written = Written::nothing(10);
    written.blank(3..8);
    assert_eq!(written.span(), Some(Span::new(3..3, 8)));
    written.blank(1..8);
    assert_eq!(written.span(), Some(Span::new(1..1, 8)));
}

#[test]
fn unsent_changes_move_with_their_rows() {
    let mut unsent = Unsent::untracked();
    assert!(!unsent.is_tracked());
    unsent.scroll_up();
    unsent = Unsent::tracked(3);
    unsent.note(1, 5);
    unsent.note(1, 3);
    unsent.note(2, 4);
    unsent.scroll_up();
    assert_eq!([0, 1, 2].map(|row| unsent.take(row)), [5, 4, 0]);
    assert_eq!(unsent.take(0), 0);
}

#[test]
fn cells_are_lent_by_the_run() {
    let screen = grid(&["abcd"]);
    let Cells { glyphs, attrs } = screen.cells(0, 1..3);
    assert_eq!((text(glyphs).as_str(), attrs), ("bc", &[0, 0][..]));
    assert_eq!(screen.glyph(0, 3), Glyph::ascii(b'd'));
    assert_ne!(screen.glyph(0, 3), SPACE);
}
