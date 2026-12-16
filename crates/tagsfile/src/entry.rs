//! A line of a tags file, taken apart.

#![forbid(unsafe_code)]

use core::ops::Range;

use crate::find;

/// The fields that every tag has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Entry<'a> {
    /// The tag.
    pub name: &'a [u8],
    /// The file it is in, as the line has it.
    pub file: &'a [u8],
    /// What is behind that: the command that finds the tag, and more fields.
    pub rest: &'a [u8],
}

impl<'a> Entry<'a> {
    /// Take `line` apart. `None` when it is no tag: the tabs are missing.
    pub fn parse(line: &'a [u8]) -> Option<Self> {
        let name = find(line, b'\t')?;
        let file = name + 1 + find(&line[name + 1..], b'\t')?;
        Some(Entry {
            name: &line[..name],
            file: &line[name + 1..file],
            rest: &line[file + 1..],
        })
    }

    /// Does the tag only count in its own file?
    pub fn is_static(&self) -> bool {
        self.rest
            .split(|&b| b == b'\t')
            .skip(1)
            .any(|field| field.starts_with(b"file:"))
    }

    /// Read what is behind the file.
    pub fn details(&self) -> Details<'a> {
        let Some(end) = command_end(self.rest) else {
            return Details {
                command: self.rest,
                ..Details::default()
            };
        };
        // A `|` ends an Ex command that is neither a line number nor a search.
        let command = &self.rest[..end];
        let mut details = Details {
            command: command.strip_suffix(b"|").unwrap_or(command),
            // Behind the `;"` and its tab.
            fields: self.rest.get(end + 3..).unwrap_or_default(),
            ..Details::default()
        };
        if self.rest.get(end + 2) == Some(&b'\t') {
            details.read_fields();
        }
        details
    }
}

/// What a line says about a tag, next to where it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Details<'a> {
    /// The command that finds it: a line number, a `/search/` or an Ex command.
    pub command: &'a [u8],
    /// The line it is in, when there is a field for that.
    pub line: Option<i32>,
    fields: &'a [u8],
    /// Where in `fields` these are.
    kind: Option<Range<usize>>,
    user_data: Option<Range<usize>>,
}

impl<'a> Details<'a> {
    /// What the tag is: usually a single letter.
    pub fn kind(&self) -> Option<&'a [u8]> {
        self.kind.clone().map(|kind| &self.fields[kind])
    }

    /// What a `'tagfunc'` wants to have back.
    pub fn user_data(&self) -> Option<&'a [u8]> {
        self.user_data.clone().map(|data| &self.fields[data])
    }

    /// The other fields that have a name, but for `file:`.
    pub fn named_fields(&self) -> impl Iterator<Item = (&'a [u8], &'a [u8])> {
        let kind = self.kind.clone().unwrap_or(0..0);
        separated(self.fields, |b| b < b' ').filter_map(move |field| {
            let is_kind = kind.end > field.start && kind.end <= field.end;
            let text = self.fields[field].trim_ascii_start();
            if is_kind || text.starts_with(b"file:") {
                return None;
            }
            let name = text
                .iter()
                .take_while(|&&b| (b' '..127).contains(&b) && b != b':')
                .count();
            let value = text[name..].strip_prefix(b":")?;
            (name > 0).then_some((&text[..name], value))
        })
    }

    /// Find the fields that there is a use for. One without a colon is the
    /// kind.
    fn read_fields(&mut self) {
        let (mut kind, mut user_data) = (None, None);
        for piece in separated(self.fields, |b| b == b'\t') {
            let field = &self.fields[piece.clone()];
            // A name is made of letters.
            if !field
                .first()
                .is_some_and(|b| b.is_ascii_alphabetic() || *b >= 0xc0)
            {
                break;
            }
            let value = |name: &[u8]| {
                field
                    .starts_with(name)
                    .then(|| piece.start + name.len()..piece.end)
            };
            if let Some(value) = value(b"kind:") {
                kind = Some(value);
            } else if let Some(value) = value(b"user_data:") {
                user_data = Some(value);
            } else if let Some(value) = value(b"line:") {
                self.line = number(&self.fields[value]);
            }
            if kind.is_some() && user_data.is_some() {
                break;
            }
            if find(field, b':').is_none() {
                kind = Some(piece);
            }
        }
        self.kind = kind;
        self.user_data = user_data;
    }
}

/// Where the parts of `text` between separators are.
fn separated(text: &[u8], is_separator: impl Fn(u8) -> bool) -> impl Iterator<Item = Range<usize>> {
    let mut at = 0;
    text.split(move |&b| is_separator(b)).map(move |part| {
        let start = at;
        at += part.len() + 1;
        start..start + part.len()
    })
}

/// The number that `text` starts with.
fn number(text: &[u8]) -> Option<i32> {
    let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
    core::str::from_utf8(&text[..digits]).ok()?.parse().ok()
}

/// Where the `;"` behind a command is, with more fields behind it.
fn command_end(rest: &[u8]) -> Option<usize> {
    let end = skip_command(rest).or_else(|| {
        // No address. A `|` is what ends an Ex command then.
        let is_address = rest
            .first()
            .is_some_and(|b| b.is_ascii_digit() || matches!(b, b'/' | b'?'));
        if is_address {
            return None;
        }
        Some(rest.windows(3).position(|three| three == b"|;\"")? + 1)
    })?;
    rest[end..].starts_with(b";\"").then_some(end)
}

/// Where the address at the start of `text` ends: line numbers and searches,
/// with a `;` between them. `None` when there is none, or a search is not
/// closed.
pub fn skip_command(text: &[u8]) -> Option<usize> {
    let mut at = 0;
    loop {
        match text.get(at)? {
            b'0'..=b'9' => {
                at += text[at..].iter().take_while(|b| b.is_ascii_digit()).count();
            }
            &delimiter @ (b'/' | b'?') => {
                at += 1 + pattern_end(&text[at + 1..], delimiter)? + 1;
            }
            _ => return None,
        }
        match text[at..] {
            [b';', b'0'..=b'9' | b'/' | b'?', ..] => at += 1,
            _ => return Some(at),
        }
    }
}

/// Where the `delimiter` behind the pattern that `text` starts with is.
fn pattern_end(text: &[u8], delimiter: u8) -> Option<usize> {
    let mut terminated = text.to_vec();
    terminated.push(0);
    // A tags file has patterns without magic, whatever the options are.
    let end = regexp::skip_regexp_at(
        &terminated,
        i32::from(delimiter),
        0,
        false,
        unicode::text::standard,
    );
    (text.get(end) == Some(&delimiter)).then_some(end)
}
