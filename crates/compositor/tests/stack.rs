//! The compositor over a host of its own: grids of text, and a log of what
//! a UI was told.

use core::cell::{Cell, RefCell};
use core::ops::Range;

use cells::Glyph;
use compositor::{Area, Compositor, Host, LineFlags, Overlay, ScreenLine};
use screengrid::{Attr, Cells};

/// A grid of the host, by its place in [`Grids::grids`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct G(usize);

#[derive(Debug)]
struct TextGrid {
    glyphs: Vec<Vec<Glyph>>,
    attrs: Vec<Vec<Attr>>,
    at: Area,
    zindex: i32,
    blending: bool,
    index: usize,
}

/// What the UI was told.
#[derive(Debug, PartialEq, Eq)]
enum Sent {
    /// A line: its row, first column and text, then the column the clear
    /// went to.
    Line(i32, i32, String, i32),
    Scroll(Range<i32>, Range<i32>, i32),
    Cursor(i32, i32),
}

#[derive(Debug, Default)]
struct Grids {
    grids: RefCell<Vec<TextGrid>>,
    sent: RefCell<Vec<Sent>>,
    unshown: Cell<bool>,
}

const SCREEN: G = G(0);
const MESSAGES: G = G(1);

impl Grids {
    /// A screen of `rows` by `cols` blanks, and an empty message grid.
    fn new(rows: usize, cols: usize) -> Grids {
        let grids = Grids::default();
        grids.add(rows, cols, 0);
        grids.add(1, cols, 200);
        grids
    }

    /// A grid of `rows` by `cols` blanks, not on the screen yet.
    fn add(&self, rows: usize, cols: usize, zindex: i32) -> G {
        let mut grids = self.grids.borrow_mut();
        grids.push(TextGrid {
            glyphs: vec![vec![Glyph::ascii(b' '); cols]; rows],
            attrs: vec![vec![0; cols]; rows],
            at: Area {
                row: 0,
                col: 0,
                rows: count(rows),
                cols: count(cols),
            },
            zindex,
            blending: false,
            index: 0,
        });
        G(grids.len() - 1)
    }

    /// Write `text` at the start of `row` of `grid`.
    fn draw(&self, grid: G, row: usize, text: &str) {
        let mut grids = self.grids.borrow_mut();
        for (col, byte) in text.bytes().enumerate() {
            grids[grid.0].glyphs[row][col] = Glyph::ascii(byte);
        }
    }

    fn take_sent(&self) -> Vec<Sent> {
        self.sent.take()
    }

    fn index(&self, grid: G) -> usize {
        self.grids.borrow()[grid.0].index
    }
}

fn count(n: usize) -> i32 {
    i32::try_from(n).unwrap()
}

fn at(n: i32) -> usize {
    usize::try_from(n).unwrap()
}

impl Host for Grids {
    type Grid = G;

    fn number(&self, grid: G) -> i32 {
        count(grid.0 + 1)
    }

    fn size(&self, grid: G) -> (i32, i32) {
        let grids = self.grids.borrow();
        let grid = &grids[grid.0];
        (count(grid.glyphs.len()), count(grid.glyphs[0].len()))
    }

    fn placement(&self, grid: G) -> Area {
        self.grids.borrow()[grid.0].at
    }

    fn place(&self, grid: G, area: Area) {
        self.grids.borrow_mut()[grid.0].at = area;
    }

    fn zindex(&self, grid: G) -> i32 {
        self.grids.borrow()[grid.0].zindex
    }

    fn blending(&self, grid: G) -> bool {
        self.grids.borrow()[grid.0].blending
    }

    fn restacked(&self, grid: G, index: usize) {
        self.grids.borrow_mut()[grid.0].index = index;
    }

    fn glyph(&self, grid: G, row: i32, col: i32) -> Glyph {
        self.grids.borrow()[grid.0].glyphs[at(row)][at(col)]
    }

    fn attr(&self, grid: G, row: i32, col: i32) -> Attr {
        self.grids.borrow()[grid.0].attrs[at(row)][at(col)]
    }

    fn with_cells<R>(
        &self,
        grid: G,
        row: i32,
        cols: Range<i32>,
        f: impl FnOnce(Cells<'_>) -> R,
    ) -> R {
        let grids = self.grids.borrow();
        let grid = &grids[grid.0];
        let cols = at(cols.start)..at(cols.end);
        f(Cells {
            glyphs: &grid.glyphs[at(row)][cols.clone()],
            attrs: &grid.attrs[at(row)][cols],
        })
    }

    fn screen_size(&self) -> (i32, i32) {
        self.size(SCREEN)
    }

    fn blend(&self, below: Attr, above: Attr, _through: &mut bool) -> Attr {
        below * 100 + above
    }

    fn separator_attr(&self) -> Attr {
        7
    }

    fn line(&self, line: ScreenLine<'_>) {
        let width = at(line.end - line.start);
        let text = line.cells.glyphs[..width]
            .iter()
            .map(|glyph| char::from(glyph.as_ascii().unwrap_or(b'?')))
            .collect();
        self.sent
            .borrow_mut()
            .push(Sent::Line(line.row, line.start, text, line.clear));
    }

    fn scroll(&self, rows: Range<i32>, cols: Range<i32>, by_rows: i32, _by_cols: i32) {
        self.sent
            .borrow_mut()
            .push(Sent::Scroll(rows, cols, by_rows));
    }

    fn cursor_goto(&self, row: i32, col: i32) {
        self.sent.borrow_mut().push(Sent::Cursor(row, col));
    }

    fn resize(&self, _width: i32, _height: i32) {}

    fn overlays(&self) -> bool {
        false
    }

    fn overlay_attr(&self, _overlay: Overlay) -> Attr {
        0
    }

    fn pause(&self, _rows: i32) {}

    fn unshown(&self) {
        self.unshown.set(true);
    }
}

/// A compositor over a screen of `rows` by `cols`, drawing for one UI.
fn stack(grids: &Grids) -> Compositor<G> {
    let mut stack = Compositor::new();
    stack.init(SCREEN);
    stack.attach();
    let (rows, cols) = grids.size(SCREEN);
    stack.resize(grids, cols, rows);
    stack
}

fn line(row: i32, col: i32, text: &str) -> Sent {
    Sent::Line(row, col, text.to_owned(), col + count(text.len()))
}

fn area(row: i32, col: i32, rows: i32, cols: i32) -> Area {
    Area {
        row,
        col,
        rows,
        cols,
    }
}

/// A line drawn into `grid`, from the text that is in it now.
fn redraw(stack: &mut Compositor<G>, grids: &Grids, grid: G, row: i32, flags: LineFlags) {
    let (_, cols) = grids.size(grid);
    let (glyphs, attrs) = grids.with_cells(grid, row, 0..cols, |cells| {
        (cells.glyphs.to_vec(), cells.attrs.to_vec())
    });
    let line = ScreenLine {
        row,
        start: 0,
        end: cols,
        clear: cols,
        clear_attr: 0,
        flags,
        cells: Cells {
            glyphs: &glyphs,
            attrs: &attrs,
        },
    };
    stack.line(grids, grids.number(grid), line);
}

#[test]
fn a_float_put_on_the_screen_is_drawn_over_it() {
    let grids = Grids::new(2, 8);
    let mut stack = stack(&grids);
    grids.draw(SCREEN, 0, "........");
    let float = grids.add(1, 4, 50);
    grids.draw(float, 0, "ab");

    assert!(stack.put(&grids, float, area(0, 3, 1, 4), true, None));
    assert_eq!(grids.take_sent(), [line(0, 3, "ab  ")]);
    assert_eq!(stack.layers(), [SCREEN, float]);
    assert_eq!(grids.index(float), 1);
    assert_eq!(stack.topmost_at(&grids, 0, 3, |_| true), Some(float));
    assert_eq!(stack.topmost_at(&grids, 0, 2, |_| true), None);

    // Moved: what it uncovered comes from the screen again, and it is drawn
    // where it is now.
    assert!(stack.put(&grids, float, area(1, 3, 1, 4), true, None));
    assert_eq!(grids.take_sent(), [line(0, 3, "...."), line(1, 3, "ab  ")]);
}

#[test]
fn a_line_nothing_covers_is_forwarded() {
    let grids = Grids::new(2, 8);
    let mut stack = stack(&grids);
    let float = grids.add(1, 4, 50);
    stack.put(&grids, float, area(0, 3, 1, 4), false, None);
    grids.draw(SCREEN, 1, "xy");
    grids.take_sent();

    redraw(&mut stack, &grids, SCREEN, 1, LineFlags::default());
    assert_eq!(grids.take_sent(), [line(1, 0, "xy      ")]);
}

#[test]
fn a_covered_line_is_made_from_every_layer() {
    let grids = Grids::new(1, 8);
    let mut stack = stack(&grids);
    let float = grids.add(1, 2, 50);
    grids.draw(float, 0, "ff");
    stack.put(&grids, float, area(0, 3, 1, 2), false, None);
    grids.draw(SCREEN, 0, "abcdefgh");
    grids.take_sent();

    redraw(&mut stack, &grids, SCREEN, 0, LineFlags::default());
    assert_eq!(grids.take_sent(), [line(0, 0, "abcfffgh")]);
    // Drawn into the float, the line is the float's, at the float's place.
    redraw(&mut stack, &grids, float, 0, LineFlags::default());
    assert_eq!(grids.take_sent(), [line(0, 3, "ff")]);
}

#[test]
fn equal_zindexes_stack_in_turn_and_beneath_goes_under() {
    let grids = Grids::new(1, 8);
    let mut stack = stack(&grids);
    let (a, b, c) = (
        grids.add(1, 1, 50),
        grids.add(1, 1, 50),
        grids.add(1, 1, 40),
    );
    stack.put(&grids, a, area(0, 0, 1, 1), false, None);
    stack.put(&grids, b, area(0, 1, 1, 1), false, None);
    assert_eq!(stack.layers(), [SCREEN, a, b]);
    stack.put(&grids, c, area(0, 2, 1, 1), false, None);
    assert_eq!(stack.layers(), [SCREEN, c, a, b]);
    let d = grids.add(1, 1, 50);
    stack.put(&grids, d, area(0, 3, 1, 1), false, Some(b));
    assert_eq!(stack.layers(), [SCREEN, c, a, d, b]);
    assert_eq!([c, a, d, b].map(|grid| grids.index(grid)), [1, 2, 3, 4]);

    grids.grids.borrow_mut()[c.0].zindex = 60;
    stack.restack(&grids, c, true);
    assert_eq!(stack.layers(), [SCREEN, a, d, b, c]);
    stack.remove(&grids, d);
    assert_eq!(stack.layers(), [SCREEN, a, b, c]);
    assert_eq!([d, a, b, c].map(|grid| grids.index(grid)), [0, 1, 2, 3]);
}

#[test]
fn the_cursor_raises_its_grid_over_those_of_its_zindex() {
    let grids = Grids::new(1, 8);
    let mut stack = stack(&grids);
    let (a, b) = (grids.add(1, 2, 50), grids.add(1, 2, 50));
    grids.draw(a, 0, "aa");
    grids.draw(b, 0, "bb");
    stack.put(&grids, a, area(0, 0, 1, 2), false, None);
    stack.put(&grids, b, area(0, 1, 1, 2), false, None);
    grids.take_sent();

    stack.cursor_goto(&grids, grids.number(a), 0, 1);
    assert_eq!(stack.layers(), [SCREEN, b, a]);
    assert_eq!(grids.take_sent(), [line(0, 1, "a"), Sent::Cursor(0, 1)]);
}

#[test]
fn a_scroll_is_forwarded_unless_something_covers_it() {
    let grids = Grids::new(3, 4);
    let mut stack = stack(&grids);
    stack.scroll(&grids, grids.number(SCREEN), 0..3, 0..4, 1, 0);
    assert_eq!(grids.take_sent(), [Sent::Scroll(0..3, 0..4, 1)]);

    let float = grids.add(1, 2, 50);
    grids.draw(float, 0, "ff");
    grids.draw(SCREEN, 0, "abcd");
    grids.draw(SCREEN, 1, "efgh");
    stack.put(&grids, float, area(2, 0, 1, 2), false, None);
    stack.scroll(&grids, grids.number(SCREEN), 0..3, 0..4, 1, 0);
    assert_eq!(grids.take_sent(), [line(0, 0, "abcd"), line(1, 0, "efgh")]);
}

#[test]
fn the_message_separator_is_drawn_above_scrolled_messages() {
    let grids = Grids::new(4, 4);
    let mut stack = stack(&grids);
    grids.draw(MESSAGES, 0, "msg");
    stack.put(&grids, MESSAGES, area(3, 0, 1, 4), false, None);
    stack.message_at(&grids, MESSAGES, 3, false, None);
    grids.take_sent();

    stack.message_at(&grids, MESSAGES, 2, true, Some(Glyph::ascii(b'-')));
    assert_eq!(
        grids.take_sent(),
        [Sent::Scroll(2..4, 0..4, 1), line(1, 0, "----")]
    );
    assert_eq!(grids.placement(MESSAGES).row, 2);
    // Hidden by a screen about to be cleared.
    stack.set_screen_valid(false);
    assert!(!stack.should_draw());
    stack.set_screen_valid(true);
    assert!(!grids.unshown.get());
}
