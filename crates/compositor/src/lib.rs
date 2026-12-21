//! The compositor: one screen made of a stack of grids, for a UI that can
//! draw only one.
//!
//! A program that draws into several grids -- a screen, floating windows
//! over it, a message area, a popup menu -- puts each one it wants shown on
//! the stack ([`Compositor::put`]), lowest `zindex` first, and tells the
//! compositor about every line it draws, every scroll and every cursor move
//! in the grid's own coordinates. The compositor answers with what a UI
//! that has one grid has to be told: a line drawn into a grid that nothing
//! covers is forwarded as it is, and one that is covered, or shows what is
//! under it, is made again from every layer over it, one [`Flat`] line at a
//! time.
//!
//! The grids are the program's. The compositor holds only their handles,
//! in stacking order, and reaches their cells, their size and where they
//! are on the screen through the program's [`Host`], which is also where
//! the lines it makes go. The bottom of the stack is the screen's own grid,
//! which covers all of it ([`Compositor::init`]).
//!
//! `tests/host` is a small host: grids of text, and a log of what the UI
//! was told.
//!
//! Derived from Neovim's `src/nvim/ui_compositor.c`. Copyright Neovim
//! contributors; licensed under the Apache License, Version 2.0, as recorded
//! in `LICENSE.txt`.

#![forbid(unsafe_code)]

mod compose;
mod flat;

use core::ops::Range;

use cells::Glyph;
use screengrid::{Attr, Cells};

pub use flat::{Area, Edges, Flat, Flattening, topmost};

/// What a line comes with from the program, and goes on with to the UI.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineFlags {
    /// The line goes on into the next one.
    pub wrap: bool,
    /// The UI's copy of the line is not to be trusted: every cell of it is
    /// sent.
    pub invalid: bool,
}

/// A line for the UI: `cells` go at `start..end` of `row`, and the columns
/// from there to `clear` are cleared to `clear_attr`.
#[derive(Debug)]
pub struct ScreenLine<'a> {
    /// The screen's row.
    pub row: i32,
    /// The first column of the cells.
    pub start: i32,
    /// The column after the cells.
    pub end: i32,
    /// The column after the cleared ones.
    pub clear: i32,
    /// The attributes of the cleared columns.
    pub clear_attr: Attr,
    /// What the line comes with.
    pub flags: LineFlags,
    /// At least `end - start` cells.
    pub cells: Cells<'a>,
}

/// The `'redrawdebug'` overlays: each area the compositor did something to
/// is painted in one of these first, so the work can be watched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overlay {
    /// A line forwarded as it was drawn.
    Forwarded,
    /// The cleared end of a forwarded line.
    Cleared,
    /// A line made again from the layers over it.
    Composed,
    /// An area made again because a layer over it moved.
    Recomposed,
}

/// The program around the compositor: its grids and its UI.
///
/// Coordinates are a grid's own, except where they are said to be the
/// screen's. Every method takes `&self`: the compositor holds no borrow of
/// the host, and a host is free to keep its state where it likes.
pub trait Host {
    /// A grid's handle: cheap to copy, and equal for the same grid.
    type Grid: Copy + Eq;

    /// The number the program and the UI know the grid by.
    fn number(&self, grid: Self::Grid) -> i32;

    /// How many rows and columns the grid has.
    fn size(&self, grid: Self::Grid) -> (i32, i32);

    /// Where on the screen the grid is, and how much of it is to be shown:
    /// what [`Host::place`] last set, or what the program set itself.
    fn placement(&self, grid: Self::Grid) -> Area;

    /// Put the grid at `area` of the screen.
    fn place(&self, grid: Self::Grid, area: Area);

    /// How high in the stack the grid goes: a higher one is above.
    fn zindex(&self, grid: Self::Grid) -> i32;

    /// Whether what is under the grid shows through it.
    fn blending(&self, grid: Self::Grid) -> bool;

    /// The grid's place in the stack changed to `index` (0 when it left
    /// it), or the grid moved: the program may want to tell a UI that
    /// draws grids of its own.
    fn restacked(&self, grid: Self::Grid, index: usize);

    /// The glyph in a cell.
    fn glyph(&self, grid: Self::Grid, row: i32, col: i32) -> Glyph;

    /// The attributes of a cell; negative for one never drawn.
    fn attr(&self, grid: Self::Grid, row: i32, col: i32) -> Attr;

    /// The cells at `cols` of `row`, lent to `f`.
    fn with_cells<R>(
        &self,
        grid: Self::Grid,
        row: i32,
        cols: Range<i32>,
        f: impl FnOnce(Cells<'_>) -> R,
    ) -> R;

    /// How many rows and columns the screen has. Usually the size of the
    /// screen's own grid, but not while that is being resized.
    fn screen_size(&self) -> (i32, i32);

    /// The attributes of a see-through cell: `below` mixed with `above`.
    /// `through` is whether the character below shows, which the mix can
    /// take back.
    fn blend(&self, below: Attr, above: Attr, through: &mut bool) -> Attr;

    /// The attributes of the separator row above the message area.
    fn separator_attr(&self) -> Attr;

    /// Draw a line on the UI.
    fn line(&self, line: ScreenLine<'_>);

    /// Move the cells at `rows` and `cols` of the screen up by `by_rows`
    /// (down for a negative one) on the UI.
    fn scroll(&self, rows: Range<i32>, cols: Range<i32>, by_rows: i32, by_cols: i32);

    /// Put the UI's cursor at a cell of the screen.
    fn cursor_goto(&self, row: i32, col: i32);

    /// Tell the UI the screen's new size.
    fn resize(&self, width: i32, height: i32);

    /// Whether each area worked on is to be painted with an [`Overlay`]
    /// first.
    fn overlays(&self) -> bool;

    /// The attributes an overlay is painted with.
    fn overlay_attr(&self, overlay: Overlay) -> Attr;

    /// Let an overlay be seen: flush the UI and wait a while, longer for
    /// more `rows`.
    fn pause(&self, rows: i32);

    /// A composed line had cells that were never drawn, which went out
    /// blank.
    fn unshown(&self);
}

/// Where the message area is, and the separator row above it.
#[derive(Debug)]
struct MessageArea<G> {
    /// The message grid, once it was first put.
    grid: Option<G>,
    /// The screen's row it is at; `i32::MAX` until it is first put.
    row: i32,
    /// Whether it was scrolled into place over what was there.
    scrolled: bool,
    /// The screen's row of the separator, if there is one.
    separator: Option<i32>,
    /// What the separator is drawn with.
    separator_glyph: Glyph,
}

/// The stack of grids, and the line it is making. See the crate docs.
#[derive(Debug)]
pub struct Compositor<G> {
    /// The stack, bottom first. Empty until [`Compositor::init`].
    layers: Vec<G>,
    /// The grid the coordinates of the event being handled are relative to.
    current: Option<G>,
    /// A grid on the stack that is not to be shown: one being moved.
    hidden: Option<G>,
    /// The line being made, as wide as the screen.
    flat: Flat,
    /// How many UIs are drawn for. With none, nothing is composed.
    uis: u32,
    /// False between "the screen is about to be cleared" and the clear,
    /// when no layer may be drawn.
    valid_screen: bool,
    message: MessageArea<G>,
    /// The size of the screen as last resized, which a composed line stays
    /// inside.
    checked: (i32, i32),
}

impl<G> Default for Compositor<G> {
    fn default() -> Self {
        Compositor::new()
    }
}

impl<G> Compositor<G> {
    /// A compositor with no grids.
    pub const fn new() -> Self {
        Compositor {
            layers: Vec::new(),
            current: None,
            hidden: None,
            flat: Flat::empty(),
            uis: 0,
            valid_screen: true,
            message: MessageArea {
                grid: None,
                row: i32::MAX,
                scrolled: false,
                separator: None,
                separator_glyph: Glyph::ascii(b' '),
            },
            checked: (0, 0),
        }
    }

    /// Start drawing for one more UI.
    pub fn attach(&mut self) {
        self.uis += 1;
    }

    /// Stop drawing for one UI.
    ///
    /// # Panics
    /// When none is attached.
    pub fn detach(&mut self) {
        self.uis = self.uis.checked_sub(1).expect("a UI is attached");
        if self.uis == 0 {
            self.flat = Flat::empty();
        }
    }

    /// Whether anything is drawn: a UI is attached, and the screen is not
    /// about to be cleared.
    pub fn should_draw(&self) -> bool {
        self.uis != 0 && self.valid_screen
    }

    /// Mark the screen as about to be cleared (`false`), when no layer may
    /// be drawn, or as cleared. Answers the previous state.
    pub fn set_screen_valid(&mut self, valid: bool) -> bool {
        let old = core::mem::replace(&mut self.valid_screen, valid);
        if !valid {
            self.message.separator = None;
        }
        old
    }
}

impl<G: Copy + Eq> Compositor<G> {
    /// Put the screen's own grid at the bottom of the stack.
    pub fn init(&mut self, screen: G) {
        self.layers.push(screen);
        self.current = Some(screen);
    }

    /// The screen's own grid.
    fn screen(&self) -> G {
        *self.layers.first().expect("the compositor is initialised")
    }

    /// The grid the last [`Compositor::select`] chose.
    fn current(&self) -> G {
        self.current.expect("the compositor is initialised")
    }

    /// The grids on the stack, bottom first.
    pub fn layers(&self) -> &[G] {
        &self.layers
    }

    /// Where `grid` is in the stack; 0 for one that is not on it, as for
    /// the screen's own grid at the bottom.
    pub fn index(&self, grid: G) -> usize {
        self.layers
            .iter()
            .position(|&layer| layer == grid)
            .unwrap_or(0)
    }

    /// Whether `grid` is on the stack above the screen's own grid.
    fn is_layer(&self, grid: G) -> bool {
        self.index(grid) != 0
    }

    /// The topmost grid above the screen's own that covers the screen's
    /// cell at `row` and `col` and that `accept` takes.
    pub fn topmost_at<H: Host<Grid = G>>(
        &self,
        host: &H,
        row: i32,
        col: i32,
        accept: impl Fn(G) -> bool,
    ) -> Option<G> {
        self.layers.iter().skip(1).rev().copied().find(|&layer| {
            accept(layer) && {
                let (rows, cols) = host.size(layer);
                let at = host.placement(layer);
                let area = Area { rows, cols, ..at };
                area.contains(row, col)
            }
        })
    }

    /// Choose the grid on the stack that the program knows as `number`, as
    /// the one the coordinates of an event are relative to. Answers whether
    /// there is one.
    pub fn select<H: Host<Grid = G>>(&mut self, host: &H, number: i32) -> bool {
        if self
            .current
            .is_some_and(|current| host.number(current) == number)
        {
            return true;
        }
        let found = self
            .layers
            .iter()
            .copied()
            .find(|&layer| host.number(layer) == number);
        if found.is_some() {
            self.current = found;
        }
        found.is_some()
    }

    /// Put `grid` on the stack at `area` of the screen, or move it there if
    /// it is on it already. Answers whether it moved.
    ///
    /// A grid new to the stack goes above every one with its `zindex` or a
    /// lower one -- except that one with the same `zindex` as `beneath`,
    /// when that would be just under it, goes below it instead. With
    /// `valid`, what the grid now covers is drawn from it at once.
    pub fn put<H: Host<Grid = G>>(
        &mut self,
        host: &H,
        grid: G,
        area: Area,
        valid: bool,
        beneath: Option<G>,
    ) -> bool {
        let moved;
        if self.is_layer(grid) {
            let old = host.placement(grid);
            moved = area.row != old.row || area.col != old.col;
            host.restacked(grid, self.index(grid));
            if self.should_draw() {
                // Draw again what the old place covered and the new one does
                // not, with the grid out of the way.
                let (old_bot, old_right) = (old.row + old.rows, old.col + old.cols);
                let (top, bot) = (area.row.max(old.row), (area.row + area.rows).min(old_bot));
                self.hidden = Some(grid);
                self.compose_area(host, old.row..area.row, old.col..old_right);
                if old.col < area.col {
                    self.compose_area(host, top..bot, old.col..area.col);
                }
                if area.col + area.cols < old_right {
                    self.compose_area(host, top..bot, area.col + area.cols..old_right);
                }
                self.compose_area(host, area.row + area.rows..old_bot, old.col..old_right);
                self.hidden = None;
            }
        } else {
            moved = true;
            // A grid pushed twice would corrupt the stack silently.
            debug_assert!(
                !self.layers.contains(&grid),
                "the grid is not on the stack yet"
            );
            let zindex = host.zindex(grid);
            let mut at = self.layers.len();
            while at > 0 && host.zindex(self.layers[at - 1]) > zindex {
                at -= 1;
            }
            if at > 0
                && let Some(beneath) = beneath
            {
                let below = self.layers[at - 1];
                if below == beneath && host.zindex(below) == zindex {
                    at -= 1;
                }
            }
            self.layers.insert(at, grid);
            for (index, &above) in self.layers.iter().enumerate().skip(at + 1) {
                host.restacked(above, index);
            }
            host.restacked(grid, at);
        }
        host.place(grid, area);
        if moved && valid && self.should_draw() {
            self.compose_under(host, grid);
        }
        moved
    }

    /// Take `grid` off the stack, if it is on it, and draw what it covered.
    pub fn remove<H: Host<Grid = G>>(&mut self, host: &H, grid: G) {
        let at = self.index(grid);
        if at == 0 {
            return;
        }
        debug_assert!(grid != self.screen(), "the screen's own grid stays");
        if self.current == Some(grid) {
            self.current = Some(self.screen());
        }
        self.layers.remove(at);
        for (index, &above) in self.layers.iter().enumerate().skip(at) {
            host.restacked(above, index);
        }
        host.restacked(grid, 0);
        // Only the layers below it needed drawing, but this is simpler.
        if self.should_draw() {
            self.compose_under(host, grid);
        }
    }

    /// Move `grid`, which is on the stack, up (`raise`) or down until it is
    /// in order of `zindex` again.
    pub fn restack<H: Host<Grid = G>>(&mut self, host: &H, grid: G, raise: bool) {
        let mut at = self.index(grid);
        let zindex = host.zindex(grid);
        if raise {
            while at + 1 < self.layers.len() && zindex > host.zindex(self.layers[at + 1]) {
                let above = self.layers[at + 1];
                self.layers[at] = above;
                host.restacked(above, at);
                at += 1;
            }
        } else {
            while at > 0 && zindex < host.zindex(self.layers[at - 1]) {
                let below = self.layers[at - 1];
                self.layers[at] = below;
                host.restacked(below, at);
                at -= 1;
            }
        }
        self.layers[at] = grid;
        host.restacked(grid, at);
    }

    /// Draw again what `grid` covers, after it moved in the stack.
    pub fn compose_grid<H: Host<Grid = G>>(&mut self, host: &H, grid: G) {
        if self.should_draw() {
            self.compose_under(host, grid);
        }
    }

    /// Move `grid` up to `index`, sliding each one it passes down, then
    /// draw each place where it covers one of them.
    fn raise<H: Host<Grid = G>>(&mut self, host: &H, grid: G, index: usize) {
        let old = self.index(grid);
        for at in old..index {
            let above = self.layers[at + 1];
            self.layers[at] = above;
            host.restacked(above, at);
        }
        self.layers[index] = grid;
        host.restacked(grid, index);

        let area = allocated(host, grid);
        for at in old..index {
            let other = allocated(host, self.layers[at]);
            let rows = area.row.max(other.row)..(area.row + area.rows).min(other.row + other.rows);
            let cols = area.col.max(other.col)..(area.col + area.cols).min(other.col + other.cols);
            self.compose_area(host, rows, cols);
        }
    }

    /// The cursor is at `row` and `col` of the grid the program knows as
    /// `number`. Raises the grid to the top of those of its `zindex`.
    pub fn cursor_goto<H: Host<Grid = G>>(&mut self, host: &H, number: i32, row: i32, col: i32) {
        if !self.select(host, number) {
            return;
        }
        let current = self.current();
        let at = host.placement(current);
        let (row, col) = (at.row + row, at.col + col);

        // Upstream's TODO: for efficiency every grid should be put in place
        // before the screen is drawn, rather than here.
        if current != self.screen() {
            let zindex = host.zindex(current);
            let mut index = self.layers.len() - 1;
            while index > 1 && host.zindex(self.layers[index]) > zindex {
                index -= 1;
            }
            if self.index(current) < index {
                self.raise(host, current, index);
            }
        }

        let (rows, cols) = host.size(self.screen());
        if col >= cols || row >= rows {
            return; // Upstream's TODO: this happens with 'writedelay'.
        }
        host.cursor_goto(row, col);
    }

    /// The message area, `grid`, moved to `row` of the screen, `scrolled`
    /// over what was there or not, with `separator` the glyph of the row
    /// above it if that changed. Draws what it uncovered.
    pub fn message_at<H: Host<Grid = G>>(
        &mut self,
        host: &H,
        grid: G,
        row: i32,
        scrolled: bool,
        separator: Option<Glyph>,
    ) {
        self.message.grid = Some(grid);
        host.restacked(grid, self.index(grid));
        host.place(
            grid,
            Area {
                row,
                ..host.placement(grid)
            },
        );
        if scrolled && row > 0 {
            self.message.separator = Some(row - 1);
            if let Some(glyph) = separator {
                self.message.separator_glyph = glyph;
            }
        } else {
            self.message.separator = None;
        }

        let was_at = self.message.row;
        let was_scrolled = self.message.scrolled;
        let (screen_rows, screen_cols) = host.screen_size();
        if row > was_at && self.should_draw() {
            let cols = host.size(self.screen()).1;
            self.compose_area(host, (was_at - 1).max(0)..row, 0..cols);
        } else if row < was_at
            && self.should_draw()
            && (was_at < screen_rows || (scrolled && !was_scrolled))
        {
            let delta = was_at - row;
            if host.blending(grid) {
                let first = (row - i32::from(scrolled)).max(0);
                self.compose_area(host, first..screen_rows - delta, 0..screen_cols);
            } else {
                // Scroll the separator together with the messages.
                let first = (row - i32::from(was_scrolled)).max(0);
                host.scroll(first..screen_rows, 0..screen_cols, delta, 0);
                if scrolled && !was_scrolled && row > 0 {
                    self.compose_area(host, row - 1..row, 0..screen_cols);
                }
            }
        }
        self.message.row = row;
        self.message.scrolled = scrolled;
    }

    /// The screen is now `width` by `height`: what a line is made in.
    pub fn resize<H: Host<Grid = G>>(&mut self, host: &H, width: i32, height: i32) {
        host.resize(width, height);
        self.checked = (width, height);
        self.flat
            .resize(usize::try_from(width).expect("a screen is not narrower than nothing"));
    }
}

/// Where `grid` is, as large as it is rather than as much as is shown.
fn allocated<H: Host>(host: &H, grid: H::Grid) -> Area {
    let (rows, cols) = host.size(grid);
    Area {
        rows,
        cols,
        ..host.placement(grid)
    }
}
