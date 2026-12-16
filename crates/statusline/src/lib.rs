//! The format language of `'statusline'`, `'tabline'`, `'winbar'`,
//! `'rulerformat'`, `'statuscolumn'` and `'titlestring'`.
//!
//! [`expand`] turns a format into a [`Line`]: the text, what is highlighted in
//! it and what a mouse click on it does. What the items say about a window or
//! a buffer, the expressions in `%{}`, and how wide a character is all come
//! from the caller, behind [`Host`]. [`check`] tells whether a format is valid
//! without expanding it.
//!
//! The text is laid out in cells, and kept within a number of bytes as well.

#![forbid(unsafe_code)]

mod check;
mod format;
mod group;
mod items;
mod stretch;
mod walk;

pub use check::{Invalid, check};
pub use format::Item;

use items::{Entry, Kind};
use stretch::{Padding, Stretch};

/// What an expansion needs from its surroundings.
pub trait Host {
    /// What `item` says. Text goes to the end of `text`, which is empty.
    fn value(&self, item: Item, text: &mut Vec<u8>) -> Value;

    /// The result of the Vim expression in a `%{}`, or `None` if it has none.
    /// It may start another expansion.
    fn evaluate(&self, expression: &[u8]) -> Option<Vec<u8>>;

    /// The highlight group called `name`, or 0 if there is none.
    fn highlight_group(&self, name: &[u8]) -> i32;

    /// How many cells `text` takes.
    fn width(&self, text: &[u8]) -> usize;

    /// The cells and the bytes that the first character of `text` takes, with
    /// what is composed on it. There is one.
    fn first_char(&self, text: &[u8]) -> (usize, usize);
}

/// What an item says, apart from its text.
#[derive(Debug, Default)]
pub struct Value {
    /// The number to print. An item that has one and text prints the text.
    pub number: Option<u32>,
    /// Print the number in hexadecimal.
    pub hexadecimal: bool,
    /// The item is a flag like `[+]` or `,RO`. The comma goes after something
    /// that is not an item, and a blank in front goes after another flag.
    pub is_flag: bool,
    /// Leave blanks in the text alone, instead of replacing them by the fill
    /// character.
    pub keep_blanks: bool,
    /// The text is made of columns, each with a highlight.
    pub columns: Vec<Column>,
    /// Put a `%=` next to the number.
    pub separator: Option<Side>,
}

/// A part of an item's text with a highlight of its own.
#[derive(Debug)]
pub struct Column {
    /// Where in the text it starts.
    pub start: usize,
    /// The highlight group, or 0 for the default highlight.
    pub group: i32,
    /// What it shows.
    pub shows: Layer,
}

/// Before or after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Before.
    Before,
    /// After.
    After,
}

/// The space a line has.
#[derive(Debug)]
pub struct Layout<'a> {
    /// How many cells to fill, if there is a `%=`. A longer line is cut.
    pub width: usize,
    /// Cut only a line that is also longer than this.
    pub cut_above: usize,
    /// What to fill with: a character that takes one cell.
    pub fill: &'a [u8],
    /// How many bytes the text may take. A fill character at the very end may
    /// go a few bytes over.
    pub room: usize,
}

/// An expanded format.
#[derive(Debug)]
pub struct Line {
    /// The text.
    pub text: Vec<u8>,
    /// How many cells it takes.
    pub width: usize,
    /// The changes of highlight, in the order of the format.
    pub runs: Vec<Run>,
    /// Where each click region starts; it ends where the next one starts.
    pub clicks: Vec<(usize, Click)>,
    /// How many items the format had, as upstream counts them.
    pub items: usize,
}

/// A change of highlight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// The byte of the text it starts at. It may be past the end of a text
    /// that was cut.
    pub start: usize,
    /// The highlight from there on.
    pub highlight: Highlight,
    /// How it goes with the highlight below it.
    pub layer: Layer,
}

/// A highlight an item asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Highlight {
    /// That of the line itself.
    #[default]
    Default,
    /// `%N*`: the group `UserN`, from 1 to 9.
    User(u8),
    /// The group with this number.
    Group(i32),
}

impl Highlight {
    /// The group with the number `group`; 0 is the default highlight.
    fn group(group: i32) -> Highlight {
        if group == 0 {
            Highlight::Default
        } else {
            Highlight::Group(group)
        }
    }
}

/// What a highlight is on top of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// The line's own highlight.
    Line,
    /// Whatever highlight was there: `%$Group$`.
    Combined,
    /// The sign column's.
    SignColumn,
    /// The fold column's.
    FoldColumn,
}

/// What a mouse click on a region does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Click {
    /// Nothing.
    Nothing,
    /// `%NT`: go to this tab page.
    SwitchTab(i32),
    /// `%NX`: close this tab page.
    CloseTab(i32),
    /// `%@Function@`: call a function.
    Call {
        /// Its name.
        function: Vec<u8>,
        /// The number in front of the first `@`.
        argument: i32,
    },
}

/// Expand `format` into a line that fits `layout`. A `%!` in front has no
/// meaning here.
pub fn expand(format: Vec<u8>, layout: &Layout<'_>, host: &impl Host) -> Line {
    let (mut text, mut entries) = walk::walk(format, layout, host);
    let mut width = host.width(&text);
    let mut line = Stretch {
        text: &mut text,
        from: 0,
        entries: &mut entries,
        first: 0,
        fill: layout.fill,
        width: &mut width,
    };
    if layout.width > 0 && *line.width > layout.width.max(layout.cut_above) {
        line.cut(0, layout.width, host);
    } else if *line.width < layout.width {
        line.widen(layout.width, Padding::None, layout.end());
    }
    Line {
        width,
        items: entries.len(),
        runs: entries.iter().filter_map(Entry::run).collect(),
        clicks: entries
            .into_iter()
            .filter_map(|entry| match entry.kind {
                Kind::Click(click) => Some((entry.start, click)),
                _ => None,
            })
            .collect(),
        text,
    }
}

impl Layout<'_> {
    /// How many bytes the text may get. Upstream counts a NUL after it.
    fn end(&self) -> usize {
        self.room.saturating_sub(1)
    }
}
