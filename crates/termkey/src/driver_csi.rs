//! libtermkey's CSI driver: the escape sequences every terminal shares, as
//! opposed to the ones its terminfo description names.
//!
//! It handles control sequences (`CSI ... final`), single-shift-three
//! (`SS3 x`), and the control strings — DCS, OSC and APC — whose payload the
//! key that reports one borrows from the reader.
//!
//! Ported from libtermkey, Copyright (c) 2007-2011 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libtermkey-LICENSE.txt.

#![forbid(unsafe_code)]

use crate::csi::{self, CSI_MAX_PARAMS, CsiSeq};
use crate::flags::Flags;
use crate::key::{EventKind, Modifiers, Utf8};
use crate::keytables::{CSI_FUNCS, CSI_SS3, SS3, SS3_KEYPAD_ALT, slot};
use crate::raw::{Body, Peek, RawKey};
use crate::reader::Reader;
use crate::report::{self, Mode, Mouse, Position};

/// Parameters resolved against the input buffer. A `None` entry is an omitted
/// parameter, which reads as -1.
type Params<'a> = [Option<&'a [u8]>; CSI_MAX_PARAMS];

// Sequence introducers and terminators, in both their seven-bit (an escape
// then a character) and eight-bit (a single C1 byte) spellings.
pub(crate) const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
const SS3_7BIT: u8 = b'O';
const CSI_7BIT: u8 = b'[';
const DCS_7BIT: u8 = b'P';
const OSC_7BIT: u8 = b']';
const APC_7BIT: u8 = b'_';
const SS3_8BIT: u8 = 0x8f;
const DCS_8BIT: u8 = 0x90;
const CSI_8BIT: u8 = 0x9b;
const STRING_TERMINATOR_8BIT: u8 = 0x9c;
const OSC_8BIT: u8 = 0x9d;

/// The byte that ends a sequence, out of its packed command.
fn final_byte(command: u32) -> u8 {
    command.to_le_bytes()[0]
}

/// Read a parameter's modifier field: terminals send the modifier mask plus
/// one, and may append the key event as a sub-parameter.
///
/// `None` means the sequence should be rejected because it named an event
/// this crate does not know.
fn modifiers_and_event(key: &mut RawKey, param: Option<&[u8]>) -> Option<()> {
    let Some(bytes) = param else {
        key.modifiers = 0;
        return Some(());
    };
    let (value, subparam) = csi::param_groups(Some(bytes));
    if let Some(subparam) = subparam {
        key.event = csi::parse_key_event(subparam);
        if key.event == EventKind::Unknown {
            return None;
        }
    }
    // A parameter can be driven to the bottom of the range (see
    // `csi::param_groups`), where upstream's subtraction is undefined.
    key.modifiers = value.wrapping_sub(1);
    Some(())
}

/// `CSI ... A` and the SS3 commands that share their final bytes.
///
/// A private-use introducer or intermediate byte disqualifies the sequence:
/// upstream indexed its table with the *whole* packed command, so `CSI < A`
/// read thousands of entries past the end of a 64-entry array. Reporting it as
/// an unknown CSI is what the consumer already does with every other sequence
/// this driver does not claim.
fn handle_csi_ss3(key: &mut RawKey, command: u32, params: &Params) -> Option<()> {
    let final_byte = u8::try_from(command).ok()?;
    modifiers_and_event(key, params[1])?;
    let info = CSI_SS3[slot(final_byte)]?;
    info.apply(key);
    Some(())
}

/// `CSI N ~`, the numbered keys.
fn handle_csi_func(
    reader: &Reader,
    key: &mut RawKey,
    nparams: usize,
    params: &Params,
) -> Option<()> {
    if nparams == 0 {
        return None;
    }
    modifiers_and_event(key, params[1])?;
    let number = csi::param_groups(params[0]).0;
    if number == 27 && params[2].is_some() {
        // `CSI 27 ; mod ; codepoint ~` names a plain character with modifiers.
        let modifiers = key.modifiers;
        reader.emit_codepoint(csi::param_groups(params[2]).0, key);
        key.modifiers |= modifiers;
        return Some(());
    }
    let info = usize::try_from(number)
        .ok()
        .and_then(|number| CSI_FUNCS.get(number).copied().flatten())?;
    info.apply(key);
    Some(())
}

/// `CSI codepoint ; mod u`, the unambiguous encoding for any key.
fn handle_csi_u(reader: &Reader, key: &mut RawKey, command: u32, params: &Params) -> Option<()> {
    // Upstream matched the whole packed command, so a private-use introducer
    // takes the sequence out of this encoding entirely.
    if command != u32::from(b'u') {
        return None;
    }
    modifiers_and_event(key, params[1])?;
    let modifiers = key.modifiers;
    reader.emit_codepoint(csi::param_groups(params[0]).0, key);
    key.modifiers |= modifiers;
    Some(())
}

/// Mouse reports: `CSI Cb ; Cx ; Cy M` (rxvt) and `CSI < Cb ; Cx ; Cy M/m`
/// (SGR). The X10 form, whose payload is three raw bytes rather than decimal
/// parameters, is decoded by `Reader::peek_mouse` instead.
fn handle_csi_mouse(key: &mut RawKey, command: u32, nparams: usize, params: &Params) -> Option<()> {
    let final_byte = final_byte(command);
    // Everything above the final byte, so an intermediate byte disqualifies the
    // sequence just as an unrecognised introducer does.
    let introducer = command >> 8;
    if final_byte != b'M' && final_byte != b'm' {
        return None;
    }
    if nparams < 3 {
        return None;
    }
    if introducer != 0 && introducer != u32::from(b'<') {
        return None;
    }
    // Bits 2-4 of the button code are the modifiers; lift them out of it.
    let (code, modifiers) = Mouse::split_code(report::low_byte(csi::param_groups(params[0]).0));
    key.body = Body::Mouse(Mouse {
        code,
        position: Position::new(
            csi::param_groups(params[1]).0,
            csi::param_groups(params[2]).0,
        ),
        sgr_release: introducer == u32::from(b'<') && final_byte == b'm',
    });
    key.modifiers = modifiers;
    Some(())
}

/// `CSI ? line ; col R`, the cursor position report. A plain `CSI R` is much
/// more likely to be F3, so it falls through to the final-byte tables.
fn handle_csi_position(
    key: &mut RawKey,
    command: u32,
    nparams: usize,
    params: &Params,
) -> Option<()> {
    if command != u32::from(b'?') << 8 | u32::from(b'R') {
        return handle_csi_ss3(key, command, params);
    }
    if nparams < 2 {
        return None;
    }
    key.body = Body::Position(Position::new(
        csi::param_groups(params[1]).0,
        csi::param_groups(params[0]).0,
    ));
    Some(())
}

/// `CSI [?] mode ; value $ y`, the DECRPM mode report.
fn handle_csi_mode(key: &mut RawKey, command: u32, nparams: usize, params: &Params) -> Option<()> {
    let initial = command.to_le_bytes()[1];
    if command >> 16 != u32::from(b'$') || final_byte(command) != b'y' {
        return None;
    }
    if initial != 0 && initial != b'?' {
        return None;
    }
    if nparams < 2 {
        return None;
    }
    key.body = Body::Mode(Mode::new(
        initial,
        csi::param_groups(params[0]).0,
        csi::param_groups(params[1]).0,
    ));
    Some(())
}

fn peek_csi(reader: &mut Reader, intro_len: usize, key: &mut RawKey, force: bool) -> Peek {
    let bytes = reader.buffered();
    let Some(seq) = csi::parse(bytes, intro_len) else {
        if !force {
            return Peek::Again;
        }
        // Out of patience: the introducer was just Alt-[ after all.
        reader.emit_codepoint(i32::from(CSI_7BIT), key);
        key.modifiers |= Modifiers::ALT.bits();
        return Peek::Key(intro_len);
    };
    // `CSI M` with fewer than three parameters is the X10 mouse protocol, whose
    // three payload bytes follow the sequence rather than sitting inside it.
    if seq.command == u32::from(b'M') && seq.nparams < 3 {
        // Decode with the buffer advanced past the sequence, then put it
        // back and fold those bytes into the count.
        reader.start += seq.len;
        reader.count -= seq.len;
        let found = reader.peek_mouse(key);
        reader.start -= seq.len;
        reader.count += seq.len;
        return match found {
            Peek::Key(len) => Peek::Key(len + seq.len),
            other => other,
        };
    }

    let mut params: Params = [None; CSI_MAX_PARAMS];
    for (slot, param) in params.iter_mut().zip(seq.params.iter()) {
        *slot = param.map(|(start, end)| &bytes[start..end]);
    }
    if dispatch(reader, key, &seq, &params).is_some() {
        return Peek::Key(seq.len);
    }
    // Nothing here recognises it. Report it whole, consuming only the
    // introducer, and leave the rest at the head of the buffer for the key
    // to borrow until the next read discards it.
    key.body = Body::UnknownCsi;
    key.modifiers = 0;
    reader.hightide = seq.len - intro_len;
    Peek::Key(intro_len)
}

/// Pick the handler for a sequence's final byte. A handler that claims the
/// sequence has made `key` the key it names; `None` is "not mine".
///
/// Upstream kept a 64-slot table of function pointers filled at start-up. The
/// entries were fixed, and `R` was deliberately overwritten after the
/// final-byte tables had claimed it — which is why the position handler falls
/// back to them.
fn dispatch(reader: &Reader, key: &mut RawKey, seq: &CsiSeq, params: &Params) -> Option<()> {
    match final_byte(seq.command) {
        b'u' => handle_csi_u(reader, key, seq.command, params),
        b'M' | b'm' => handle_csi_mouse(key, seq.command, seq.nparams, params),
        b'R' => handle_csi_position(key, seq.command, seq.nparams, params),
        b'y' => handle_csi_mode(key, seq.command, seq.nparams, params),
        b'~' => handle_csi_func(reader, key, seq.nparams, params),
        // `csi::parse` only ever stops on a byte in the final-byte range, so
        // the index is in bounds.
        final_byte if CSI_SS3[slot(final_byte)].is_some() => {
            handle_csi_ss3(key, seq.command, params)
        }
        _ => None,
    }
}

fn peek_ss3(reader: &Reader, intro_len: usize, key: &mut RawKey, force: bool) -> Peek {
    let bytes = reader.buffered();
    if bytes.len() < intro_len + 1 {
        if !force {
            return Peek::Again;
        }
        // Out of patience: the introducer was just Alt-O after all.
        let len = bytes.len();
        reader.emit_codepoint(i32::from(SS3_7BIT), key);
        key.modifiers |= Modifiers::ALT.bits();
        return Peek::Key(len);
    }
    let command = bytes[intro_len];
    if !(0x40..0x80).contains(&command) {
        return Peek::None;
    }
    let slot = slot(command);
    let info = match CSI_SS3[slot] {
        Some(info) => info,
        None => {
            if reader.flags().contains(Flags::CONVERTKP) && SS3_KEYPAD_ALT[slot] != 0 {
                // The consumer wants keypad keys as the characters they
                // stand for.
                let plain = SS3_KEYPAD_ALT[slot];
                key.set_char(i32::from(plain), Utf8::from_byte(plain));
                return Peek::Key(intro_len + 1);
            }
            match SS3[slot] {
                Some(info) => info,
                None => return Peek::None,
            }
        }
    };
    key.body = info.body();
    key.modifiers = info.modifier_set;
    Peek::Key(intro_len + 1)
}

/// A control string — DCS, OSC or APC — whose payload runs to a BEL or a string
/// terminator. The payload is kept aside in the reader for the key to borrow.
fn peek_control_string(reader: &mut Reader, intro_len: usize, key: &mut RawKey) -> Peek {
    let bytes = reader.buffered();
    let Some(end) = (intro_len..bytes.len()).find(|&i| {
        bytes[i] == BEL
            || bytes[i] == STRING_TERMINATOR_8BIT
            || (bytes[i] == ESC && bytes.get(i + 1) == Some(&b'\\'))
    }) else {
        return Peek::Again;
    };
    // A two-byte `ESC \` terminator takes one more byte than a one-byte one.
    let len = end + 1 + usize::from(bytes[end] == ESC);

    // The introducer's low five bits distinguish the three string kinds, in
    // both their seven- and eight-bit spellings.
    key.body = match bytes[intro_len - 1] & 0x1f {
        0x10 => Body::Dcs,
        0x1d => Body::Osc,
        0x1f => Body::Apc,
        other => unreachable!("control string introducer {other:#x}"),
    };
    let payload = bytes[intro_len..end].to_vec();
    reader.saved_string = payload;
    key.modifiers = 0;
    Peek::Key(len)
}

pub(crate) fn peek_key(reader: &mut Reader, key: &mut RawKey, force: bool) -> Peek {
    if reader.count == 0 {
        return Peek::None;
    }
    let bytes = reader.buffered();
    match bytes[0] {
        ESC => match bytes.get(1) {
            // Not enough to tell yet. Upstream reports NONE rather than AGAIN
            // and leaves the waiting to `Reader::peek_simple`, which handles a
            // lone escape as Alt-<next key>.
            None => Peek::None,
            Some(&SS3_7BIT) => peek_ss3(reader, 2, key, force),
            Some(&CSI_7BIT) => peek_csi(reader, 2, key, force),
            Some(&DCS_7BIT | &OSC_7BIT | &APC_7BIT) => peek_control_string(reader, 2, key),
            _ => Peek::None,
        },
        SS3_8BIT => peek_ss3(reader, 1, key, force),
        CSI_8BIT => peek_csi(reader, 1, key, force),
        DCS_8BIT | OSC_8BIT => peek_control_string(reader, 1, key),
        _ => Peek::None,
    }
}

#[cfg(test)]
mod tests {
    use crate::{EventKind, Flags, Key, Modifiers, MouseEvent, Read, Reader, Sym};

    /// Push `bytes` into a fresh reader and look at the first key out.
    fn first<T>(flags: Flags, bytes: &[u8], look: impl FnOnce(Key<'_>) -> T) -> T {
        let mut reader = Reader::new(flags);
        assert_eq!(reader.push_bytes(bytes), bytes.len());
        match reader.read() {
            Read::Key(key) => look(key),
            other => panic!("no key from {bytes:?}: {other:?}"),
        }
    }

    #[test]
    fn the_keypad_reads_as_keys_or_as_characters() {
        first(Flags::NONE, b"\x1bOp", |key| {
            assert!(matches!(key, Key::Sym { sym: Sym::Kp0, .. }));
        });
        first(Flags::CONVERTKP, b"\x1bOp", |key| {
            assert_eq!(key.as_char(), Some('0'));
        });
        // Keypad Enter has no character to be.
        first(Flags::CONVERTKP, b"\x8fM", |key| {
            assert!(matches!(
                key,
                Key::Sym {
                    sym: Sym::KpEnter,
                    ..
                }
            ));
        });
    }

    #[test]
    fn numbered_keys_carry_modifiers_and_events() {
        first(Flags::NONE, b"\x1b[5;6~", |key| {
            assert!(matches!(
                key,
                Key::Sym {
                    sym: Sym::PageUp,
                    ..
                }
            ));
            assert_eq!(key.modifiers(), Modifiers::CTRL | Modifiers::SHIFT);
            assert_eq!(key.event(), EventKind::Press);
        });
        first(Flags::NONE, b"\x1b[15;1:2~", |key| {
            assert!(matches!(key, Key::Function { number: 5, .. }));
            assert_eq!(key.event(), EventKind::Repeat);
        });
        // Shift-Tab's sequence says shift itself.
        first(Flags::NONE, b"\x1b[Z", |key| {
            assert!(matches!(key, Key::Sym { sym: Sym::Tab, .. }));
            assert_eq!(key.modifiers(), Modifiers::SHIFT);
        });
        // modifyOtherKeys: a character by number.
        first(Flags::NONE, b"\x1b[27;5;97~", |key| {
            assert_eq!(key.as_char(), Some('a'));
            assert_eq!(key.modifiers(), Modifiers::CTRL);
        });
    }

    #[test]
    fn a_key_sequence_that_names_no_key_is_an_unknown_sequence() {
        // An event number nothing defines.
        first(Flags::NONE, b"\x1b[97;1:9u", |key| {
            let Key::UnknownCsi(csi) = key else {
                panic!("not a key: {key:?}");
            };
            assert_eq!(csi.final_byte(), b'u');
            assert_eq!(csi.event(), EventKind::Unknown);
            assert_eq!(key.event(), EventKind::Unknown);
            assert_eq!(csi.values().collect::<Vec<_>>(), [97, 1]);
        });
        // A numbered key off the table, and a private-use marker on a key.
        first(Flags::NONE, b"\x1b[9~", |key| {
            assert!(matches!(key, Key::UnknownCsi(_)));
        });
        first(Flags::NONE, b"\x1b[<A", |key| {
            let Key::UnknownCsi(csi) = key else {
                panic!("not a key: {key:?}");
            };
            assert_eq!((csi.initial(), csi.final_byte()), (b'<', b'A'));
        });
        // The answer to the kitty keyboard query.
        first(Flags::NONE, b"\x1b[?1u", |key| {
            let Key::UnknownCsi(csi) = key else {
                panic!("not a key: {key:?}");
            };
            assert_eq!((csi.initial(), csi.final_byte()), (b'?', b'u'));
            assert_eq!(csi.values().collect::<Vec<_>>(), [1]);
        });
    }

    #[test]
    fn an_unknown_sequence_is_gone_by_the_next_read() {
        let mut reader = Reader::new(Flags::NONE);
        reader.push_bytes(b"\x1b[5;25vx");
        assert!(matches!(reader.read(), Read::Key(Key::UnknownCsi(_))));
        let Read::Key(key) = reader.read() else {
            panic!("the character after the sequence");
        };
        assert_eq!(key.as_char(), Some('x'));
        assert_eq!(reader.read(), Read::None);
    }

    #[test]
    fn a_mouse_report_with_an_omitted_coordinate_keeps_upstream_s_reading() {
        first(Flags::NONE, b"\x1b[<0;;5M", |key| {
            let Key::Mouse {
                event, line, col, ..
            } = key
            else {
                panic!("not a mouse report: {key:?}");
            };
            assert_eq!(event, MouseEvent::Press);
            assert_eq!((line, col), (5, 0xfff));
        });
    }

    #[test]
    fn an_apc_string_and_a_bel_terminator() {
        first(Flags::NONE, b"\x1b_Gi=1;OK\x07", |key| {
            assert_eq!(key, Key::Apc(b"Gi=1;OK"));
        });
        // A payload ends at its first NUL, as upstream's C string did.
        first(Flags::NONE, b"\x1b]52;c\0junk\x1b\\", |key| {
            assert_eq!(key, Key::Osc(b"52;c"));
        });
    }
}
