//! The options that say what a line is made of, and what reads one by them.

#![forbid(unsafe_code)]

use super::*;

/// The user's options, all but 'cinkeys' as they are written.
#[derive(Clone, Debug)]
pub struct Rules<'a> {
    /// 'cinoptions'.
    pub amounts: &'a Amounts,
    /// 'cinwords': what makes the next line indented.
    pub keywords: &'a [u8],
    /// 'cinscopedecls'.
    pub scope_declarations: &'a [u8],
    /// 'comments'.
    pub comments: &'a [u8],
    /// 'cinkeys', or 'indentkeys' when that is what counts.
    pub keys: &'a [u8],
    /// 'isident'.
    pub identifier: WordSet,
    /// 'iskeyword'.
    pub word: WordSet,
    /// What matching a bracket goes by.
    pub brackets: bracket::Rules<'a>,
}

/// What the tests go by.
#[cfg(test)]
pub(crate) const RULES: Rules<'_> = Rules {
    amounts: &Amounts::new(8),
    keywords: b"if,else,while,do,for,switch",
    scope_declarations: b"public,protected,private",
    comments: b"",
    keys: b"",
    identifier: WordSet::ASCII,
    word: WordSet::ASCII,
    brackets: bracket::Rules {
        pairs: b"(:),{:},[:]",
        lisp: false,
        right_to_left: false,
        count_quoted: false,
        count_escaped: false,
    },
};

impl Rules<'_> {
    /// Whether `byte` is an identifier character.
    pub(crate) fn is_ident(&self, byte: u8) -> bool {
        self.identifier.has(byte)
    }

    /// Whether `byte` is a word character.
    pub(crate) fn is_word(&self, byte: u8) -> bool {
        self.word.has(byte)
    }

    /// Where the `//` comment on `line` starts, or in Lisp the `;` one.
    pub(crate) fn line_comment(&self, line: &[u8]) -> Option<usize> {
        bracket::lexical::line_comment(line, self.brackets.lisp)
    }
}

/// The byte at `at`, a NUL past the end.
pub(crate) fn byte_at(line: &[u8], at: usize) -> u8 {
    line.get(at).copied().unwrap_or(0)
}

/// Whether `byte` is a space or a tab.
pub(crate) fn is_white(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

/// How many leading bytes of `text` are spaces or tabs.
pub(crate) fn white(text: &[u8]) -> usize {
    text.iter().take_while(|&&byte| is_white(byte)).count()
}

/// The offset of the first byte from `at` on that is not white space; `at`
/// itself when that is past the end.
pub(crate) fn white_from(line: &[u8], at: usize) -> usize {
    at + white(line.get(at..).unwrap_or_default())
}

/// The number `text` starts with -- white space, a sign, digits -- clamped
/// into a `i32`, and how many bytes it took: none if there is no digit.
pub(crate) fn number(text: &[u8]) -> (i32, usize) {
    let mut at = text
        .iter()
        .take_while(|byte| matches!(byte, b'\t'..=b'\r' | b' '))
        .count();
    let negative = byte_at(text, at) == b'-';
    if matches!(byte_at(text, at), b'-' | b'+') {
        at += 1;
    }
    let digits = text[at..]
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 {
        return (0, 0);
    }
    let value = text[at..at + digits].iter().fold(0, |value: i32, digit| {
        let digit = i32::from(digit - b'0');
        let value = value.saturating_mul(10);
        if negative {
            value.saturating_sub(digit)
        } else {
            value.saturating_add(digit)
        }
    });
    (value, at + digits)
}

/// One part of a comma-separated option, appended to `part`, with the rest of
/// the option answered back.
///
/// A backslash before a comma makes it a literal, a leading `.` is taken
/// whatever it is, and the separator and the blanks behind it are dropped.
/// One `part` buffer serves a whole walk.
pub(crate) fn next_option_part<'a>(option: &'a [u8], part: &mut Vec<u8>) -> &'a [u8] {
    part.clear();
    let mut i = 0;
    // A leading '.' is copied without being tested against the separators.
    if option.first() == Some(&b'.') {
        part.push(b'.');
        i = 1;
    }
    while i < option.len() && option[i] != b',' {
        // A backslash escapes the separator, and is dropped.
        if option[i] == b'\\' && option.get(i + 1) == Some(&b',') {
            i += 1;
        }
        part.push(option[i]);
        i += 1;
    }
    if i < option.len() {
        i += 1; // the separator itself
    }
    while option.get(i) == Some(&b' ') {
        i += 1;
    }
    &option[i..]
}
