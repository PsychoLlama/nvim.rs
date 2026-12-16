//! Typing a digraph with a backspace: the 'digraph' option.

#![forbid(unsafe_code)]

use crate::Digraphs;
use keys::{Key, SpecialKey};

/// What has been typed of `{char1} <BS> {char2}`, which gives the digraph of
/// the two while 'digraph' is set.
#[derive(Debug, Default)]
pub struct Backspaced {
    /// The character the last key took back.
    erased: Option<Key>,
    /// The last key.
    last: Option<Key>,
}

impl Backspaced {
    /// Nothing typed yet.
    pub const fn new() -> Backspaced {
        Backspaced {
            erased: None,
            last: None,
        }
    }

    /// Take `key`, and answer what it gives: the digraph when it completes
    /// one, and itself otherwise.
    pub fn typed(&mut self, key: Key, digraphs: &Digraphs) -> Key {
        let key = match self.erased {
            Some(char1) => digraphs.typed_keys(char1, key, false),
            None => key,
        };
        let is_backspace = key == SpecialKey::Bs || key == Key::BS;
        self.erased = self.last.filter(|k| !k.is_special() && is_backspace);
        self.last = Some(key);
        key
    }

    /// Take `key` while 'digraph' is off: it may still be the first character
    /// of one if the option is set before the next.
    pub fn typed_plain(&mut self, key: Key) {
        self.last = Some(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backspace_between_two_characters_makes_a_digraph() {
        let digraphs = Digraphs::new();
        let mut typing = Backspaced::new();
        assert_eq!(typing.typed(Key::byte(b'a'), &digraphs), Key::byte(b'a'));
        assert_eq!(typing.typed(Key::BS, &digraphs), Key::BS);
        let made = typing.typed(Key::byte(b':'), &digraphs);
        assert_eq!(made, Key::from_code('ä'.into()));
        // Without the backspace there is none.
        assert_eq!(typing.typed(Key::byte(b'a'), &digraphs), Key::byte(b'a'));
        assert_eq!(typing.typed(Key::byte(b':'), &digraphs), Key::byte(b':'));
    }
}
