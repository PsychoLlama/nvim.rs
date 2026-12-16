//! The pairs and numbers a user defines digraphs with.

#![forbid(unsafe_code)]

use crate::Digraph;
use unicode::{Codepoint, char_at, char_len};

/// Why a digraph cannot be defined.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The text is not exactly two characters.
    NotAPair,
    /// This character has no second one after it.
    Alone(Codepoint),
    /// One of the two is an escape, which cancels typing a digraph.
    Escape,
    /// No number follows the pair.
    NumberExpected,
}

/// The two characters of a digraph, checked.
fn checked(char1: Codepoint, char2: Codepoint) -> Result<(Codepoint, Codepoint), Refused> {
    if char2.is_nul() {
        return Err(Refused::Alone(char1));
    }
    if [char1, char2].iter().any(|&c| c == b'\x1b') {
        return Err(Refused::Escape);
    }
    Ok((char1, char2))
}

/// The two characters `chars` is made of.
pub fn pair(chars: &[u8]) -> Result<(Codepoint, Codepoint), Refused> {
    let (char1, rest) = next_char(chars).ok_or(Refused::NotAPair)?;
    match next_char(rest) {
        Some((char2, [])) => checked(char1, char2),
        _ => Err(Refused::NotAPair),
    }
}

/// The first character of `text` and what follows it. A combining character
/// is one of its own.
fn next_char(text: &[u8]) -> Option<(Codepoint, &[u8])> {
    if text.first().is_none_or(|&b| b == 0) {
        return None;
    }
    Some((char_at(text), &text[char_len(text)..]))
}

/// The definitions in the argument of `:digraphs`: `{char1}{char2} {number}`,
/// any number of times. The walk ends after the first that is refused.
#[derive(Debug)]
pub struct Definitions<'a> {
    rest: &'a [u8],
}

impl<'a> Definitions<'a> {
    /// The definitions in `argument`.
    pub fn new(argument: &'a [u8]) -> Definitions<'a> {
        Definitions { rest: argument }
    }

    fn read(&mut self) -> Result<Digraph, Refused> {
        let text = self.rest;
        let (char1, char2) = (text[0], text.get(1).copied().unwrap_or(0));
        checked(char1.into(), char2.into())?;
        let (number, rest) = number(past_white(&text[2..])).ok_or(Refused::NumberExpected)?;
        self.rest = rest;
        Ok(Digraph {
            char1,
            char2,
            result: Codepoint::new(number),
        })
    }
}

impl Iterator for Definitions<'_> {
    type Item = Result<Digraph, Refused>;

    fn next(&mut self) -> Option<Self::Item> {
        self.rest = past_white(self.rest);
        if self.rest.is_empty() {
            return None;
        }
        let read = self.read();
        if read.is_err() {
            self.rest = &[];
        }
        Some(read)
    }
}

fn past_white(text: &[u8]) -> &[u8] {
    let white = text.iter().take_while(|&&b| b == b' ' || b == b'\t');
    &text[white.count()..]
}

/// The decimal number `text` starts with and what follows it. One too large
/// for an `i32` is the largest.
fn number(text: &[u8]) -> Option<(i32, &[u8])> {
    let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
    let (digits, rest) = text.split_at(digits);
    if digits.is_empty() {
        return None;
    }
    let value = digits.iter().fold(0_i32, |value, digit| {
        value
            .saturating_mul(10)
            .saturating_add(i32::from(digit - b'0'))
    });
    Some((value, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(argument: &str) -> Vec<Result<(u8, u8, i32), Refused>> {
        Definitions::new(argument.as_bytes())
            .map(|d| d.map(|d| (d.char1, d.char2, d.result.get())))
            .collect()
    }

    #[test]
    fn definitions_are_read_in_turn() {
        assert_eq!(
            read("  zq 233 ab65\tc  7"),
            [
                Ok((b'z', b'q', 233)),
                Ok((b'a', b'b', 65)),
                Ok((b'c', b' ', 7))
            ]
        );
        assert_eq!(read("zq 4294967296"), [Ok((b'z', b'q', i32::MAX))]);
        assert_eq!(read(" "), []);
    }

    #[test]
    fn the_first_refusal_ends_the_walk() {
        assert_eq!(read("a"), [Err(Refused::Alone(b'a'.into()))]);
        assert_eq!(read("ab x cd 1"), [Err(Refused::NumberExpected)]);
        assert_eq!(
            read("zq 1 \x1ba 2"),
            [Ok((b'z', b'q', 1)), Err(Refused::Escape)]
        );
    }

    #[test]
    fn a_pair_is_exactly_two_characters() {
        assert_eq!(pair("aé".as_bytes()), Ok((b'a'.into(), 'é'.into())));
        for text in ["", "a", "abc"] {
            assert_eq!(pair(text.as_bytes()), Err(Refused::NotAPair), "{text}");
        }
        assert_eq!(pair(b"\x1ba"), Err(Refused::Escape));
    }
}
