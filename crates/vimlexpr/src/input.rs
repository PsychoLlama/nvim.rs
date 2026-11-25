//! What the lexer and the parser read, and where they have got to.
//!
//! Upstream reads its input through a getter callback and a cookie, keeps
//! every line it has read in a `kvec` (tokens and nodes point into them),
//! and can convert each one between encodings. Every caller it has hands
//! over ready-made lines and asks for no conversion, so the input here is
//! those lines, borrowed for the parse: the tree can borrow them too.

#![forbid(unsafe_code)]

use crate::highlight::{Group, Highlight};

/// A line and a byte column inside the parsed text, both counted from zero.
///
/// `Copy`: a position is a value.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct Position {
    /// The line.
    pub line: usize,
    /// The byte offset into it.
    pub col: usize,
}

impl Position {
    /// The same line, `shift` bytes further on.
    pub(crate) fn shifted(self, shift: usize) -> Position {
        Position {
            line: self.line,
            col: self.col.wrapping_add(shift),
        }
    }

    /// The same line, at column `col`.
    pub(crate) fn at_col(self, col: usize) -> Position {
        Position {
            line: self.line,
            col,
        }
    }
}

/// The lines of an input: one text, or the caller's array of them.
#[derive(Clone, Copy, Debug)]
enum Lines<'a> {
    One(&'a [u8]),
    Many(&'a [&'a [u8]]),
}

/// The text being read: its lines, the cursor into them, and the highlight
/// log when one was asked for.
///
/// This is the state both readers share. [`Input::next_token`] lexes one
/// token at the cursor and [`Input::parse`] one whole expression, each
/// leaving the cursor where it stopped, so a caller may alternate them or
/// parse several expressions out of one text
/// ([`ParseFlags::MULTI`](crate::ParseFlags::MULTI)).
///
/// The lines are the caller's and are borrowed for as long as anything read
/// out of them lives: a tree's identifiers and its error point into them.
/// The input ends after the last line; within a line, a NUL, a newline or a
/// lone `|` ends the expression (but not the input).
///
/// ```
/// use vimlexpr::{Input, ParseFlags, Position};
///
/// let mut input = Input::new("1 + 2 | echo 'next command'").with_highlights();
/// let ast = input.parse(ParseFlags::NONE);
/// assert!(ast.error().is_none());
/// // The parse stopped at the bar.
/// assert_eq!(input.position(), Position { line: 0, col: 6 });
/// assert_eq!(input.take_highlights().len(), 3);
/// ```
#[derive(Clone, Debug)]
pub struct Input<'a> {
    lines: Lines<'a>,
    pos: Position,
    /// The highlight log; `None` when the caller wanted none.
    highlights: Option<Vec<Highlight>>,
}

impl<'a> Input<'a> {
    /// An input of one line, with the cursor at its start and no highlight
    /// log.
    pub fn new<T: AsRef<[u8]> + ?Sized>(text: &'a T) -> Self {
        Self::over(Lines::One(text.as_ref()))
    }

    /// An input of several lines. An expression may run from one onto the
    /// next: the end of a line is not the end of the input.
    ///
    /// No lines at all is not the same input as one empty line: an error at
    /// the end of the former has no text to point at
    /// ([`ParseError::arg`](crate::ParseError::arg)).
    pub fn from_lines(lines: &'a [&'a [u8]]) -> Self {
        Self::over(Lines::Many(lines))
    }

    fn over(lines: Lines<'a>) -> Self {
        Input {
            lines,
            pos: Position::default(),
            highlights: None,
        }
    }

    /// The same input, logging how everything parsed out of it is to be
    /// highlighted: see [`Input::take_highlights`].
    #[must_use]
    pub fn with_highlights(mut self) -> Self {
        self.highlights = Some(Vec::new());
        self
    }

    /// Where the cursor is: the first byte not read yet. Past the end of a
    /// line it stands at the start of the next, whether or not there is one.
    pub fn position(&self) -> Position {
        self.pos
    }

    /// Move the cursor. A column past the end of its line reads as that
    /// line's end.
    pub fn seek(&mut self, position: Position) {
        self.pos = position;
    }

    /// The `index`th line; `None` past the last one.
    pub fn line(&self, index: usize) -> Option<&'a [u8]> {
        match self.lines {
            Lines::One(text) => (index == 0).then_some(text),
            Lines::Many(lines) => lines.get(index).copied(),
        }
    }

    /// The `len` bytes at `start`, cut short at the end of the line: the
    /// text of a token or a node.
    ///
    /// ```
    /// use vimlexpr::{Input, LexFlags};
    ///
    /// let mut input = Input::new("g:name + 1");
    /// let token = input.next_token(LexFlags::NONE);
    /// assert_eq!(input.text(token.start, token.len), b"g:name");
    /// ```
    pub fn text(&self, start: Position, len: usize) -> &'a [u8] {
        let line = self.line(start.line).unwrap_or_default();
        let from = start.col.min(line.len());
        &line[from..line.len().min(from.saturating_add(len))]
    }

    /// The rest of the current line, from the cursor on. `None` at the end
    /// of the input.
    pub(crate) fn remaining_line(&self) -> Option<&'a [u8]> {
        let line = self.line(self.pos.line)?;
        // `advance` wraps to the next line before the cursor can pass the
        // end of this one; only `seek` puts it there.
        Some(line.get(self.pos.col..).unwrap_or_default())
    }

    /// Advance the cursor by `len` bytes, at most to the start of the next
    /// line.
    pub(crate) fn advance(&mut self, len: usize) {
        let size = self.line(self.pos.line).map_or(0, <[u8]>::len);
        if self.pos.col.wrapping_add(len) >= size {
            self.pos.line += 1;
            self.pos.col = 0;
        } else {
            self.pos.col = self.pos.col.wrapping_add(len);
        }
    }

    /// Record the highlighting of `len` bytes at `start`. A no-op when the
    /// caller asked for no highlighting. Chunks must arrive in order and
    /// must not overlap.
    pub(crate) fn highlight(&mut self, start: Position, len: usize, group: Group, invalid: bool) {
        let Some(highlights) = &mut self.highlights else {
            return;
        };
        if len == 0 {
            return;
        }
        debug_assert!(
            highlights
                .last()
                .is_none_or(|last| last.start.line < start.line || last.end_col <= start.col),
            "highlight chunks must be recorded in order"
        );
        highlights.push(Highlight {
            start,
            end_col: start.col.wrapping_add(len),
            group,
            invalid,
        });
    }

    /// How many highlight chunks have been recorded so far; `None` when the
    /// caller asked for no highlighting.
    pub(crate) fn highlight_count(&self) -> Option<usize> {
        self.highlights.as_ref().map(Vec::len)
    }

    /// Rewrite the group of a chunk already recorded. A no-op without
    /// highlighting.
    pub(crate) fn recolour(&mut self, index: usize, group: Group, invalid: bool) {
        if let Some(highlights) = &mut self.highlights {
            highlights[index].group = group;
            highlights[index].invalid = invalid;
        }
    }

    /// The highlight log so far, taken out of the input: empty when
    /// [`with_highlights`](Self::with_highlights) was not asked for. What
    /// is parsed afterwards starts a new log.
    pub fn take_highlights(&mut self) -> Vec<Highlight> {
        match &mut self.highlights {
            Some(highlights) => core::mem::take(highlights),
            None => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cursor stops at the start of the next line rather than running off
    /// the end of this one, and a `len` that lands exactly on the end still
    /// wraps.
    #[test]
    fn advance_wraps_to_the_next_line() {
        let mut input = Input::new("abcd");
        assert_eq!(input.remaining_line(), Some(&b"abcd"[..]));

        input.advance(2);
        assert_eq!(input.position(), Position { line: 0, col: 2 });
        assert_eq!(input.remaining_line(), Some(&b"cd"[..]));
        input.advance(2);
        assert_eq!(input.position(), Position { line: 1, col: 0 });
        // Past the last line there is nothing more, however often it asks.
        assert_eq!(input.remaining_line(), None);
        assert_eq!(input.remaining_line(), None);
    }

    /// Read the lines in order and walk the cursor across them, until the
    /// input runs out.
    #[test]
    fn reads_the_lines_in_order_until_the_input_ends() {
        let lines: [&[u8]; 2] = [b"ab", b"cde"];
        let mut input = Input::from_lines(&lines);

        let first = input.remaining_line().expect("first line");
        assert_eq!(first, b"ab");
        input.advance(1);
        // Still on the same line, one byte in: the remainder is shorter and
        // starts later, but it is the same line.
        let rest = input.remaining_line().expect("rest of the first line");
        assert_eq!(rest, b"b");
        assert!(std::ptr::eq(rest, &first[1..]));

        input.advance(1);
        assert_eq!(input.position().line, 1);
        assert_eq!(input.remaining_line().expect("second line"), b"cde");
        input.advance(3);
        assert!(input.remaining_line().is_none());

        // Past both lines, on the absent one after them.
        assert_eq!(input.position(), Position { line: 2, col: 0 });
    }

    /// Highlighting is off unless the caller asks for a chunk log, and
    /// chunks accumulate in the order they are recorded.
    #[test]
    fn highlight_appends_only_when_a_log_was_requested() {
        let at = |col| Position { line: 0, col };
        let mut input = Input::from_lines(&[]);
        input.highlight(at(0), 3, Group::Number, false);
        assert_eq!(input.highlight_count(), None);
        assert!(input.take_highlights().is_empty());

        let mut input = Input::from_lines(&[]).with_highlights();
        input.highlight(at(0), 3, Group::Number, false);
        // A zero-length chunk is dropped rather than recorded.
        input.highlight(at(3), 0, Group::Float, false);
        input.highlight(at(3), 2, Group::Comma, true);
        let recorded = input.take_highlights();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].end_col, 3);
        assert_eq!(recorded[1].start.col, 3);
        assert_eq!(recorded[1].end_col, 5);
        assert_eq!(recorded[1].name(), "NvimInvalidComma");
    }

    /// A seek past the end of a line reads as the end of that line.
    #[test]
    fn seeking_past_a_line_reads_its_end() {
        let mut input = Input::new("ab");
        input.seek(Position { line: 0, col: 9 });
        assert_eq!(input.remaining_line(), Some(&b""[..]));
        assert_eq!(input.text(Position { line: 0, col: 1 }, 9), b"b");
    }
}
