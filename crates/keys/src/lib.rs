//! Vim's keys: what a key is, the `<>` notation that names it
//! (`:help key-notation`), and the bytes it travels as.
//!
//! The crate knows no editor. It has three layers, each usable without the
//! next.
//!
//! # A key: [`Key`], [`SpecialKey`], [`ModMask`]
//!
//! A [`Key`] is a character or a special key in one integer, the way Vim
//! carries it: a character is its codepoint, a special key (an arrow, a
//! function key, a mouse button) a negative code that [`SpecialKey`]
//! names. The modifiers held with it are a [`ModMask`] beside it.
//! [`Key::kind`] is the view to `match` on, [`Key::raw`] the integer.
//!
//! ```
//! use keys::{Key, KeyKind, SpecialKey};
//!
//! let key = Key::from(SpecialKey::Pagedown);
//! assert!(key.is_special());
//! assert_eq!(key.kind(), KeyKind::Special(SpecialKey::Pagedown));
//! assert_eq!(key.name(), Some("PageDown"));
//! assert_eq!(Key::from('x').kind(), KeyKind::Char(Key::ascii(b'x')));
//! ```
//!
//! # The notation: reading and writing `<C-S-Up>`
//!
//! [`parse_key`] reads one name off the front of a text, and
//! [`Key::notation`] writes one. [`replace_termcodes`] translates a whole
//! text the way a mapping is read -- names, CTRL-V quoting, `<Leader>`,
//! `<SID>` -- into the key bytes below.
//!
//! ```
//! use keys::{KsBytes, ModMask, ParseFlags, PlainHost, ReplaceFlags, SpecialKey};
//!
//! let found = keys::parse_key(b"<C-S-Up>", ParseFlags::KEYCODE)?.unwrap();
//! // A terminal has a code for Shift-Up, so the shift folds into the key.
//! assert_eq!(found.key, SpecialKey::SUp);
//! assert_eq!(found.modifiers, ModMask::CTRL);
//! assert_eq!(found.key.notation(found.modifiers).to_string(), "<C-S-Up>");
//! assert_eq!(found.encode(KsBytes::Escaped).as_bytes(), b"\x80\xfc\x04\x80\xfd\x04");
//!
//! let keys = keys::replace_termcodes(b"dd<Esc>:w<CR>", ReplaceFlags::NONE, &PlainHost::new());
//! assert_eq!(keys.bytes, b"dd\x1b:w\r");
//! # Ok::<(), keys::NotationError>(())
//! ```
//!
//! What only an editor knows -- which characters it shows as themselves,
//! which script is running, what the leader keys are -- the notation asks
//! a [`Host`]. [`PlainHost`] is one with nothing behind it, and what
//! [`Key::notation`] uses; [`Key::notation_with`] and [`replace_termcodes`]
//! take any other. The crate has no messages: what the notation refuses is
//! a [`NotationError`], for the caller to say.
//!
//! # The bytes: `K_SPECIAL`
//!
//! In the typeahead, a mapping or a register, a character is its UTF-8 and
//! a special key is [`K_SPECIAL`] and two more bytes; modifiers ride ahead
//! as `K_SPECIAL KS_MODIFIER <bits>`. [`encode_key`] writes one key,
//! [`key_escape`] and [`key_unescape`] are the three-byte form alone, and
//! [`escape_k_special`]/[`unescape_k_special`] hide and reveal a literal
//! 0x80 byte in text that crosses into or out of such a stream. The third
//! bytes of the keys with no termcap name are in [`extra`].
//!
//! ```
//! use keys::{K_SPECIAL, Key, SpecialKey, key_escape, key_unescape};
//!
//! let bytes = key_escape(SpecialKey::F1.into());
//! assert_eq!(bytes, [K_SPECIAL, b'k', b'1']);
//! assert_eq!(key_unescape(bytes[1], bytes[2]), SpecialKey::F1);
//! ```
//!
//! # Layout
//!
//! - `key` is [`Key`], `special` the named codes, `modifiers` the mask,
//!   `mouse` what a mouse key means.
//! - `tables` is the data: the key names, the modifier letters, the
//!   shifted codes.
//! - `notation` reads and writes one name (`number` is the reader of
//!   `<Char-65>`), `replace` a whole text, `host` is the trait.
//! - `encoding` is the byte stream.

#![forbid(unsafe_code)]

mod encoding;
pub mod extra;
mod flags;
mod host;
mod key;
mod modifiers;
mod mouse;
mod notation;
mod number;
mod replace;
mod special;
mod tables;

pub use self::encoding::{
    K_SPECIAL, KE_FILLER, KS_EXTRA, KS_KEY, KS_MODIFIER, KS_SPECIAL, KS_ZERO, KeyBytes, KsBytes,
    encode_key, escape_char, escape_k_special, key_escape, key_unescape, unescape_k_special,
    unescape_k_special_in_place,
};
pub use self::host::{Host, PlainHost};
pub use self::key::{Key, KeyKind, Pseudo};
pub use self::modifiers::ModMask;
pub use self::mouse::{MouseAction, MouseButton, MouseEvent};
pub use self::notation::{
    KeyChord, KeyNotation, NotationError, ParseFlags, ParsedKey, parse_key, simplify_key,
    translate_key, unsimplify_key,
};
#[doc(hidden)]
pub use self::number::char_number_at;
pub use self::replace::{ReplaceFlags, Replaced, replace_termcodes, replace_termcodes_with};
pub use self::special::SpecialKey;
