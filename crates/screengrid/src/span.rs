//! Which columns of a line count.

use core::ops::Range;

/// The columns of a line that hold text, and those to blank beside it.
///
/// The blanks follow the text, or come before it if the span was
/// [`mirrored`](Span::mirrored).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    text: Range<usize>,
    blank: Range<usize>,
    is_mirrored: bool,
}

impl Span {
    /// Text at `text` and blanks from there to `clear_to`.
    pub fn new(text: Range<usize>, clear_to: usize) -> Span {
        let blank = text.end..clear_to.max(text.end);
        Span {
            text,
            blank,
            is_mirrored: false,
        }
    }

    /// The columns with text.
    pub fn text(&self) -> Range<usize> {
        self.text.clone()
    }

    /// The columns to blank.
    pub fn blank(&self) -> Range<usize> {
        self.blank.clone()
    }

    /// Whether the blanks come before the text.
    pub fn is_mirrored(&self) -> bool {
        self.is_mirrored
    }

    /// The leftmost column of both.
    pub fn start(&self) -> usize {
        if self.is_mirrored {
            self.blank.start
        } else {
            self.text.start
        }
    }

    /// The columns the same text and blanks are at once the line has been
    /// [mirrored](crate::Line::mirror) in `width` columns.
    pub fn mirrored(&self, width: usize) -> Span {
        let turn = |cols: &Range<usize>| width - cols.end..width - cols.start;
        Span {
            text: turn(&self.text),
            blank: turn(&self.blank),
            is_mirrored: !self.is_mirrored,
        }
    }

    /// Cut off what is past `width`.
    pub(crate) fn clip(&mut self, width: usize) {
        for cols in [&mut self.text, &mut self.blank] {
            *cols = cols.start.min(width)..cols.end.min(width);
        }
    }

    /// Take in one more column on the left.
    pub(crate) fn extend_left(&mut self) {
        if self.is_mirrored {
            self.blank.start -= 1;
        } else {
            self.text.start -= 1;
        }
    }
}

/// The columns of a line written so far, while it is being drawn.
#[derive(Clone, Debug)]
pub struct Written {
    first: usize,
    last: usize,
    clear_to: usize,
}

impl Written {
    /// Nothing yet, on a line of at most `width` columns.
    pub const fn nothing(width: usize) -> Written {
        Written {
            first: width,
            last: 0,
            clear_to: 0,
        }
    }

    /// Take in `cols`. What was skipped between them and the rest counts as
    /// written too.
    pub fn take_in(&mut self, cols: Range<usize>) {
        self.first = self.first.min(cols.start);
        self.last = self.last.max(cols.end);
    }

    /// Have the columns after the text blanked as far as `cols.end`, which
    /// is instead of text if none reached back to `cols.start`.
    pub fn blank(&mut self, cols: Range<usize>) {
        if self.first > cols.start {
            self.first = cols.start;
            self.last = cols.start;
        }
        self.clear_to = cols.end;
    }

    /// Whether `col` is after the first column written and before the last.
    pub(crate) fn is_inside(&self, col: usize) -> bool {
        self.first < col && col < self.last
    }

    /// What was written, if anything was.
    pub fn span(&self) -> Option<Span> {
        let clear_to = self.clear_to.max(self.last);
        (self.first < clear_to).then(|| Span::new(self.first..self.last, clear_to))
    }
}
