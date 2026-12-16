//! What a spell check is told of the window it is for.

#![forbid(unsafe_code)]

use super::LangEntry;
use crate::text::{Codepoint, c_cluster_len, char_at, char_len};
use ::unicode::WordSet;

/// What a window's spell options resolve to, as far as looking a word up
/// goes. A window's syntax block keeps one; a search for suggestions, which
/// runs user code that may change the options, takes a copy.
#[derive(Clone, Debug, Default)]
pub struct SpellContext {
    /// `'spelllang'`'s languages, in its order.
    pub langs: Vec<LangEntry>,
    pub words: WordChars,
    /// `'spelloptions'` has "camel": `fooBar` is two words.
    pub camel_case: bool,
}

/// The characters words are made of, beyond what the spell file's character
/// table says.
#[derive(Clone, Debug)]
pub struct WordChars {
    /// The languages' `MIDWORD` characters below 256,
    midword: [bool; 256],
    /// and the others.
    wide_midword: Vec<Codepoint>,
    /// `'spelllang'` has "cjk": East Asian characters are not checked.
    skips_cjk: bool,
}

impl Default for WordChars {
    fn default() -> Self {
        Self::NONE
    }
}

impl WordChars {
    /// No `MIDWORD` characters, and East Asian ones are checked.
    pub const NONE: Self = Self {
        midword: [false; 256],
        wide_midword: Vec::new(),
        skips_cjk: false,
    };

    /// Whether `c` is part of a word when a word character follows it.
    #[inline]
    pub fn is_midword(&self, c: Codepoint) -> bool {
        match u8::try_from(c) {
            Ok(byte) => self.midword[usize::from(byte)],
            Err(_) => self.wide_midword.contains(&c),
        }
    }

    /// Whether `c`, a character above 255, is a word character.
    /// Superscripts and subscripts are not; nor, with "cjk", are the East
    /// Asian scripts.
    pub fn is_wide_word(&self, c: Codepoint) -> bool {
        // The word set has a say only up to 255.
        let class = WordSet::default().class(c);
        if self.skips_cjk {
            return class == 2 || class == 0x2800;
        }
        class >= 2 && class != 0x2070 && class != 0x2080 && class != 3
    }

    /// Leave East Asian characters unchecked from here on.
    pub fn skip_cjk(&mut self) {
        self.skips_cjk = true;
    }

    /// Count `midword`'s characters as `MIDWORD` ones, beside those already
    /// there.
    pub fn add_midword(&mut self, midword: &[u8]) {
        let mut rest = midword;
        while !rest.is_empty() {
            let (cluster, after) = rest.split_at(c_cluster_len(rest).clamp(1, rest.len()));
            match u8::try_from(char_at(cluster)) {
                Ok(byte) if cluster.len() <= 2 => self.midword[usize::from(byte)] = true,
                // A character with others composing on it: those count too.
                _ => {
                    let mut rest = cluster;
                    while !rest.is_empty() {
                        self.wide_midword.push(char_at(rest));
                        rest = &rest[char_len(rest).clamp(1, rest.len())..];
                    }
                }
            }
            rest = after;
        }
    }
}
