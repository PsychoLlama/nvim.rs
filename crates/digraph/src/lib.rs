//! Digraphs: two characters that stand for one, such as `a:` for `ä`.
//!
//! [`Digraphs`] is the user's own pairs over the default table. It answers
//! what a pair stands for and which pair stands for a character.
//! [`Definitions`] reads the argument of `:digraphs`, and [`Backspaced`] is
//! the 'digraph' option's way of typing one: a character, a backspace, and
//! another character.
//!
//! Reading keys, listing and messages are the caller's.

#![forbid(unsafe_code)]

mod definitions;
mod tables;
mod typing;

use core::ffi::CStr;
use keys::Key;
use unicode::Codepoint;

pub use definitions::{Definitions, Refused, pair};
pub use typing::Backspaced;

/// Two characters, and the one they stand for.
///
/// The two are single bytes, as in Vim: of a multibyte character only the low
/// byte is kept.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct Digraph {
    /// The character typed first.
    pub char1: u8,
    /// The character typed second.
    pub char2: u8,
    /// What they stand for.
    pub result: Codepoint,
}

impl Digraph {
    fn is_typed_as(&self, char1: Codepoint, char2: Codepoint) -> bool {
        char1 == self.char1 && char2 == self.char2
    }
}

/// The digraphs there are: the user's, in the order they were defined, and
/// the default table behind them.
#[derive(Debug, Default)]
pub struct Digraphs {
    custom: Vec<Digraph>,
}

impl Digraphs {
    /// The default table alone.
    pub const fn new() -> Digraphs {
        Digraphs { custom: Vec::new() }
    }

    /// The user's digraphs, in the order they were defined.
    pub fn custom(&self) -> &[Digraph] {
        &self.custom
    }

    /// The pairs of the default table, each with what it stands for now: the
    /// user may have given it another character. One that stands for its own
    /// second character is no digraph any more and is left out.
    pub fn defaults(&self) -> impl Iterator<Item = Digraph> {
        tables::DEFAULT_DIGRAPHS.iter().filter_map(|d| {
            let result = self.find(d.char1.into(), d.char2.into())?;
            (result != d.char2).then_some(Digraph { result, ..*d })
        })
    }

    /// Let `char1` `char2` stand for `result`.
    pub fn define(&mut self, char1: Codepoint, char2: Codepoint, result: Codepoint) {
        if let Some(d) = self.custom.iter_mut().find(|d| d.is_typed_as(char1, char2)) {
            d.result = result;
            return;
        }
        self.custom.push(Digraph {
            char1: char1.get().to_le_bytes()[0],
            char2: char2.get().to_le_bytes()[0],
            result,
        });
    }

    /// A digraph that stands for `result`, the user's first.
    pub fn standing_for(&self, result: Codepoint) -> Option<Digraph> {
        self.custom
            .iter()
            .chain(&tables::DEFAULT_DIGRAPHS)
            .find(|d| d.result == result)
            .copied()
    }

    /// What `char1` `char2` stands for, in this order only. A pair of the
    /// user's that stands for a NUL does not hide the default one.
    fn find(&self, char1: Codepoint, char2: Codepoint) -> Option<Codepoint> {
        let in_list = |list: &[Digraph]| {
            list.iter()
                .find(|d| d.is_typed_as(char1, char2))
                .map(|d| d.result)
                .filter(|result| !result.is_nul())
        };
        in_list(&self.custom).or_else(|| in_list(&tables::DEFAULT_DIGRAPHS))
    }

    /// [`find`](Digraphs::find), or `char2` when the pair is no digraph. With
    /// `meta_char`, a space before it sets its eighth bit.
    fn find_or_second(&self, char1: Codepoint, char2: Codepoint, meta_char: bool) -> Codepoint {
        match self.find(char1, char2) {
            Some(result) => result,
            None if char1 == b' ' && meta_char => Codepoint::new(char2.get() | 0x80),
            None => char2,
        }
    }

    /// What typing `char1` and then `char2` gives. The two are tried in either
    /// order, and `char2` is the answer when they are no digraph. With
    /// `meta_char`, a space and a character give that character with its eighth
    /// bit set.
    pub fn typed(&self, char1: Codepoint, char2: Codepoint, meta_char: bool) -> Codepoint {
        let result = self.find_or_second(char1, char2, meta_char);
        if result != char2 || char1 == char2 {
            return result;
        }
        let result = self.find_or_second(char2, char1, meta_char);
        if result == char1 { char2 } else { result }
    }

    /// [`typed`](Digraphs::typed) for two keys. A special key is in no digraph.
    pub fn typed_keys(&self, char1: Key, char2: Key, meta_char: bool) -> Key {
        match (char1.codepoint(), char2.codepoint()) {
            (Some(char1), Some(char2)) => Key::from_code(self.typed(char1, char2, meta_char)),
            _ => char2,
        }
    }
}

/// The name of the Unicode block that starts between `previous`, the last
/// character listed, and `result`, the next one: the header to list above it.
pub fn block_starting(previous: Codepoint, result: Codepoint) -> Option<&'static CStr> {
    let headers = &tables::BLOCK_HEADERS;
    let at = headers.partition_point(|header| header.start <= result.get());
    let header = headers[..at].last()?;
    (previous.get() < header.start && result.get() < tables::BLOCK_END).then_some(header.name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(c: char) -> Codepoint {
        Codepoint::from(c)
    }

    #[test]
    fn the_default_table_answers_either_order() {
        let digraphs = Digraphs::new();
        for (char1, char2, want) in [
            ('a', ':', 'ä'),
            (':', 'a', 'ä'),
            ('E', 'u', '€'),
            ('-', '>', '→'),
            ('s', 't', '\u{fb06}'),
            ('x', 'q', 'q'),
        ] {
            assert_eq!(digraphs.typed(c(char1), c(char2), false), c(want));
        }
    }

    #[test]
    fn a_space_sets_the_eighth_bit_only_when_asked() {
        let digraphs = Digraphs::new();
        assert_eq!(digraphs.typed(c(' '), c('q'), true), c('\u{f1}'));
        assert_eq!(digraphs.typed(c(' '), c('q'), false), c('q'));
    }

    #[test]
    fn the_users_digraphs_come_first() {
        let mut digraphs = Digraphs::new();
        digraphs.define(c('a'), c(':'), c('x'));
        digraphs.define(c('q'), c('q'), c('ä'));
        assert_eq!(digraphs.typed(c('a'), c(':'), false), c('x'));
        let found = digraphs.standing_for(c('ä')).expect("just defined");
        assert_eq!((found.char1, found.char2), (b'q', b'q'));
        // Defined again, it is changed in place.
        digraphs.define(c('a'), c(':'), c('y'));
        assert_eq!(digraphs.custom().len(), 2);
        assert_eq!(digraphs.custom()[0].result, c('y'));
    }

    #[test]
    fn a_default_that_stands_for_its_second_character_is_not_listed() {
        let mut digraphs = Digraphs::new();
        let all = digraphs.defaults().count();
        digraphs.define(c('a'), c(':'), c(':'));
        assert_eq!(digraphs.defaults().count(), all - 1);
        assert!(
            digraphs
                .defaults()
                .all(|d| (d.char1, d.char2) != (b'a', b':'))
        );
    }

    #[test]
    fn a_block_is_named_where_it_starts() {
        assert!(tables::BLOCK_HEADERS.is_sorted_by_key(|header| header.start));
        let name = |previous, result| {
            block_starting(Codepoint::new(previous), Codepoint::new(result)).map(CStr::to_bytes)
        };
        assert_eq!(name(0, 0x0a), None);
        assert_eq!(name(0x7e, 0xa1), Some(&b"Latin supplement"[..]));
        assert_eq!(name(0xa1, 0xa2), None);
        assert_eq!(name(0xff, 0x3b1), Some(&b"Greek and Coptic"[..]));
    }
}
