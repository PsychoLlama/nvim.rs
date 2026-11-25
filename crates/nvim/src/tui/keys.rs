//! Naming keys.
//!
//! What termkey hands back is a [`Key`]: a character, a symbol or a report,
//! and modifier bits. What the editor reads is text — `a`, `<C-A>`,
//! `<LeftDrag><12,4>`. Turning the first into the second is all this module
//! does; the bytes it produces go to the editor unchanged, so the spellings
//! here are the ones `:help key-notation` documents.
//!
//! termkey writes most of a key itself. What it does not know about is the
//! kitty keyboard protocol's private-use codepoints and the super/meta
//! modifiers, which is why those two are spelled out here.

#![forbid(unsafe_code)]

use crate::global_cell::GlobalCell;
use ::termkey::{Format, Key, Modifiers, MouseEvent, Sym};
use core::ffi::c_int;
use core::fmt::Write;

/// The modifiers termkey names.
const MOD_SHIFT: Modifiers = Modifiers::SHIFT;
const MOD_ALT: Modifiers = Modifiers::ALT;
const MOD_CTRL: Modifiers = Modifiers::CTRL;

/// The modifiers termkey does not name, in the same bits the kitty
/// keyboard protocol sends them.
const MOD_SUPER: Modifiers = Modifiers::from_bits(8);
const MOD_META: Modifiers = Modifiers::from_bits(32);

/// Every modifier this layer can name. A key carrying none of them is
/// ordinary text and needs no `<>` around it.
pub(super) const KEYMOD_RECOGNIZED: Modifiers = Modifiers::from_bits(
    MOD_SHIFT.bits() | MOD_ALT.bits() | MOD_CTRL.bits() | MOD_SUPER.bits() | MOD_META.bits(),
);

/// The private-use area, where the kitty keyboard protocol puts the keys
/// Unicode has no codepoint for.
const PRIVATE_USE: core::ops::RangeInclusive<c_int> = 0xe000..=0xf8ff;

/// How termkey is asked to spell a key: alt as meta, and the whole thing
/// wrapped in `<>`.
const KEY_FORMAT: Format = Format::ALTISMETA.with(Format::WRAPBRACKET);

// ------------------------------------------------------------------- buffer

/// How long a named key can get. The longest thing written here is a mouse
/// event with every modifier and a four-digit position, at forty-odd bytes.
const KEY_TEXT_MAX: usize = 64;

/// A key in the editor's notation, built up in place.
///
/// Overflowing it is a bug in this module rather than something a terminal
/// can provoke — no sequence names a key longer than [`KEY_TEXT_MAX`] — so
/// it panics rather than truncating, as the C asserted.
#[derive(Debug)]
pub(super) struct KeyText {
    buf: [u8; KEY_TEXT_MAX],
    len: usize,
}

impl KeyText {
    pub(super) fn new() -> Self {
        Self {
            buf: [0; KEY_TEXT_MAX],
            len: 0,
        }
    }

    pub(super) fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    fn push(&mut self, byte: u8) {
        assert!(self.len < KEY_TEXT_MAX, "key name too long");
        self.buf[self.len] = byte;
        self.len += 1;
    }

    fn push_str(&mut self, text: &str) {
        let end = self.len + text.len();
        assert!(end < KEY_TEXT_MAX, "key name too long");
        self.buf[self.len..end].copy_from_slice(text.as_bytes());
        self.len = end;
    }

    /// Insert `text` at `at`, shifting what follows along. This is how the
    /// modifiers termkey does not know about get in after the opening `<`
    /// of a key it has already spelled.
    fn insert_str(&mut self, at: usize, text: &str) {
        let end = self.len + text.len();
        assert!(at <= self.len, "insert past the end of a key name");
        assert!(end < KEY_TEXT_MAX, "key name too long");
        self.buf.copy_within(at..self.len, at + text.len());
        self.buf[at..at + text.len()].copy_from_slice(text.as_bytes());
        self.len = end;
    }
}

impl Write for KeyText {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        self.push_str(text);
        Ok(())
    }
}

// ---------------------------------------------------------------- modifiers

/// The modifiers termkey names, in the order the editor spells them.
fn write_modifiers(modifiers: Modifiers, text: &mut KeyText) {
    for (modifier, name) in [(MOD_SHIFT, "S-"), (MOD_ALT, "A-"), (MOD_CTRL, "C-")] {
        if modifiers.contains(modifier) {
            text.push_str(name);
        }
    }
}

/// The modifiers only the kitty keyboard protocol reports, which termkey
/// passes through as bits without naming.
fn more_modifiers(modifiers: Modifiers) -> &'static str {
    match (modifiers.contains(MOD_SUPER), modifiers.contains(MOD_META)) {
        (true, true) => "D-T-",
        (true, false) => "D-",
        (false, true) => "T-",
        (false, false) => "",
    }
}

// -------------------------------------------------------- the kitty protocol

/// The kitty keyboard protocol's private-use codepoints and what the editor
/// calls them. Sorted by codepoint: [`kitty_key_name`] searches it.
static KITTY_KEYS: [(c_int, &str); 77] = [
    (57344, "Esc"),
    (57345, "CR"),
    (57346, "Tab"),
    (57347, "BS"),
    (57348, "Insert"),
    (57349, "Del"),
    (57350, "Left"),
    (57351, "Right"),
    (57352, "Up"),
    (57353, "Down"),
    (57354, "PageUp"),
    (57355, "PageDown"),
    (57356, "Home"),
    (57357, "End"),
    (57364, "F1"),
    (57365, "F2"),
    (57366, "F3"),
    (57367, "F4"),
    (57368, "F5"),
    (57369, "F6"),
    (57370, "F7"),
    (57371, "F8"),
    (57372, "F9"),
    (57373, "F10"),
    (57374, "F11"),
    (57375, "F12"),
    (57376, "F13"),
    (57377, "F14"),
    (57378, "F15"),
    (57379, "F16"),
    (57380, "F17"),
    (57381, "F18"),
    (57382, "F19"),
    (57383, "F20"),
    (57384, "F21"),
    (57385, "F22"),
    (57386, "F23"),
    (57387, "F24"),
    (57388, "F25"),
    (57389, "F26"),
    (57390, "F27"),
    (57391, "F28"),
    (57392, "F29"),
    (57393, "F30"),
    (57394, "F31"),
    (57395, "F32"),
    (57396, "F33"),
    (57397, "F34"),
    (57398, "F35"),
    (57399, "k0"),
    (57400, "k1"),
    (57401, "k2"),
    (57402, "k3"),
    (57403, "k4"),
    (57404, "k5"),
    (57405, "k6"),
    (57406, "k7"),
    (57407, "k8"),
    (57408, "k9"),
    (57409, "kPoint"),
    (57410, "kDivide"),
    (57411, "kMultiply"),
    (57412, "kMinus"),
    (57413, "kPlus"),
    (57414, "kEnter"),
    (57415, "kEqual"),
    (57417, "kLeft"),
    (57418, "kRight"),
    (57419, "kUp"),
    (57420, "kDown"),
    (57421, "kPageUp"),
    (57422, "kPageDown"),
    (57423, "kHome"),
    (57424, "kEnd"),
    (57425, "kInsert"),
    (57426, "kDel"),
    (57427, "kOrigin"),
];

/// What the editor calls the kitty key at `codepoint`, if it is one.
fn kitty_key_name(codepoint: c_int) -> Option<&'static str> {
    KITTY_KEYS
        .binary_search_by_key(&codepoint, |&(code, _)| code)
        .ok()
        .map(|i| KITTY_KEYS[i].1)
}

/// Name a key the kitty keyboard protocol sent, if that is what this is.
///
/// Keys outside the private-use area, and codepoints in it that the protocol
/// does not define, are not this module's to name.
fn kitty_protocol(codepoint: c_int, modifiers: Modifiers) -> Option<KeyText> {
    if !PRIVATE_USE.contains(&codepoint) {
        return None;
    }
    let name = kitty_key_name(codepoint)?;
    let mut text = KeyText::new();
    text.push(b'<');
    write_modifiers(modifiers, &mut text);
    text.push_str(more_modifiers(modifiers));
    text.push_str(name);
    text.push(b'>');
    Some(text)
}

// --------------------------------------------------------------- whole keys

/// Name a key carrying no modifiers: its own UTF-8, with the one character
/// the editor cannot read literally spelled out.
///
/// Only a character key has any; another kind is named as nothing.
pub(super) fn simple_utf8(key: &Key<'_>) -> KeyText {
    let mut text = KeyText::new();
    let Key::Char {
        codepoint,
        utf8,
        modifiers,
        ..
    } = *key
    else {
        return text;
    };
    if let Some(text) = kitty_protocol(codepoint, modifiers) {
        return text;
    }
    for &byte in utf8.as_bytes() {
        match byte {
            b'<' => text.push_str("<lt>"),
            byte => text.push(byte),
        }
    }
    text
}

/// Name a key carrying modifiers, or one termkey has a name for.
pub(super) fn modified_utf8(key: &Key<'_>) -> KeyText {
    let mut text = match *key {
        Key::Sym {
            sym: Sym::Suspend, ..
        } => {
            // The editor's own suspend, rather than a key named `Suspend`.
            let mut text = KeyText::new();
            text.push_str("<C-Z>");
            text
        }
        Key::Char {
            codepoint,
            modifiers,
            ..
        } => {
            debug_assert!(!modifiers.is_empty(), "an unmodified key is not this one");
            if let Some(text) = kitty_protocol(codepoint, modifiers) {
                return text;
            }
            let mut text = spell(key);
            // termkey spells a control key in its uppercase form, so the
            // shift that tells `<C-S-A>` from `<C-A>` has to be put back.
            let shifted_control = modifiers.contains(MOD_CTRL)
                && !modifiers.contains(MOD_SHIFT)
                && (c_int::from(b'A')..=c_int::from(b'Z')).contains(&codepoint);
            if shifted_control {
                text.insert_str(1, "S-");
            }
            text
        }
        _ => spell(key),
    };
    text.insert_str(1, more_modifiers(key.modifiers()));
    text
}

/// Let termkey spell `key` itself.
fn spell(key: &Key<'_>) -> KeyText {
    let spelled = key.format(KEY_FORMAT);
    assert!(spelled.len() < KEY_TEXT_MAX, "key name too long");
    let mut text = KeyText::new();
    text.buf[..spelled.len()].copy_from_slice(&spelled);
    text.len = spelled.len();
    text
}

// -------------------------------------------------------------------- mouse

/// Which button is being held, so a drag or a release can say which one it
/// is: terminals report the button on the press and leave it out afterwards.
static LAST_PRESSED_BUTTON: GlobalCell<c_int> = GlobalCell::new(0);

/// Name a mouse event: what happened, to which button, and where.
///
/// Returns `None` for the events the editor has no notation for — anything
/// that is not a press, a drag or a release.
pub(super) fn mouse_event(key: &Key<'_>) -> Option<KeyText> {
    let Key::Mouse {
        event,
        button,
        line,
        col,
        modifiers,
    } = *key
    else {
        return None;
    };
    let mut button = c_int::from(button);
    let (row, col) = (c_int::from(line), c_int::from(col));

    // A drag or a release names no button; it is whichever one went down.
    if matches!(event, MouseEvent::Release | MouseEvent::Drag) && button == 0 {
        button = LAST_PRESSED_BUTTON.get();
    }
    if button == 0 && event != MouseEvent::Release || event == MouseEvent::Unknown {
        return None;
    }

    let mut text = KeyText::new();
    text.push(b'<');
    write_modifiers(modifiers, &mut text);
    text.push_str(match button {
        1 => "Left",
        2 => "Middle",
        3 => "Right",
        8 => "X1",
        9 => "X2",
        _ => "",
    });
    match event {
        MouseEvent::Press => match button {
            // The wheel arrives as a press of a button that cannot be held.
            4 => text.push_str("ScrollWheelUp"),
            5 => text.push_str("ScrollWheelDown"),
            6 => text.push_str("ScrollWheelLeft"),
            7 => text.push_str("ScrollWheelRight"),
            _ => {
                text.push_str("Mouse");
                LAST_PRESSED_BUTTON.set(button);
            }
        },
        MouseEvent::Drag => text.push_str("Drag"),
        MouseEvent::Release => {
            // A release with nothing held is the pointer having moved.
            text.push_str(if button != 0 { "Release" } else { "MouseMove" });
            LAST_PRESSED_BUTTON.set(0);
        }
        MouseEvent::Unknown => unreachable!("an event with no reading was turned away above"),
    }
    // The terminal counts from one, the editor from zero.
    let _ = write!(text, "><{},{}>", col - 1, row - 1);
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kitty_table_is_searchable() {
        assert!(
            KITTY_KEYS.windows(2).all(|w| w[0].0 < w[1].0),
            "the table must be sorted for the search to find anything"
        );
        assert_eq!(kitty_key_name(57344), Some("Esc"));
        assert_eq!(kitty_key_name(57427), Some("kOrigin"));
        assert_eq!(kitty_key_name(57416), None);
        assert_eq!(kitty_key_name(0), None);
    }

    #[test]
    fn text_inserts_in_the_middle() {
        let mut text = KeyText::new();
        text.push(b'<');
        text.push_str("C-A>");
        text.insert_str(1, "D-");
        assert_eq!(text.as_bytes(), b"<D-C-A>");
    }
}
