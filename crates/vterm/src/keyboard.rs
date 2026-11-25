//! Keyboard input: turning key presses into the bytes the host expects.
//!
//! Three things decide the spelling of a key. The terminal modes DECCKM,
//! DECKPAM and LNM pick between the legacy cursor/keypad/Enter forms; whether
//! the host accepts 8-bit C1 controls picks between `CSI` and `ESC [`; and the
//! Kitty keyboard protocol's disambiguation level, when the host has pushed it
//! onto the key-encoding stack, replaces almost everything with `CSI <code>;<mod>u`.
//!
//! The four entry points are methods on [`Terminal`].
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]

use core::ops::{BitOr, BitOrAssign};

use crate::internal::KeyEncodingFlags;
use crate::output::EscapeSeq;
use crate::state::State;
use crate::vterm::Terminal;
use core::fmt::Write;

/// A key that is not a character: what [`Terminal::keyboard_key`] sends.
/// A key that types a character goes through
/// [`Terminal::keyboard_unichar`] instead.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    /// Return.
    Enter,
    /// Tab.
    Tab,
    /// Backspace, which sends DEL (0x7f).
    Backspace,
    /// Escape.
    Escape,
    /// Cursor up.
    Up,
    /// Cursor down.
    Down,
    /// Cursor left.
    Left,
    /// Cursor right.
    Right,
    /// Insert.
    Ins,
    /// Delete.
    Del,
    /// Home.
    Home,
    /// End.
    End,
    /// Page Up.
    PageUp,
    /// Page Down.
    PageDown,
    /// A function key by its number: `Function(1)` is F1. F1 to F12 have
    /// encodings; any other number sends nothing.
    Function(u8),
    /// A key of the numeric keypad.
    Keypad(Keypad),
}

/// The keys of the numeric keypad, which send their own sequences while the
/// program has the keypad in application mode (DECKPAM) and their
/// characters otherwise.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Keypad {
    /// `0`.
    Zero,
    /// `1`.
    One,
    /// `2`.
    Two,
    /// `3`.
    Three,
    /// `4`.
    Four,
    /// `5`.
    Five,
    /// `6`.
    Six,
    /// `7`.
    Seven,
    /// `8`.
    Eight,
    /// `9`.
    Nine,
    /// `*`.
    Multiply,
    /// `+`.
    Plus,
    /// `,`.
    Comma,
    /// `-`.
    Minus,
    /// `.`.
    Period,
    /// `/`.
    Divide,
    /// Enter.
    Enter,
    /// `=`.
    Equal,
}

/// The first function key's number in libvterm's numbering of the keys.
#[cfg(test)]
pub(crate) const KEY_FUNCTION_0: u32 = 256;
/// The first keypad key's.
#[cfg(test)]
pub(crate) const KEY_KP_0: u32 = 512;

#[cfg(test)]
impl Key {
    /// The key libvterm numbers `code`; `None` for 0 (no key) and for a
    /// number with no key behind it.
    pub(crate) fn from_code(code: u32) -> Option<Key> {
        const NAMED: [Key; 14] = [
            Key::Enter,
            Key::Tab,
            Key::Backspace,
            Key::Escape,
            Key::Up,
            Key::Down,
            Key::Left,
            Key::Right,
            Key::Ins,
            Key::Del,
            Key::Home,
            Key::End,
            Key::PageUp,
            Key::PageDown,
        ];
        const KEYPAD_KEYS: [Keypad; 18] = [
            Keypad::Zero,
            Keypad::One,
            Keypad::Two,
            Keypad::Three,
            Keypad::Four,
            Keypad::Five,
            Keypad::Six,
            Keypad::Seven,
            Keypad::Eight,
            Keypad::Nine,
            Keypad::Multiply,
            Keypad::Plus,
            Keypad::Comma,
            Keypad::Minus,
            Keypad::Period,
            Keypad::Divide,
            Keypad::Enter,
            Keypad::Equal,
        ];
        let at = |base: u32| usize::try_from(code - base).ok();
        match code {
            1..=14 => NAMED.get(at(1)?).copied(),
            KEY_FUNCTION_0..KEY_KP_0 => u8::try_from(code - KEY_FUNCTION_0).ok().map(Key::Function),
            KEY_KP_0.. => KEYPAD_KEYS.get(at(KEY_KP_0)?).copied().map(Key::Keypad),
            _ => None,
        }
    }
}

/// The modifier keys held with a key or a pointer event.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Modifiers(u8);

impl Modifiers {
    /// None held.
    pub const NONE: Modifiers = Modifiers(0);
    /// Shift.
    pub const SHIFT: Modifiers = Modifiers(1);
    /// Alt (Meta).
    pub const ALT: Modifiers = Modifiers(2);
    /// Control.
    pub const CTRL: Modifiers = Modifiers(4);

    /// Whether every modifier of `other` is held.
    pub const fn contains(self, other: Modifiers) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether none is held.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The modifiers as the wire numbers them: shift 1, alt 2, control 4.
    /// A report carries this plus one.
    pub(crate) const fn bits(self) -> u8 {
        self.0
    }

    /// The modifiers the wire numbers `bits`; anything above the three is
    /// dropped.
    #[cfg(test)]
    pub(crate) const fn from_bits(bits: u8) -> Modifiers {
        Modifiers(bits & 7)
    }

    /// These without `other`.
    const fn without(self, other: Modifiers) -> Modifiers {
        Modifiers(self.0 & !other.0)
    }

    /// The parameter a report carries for these.
    fn param(self) -> u32 {
        u32::from(self.0) + 1
    }
}

impl BitOr for Modifiers {
    type Output = Modifiers;
    fn bitor(self, other: Modifiers) -> Modifiers {
        Modifiers(self.0 | other.0)
    }
}

impl BitOrAssign for Modifiers {
    fn bitor_assign(&mut self, other: Modifiers) {
        self.0 |= other.0;
    }
}

/// How a special key is spelled on the wire.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KeyForm {
    /// No key at this slot.
    Absent,
    /// The literal byte in `literal`.
    Literal,
    /// Literal, except that Shift-Tab has a CSI form of its own.
    Tab,
    /// Literal, unless LNM asked for CR LF.
    Enter,
    /// `SS3 <literal>`, or the CSI form once modifiers are involved.
    Ss3,
    /// `CSI <literal>`.
    Csi,
    /// SS3 or CSI, depending on DECCKM.
    CsiCursor,
    /// `CSI <csinum> <literal>`, where `literal` is the final `~`.
    CsiNum,
    /// Literal, or the application-keypad form, depending on DECKPAM.
    Keypad,
}

#[derive(Clone, Copy, Debug)]
struct Keycode {
    form: KeyForm,
    literal: i32,
    csinum: i32,
}

impl Keycode {
    /// The byte a legacy sequence ends in: the low byte of `literal`, as
    /// the `%c` conversion upstream spelled it with keeps it.
    fn literal_byte(self) -> u8 {
        self.literal.to_le_bytes()[0]
    }
}

const fn key(form: KeyForm, literal: u8, csinum: i32) -> Keycode {
    Keycode {
        form,
        literal: literal as i32,
        csinum,
    }
}

/// The keys that are neither function nor keypad keys, indexed by [`named_index`].
const KEYCODES: [Keycode; 15] = [
    key(KeyForm::Absent, 0, 0),
    key(KeyForm::Enter, b'\r', 0),
    key(KeyForm::Tab, b'\t', 0),
    key(KeyForm::Literal, 0x7f, 0),
    key(KeyForm::Literal, 0x1b, 0),
    key(KeyForm::CsiCursor, b'A', 0),
    key(KeyForm::CsiCursor, b'B', 0),
    key(KeyForm::CsiCursor, b'D', 0),
    key(KeyForm::CsiCursor, b'C', 0),
    key(KeyForm::CsiNum, b'~', 2),
    key(KeyForm::CsiNum, b'~', 3),
    key(KeyForm::CsiCursor, b'H', 0),
    key(KeyForm::CsiCursor, b'F', 0),
    key(KeyForm::CsiNum, b'~', 5),
    key(KeyForm::CsiNum, b'~', 6),
];

/// Function keys, indexed by their number. F1-F4 keep
/// the VT100 SS3 forms; the rest are numbered, with gaps where DEC left them.
const FUNCTION_KEYCODES: [Keycode; 13] = [
    key(KeyForm::Absent, 0, 0),
    key(KeyForm::Ss3, b'P', 0),
    key(KeyForm::Ss3, b'Q', 0),
    key(KeyForm::Ss3, b'R', 0),
    key(KeyForm::Ss3, b'S', 0),
    key(KeyForm::CsiNum, b'~', 15),
    key(KeyForm::CsiNum, b'~', 17),
    key(KeyForm::CsiNum, b'~', 18),
    key(KeyForm::CsiNum, b'~', 19),
    key(KeyForm::CsiNum, b'~', 20),
    key(KeyForm::CsiNum, b'~', 21),
    key(KeyForm::CsiNum, b'~', 23),
    key(KeyForm::CsiNum, b'~', 24),
];

/// Keypad keys, indexed by [`Keypad`]: the byte the numeric
/// keypad sends, the private-use codepoint the disambiguating protocol reports
/// instead, and the final byte of the application-keypad form.
const KEYPAD: [(u8, i32, u8); 18] = [
    (b'0', 57399, b'p'),
    (b'1', 57400, b'q'),
    (b'2', 57401, b'r'),
    (b'3', 57402, b's'),
    (b'4', 57403, b't'),
    (b'5', 57404, b'u'),
    (b'6', 57405, b'v'),
    (b'7', 57406, b'w'),
    (b'8', 57407, b'x'),
    (b'9', 57408, b'y'),
    (b'*', 57411, b'j'),
    (b'+', 57413, b'k'),
    (b',', 57416, b'l'),
    (b'-', 57412, b'm'),
    (b'.', 57409, b'n'),
    (b'/', 57410, b'o'),
    (b'\n', 57414, b'M'),
    (b'=', 57415, b'X'),
];

/// Everything about the terminal's current modes that changes how a key is
/// spelled.
#[derive(Clone, Copy, Debug)]
struct KeyModes {
    /// DECCKM: cursor keys send SS3 rather than CSI.
    cursor: bool,
    /// DECKPAM: the keypad sends its application-mode codes.
    keypad: bool,
    /// LNM: Enter sends CR LF.
    newline: bool,
    /// The host accepts 8-bit C1 controls.
    ctrl8bit: bool,
    /// The Kitty keyboard protocol's disambiguation level is in effect.
    disambiguate: bool,
}

impl KeyModes {
    fn read(vt: &Terminal, state: &State) -> Self {
        KeyModes {
            cursor: state.mode.cursor,
            keypad: state.mode.keypad,
            newline: state.mode.newline,
            ctrl8bit: vt.mode.ctrl8bit,
            disambiguate: key_encoding_flags(state).disambiguate,
        }
    }
}

/// The key-encoding flags on top of the stack for the screen in use.
///
/// Each screen keeps its own stack so that a full-screen program's push is
/// undone when it switches back, and each stack always has a base entry.
fn key_encoding_flags(state: &State) -> KeyEncodingFlags {
    let stack = &state.key_encoding_stacks[state.active_buffer()];
    debug_assert!(stack.size > 0, "key-encoding stack lost its base entry");
    stack.items[usize::from(stack.size) - 1]
}

/// The keycode table entry for `key`, or `None` if it falls outside every
/// table.
fn lookup(key: Key, disambiguate: bool) -> Option<Keycode> {
    match key {
        Key::Function(number) => FUNCTION_KEYCODES.get(usize::from(number)).copied(),
        Key::Keypad(keypad) => {
            let (legacy, disambiguated, csinum) = KEYPAD[keypad as usize];
            Some(Keycode {
                form: KeyForm::Keypad,
                literal: if disambiguate {
                    disambiguated
                } else {
                    i32::from(legacy)
                },
                csinum: i32::from(csinum),
            })
        }
        named => Some(KEYCODES[named_index(named)]),
    }
}

/// Where a key that is neither a function key nor a keypad one sits in
/// [`KEYCODES`].
fn named_index(key: Key) -> usize {
    match key {
        Key::Enter => 1,
        Key::Tab => 2,
        Key::Backspace => 3,
        Key::Escape => 4,
        Key::Up => 5,
        Key::Down => 6,
        Key::Left => 7,
        Key::Right => 8,
        Key::Ins => 9,
        Key::Del => 10,
        Key::Home => 11,
        Key::End => 12,
        Key::PageUp => 13,
        Key::PageDown => 14,
        Key::Function(_) | Key::Keypad(_) => 0,
    }
}

/// `CSI <params> <literal>`, the fallback once a key carries modifiers.
fn csi_form(k: Keycode, mods: Modifiers, ctrl8bit: bool) -> EscapeSeq {
    let mut seq = EscapeSeq::csi(ctrl8bit);
    if !mods.is_empty() {
        let _ = write!(seq, "1;{}", mods.param());
    }
    seq.push(k.literal_byte());
    seq
}

/// The literal spelling: the key's own byte, prefixed with ESC for Alt, or
/// the disambiguating protocol's `CSI <code>;<mod>u`.
fn literal_form(key: Key, k: Keycode, mods: Modifiers, modes: KeyModes) -> EscapeSeq {
    // Enter, Tab and Backspace keep their legacy bytes when unmodified even
    // under the disambiguating protocol, so that a bare Return still ends a
    // line for programs that never asked for the new encoding.
    let disambiguate = modes.disambiguate
        && (!matches!(key, Key::Enter | Key::Tab | Key::Backspace) || !mods.is_empty());

    if disambiguate {
        let mut seq = EscapeSeq::csi(modes.ctrl8bit);
        let _ = write!(seq, "{};{}u", k.literal, mods.param());
        seq
    } else {
        let mut seq = EscapeSeq::new();
        if mods.contains(Modifiers::ALT) {
            seq.push(0x1b);
        }
        seq.push(k.literal_byte());
        seq
    }
}

/// Spell one special key, or `None` when there is nothing to send.
fn encode_key(key: Key, mods: Modifiers, modes: KeyModes) -> Option<EscapeSeq> {
    let mut k = lookup(key, modes.disambiguate)?;

    // Resolve the mode-dependent forms down to Literal, Csi or Ss3.
    let form = match k.form {
        KeyForm::Absent => return None,
        KeyForm::Tab if !modes.disambiguate && mods.contains(Modifiers::SHIFT) => {
            // Shift-Tab is CSI Z, which takes its modifiers in the leading
            // parameter rather than the usual trailing one.
            let mut seq = EscapeSeq::csi(modes.ctrl8bit);
            if mods != Modifiers::SHIFT {
                let _ = write!(seq, "1;{}", mods.param());
            }
            seq.push(b'Z');
            return Some(seq);
        }
        KeyForm::Enter if modes.newline => {
            let mut seq = EscapeSeq::new();
            seq.extend(b"\r\n");
            return Some(seq);
        }
        KeyForm::CsiNum => {
            let mut seq = EscapeSeq::csi(modes.ctrl8bit);
            if mods.is_empty() {
                let _ = write!(seq, "{}", k.csinum);
            } else {
                let _ = write!(seq, "{};{}", k.csinum, mods.param());
            }
            seq.push(k.literal_byte());
            return Some(seq);
        }
        KeyForm::Tab | KeyForm::Enter | KeyForm::Literal => KeyForm::Literal,
        KeyForm::Ss3 => KeyForm::Ss3,
        KeyForm::Csi => KeyForm::Csi,
        KeyForm::CsiCursor if modes.cursor => KeyForm::Ss3,
        KeyForm::CsiCursor => KeyForm::Csi,
        KeyForm::Keypad if modes.keypad => {
            k.literal = k.csinum;
            KeyForm::Ss3
        }
        KeyForm::Keypad => KeyForm::Literal,
    };

    Some(match form {
        // SS3 has no room for parameters, so a modified key falls back to CSI.
        KeyForm::Ss3 if mods.is_empty() => {
            let mut seq = EscapeSeq::ss3(modes.ctrl8bit);
            seq.push(k.literal_byte());
            seq
        }
        KeyForm::Ss3 | KeyForm::Csi => csi_form(k, mods, modes.ctrl8bit),
        _ => literal_form(key, k, mods, modes),
    })
}

/// The byte Ctrl+`c` sends, for the digits and punctuation the DEC keyboard
/// gave control codes to.
fn ctrl_fold(c: u32) -> u32 {
    match c {
        // Ctrl-Space and Ctrl-2 are both NUL.
        0x20 | 0x32 => 0,
        // Ctrl-3 through Ctrl-7 walk ESC, FS, GS, RS, US.
        0x33..=0x37 => 0x1b + c - 0x33,
        // Ctrl-8 is DEL, Ctrl-/ is US.
        0x38 => 0x7f,
        0x2f => 0x1f,
        // Everything from '@' up loses its top two bits, the usual rule.
        0x40..=0x7f => c & 0x1f,
        _ => c,
    }
}

/// Spell one ordinary character keypress.
fn encode_unichar(c: u32, mods: Modifiers, modes: KeyModes) -> Option<EscapeSeq> {
    // A character with no modifier beyond Shift is already the character the
    // host wants. Space is the exception: Shift-Space has to stay
    // distinguishable from Ctrl-Space, which is NUL.
    let passthru = if c == u32::from(b' ') {
        mods.is_empty()
    } else {
        mods.without(Modifiers::SHIFT).is_empty()
    };
    if passthru {
        let mut seq = EscapeSeq::new();
        seq.push_utf8(c.cast_signed());
        return Some(seq);
    }

    let mut c = c;
    let mut mods = mods;
    if modes.disambiguate {
        if (u32::from(b'A')..=u32::from(b'Z')).contains(&c) {
            // CSI-u reports the unshifted key plus an explicit Shift.
            c += u32::from(b'a' - b'A');
            mods |= Modifiers::SHIFT;
        }
        let mut seq = EscapeSeq::csi(modes.ctrl8bit);
        let _ = write!(seq, "{};{}u", c, mods.param());
        return Some(seq);
    }

    if mods.contains(Modifiers::CTRL) {
        c = ctrl_fold(c);
    }
    // The legacy encoding has one byte for the character, so anything above
    // U+00FF is truncated exactly as the `%c` conversion used to truncate it.
    let mut seq = EscapeSeq::new();
    if mods.contains(Modifiers::ALT) {
        seq.push(0x1b);
    }
    seq.push(c.to_le_bytes()[0]);
    Some(seq)
}

/// The bracketed-paste brackets, sent only when the host turned the mode on.
fn paste_marker(state: &State, ctrl8bit: bool, body: &[u8]) -> Option<EscapeSeq> {
    if !state.mode.bracketpaste {
        return None;
    }
    let mut seq = EscapeSeq::csi(ctrl8bit);
    seq.extend(body);
    Some(seq)
}

impl Terminal {
    /// The modes that decide how a key is spelled; `None` before the
    /// terminal has a state machine, when nothing is sent.
    fn key_modes(&self) -> Option<KeyModes> {
        let state = self.inner.state.as_deref()?;
        Some(KeyModes::read(self, state))
    }

    /// Sends the character `c`, with modifiers.
    pub fn keyboard_unichar(&mut self, c: u32, mods: Modifiers) {
        let Some(modes) = self.key_modes() else {
            return;
        };
        self.send(encode_unichar(c, mods, modes));
    }

    /// Sends the special key `key`, with modifiers.
    pub fn keyboard_key(&mut self, key: Key, mods: Modifiers) {
        let Some(modes) = self.key_modes() else {
            return;
        };
        self.send(encode_key(key, mods, modes));
    }

    /// Writes one bracketed-paste marker back to the host.
    fn push_paste_marker(&mut self, body: &[u8]) {
        let ctrl8bit = self.mode.ctrl8bit;
        let Some(state) = self.inner.state.as_deref() else {
            return;
        };
        let report = paste_marker(state, ctrl8bit, body);
        self.send(report);
    }

    /// Opens a bracketed paste, if the host asked for them.
    pub fn keyboard_start_paste(&mut self) {
        self.push_paste_marker(b"200~");
    }

    /// Closes a bracketed paste, if the host asked for them.
    pub fn keyboard_end_paste(&mut self) {
        self.push_paste_marker(b"201~");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEGACY: KeyModes = KeyModes {
        cursor: false,
        keypad: false,
        newline: false,
        ctrl8bit: false,
        disambiguate: false,
    };

    fn key_bytes(key: Key, mods: Modifiers, modes: KeyModes) -> Vec<u8> {
        encode_key(key, mods, modes)
            .and_then(|seq| seq.finish().map(<[u8]>::to_vec))
            .unwrap_or_default()
    }

    fn char_bytes(c: u32, mods: Modifiers, modes: KeyModes) -> Vec<u8> {
        encode_unichar(c, mods, modes)
            .and_then(|seq| seq.finish().map(<[u8]>::to_vec))
            .unwrap_or_default()
    }

    #[test]
    fn unknown_keys_send_nothing() {
        // The gap between the named keys and the function keys.
        assert_eq!(Key::from_code(0), None);
        assert_eq!(Key::from_code(15), None);
        assert_eq!(Key::from_code(255), None);
        assert_eq!(Key::from_code(KEY_KP_0 + 18), None);
        assert_eq!(Key::from_code(u32::MAX), None);
        assert_eq!(Key::from_code(14), Some(Key::PageDown));
        assert_eq!(Key::from_code(KEY_FUNCTION_0 + 5), Some(Key::Function(5)));
        assert_eq!(
            Key::from_code(KEY_KP_0 + 17),
            Some(Key::Keypad(Keypad::Equal))
        );
        // The function-key table's base is a placeholder, and it ends at F12.
        assert!(encode_key(Key::Function(0), Modifiers::NONE, LEGACY).is_none());
        assert!(encode_key(Key::Function(13), Modifiers::NONE, LEGACY).is_none());
        assert!(encode_key(Key::Function(255), Modifiers::NONE, LEGACY).is_none());
    }

    #[test]
    fn cursor_keys_follow_deccjm() {
        let app = KeyModes {
            cursor: true,
            ..LEGACY
        };
        assert_eq!(key_bytes(Key::Up, Modifiers::NONE, LEGACY), b"\x1b[A");
        assert_eq!(key_bytes(Key::Up, Modifiers::NONE, app), b"\x1bOA");
        // Modifiers have no room in SS3, so both modes fall back to CSI.
        assert_eq!(key_bytes(Key::Up, Modifiers::SHIFT, app), b"\x1b[1;2A");
        assert_eq!(key_bytes(Key::Up, Modifiers::CTRL, LEGACY), b"\x1b[1;5A");
    }

    #[test]
    fn numbered_keys_carry_their_modifier_after_the_number() {
        // Insert, Delete, PageUp, PageDown.
        assert_eq!(key_bytes(Key::Ins, Modifiers::NONE, LEGACY), b"\x1b[2~");
        assert_eq!(key_bytes(Key::Del, Modifiers::SHIFT, LEGACY), b"\x1b[3;2~");
        assert_eq!(key_bytes(Key::PageUp, Modifiers::NONE, LEGACY), b"\x1b[5~");
        // F1 is SS3, F5 is numbered.
        assert_eq!(
            key_bytes(Key::Function(1), Modifiers::NONE, LEGACY),
            b"\x1bOP"
        );
        assert_eq!(
            key_bytes(Key::Function(5), Modifiers::NONE, LEGACY),
            b"\x1b[15~"
        );
    }

    #[test]
    fn shift_tab_has_its_own_final_byte() {
        assert_eq!(key_bytes(Key::Tab, Modifiers::NONE, LEGACY), b"\t");
        assert_eq!(key_bytes(Key::Tab, Modifiers::SHIFT, LEGACY), b"\x1b[Z");
        assert_eq!(
            key_bytes(Key::Tab, Modifiers::SHIFT | Modifiers::ALT, LEGACY),
            b"\x1b[1;4Z"
        );
        // Alt alone still takes the literal path.
        assert_eq!(key_bytes(Key::Tab, Modifiers::ALT, LEGACY), b"\x1b\t");
    }

    #[test]
    fn enter_follows_lnm() {
        assert_eq!(key_bytes(Key::Enter, Modifiers::NONE, LEGACY), b"\r");
        let lnm = KeyModes {
            newline: true,
            ..LEGACY
        };
        assert_eq!(key_bytes(Key::Enter, Modifiers::NONE, lnm), b"\r\n");
    }

    #[test]
    fn the_keypad_switches_between_digits_and_application_codes() {
        assert_eq!(
            key_bytes(Key::Keypad(Keypad::Zero), Modifiers::NONE, LEGACY),
            b"0"
        );
        let app = KeyModes {
            keypad: true,
            ..LEGACY
        };
        assert_eq!(
            key_bytes(Key::Keypad(Keypad::Zero), Modifiers::NONE, app),
            b"\x1bOp"
        );
        assert_eq!(
            key_bytes(Key::Keypad(Keypad::Zero), Modifiers::SHIFT, app),
            b"\x1b[1;2p"
        );
    }

    #[test]
    fn disambiguation_reports_keypad_codepoints() {
        let csiu = KeyModes {
            disambiguate: true,
            ..LEGACY
        };
        assert_eq!(
            key_bytes(Key::Keypad(Keypad::Zero), Modifiers::NONE, csiu),
            b"\x1b[57399;1u"
        );
        // With DECKPAM the application code still wins over the codepoint.
        let both = KeyModes {
            keypad: true,
            ..csiu
        };
        assert_eq!(
            key_bytes(Key::Keypad(Keypad::Zero), Modifiers::NONE, both),
            b"\x1bOp"
        );
    }

    #[test]
    fn disambiguation_leaves_the_three_legacy_keys_alone_when_unmodified() {
        let csiu = KeyModes {
            disambiguate: true,
            ..LEGACY
        };
        assert_eq!(key_bytes(Key::Enter, Modifiers::NONE, csiu), b"\r");
        assert_eq!(key_bytes(Key::Tab, Modifiers::NONE, csiu), b"\t");
        assert_eq!(key_bytes(Key::Backspace, Modifiers::NONE, csiu), b"\x7f");
        assert_eq!(key_bytes(Key::Enter, Modifiers::CTRL, csiu), b"\x1b[13;5u");
        // Escape has no such exemption.
        assert_eq!(key_bytes(Key::Escape, Modifiers::NONE, csiu), b"\x1b[27;1u");
    }

    #[test]
    fn eight_bit_hosts_get_bare_c1_controls() {
        let c1 = KeyModes {
            ctrl8bit: true,
            ..LEGACY
        };
        assert_eq!(key_bytes(Key::Up, Modifiers::NONE, c1), b"\x9bA");
        assert_eq!(key_bytes(Key::Ins, Modifiers::NONE, c1), b"\x9b2~");
        let app = KeyModes { cursor: true, ..c1 };
        assert_eq!(key_bytes(Key::Up, Modifiers::NONE, app), b"\x8fA");
    }

    #[test]
    fn characters_pass_through_unless_they_carry_a_modifier() {
        assert_eq!(char_bytes(u32::from(b'a'), Modifiers::NONE, LEGACY), b"a");
        assert_eq!(char_bytes(u32::from(b'A'), Modifiers::SHIFT, LEGACY), b"A");
        assert_eq!(char_bytes(0x20ac, Modifiers::NONE, LEGACY), "€".as_bytes());
        assert_eq!(char_bytes(u32::from(b' '), Modifiers::NONE, LEGACY), b" ");
        // Space is the one character whose Shift form is not a pass-through,
        // so that Ctrl-Space can reach the folding path below and become NUL.
        // It still ends up as a plain space.
        assert_eq!(char_bytes(u32::from(b' '), Modifiers::SHIFT, LEGACY), b" ");
    }

    #[test]
    fn control_folds_the_dec_keyboard_way() {
        let ctrl = |c: u8| char_bytes(u32::from(c), Modifiers::CTRL, LEGACY);
        assert_eq!(ctrl(b'a'), b"\x01");
        assert_eq!(ctrl(b'A'), b"\x01");
        assert_eq!(ctrl(b'2'), b"\0");
        assert_eq!(ctrl(b' '), b"\0");
        assert_eq!(ctrl(b'3'), b"\x1b");
        assert_eq!(ctrl(b'7'), b"\x1f");
        assert_eq!(ctrl(b'8'), b"\x7f");
        assert_eq!(ctrl(b'/'), b"\x1f");
        // A digit with no control code of its own is sent unchanged.
        assert_eq!(ctrl(b'1'), b"1");
    }

    #[test]
    fn alt_prefixes_escape() {
        assert_eq!(
            char_bytes(u32::from(b'a'), Modifiers::ALT, LEGACY),
            b"\x1ba"
        );
        assert_eq!(
            char_bytes(u32::from(b'a'), Modifiers::ALT | Modifiers::CTRL, LEGACY),
            b"\x1b\x01"
        );
    }

    #[test]
    fn disambiguation_reports_shift_explicitly() {
        let csiu = KeyModes {
            disambiguate: true,
            ..LEGACY
        };
        // An uppercase letter is reported as its key plus an explicit Shift.
        assert_eq!(
            char_bytes(u32::from(b'A'), Modifiers::CTRL, csiu),
            b"\x1b[97;6u"
        );
        assert_eq!(
            char_bytes(u32::from(b'a'), Modifiers::CTRL, csiu),
            b"\x1b[97;5u"
        );
        // Characters carrying nothing but Shift still pass through untouched,
        // so the protocol never sees them.
        assert_eq!(char_bytes(u32::from(b'a'), Modifiers::NONE, csiu), b"a");
        assert_eq!(char_bytes(u32::from(b'A'), Modifiers::SHIFT, csiu), b"A");
    }
}
