//! `<>` notation, one key at a time: [`parse_key`] reads `<C-S-Up>`,
//! [`Key::notation`] writes it.

#![forbid(unsafe_code)]

use core::fmt;

use unicode::{Codepoint, MB_MAXBYTES, char_at, cluster_len, encode_char};

use crate::encoding::{KS_KEY, KeyBytes, KsBytes, encode_key};
use crate::host::{Host, PlainHost};
use crate::number::char_number_at;
use crate::tables::{self, printed_modifier_flags, printed_modifiers};
use crate::{Key, ModMask, SpecialKey};

/// What the notation refuses. Text that merely is not a key name is not an
/// error: it stays text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NotationError {
    /// `<Char->` with no number after it, or with one a letter follows
    /// (`<Char-x>`, `<Char-12x>`). Vim's `E474: Invalid argument`.
    InvalidCharNumber,
    /// `<SID>` where no script is running. Vim's `E81: Using <SID> not in
    /// a script context`.
    SidOutsideScript,
}

impl fmt::Display for NotationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            NotationError::InvalidCharNumber => "<Char-> needs a number",
            NotationError::SidOutsideScript => "<SID> used outside a script",
        })
    }
}

impl core::error::Error for NotationError {}

crate::flags::flag_set! {
    /// How [`parse_key`] reads a name.
    pub struct ParseFlags: u8;

    /// Answer with a key code rather than a single byte, so `<BS>` stays
    /// [`SpecialKey::Bs`] instead of collapsing to 0x08, and `<Del>` and
    /// `<kDel>` do not become 0x7f.
    const KEYCODE = 1;
    /// Leave `<xUp>` as [`SpecialKey::Xup`] instead of folding it to
    /// [`SpecialKey::Up`], and likewise for the other `x` and `z` keys.
    const KEEP_X_KEY = 2;
    /// The source is a double-quoted string, where a bare `"` ends the
    /// string and `\"` is the way to name it: `<C-\">`.
    const IN_STRING = 4;
    /// Fold a Ctrl modifier into the character: `<C-H>` becomes 0x08.
    const SIMPLIFY = 8;
}

/// One `<>` name, read: what [`parse_key`] answers.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ParsedKey {
    /// The key.
    pub key: Key,
    /// The modifiers that could not be folded into the key.
    pub modifiers: ModMask,
    /// How many bytes of the text the name took, `<` and `>` included.
    pub len: usize,
    /// Whether [`ParseFlags::SIMPLIFY`] folded a Ctrl modifier into the
    /// key, so that a caller can keep the unsimplified spelling as well.
    pub simplified: bool,
}

impl ParsedKey {
    /// The key and its modifiers as bytes: [`encode_key`].
    pub fn encode(&self, literal: KsBytes) -> KeyBytes {
        encode_key(self.key, self.modifiers, literal)
    }
}

/// The longest `<...>` a key can print as, `<` and `>` included.
const MAX_KEY_NAME_LEN: usize = 32;

/// A key's `<...>` spelling, held inline: what [`Key::notation`] answers.
///
/// The bytes are UTF-8 for any key a `char` can hold. A key is also allowed
/// codepoints one cannot (a surrogate, a number past U+10FFFF), which are
/// written the way Vim's lenient encoder writes them; [`fmt::Display`]
/// replaces those.
#[derive(Clone, PartialEq, Eq)]
pub struct KeyNotation {
    bytes: [u8; MAX_KEY_NAME_LEN],
    len: usize,
}

impl KeyNotation {
    /// The longest spelling there is, in bytes.
    pub const MAX_LEN: usize = MAX_KEY_NAME_LEN;

    const fn new() -> KeyNotation {
        KeyNotation {
            bytes: [0; MAX_KEY_NAME_LEN],
            len: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
    }

    /// The spelling.
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl AsRef<[u8]> for KeyNotation {
    #[inline]
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

impl fmt::Display for KeyNotation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&String::from_utf8_lossy(self.as_bytes()))
    }
}

impl fmt::Debug for KeyNotation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "KeyNotation({:?})",
            self.as_bytes().escape_ascii().to_string()
        )
    }
}

/// A key chord taken apart: what [`Key::chord_with`] answers beside the
/// chord's spelling, for `vim.keycode(keys, true)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyChord {
    /// The modifiers, as the spelling prints them, and shift for a capital
    /// letter that does not spell a control byte (`A` is shift and `a`;
    /// `<C-A>`, byte 0x01, is ctrl and `a`).
    pub mods: ModMask,
    /// The key without its modifiers, normalised: `<C-A>` gives `a`,
    /// `<lt>` gives `<`.
    pub key: KeyNotation,
    /// Another spelling of `key` when there is one: `lt` for `<`.
    pub key_alt: Option<KeyNotation>,
}

impl KeyChord {
    /// A chord of a plain key: no modifiers, `key` as given.
    pub fn plain(key: &[u8]) -> KeyChord {
        KeyChord {
            mods: ModMask::NONE,
            key: KeyNotation::of(key),
            key_alt: None,
        }
    }

    /// The modifier letters of `mods`, in printing order: `M`, `T`, `C`,
    /// `S`, ...
    pub fn mod_names(&self) -> impl Iterator<Item = u8> {
        printed_modifiers(self.mods)
    }
}

impl KeyNotation {
    /// `bytes` as a notation, cut to what one holds.
    pub fn of(bytes: &[u8]) -> KeyNotation {
        let mut out = KeyNotation::new();
        out.push(&bytes[..bytes.len().min(MAX_KEY_NAME_LEN)]);
        out
    }
}

impl Key {
    /// The `<...>` spelling of this key with `modifiers` held down, as a
    /// [`PlainHost`] shows characters.
    ///
    /// Every key gets a spelling, whether or not the notation needs one: a
    /// printable character is `<a>`, a control character `<C-A>`, a special
    /// key with no name `<t_xx>` after its two code bytes. A shifted or
    /// ctrl'ed code is unfolded first, so [`SpecialKey::SLeft`] prints as
    /// `<S-Left>`.
    ///
    /// ```
    /// use keys::{Key, ModMask, SpecialKey};
    ///
    /// let up = Key::from(SpecialKey::Up);
    /// assert_eq!(up.notation(ModMask::NONE).as_bytes(), b"<Up>");
    /// assert_eq!(up.notation(ModMask::ALT | ModMask::SHIFT).to_string(), "<M-S-Up>");
    /// assert_eq!(Key::CTRL_W.notation(ModMask::NONE).to_string(), "<C-W>");
    /// assert_eq!(Key::ESC.notation(ModMask::NONE).to_string(), "<Esc>");
    /// ```
    pub fn notation(self, modifiers: ModMask) -> KeyNotation {
        self.notation_with(modifiers, &PlainHost::new())
    }

    /// [`Key::notation`], as `host` shows characters.
    pub fn notation_with(self, modifiers: ModMask, host: &impl Host) -> KeyNotation {
        self.chord_with(modifiers, host).0
    }

    /// [`Key::notation_with`], and the chord taken apart: its modifiers,
    /// its key and that key's other spelling (upstream's
    /// `get_special_key` with a `struct keychord`).
    pub fn chord_with(self, modifiers: ModMask, host: &impl Host) -> (KeyNotation, KeyChord) {
        let mut key = self;
        let mut modifiers = modifiers;
        // A key that stands for a normal character.
        if key.is_special() && key.termcap_name()[0] == KS_KEY {
            key = Key::byte(key.termcap_name()[1]);
        }
        // A shifted or ctrl'ed special key becomes the plain key and a bit.
        (key, modifiers) = unsimplify_key(key, modifiers);

        let name = key.name();
        // Not a known key and not printable: a control byte is ctrl and
        // the letter it is a control of.
        let mut is_ascii_ctrl = false;
        if let Some(mut byte) = key.as_byte().filter(|&b| b > 0 && key.utf8_len() == 1) {
            if name.is_none() && !host.is_printable(Codepoint::from(byte)) && byte < b' ' {
                byte += b'@';
                modifiers |= ModMask::CTRL;
                is_ascii_ctrl = true;
            }
            key = Key::byte(byte);
        }

        let mut out = KeyNotation::new();
        let mut mods = ModMask::NONE;
        out.push(b"<");
        for (letter, flag) in printed_modifier_flags(modifiers) {
            out.push(&[letter, b'-']);
            mods |= flag;
        }
        let (chord_key, key_alt) = match (name, key.codepoint()) {
            // An unnamed special key prints as its termcap name.
            (None, None) => {
                let code = key.termcap_name();
                let spelled = [b't', b'_', code[0], code[1]];
                out.push(&spelled);
                (KeyNotation::of(&spelled), None)
            }
            // Not a special key at all: only modifiers, printed directly.
            (None, Some(c)) => {
                let len = c.utf8_len();
                match c.as_byte() {
                    Some(byte) if len == 1 && host.is_printable(c) => {
                        out.push(&[byte]);
                        if byte.is_ascii_uppercase() {
                            if !is_ascii_ctrl {
                                mods |= ModMask::SHIFT;
                            }
                            let lower = [byte.to_ascii_lowercase()];
                            (KeyNotation::of(&lower), Some(KeyNotation::of(&[byte])))
                        } else {
                            (KeyNotation::of(&[byte]), None)
                        }
                    }
                    _ if len > 1 => {
                        let mut wide = [0u8; MB_MAXBYTES + 1];
                        let len = encode_char(c, &mut wide);
                        out.push(&wide[..len]);
                        (KeyNotation::of(&wide[..len]), None)
                    }
                    raw => {
                        // What fits, leaving room for the `>`: a host may
                        // answer with anything.
                        let shown = host.display_unprintable(c);
                        let room = MAX_KEY_NAME_LEN - 1 - out.len;
                        let shown = &shown[..shown.len().min(room)];
                        out.push(shown);
                        let raw = raw.unwrap_or_default();
                        (KeyNotation::of(&[raw]), Some(KeyNotation::of(shown)))
                    }
                }
            }
            // A named key, as long as the name fits. A named character is
            // the character, its name the other spelling.
            (Some(name), c) => {
                if name.len() + out.len + 2 <= MAX_KEY_NAME_LEN {
                    out.push(name.as_bytes());
                }
                match c.and_then(Codepoint::as_byte).filter(u8::is_ascii) {
                    Some(byte) => (
                        KeyNotation::of(&[byte]),
                        Some(KeyNotation::of(name.as_bytes())),
                    ),
                    None => (KeyNotation::of(name.as_bytes()), None),
                }
            }
        };
        out.push(b">");
        let chord = KeyChord {
            mods,
            key: chord_key,
            key_alt,
        };
        (out, chord)
    }

    /// The key a name spells, with no `<>` around it: `Esc`, `F12`,
    /// `ScrollWheelUp`, or `t_xx` for the raw code of a two-character
    /// termcap name. `None` when there is no such key. ASCII case is
    /// folded.
    ///
    /// The name ends at the first byte that is not a letter, a digit or
    /// an underscore, or at the end of `text`, so a caller may hand this
    /// the middle of a larger string -- and `Escape2` is no key. No
    /// modifiers are read: that is [`parse_key`].
    ///
    /// ```
    /// use keys::{Key, SpecialKey};
    ///
    /// assert_eq!(Key::from_name(b"pageup"), Some(SpecialKey::Pageup.into()));
    /// assert_eq!(Key::from_name(b"Return>rest"), Some(Key::CAR));
    /// assert_eq!(Key::from_name(b"t_ku"), Some(SpecialKey::Up.into()));
    /// assert_eq!(Key::from_name(b"NotAKey"), None);
    /// ```
    pub fn from_name(text: &[u8]) -> Option<Key> {
        let at = |i: usize| text.get(i).copied().unwrap_or(0);
        if at(0) == b't' && at(1) == b'_' && at(2) != 0 && at(3) != 0 {
            return Some(Key::from_termcap([at(2), at(3)]));
        }
        let len = text.iter().take_while(|&&b| is_ident(b)).count();
        tables::key_for_name(&text[..len])
    }
}

/// A character prints as itself, anything else in `<>` notation.
impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.as_char() {
            Some(c) if !c.is_control() => write!(f, "{c}"),
            _ => self.notation(ModMask::NONE).fmt(f),
        }
    }
}

/// A letter, a digit or an underscore: what a key name is made of.
fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// C's `TOUPPER_ASC`: upper-case an ASCII letter and leave everything else —
/// a byte above 0x7f included — alone.
fn to_upper_ascii(key: Key) -> Key {
    match key.as_byte() {
        Some(b) if b.is_ascii_lowercase() => Key::byte(b.to_ascii_uppercase()),
        _ => key,
    }
}

/// C's `ASCII_ISALPHA`, which tests the *unsigned* value and so says no to
/// anything outside 7-bit ASCII.
fn is_ascii_alpha(key: Key) -> bool {
    key.as_byte().is_some_and(|b| b.is_ascii_alphabetic())
}

/// Fold `modifiers` into `key` where a terminal has a code for the
/// combination: `<S-Up>` is a key of its own, not `Up` plus a shift bit.
/// The answer is the key and whatever could not be folded in.
///
/// ```
/// use keys::{ModMask, SpecialKey, simplify_key, unsimplify_key};
///
/// let held = ModMask::SHIFT | ModMask::ALT;
/// let (key, left) = simplify_key(SpecialKey::Left.into(), held);
/// assert_eq!((key, left), (SpecialKey::SLeft.into(), ModMask::ALT));
/// assert_eq!(unsimplify_key(key, left), (SpecialKey::Left.into(), held));
/// ```
pub fn simplify_key(key: Key, modifiers: ModMask) -> (Key, ModMask) {
    if !modifiers.has(ModMask::SHIFT | ModMask::CTRL) {
        return (key, modifiers);
    }
    // TAB is the one key with a shifted code but no unshifted termcap row.
    if key == Key::TAB && modifiers.has(ModMask::SHIFT) {
        return (SpecialKey::STab.into(), modifiers.without(ModMask::SHIFT));
    }
    tables::simplify(key, modifiers).unwrap_or((key, modifiers))
}

/// The inverse of [`simplify_key`]: a special key that is itself a shifted or
/// ctrl'ed code (`<S-Del>`, `<C-Left>`) becomes the plain key, with the
/// modifier it carried added to `modifiers`. Anything else comes back as is.
pub fn unsimplify_key(key: Key, modifiers: ModMask) -> (Key, ModMask) {
    if key.is_special()
        && let Some((plain, bit)) = tables::unshift(key)
    {
        return (plain, modifiers | bit);
    }
    (key, modifiers)
}

/// `<xKey>` to `<Key>`: the DEC and vt100 spellings of keys that also have an
/// ordinary termcap name.
fn handle_x_keys(key: Key) -> Key {
    let plain = match key.special() {
        Some(SpecialKey::Xup) => SpecialKey::Up,
        Some(SpecialKey::Xdown) => SpecialKey::Down,
        Some(SpecialKey::Xleft) => SpecialKey::Left,
        Some(SpecialKey::Xright) => SpecialKey::Right,
        Some(SpecialKey::Xhome | SpecialKey::Zhome) => SpecialKey::Home,
        Some(SpecialKey::Xend | SpecialKey::Zend) => SpecialKey::End,
        Some(SpecialKey::Xf1) => SpecialKey::F1,
        Some(SpecialKey::Xf2) => SpecialKey::F2,
        Some(SpecialKey::Xf3) => SpecialKey::F3,
        Some(SpecialKey::Xf4) => SpecialKey::F4,
        Some(SpecialKey::SXf1) => SpecialKey::SF1,
        Some(SpecialKey::SXf2) => SpecialKey::SF2,
        Some(SpecialKey::SXf3) => SpecialKey::SF3,
        Some(SpecialKey::SXf4) => SpecialKey::SF4,
        _ => return key,
    };
    plain.into()
}

/// The length of the character (with its composing marks) at `text[i]`,
/// zero on a NUL or at the end -- `utfc_ptr2len`'s answer for a NUL.
fn cluster_len_at(text: &[u8], i: usize) -> usize {
    match text.get(i..) {
        Some(rest @ [first, ..]) if *first != 0 => cluster_len(rest),
        _ => 0,
    }
}

/// Whether `text` opens with `prefix`, ASCII case folded.
fn starts_with_ignore_case(text: &[u8], prefix: &[u8]) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

/// Read the `<>` name `text` starts with.
///
/// `Ok(None)` when `text` does not start with a name this understands --
/// it is then text, not a key -- and `Err` when it starts with a `<Char-`
/// name whose number is missing.
///
/// A name is `<`, any modifiers each followed by `-`, then one of: a key
/// name ([`Key::from_name`]), a single character (only after a modifier:
/// `<C-x>`, `<M-é>`), or `Char-` and a number (`<Char-0x41>`). `<*` opens
/// a name as `<` does. A modifier the key has a code for is folded into it
/// ([`simplify_key`]), and a Shift on a letter becomes the capital.
///
/// The end of `text` reads as a NUL, so a name cut short is no name.
///
/// ```
/// use keys::{Key, ModMask, ParseFlags, SpecialKey, parse_key};
///
/// let found = parse_key(b"<C-S-Up>rest", ParseFlags::KEYCODE)?.unwrap();
/// assert_eq!(found.key, SpecialKey::SUp);
/// assert_eq!(found.modifiers, ModMask::CTRL);
/// assert_eq!(found.len, 8);
///
/// // Ctrl folds into a character only when asked to.
/// let kept = parse_key(b"<C-h>", ParseFlags::KEYCODE)?.unwrap();
/// assert_eq!((kept.key, kept.modifiers), (Key::ascii(b'H'), ModMask::CTRL));
/// let folded = parse_key(b"<C-h>", ParseFlags::KEYCODE | ParseFlags::SIMPLIFY)?.unwrap();
/// assert_eq!((folded.key, folded.modifiers), (Key::CTRL_H, ModMask::NONE));
/// assert!(folded.simplified);
///
/// assert_eq!(parse_key(b"<NotAKey>", ParseFlags::NONE)?, None);
/// assert!(parse_key(b"<Char-x>", ParseFlags::NONE).is_err());
/// # Ok::<(), keys::NotationError>(())
/// ```
pub fn parse_key(text: &[u8], flags: ParseFlags) -> Result<Option<ParsedKey>, NotationError> {
    let at = |i: usize| text.get(i).copied().unwrap_or(0);
    // The offset of the last byte; the walk below never steps past it.
    let Some(end) = text.len().checked_sub(1) else {
        return Ok(None);
    };
    // How many bytes past `bp` the last one is -- the C's `end - bp`, which
    // is never asked once `bp` has passed it.
    let gap = |bp: usize| end.saturating_sub(bp);
    let in_string = flags.has(ParseFlags::IN_STRING);
    let mut src = 0;
    if at(src) != b'<' {
        return Ok(None);
    }
    if at(src + 1) == b'*' {
        src += 1; // <*xxx>: do not simplify
    }

    // Find the end of the modifier list.
    let mut last_dash = src;
    let mut bp = src + 1;
    while bp <= end && (at(bp) == b'-' || is_ident(at(bp))) {
        if at(bp) == b'-' {
            last_dash = bp;
            if bp < end {
                let len = cluster_len_at(text, bp + 1);
                // Anything is accepted, as in <C-?>. In a string <C-"> and
                // <M-"> are not, because " ends the string; <M-\"> works.
                if gap(bp) > len && !(in_string && at(bp + 1) == b'"') && at(bp + len + 1) == b'>' {
                    bp += len;
                } else if gap(bp) > 2
                    && in_string
                    && at(bp + 1) == b'\\'
                    && at(bp + 2) == b'"'
                    && at(bp + 3) == b'>'
                {
                    bp += 2;
                }
            }
        }
        if gap(bp) > 3 && at(bp) == b't' && at(bp + 1) == b'_' {
            bp += 3; // skip t_xx; xx may be '-' or '>'
        } else if gap(bp) > 4 && starts_with_ignore_case(&text[bp..], b"char-") {
            let (digits, _) = char_number_at(&text[bp + 5..]);
            if digits == 0 {
                return Err(NotationError::InvalidCharNumber);
            }
            bp += digits + 5;
            break;
        }
        bp += 1;
    }

    if bp > end || at(bp) != b'>' {
        return Ok(None);
    }
    let end_of_name = bp + 1;

    // Which modifiers are given?
    let mut modifiers = ModMask::NONE;
    for &byte in &text[src + 1..last_dash.max(src + 1)] {
        if byte != b'-' {
            let Some(bit) = ModMask::from_letter(byte) else {
                return Ok(None); // illegal modifier name
            };
            modifiers |= bit;
        }
    }

    let after_dash = &text[last_dash + 1..];
    let key = if starts_with_ignore_case(after_dash, b"char-") && at(last_dash + 6).is_ascii_digit()
    {
        // <Char-123>, <Char-033> or <Char-0x33>.
        let (digits, magnitude) = char_number_at(&text[last_dash + 6..]);
        if digits == 0 {
            return Err(NotationError::InvalidCharNumber);
        }
        // Upstream's `(int)` of the number: the low 32 bits.
        let [b0, b1, b2, b3, ..] = magnitude.to_le_bytes();
        Some(Key::from_raw(i32::from_le_bytes([b0, b1, b2, b3])))
    } else {
        // A single-letter modifier, or a special key name.
        let (len, off) = if in_string && at(last_dash + 1) == b'\\' && at(last_dash + 2) == b'"' {
            // In a double-quoted string, `"` is written `\"`.
            (2, 2)
        } else {
            (cluster_len_at(text, last_dash + 1), 1)
        };
        let name = &text[last_dash + off..];
        if !modifiers.is_empty() && at(last_dash + len + 1) == b'>' {
            Some(Key::from_code(char_at(name)))
        } else if flags.has(ParseFlags::KEEP_X_KEY) {
            Key::from_name(name)
        } else {
            Key::from_name(name).map(handle_x_keys)
        }
    };

    // A name nothing knows, and the NUL that `<Char-0>` or `<C-` and a NUL
    // spell, are no key.
    let Some(mut key) = key.filter(|key| !key.is_nul()) else {
        return Ok(None);
    };
    // Only keep a modifier that no key code already includes.
    (key, modifiers) = simplify_key(key, modifiers);
    if !flags.has(ParseFlags::KEYCODE) {
        // No key code wanted: answer with the single-byte code.
        if key == SpecialKey::Bs {
            key = Key::BS;
        } else if key == SpecialKey::Del || key == SpecialKey::Kdel {
            key = Key::DEL;
        }
    }
    // A normal character with a modifier: try to make one byte of the two,
    // Alt and Meta excepted.
    let mut simplified = false;
    if !key.is_special() {
        (key, modifiers, simplified) =
            extract_modifiers(key, modifiers, flags.has(ParseFlags::SIMPLIFY));
    }
    Ok(Some(ParsedKey {
        key,
        modifiers,
        len: end_of_name,
        simplified,
    }))
}

/// [`parse_key`], then the key as bytes: the encoding of the `<>` name
/// `text` starts with, and how many bytes of `text` the name took. This is
/// what a `"\<C-x>"` escape in a string literal stands for.
///
/// ```
/// use keys::{KsBytes, ParseFlags, translate_key};
///
/// let (bytes, len) = translate_key(b"<S-F2>\"", ParseFlags::IN_STRING, KsBytes::Verbatim)?.unwrap();
/// assert_eq!(bytes.as_bytes(), b"\x80\xfd\x07");
/// assert_eq!(len, 6);
/// # Ok::<(), keys::NotationError>(())
/// ```
pub fn translate_key(
    text: &[u8],
    flags: ParseFlags,
    literal: KsBytes,
) -> Result<Option<(KeyBytes, usize)>, NotationError> {
    Ok(parse_key(text, flags)?.map(|found| (found.encode(literal), found.len)))
}

/// Fold the modifiers a single byte can carry into `key`: `Shift-a` becomes
/// `A`, `Ctrl-@` becomes `<Nul>`. Alt and Meta are never folded.
///
/// With `simplify` clear the Ctrl half is skipped, which is how a caller
/// keeps both spellings of `<C-H>`; the last answer says whether it
/// happened.
fn extract_modifiers(key: Key, modifiers: ModMask, simplify: bool) -> (Key, ModMask, bool) {
    let mut key = key;
    let mut modifiers = modifiers;
    let mut simplified = false;

    if modifiers.has(ModMask::SHIFT) && is_ascii_alpha(key) {
        key = to_upper_ascii(key);
        // <C-S-a> keeps the shift; <S-a>, <A-S-a> and <S-A> do not.
        if !modifiers.has(ModMask::CTRL) {
            modifiers -= ModMask::SHIFT;
        }
    }
    // <C-H> and <C-h> mean the same thing; always use "H".
    if modifiers.has(ModMask::CTRL) && is_ascii_alpha(key) {
        key = to_upper_ascii(key);
    }
    let ctrl_able = |key: Key| key.as_byte().is_some_and(|b| (b'?'..=b'_').contains(&b));
    if simplify && modifiers.has(ModMask::CTRL) && (ctrl_able(key) || is_ascii_alpha(key)) {
        let upper = to_upper_ascii(key).as_byte().expect("an ASCII character");
        key = Key::byte(upper ^ 0x40);
        modifiers -= ModMask::CTRL;
        if key.is_nul() {
            key = SpecialKey::Zero.into(); // <C-@> is <Nul>
        }
        simplified = true;
    }
    (key, modifiers, simplified)
}
