//! Keys as bytes: the `K_SPECIAL` encoding a key travels as in the
//! typeahead, in a mapping and in a register.
//!
//! A character is its UTF-8. A special key is [`K_SPECIAL`] and the two
//! bytes of its code; modifiers ride ahead of either as `K_SPECIAL
//! KS_MODIFIER <bits>`. Since 0x80 is the escape byte, a literal 0x80 inside
//! a character is itself escaped, as `K_SPECIAL KS_SPECIAL KE_FILLER`:
//! [`escape_k_special`] and [`unescape_k_special`] hide and reveal it in
//! text that is about to be, or has just been, treated as keys.

#![forbid(unsafe_code)]

use unicode::{Codepoint, MB_MAXBYTES, char_at, char_len, encode_char};

use crate::{Key, ModMask, SpecialKey};

/// The byte that introduces a special key in a byte stream. A literal 0x80
/// in text is escaped as `K_SPECIAL KS_SPECIAL KE_FILLER`.
pub const K_SPECIAL: u8 = 0x80;
/// Second byte of an escaped literal [`K_SPECIAL`]. This and its siblings
/// sit where a termcap name's first letter would, and say what the third
/// byte means.
pub const KS_SPECIAL: u8 = 254;
/// Second byte of a key with no termcap name: the third is a code of
/// [`extra`](crate::extra).
pub const KS_EXTRA: u8 = 253;
/// Second byte of a modifier prefix: the third is [`ModMask::byte`].
pub const KS_MODIFIER: u8 = 252;
/// Second byte of a special key that stands for a character: the third is
/// the character.
pub const KS_KEY: u8 = 242;
/// Second byte of the escaped NUL, [`SpecialKey::Zero`].
pub const KS_ZERO: u8 = 255;
/// The third byte of a key whose second byte already says everything.
pub const KE_FILLER: u8 = b'X';

/// The three bytes a key code, a NUL or a literal `K_SPECIAL` is stored as in
/// a byte stream: upstream's `K_SPECIAL`, `K_SECOND(c)`, `K_THIRD(c)`.
///
/// Only these three need escaping; every other byte stands for itself. A NUL
/// cannot be stored literally because the streams are NUL-terminated, and a
/// literal 0x80 cannot because it is the escape byte.
#[inline]
pub fn key_escape(key: Key) -> [u8; 3] {
    let (second, third) = if key == Key::byte(K_SPECIAL) {
        (KS_SPECIAL, KE_FILLER)
    } else if key.is_nul() {
        (KS_ZERO, KE_FILLER)
    } else {
        let name = key.termcap_name();
        (name[0], name[1])
    };
    [K_SPECIAL, second, third]
}

/// The key an escape's two trailing bytes stand for: upstream's `TO_SPECIAL`.
///
/// The inverse of [`key_escape`], except that a NUL comes back as the key
/// [`SpecialKey::Zero`] rather than as 0 — the streams cannot carry a bare
/// NUL, so callers that want the byte back test for it themselves.
#[inline]
pub fn key_unescape(second: u8, third: u8) -> Key {
    if second == KS_SPECIAL {
        Key::byte(K_SPECIAL)
    } else if second == KS_ZERO {
        Key::from_special(SpecialKey::Zero)
    } else {
        Key::from_termcap([second, third])
    }
}

/// The bytes one key is encoded as, held inline: room for a modifier prefix
/// and a character whose every byte is an escaped `K_SPECIAL`.
#[derive(Debug)]
pub struct KeyBytes {
    bytes: [u8; 3 * MB_MAXBYTES + 4],
    len: usize,
}

impl KeyBytes {
    #[inline]
    const fn new() -> Self {
        KeyBytes {
            bytes: [0; 3 * MB_MAXBYTES + 4],
            len: 0,
        }
    }

    #[inline]
    fn extend(&mut self, bytes: &[u8]) {
        self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
    }

    /// The encoding.
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl AsRef<[u8]> for KeyBytes {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

/// What a literal 0x80 byte inside a character's UTF-8 is written as.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KsBytes {
    /// As `K_SPECIAL KS_SPECIAL KE_FILLER`, the way the typeahead and a
    /// mapping need it: there 0x80 always opens a three-byte sequence.
    Escaped,
    /// As itself: the character is plain UTF-8, as in the value of a string
    /// literal.
    Verbatim,
}

/// The byte sequence for `key` with `modifiers` held down: how a key is
/// encoded in a string.
///
/// ```
/// use keys::{Key, KsBytes, ModMask, SpecialKey, encode_key};
///
/// let up = encode_key(SpecialKey::Up.into(), ModMask::ALT, KsBytes::Escaped);
/// assert_eq!(up.as_bytes(), b"\x80\xfc\x08\x80ku");
/// let e_acute = encode_key(Key::from_char('é'), ModMask::NONE, KsBytes::Escaped);
/// assert_eq!(e_acute.as_bytes(), "é".as_bytes());
/// ```
pub fn encode_key(key: Key, modifiers: ModMask, literal: KsBytes) -> KeyBytes {
    let mut out = KeyBytes::new();
    if !modifiers.is_empty() {
        out.extend(&[K_SPECIAL, KS_MODIFIER, modifiers.byte()]);
    }
    match key.codepoint() {
        None => {
            let code = key.termcap_name();
            out.extend(&[K_SPECIAL, code[0], code[1]]);
        }
        Some(c) if literal == KsBytes::Escaped => escape_char_into(c, &mut out),
        Some(c) => {
            let mut encoded = [0u8; MB_MAXBYTES + 1];
            let len = encode_char(c, &mut encoded);
            out.extend(&encoded[..len]);
        }
    }
    out
}

/// `c`'s UTF-8 bytes, with a literal `K_SPECIAL` byte escaped the way the
/// typeahead buffer needs.
fn escape_char_into(c: Codepoint, out: &mut KeyBytes) {
    let mut encoded = [0u8; MB_MAXBYTES + 1];
    let len = encode_char(c, &mut encoded);
    for &byte in &encoded[..len] {
        if byte == K_SPECIAL {
            out.extend(&[K_SPECIAL, KS_SPECIAL, KE_FILLER]);
        } else {
            out.extend(&[byte]);
        }
    }
}

/// `c`'s UTF-8 bytes, with a literal `K_SPECIAL` byte escaped the way the
/// typeahead buffer needs.
pub fn escape_char(c: Codepoint) -> KeyBytes {
    let mut escaped = KeyBytes::new();
    escape_char_into(c, &mut escaped);
    escaped
}

/// `text` with every literal `K_SPECIAL` byte escaped, up to its first NUL
/// (and up to a NUL its decoding produces),
/// so the result can go into the typeahead buffer. A special key already
/// spelled out (`K_SPECIAL` and two more bytes) is copied unchanged, and an
/// illegal byte is taken as the character of the same number.
///
/// ```
/// use keys::{escape_k_special, unescape_k_special};
///
/// // U+4000 is E4 80 80 in UTF-8: two bytes that would read as escapes.
/// let escaped = escape_k_special("a\u{4000}".as_bytes());
/// assert_eq!(escaped, b"a\xe4\x80\xfeX\x80\xfeX");
/// assert_eq!(unescape_k_special(&escaped), "a\u{4000}".as_bytes());
/// ```
pub fn escape_k_special(text: &[u8]) -> Vec<u8> {
    let text = &text[..text.iter().position(|&b| b == 0).unwrap_or(text.len())];
    // Room for three times as much, four in case of an illegal utf-8 byte:
    // 0xc0 -> 0xc3 - 0x80 -> 0xc3 K_SPECIAL KS_SPECIAL KE_FILLER.
    let mut out = Vec::with_capacity(text.len() * 4 + 1);
    let mut src = 0;
    while src < text.len() {
        let rest = &text[src..];
        // ASCII is itself, and is all most text is.
        if rest[0] < 0x80 {
            out.push(rest[0]);
            src += 1;
            continue;
        }
        if rest[0] == K_SPECIAL && rest.len() > 2 {
            // Copy a special key unchanged.
            out.extend_from_slice(&rest[..3]);
            src += 3;
        } else {
            // Add the character, possibly multi-byte, escaping K_SPECIAL.
            out.extend_from_slice(escape_char(char_at(rest)).as_bytes());
            src += char_len(rest);
        }
    }
    // An overlong NUL (`C0 80`) decodes to 0 and is written as one: the
    // string a C reader sees ends there, and so does this one.
    out.truncate(out.iter().position(|&b| b == 0).unwrap_or(out.len()));
    out
}

/// Undo [`escape_k_special`] in place, answering the new length; the bytes
/// past it are left as they were. Never longer than what it was given. All
/// of `text` is the text: a caller holding a C string's buffer hands over the
/// bytes before its NUL.
pub fn unescape_k_special_in_place(text: &mut [u8]) -> usize {
    let end = text.len();
    let (mut src, mut dst) = (0, 0);
    while src < end {
        if text[src] == K_SPECIAL
            && src + 2 < end
            && text[src + 1] == KS_SPECIAL
            && text[src + 2] == KE_FILLER
        {
            text[dst] = K_SPECIAL;
            src += 3;
        } else {
            text[dst] = text[src];
            src += 1;
        }
        dst += 1;
    }
    dst
}

/// `text` with [`escape_k_special`] undone.
pub fn unescape_k_special(text: &[u8]) -> Vec<u8> {
    let mut out = text.to_vec();
    let len = unescape_k_special_in_place(&mut out);
    out.truncate(len);
    out
}
