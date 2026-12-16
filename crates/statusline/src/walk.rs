//! Reading a format from left to right, and writing what its items say.

#![forbid(unsafe_code)]

use crate::format::{Item, Widths, decimal, print_number};
use crate::items::{Current, Entry, Kind};
use crate::{Click, Highlight, Host, Layer, Layout, Side, Value, group};

/// How many `%{%` `%}` one format can have expanded, so that one that gives
/// itself comes to an end.
const MAX_EXPANSIONS: usize = 100;

/// The room there has to be for a number. One that is wide can be cut.
const NUMBER_ROOM: usize = 20;

/// The state of a walk.
struct Walk<'a, H> {
    host: &'a H,
    layout: &'a Layout<'a>,
    /// The format, and how far it was read. What an expression gives to be
    /// read as format is put into it.
    format: Vec<u8>,
    at: usize,
    /// The line so far, and what was read for it.
    text: Vec<u8>,
    entries: Vec<Entry>,
    /// The entries of the `%(` and `%#(` that are open.
    open: Vec<usize>,
    /// How many `%{%` `%}` the reader is inside of.
    expansions: usize,
    /// Was the last thing a flag, or the start of the line?
    after_flag: bool,
    /// Was the last thing an item that said something?
    after_item: bool,
    current: Option<Current>,
}

/// There is no more room. The walk ends.
struct Full;

/// What an expression gave.
enum Evaluated {
    Value(Value),
    /// Nothing to print here: it was put into the format.
    Format,
}

/// Read `format`. Answers the text and what was read for it.
pub(crate) fn walk(
    format: Vec<u8>,
    layout: &Layout<'_>,
    host: &impl Host,
) -> (Vec<u8>, Vec<Entry>) {
    let mut walk = Walk {
        host,
        layout,
        format,
        at: 0,
        text: Vec::new(),
        entries: Vec::new(),
        open: Vec::new(),
        expansions: 0,
        after_flag: true,
        after_item: false,
        current: None,
    };
    while walk.copy_text() && walk.item().is_ok() {}
    (walk.text, walk.entries)
}

impl<H: Host> Walk<'_, H> {
    /// How many more bytes the text can take.
    fn room(&self) -> usize {
        self.layout.end().saturating_sub(self.text.len())
    }

    fn push(&mut self, kind: Kind) {
        let start = self.text.len();
        self.entries.push(Entry { start, kind });
    }

    /// The letter to read next.
    fn letter(&self) -> Option<u8> {
        self.format.get(self.at).copied()
    }

    /// Copy what is in front of the next `%`, and step over that. Answers
    /// whether there is an item behind it, and room.
    fn copy_text(&mut self) -> bool {
        let rest = &self.format[self.at..];
        let len = rest.iter().position(|&b| b == b'%').unwrap_or(rest.len());
        let copied = len.min(self.room());
        if copied > 0 {
            self.after_flag = false;
            self.after_item = false;
        }
        self.text.extend_from_slice(&rest[..copied]);
        self.at += copied + 1;
        copied == len && self.room() > 0 && self.at < self.format.len()
    }

    /// Read an item, from behind the `%`.
    fn item(&mut self) -> Result<(), Full> {
        let simple = match self.format[self.at] {
            b'%' => {
                self.text.push(b'%');
                self.after_flag = false;
                self.after_item = false;
                true
            }
            b'=' => {
                self.push(Kind::Separator);
                true
            }
            b'<' => {
                self.push(Kind::CutHere);
                true
            }
            b')' => {
                self.close_group();
                true
            }
            _ => false,
        };
        if simple {
            self.at += 1;
            return Ok(());
        }

        let mut widths = Widths::read(&self.format, &mut self.at);
        match self.letter() {
            Some(b'*') => {
                // A number that is no group is read as the first one.
                self.set_highlight(match u8::try_from(widths.min) {
                    Ok(0) => Highlight::Default,
                    Ok(number @ 1..=9) => Highlight::User(number),
                    _ => Highlight::User(1),
                });
                self.at += 1;
                return Ok(());
            }
            Some(letter @ (b'T' | b'X')) => {
                let click = self.tab_region(letter == b'X', widths.argument());
                self.push(Kind::Click(click));
                self.at += 1;
                return Ok(());
            }
            Some(b'@') => {
                self.at += 1;
                let function = self.name(b'@').ok_or(Full)?;
                let argument = widths.argument();
                self.push(Kind::Click(Click::Call { function, argument }));
                return Ok(());
            }
            _ => {}
        }

        widths.read_max(&self.format, &mut self.at);
        let letter = self.letter().ok_or(Full)?;
        self.at += 1;
        match letter {
            b'(' => {
                self.open.push(self.entries.len());
                self.push(Kind::Group(widths));
            }
            b'}' if self.expansions > 0 => {
                self.expansions -= 1;
                if !self.open.is_empty() {
                    self.close_expansion();
                }
            }
            b'#' if self.letter() == Some(b'(') => {
                self.at += 1;
                self.open.push(self.entries.len());
                self.push(Kind::Scope(self.current));
            }
            b'#' if self.letter() == Some(b')') => {
                self.at += 1;
                self.close_scope();
            }
            b'#' => {
                if let Some(name) = self.name(b'#') {
                    self.set_highlight(Highlight::group(self.host.highlight_group(&name)));
                }
            }
            b'$' => {
                if let Some(name) = self.name(b'$') {
                    let highlight = Highlight::group(self.host.highlight_group(&name));
                    self.push(Kind::Highlight(Layer::Combined, highlight));
                }
            }
            b'{' => {
                let mut text = Vec::new();
                if let Evaluated::Value(value) = self.expression(widths.zeros, &mut text) {
                    return self.print(&value, &text, false, &widths);
                }
            }
            // These take no widths. Such a one has nothing to say.
            b'<' | b'=' => self.push(Kind::Empty),
            // What is no item is skipped.
            letter => {
                if let Some(item) = Item::from_letter(letter) {
                    let mut text = Vec::new();
                    let value = self.host.value(item, &mut text);
                    let dash = item == Item::OtherScreenColumn;
                    return self.print(&value, &text, dash, &widths);
                }
            }
        }
        Ok(())
    }

    /// Read a name up to `close`, and step over that. `None` at the end of the
    /// format.
    fn name(&mut self, close: u8) -> Option<Vec<u8>> {
        let rest = &self.format[self.at..];
        let Some(len) = rest.iter().position(|&b| b == close) else {
            self.at = self.format.len();
            return None;
        };
        let name = rest[..len].to_vec();
        self.at += len + 1;
        Some(name)
    }

    /// Set the highlight that `%#)` goes back to.
    fn set_highlight(&mut self, highlight: Highlight) {
        let at = self.entries.len();
        self.current = Some(Current { at, highlight });
        self.push(Kind::Highlight(Layer::Line, highlight));
    }

    /// `%NT` and `%NX`. A `%X` without a number ends a region that closes a
    /// tab page, and goes back to the one that selects it.
    fn tab_region(&self, closes: bool, number: i32) -> Click {
        match (closes, number) {
            (false, 0) => Click::Nothing,
            (false, _) => Click::SwitchTab(number),
            (true, 0) => {
                let label = self
                    .entries
                    .iter()
                    .rev()
                    .find_map(|entry| match entry.kind {
                        Kind::Click(Click::SwitchTab(number)) => Some(Click::SwitchTab(number)),
                        Kind::Click(Click::Nothing) => Some(Click::Nothing),
                        _ => None,
                    });
                label.unwrap_or(Click::Nothing)
            }
            (true, _) => Click::CloseTab(number),
        }
    }

    /// `%)`. What an expression gives is not checked, so that this may be in
    /// the wrong place.
    fn close_group(&mut self) {
        if let Some(at) = self.open.pop()
            && let Kind::Group(widths) = &self.entries[at].kind
        {
            let widths = widths.clone();
            let (text, entries) = (&mut self.text, &mut self.entries);
            group::close(text, entries, at, &widths, self.layout, self.host);
        }
    }

    /// `%#)`: go back to the highlight that was there at the `%#(`, with the
    /// same ones combined with it.
    fn close_scope(&mut self) {
        let Some(at) = self.open.pop() else {
            return;
        };
        let Kind::Scope(outer) = self.entries[at].kind else {
            return;
        };
        self.set_highlight(outer.map_or(Highlight::Default, |outer| outer.highlight));
        let from = outer.map_or(0, |outer| outer.at + 1);
        for combined in from..at {
            if let Kind::Highlight(Layer::Combined, highlight) = self.entries[combined].kind {
                self.push(Kind::Highlight(Layer::Combined, highlight));
            }
        }
    }

    /// The end of what a `%{%` `%}` gave. When that has no item that prints it
    /// counts as one, so that a group with only highlights in it stays.
    fn close_expansion(&mut self) {
        let mut inside = self
            .entries
            .iter()
            .rev()
            .take_while(|entry| !matches!(entry.kind, Kind::Expanded));
        if !inside.any(|entry| matches!(entry.kind, Kind::Text | Kind::Empty)) {
            self.push(Kind::Text);
        }
    }

    /// `%{` and `%{%`, from behind the brace. With `verbatim` the result is
    /// text whatever it looks like.
    fn expression(&mut self, verbatim: bool, text: &mut Vec<u8>) -> Evaluated {
        let is_flag = !verbatim;
        let is_format = self.letter() == Some(b'%');
        self.at += usize::from(is_format);
        let rest = &self.format[self.at..];
        let end = if is_format && rest.first() == Some(&b'}') {
            // Not valid, but what an expression gives is not checked.
            Some(0)
        } else if is_format {
            rest.windows(2)
                .position(|two| two == b"%}")
                .map(|at| at + 1)
        } else {
            rest.iter().position(|&b| b == b'}')
        };
        let Some(end) = end.filter(|&end| end <= self.room()) else {
            // It is not closed, or too long. It prints as it is.
            let len = rest.len().min(self.room());
            self.text.extend_from_slice(&rest[..len]);
            self.at += len;
            return Evaluated::Value(Value {
                is_flag,
                ..Value::default()
            });
        };
        let expression = &rest[..end.saturating_sub(usize::from(is_format))];
        let result = self.host.evaluate(expression).unwrap_or_default();
        self.at += end + 1;

        let digits = !result.is_empty() && result.iter().all(u8::is_ascii_digit);
        if digits
            && !verbatim
            && let Some(number) = decimal(&result)
        {
            return Evaluated::Value(Value {
                number: u32::try_from(number).ok(),
                ..Value::default()
            });
        }
        if is_format && result.contains(&b'%') && self.expansions < MAX_EXPANSIONS {
            // A `%}` tells where it ends.
            let rest = &self.format[self.at..];
            self.format = [&result[..], b"%}", rest].concat();
            self.at = 0;
            self.expansions += 1;
            self.push(Kind::Expanded);
            return Evaluated::Format;
        }
        *text = result;
        Evaluated::Value(Value {
            is_flag,
            ..Value::default()
        })
    }

    /// Print what an item says, in its widths.
    fn print(
        &mut self,
        value: &Value,
        text: &[u8],
        dash: bool,
        widths: &Widths,
    ) -> Result<(), Full> {
        let start = self.text.len();
        if value.separator == Some(Side::Before) {
            self.push(Kind::Separator);
        }
        // They move when something is put in front of the text.
        let columns = self.entries.len();
        for column in &value.columns {
            self.entries.push(Entry {
                start: start + column.start,
                kind: Kind::Highlight(column.shows, Highlight::group(column.group)),
            });
        }

        let mut kind = Kind::Text;
        let mut at = start;
        if !text.is_empty() {
            let (moved, cells) = self.print_text(value, text, widths);
            if !value.columns.is_empty() {
                for entry in &mut self.entries[columns..] {
                    entry.start += moved;
                }
                // Back to the highlight of the line.
                kind = Kind::Highlight(Layer::Line, Highlight::Default);
                at = self.text.len();
            }
            let lacks = if widths.left { widths.min } else { 0 };
            for _ in cells..lacks {
                if self.room() == 0 {
                    break;
                }
                self.text.extend_from_slice(self.layout.fill);
            }
        } else if let Some(number) = value.number {
            if self.room() < NUMBER_ROOM {
                return Err(Full);
            }
            let printed = print_number(number, value.hexadecimal, dash, widths, self.room());
            let len = printed.len().min(self.room());
            self.text.extend_from_slice(&printed.as_bytes()[..len]);
            self.after_item = true;
        } else {
            kind = Kind::Empty;
        }
        if value.number.is_some() || (!value.is_flag && !text.is_empty()) {
            self.after_flag = false;
        }
        self.entries.push(Entry { start: at, kind });
        if value.separator == Some(Side::After) {
            self.push(Kind::Separator);
        }
        Ok(())
    }
    /// Print text, with what it lacks in width in front of it if it goes to the
    /// right. Answers where it starts and how many cells of it there are.
    fn print_text(&mut self, value: &Value, text: &[u8], widths: &Widths) -> (usize, usize) {
        let (host, fill) = (self.host, self.layout.fill);
        let start = self.text.len();
        let mut text = text;
        if value.is_flag {
            let drops = match text {
                [b',', _, ..] => !self.after_item,
                [b' ', _, ..] => self.after_flag,
                _ => false,
            };
            text = &text[usize::from(drops)..];
            self.after_flag = true;
        }
        let mut cells = host.width(text);
        if cells > 0 {
            self.after_item = true;
        }
        if cells > widths.max {
            while cells >= widths.max {
                let (wide, bytes) = host.first_char(text);
                cells -= wide;
                text = &text[bytes..];
            }
            // Upstream does not count this one in.
            self.text.push(b'<');
        }

        // A dash in front of a digit would look like a negative number.
        let is_dash = fill == b"-";
        let is_digit = |text: &[u8]| text.first().is_some_and(u8::is_ascii_digit);
        if !widths.left && widths.min > 0 {
            while cells < widths.min && self.room() > 0 {
                cells += 1;
                let blank = cells == widths.min && is_dash && is_digit(text);
                self.text.extend_from_slice(if blank { b" " } else { fill });
            }
        }
        let moved = self.text.len() - start;
        for (at, byte) in text.iter().enumerate() {
            if self.room() == 0 {
                break;
            }
            let fills =
                *byte == b' ' && !value.keep_blanks && !(is_dash && is_digit(&text[at + 1..]));
            if fills {
                self.text.extend_from_slice(fill);
            } else {
                self.text.push(*byte);
            }
        }
        let moved = if !widths.left && widths.min > 0 {
            moved
        } else {
            0
        };
        (moved, cells)
    }
}
