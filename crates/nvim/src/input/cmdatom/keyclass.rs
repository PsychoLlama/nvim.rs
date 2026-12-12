//! What kind of key a command was: the classification the capture routes
//! on, beside the command table's `NvFlags::MOTION`/`JUMP`.

#![forbid(unsafe_code)]

use crate::keycodes::SpecialKey;
use crate::types::Key;

crate::flag_set! {
    /// A command key's classes; [`KeyClass::NONE`] for an ordinary key.
    pub(crate) struct KeyClass: u16;

    /// Its effect is not described by its keys (`<Cmd>`, a Lua mapping, an
    /// RPC event): a command that changed nothing is invisible, and one that
    /// changed the buffer or the selection voids a pending Visual atom.
    const OPAQUE = 1;
    /// Not user input at all: an event or `<Ignore>`.
    const SYNTHETIC = 2;
    /// Reads a typed payload on a command line (`/`, `?`, `:`, `!`).
    const PAYLOAD = 4;
    /// Scrolls, moving the cursor by a viewport-dependent amount.
    const SCROLL_MOVE = 8;
    /// Scrolls the view only.
    const SCROLL_VIEW = 16;
    /// An absolute jump: never cascaded as a relative motion.
    const JUMP = 32;
    /// A motion the command table cannot mark (a multiplexed `g`/`[`/`]`/`z`
    /// entry, or a special key).
    const MOTION = 64;
    /// Ends an insert span: its effect is not a replayable insert.
    const INS_FLUSH = 128;
    /// A mouse click.
    const MOUSE = 256;
}

/// Classify the command `cmd`. `arg`/`arg2` are its argument characters,
/// for commands like `g;` or ``g`a``. Upstream's `atom_key_class`.
pub(crate) fn atom_key_class(cmd: Key, arg: Key, arg2: Key) -> KeyClass {
    if let Some(special) = cmd.special() {
        return special_key_class(special);
    }
    // `strchr` semantics: the argument is truncated to its low byte (so
    // U+016F finds `o`), and a NUL byte finds the terminator, so it is in
    // every set.
    let low_byte = arg.raw().to_le_bytes()[0];
    let in_set = |set: &[u8]| low_byte == 0 || set.contains(&low_byte);
    let Some(c) = cmd.as_byte() else {
        return KeyClass::NONE;
    };
    match c {
        b'/' | b'?' | b':' | b'!' => KeyClass::PAYLOAD,
        0x04 | 0x15 => KeyClass::SCROLL_MOVE | KeyClass::INS_FLUSH, // CTRL-D, CTRL-U
        0x06 | 0x02 => KeyClass::SCROLL_MOVE,                       // CTRL-F, CTRL-B
        0x05 | 0x19 => KeyClass::SCROLL_VIEW,                       // CTRL-E, CTRL-Y
        0x14 => KeyClass::INS_FLUSH,                                // CTRL-T
        // Multiplexed: one table entry for many commands, classified by the
        // second character rather than by the table's flags.
        b'g' => {
            if arg.is('\'') || arg.is('`') {
                // `g'x`, `` g`x ``: as `'x`, `` `x ``.
                atom_key_class(arg, arg2, Key::NUL)
            } else if in_set(b";,go") {
                KeyClass::JUMP
            } else if in_set(b"jk0^$_meEM*#") {
                KeyClass::MOTION
            } else {
                KeyClass::NONE
            }
        }
        b'[' | b']' => {
            if arg.is('C') {
                // `]C`/`[C`: to the next/previous cursor.
                KeyClass::JUMP
            } else if in_set(b"[](){}mMcsz#*/") {
                KeyClass::MOTION
            } else {
                KeyClass::NONE
            }
        }
        b'z' if arg.is('j') || arg.is('k') => KeyClass::MOTION,
        // The Visual and change marks and `'(`, `'{` are cursor-relative; the
        // others are absolute.
        b'\'' | b'`' if !arg.is_nul() && in_set(b"<>[].^(){}") => KeyClass::MOTION,
        b'\'' | b'`' => KeyClass::JUMP,
        // CTRL-G, CTRL-H, CTRL-R (`<C-R>x` reads per-cursor registers), CTRL-W.
        0x07 | 0x08 | 0x12 | 0x17 => KeyClass::INS_FLUSH,
        _ => KeyClass::NONE,
    }
}

/// [`atom_key_class`] of a special key.
fn special_key_class(key: SpecialKey) -> KeyClass {
    match key {
        SpecialKey::Event | SpecialKey::Ignore => KeyClass::OPAQUE | KeyClass::SYNTHETIC,
        SpecialKey::Command | SpecialKey::Lua => KeyClass::OPAQUE,
        SpecialKey::Down
        | SpecialKey::End
        | SpecialKey::Home
        | SpecialKey::Left
        | SpecialKey::Right
        | SpecialKey::Up => KeyClass::MOTION | KeyClass::INS_FLUSH,
        SpecialKey::Bs | SpecialKey::Del | SpecialKey::SLeft | SpecialKey::SRight => {
            KeyClass::INS_FLUSH
        }
        SpecialKey::Leftmouse
        | SpecialKey::LeftmouseNm
        | SpecialKey::Middlemouse
        | SpecialKey::Rightmouse
        | SpecialKey::X1mouse
        | SpecialKey::X2mouse => KeyClass::MOUSE,
        // The wheel.
        SpecialKey::Mousedown
        | SpecialKey::Mouseup
        | SpecialKey::Mouseleft
        | SpecialKey::Mouseright => KeyClass::SCROLL_VIEW,
        _ => KeyClass::NONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(cmd: char, arg: char) -> KeyClass {
        let key = |c: char| {
            if c == '\0' {
                Key::NUL
            } else {
                Key::from_char(c)
            }
        };
        atom_key_class(key(cmd), key(arg), Key::NUL)
    }

    #[test]
    fn multiplexed_commands_classify_by_their_second_character() {
        assert_eq!(class('g', 'j'), KeyClass::MOTION);
        assert_eq!(class('g', 'o'), KeyClass::JUMP);
        assert_eq!(class('g', 'J'), KeyClass::NONE);
        assert_eq!(class(']', 'C'), KeyClass::JUMP);
        assert_eq!(class('[', '('), KeyClass::MOTION);
        assert_eq!(class('z', 'j'), KeyClass::MOTION);
        assert_eq!(class('z', 'z'), KeyClass::NONE);
    }

    #[test]
    fn arguments_are_matched_by_their_low_byte() {
        // As upstream's `strchr(set, arg)`: U+016F is `o`, U+0100 is NUL.
        assert_eq!(class('g', '\u{16f}'), KeyClass::JUMP);
        assert_eq!(class('g', '\u{100}'), KeyClass::JUMP);
        assert_eq!(class('[', '\u{128}'), KeyClass::MOTION);
        assert_eq!(class('`', '\u{13c}'), KeyClass::MOTION);
    }

    #[test]
    fn marks_are_relative_or_absolute() {
        assert_eq!(class('`', '<'), KeyClass::MOTION);
        assert_eq!(class('\'', 'a'), KeyClass::JUMP);
        // Without its mark the command is still a jump.
        assert_eq!(class('`', '\0'), KeyClass::JUMP);
        assert_eq!(
            atom_key_class(
                Key::from_char('g'),
                Key::from_char('`'),
                Key::from_char('a')
            ),
            KeyClass::JUMP
        );
    }

    #[test]
    fn special_keys_classify_by_kind() {
        assert_eq!(
            atom_key_class(Key::from(SpecialKey::Event), Key::NUL, Key::NUL),
            KeyClass::OPAQUE | KeyClass::SYNTHETIC
        );
        assert_eq!(
            atom_key_class(Key::from(SpecialKey::Mousedown), Key::NUL, Key::NUL),
            KeyClass::SCROLL_VIEW
        );
        assert_eq!(class('/', '\0'), KeyClass::PAYLOAD);
        assert_eq!(
            atom_key_class(Key::CTRL_D, Key::NUL, Key::NUL),
            KeyClass::SCROLL_MOVE | KeyClass::INS_FLUSH
        );
    }
}
