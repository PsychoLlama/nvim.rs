//! `<>` key notation: the spelling of a key as text, and its encoding as
//! bytes.
//!
//! The keys, their names and their bytes are the `keys` crate's
//! (`crates/keys`), which knows nothing of the editor; everything in the
//! editor names them through here. What the notation needs from an editor
//! it asks a host, and this module is that host: 'isprint' and `transchar`
//! for a key's name, the running script for `<SID>`, `g:mapleader` and
//! `g:maplocalleader` for the leaders. The crate has no messages either, so
//! the readers below are its readers plus the `E474` and `E81` it only
//! reports.
//!
//! [`simplify_mod_mask`] and the mouse buttons as the integers the mouse
//! code carries are the editor's own.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};

use ::keys::{Host, MouseAction, MouseButton, NotationError};

use crate::charset::{transchar, vim_isprintc};
use crate::cstr;
use crate::eval::vars::var_string_value;
use crate::mbyte::Codepoint;
use crate::message::emsg;
use crate::message::{E_INVARG, E_USINGSID};
use crate::option::defs::CpoFlag;
use crate::os::cshim::gettext;
use crate::runtime::state::CURRENT_SCTX;
use crate::types::{Failed, Key, ScriptId};

pub use ::keys::extra::*;
pub use ::keys::{
    K_SPECIAL, KE_FILLER, KS_EXTRA, KS_MODIFIER, KS_SPECIAL, KS_ZERO, KeyBytes, KeyNotation,
    KsBytes, ModMask, ParseFlags, ParsedKey, ReplaceFlags, SpecialKey, encode_key, escape_char,
    escape_k_special, key_escape, key_unescape, simplify_key, unescape_k_special,
    unescape_k_special_in_place, unsimplify_key,
};

/// The editor, as the notation's host.
#[derive(Debug)]
struct Editor {
    /// The script `<SID>` stands for, or 0 to take the running one.
    sid: ScriptId,
}

impl Editor {
    /// The editor with `<SID>` standing for the running script.
    const CURRENT: Editor = Editor { sid: 0 };
}

impl Host for Editor {
    fn is_printable(&self, c: Codepoint) -> bool {
        vim_isprintc(c)
    }

    fn display_unprintable(&self, c: Codepoint) -> Vec<u8> {
        cstr::in_bytes(&transchar(c)).to_bytes().to_vec()
    }

    fn script_id(&self) -> Option<u32> {
        let sid = if self.sid != 0 {
            self.sid
        } else {
            CURRENT_SCTX.get().sc_sid
        };
        u32::try_from(sid).ok().filter(|&sid| sid != 0)
    }

    fn leader(&self) -> Option<Vec<u8>> {
        var_string_value(b"g:mapleader")
    }

    fn local_leader(&self) -> Option<Vec<u8>> {
        var_string_value(b"g:maplocalleader")
    }
}

/// Say what the notation refused.
fn report(error: NotationError) {
    emsg(gettext(match error {
        NotationError::InvalidCharNumber => E_INVARG,
        NotationError::SidOutsideScript => E_USINGSID,
    }));
}

/// The `<...>` spelling of `key` with `modifiers` held down, under
/// 'isprint'.
pub fn key_notation(key: Key, modifiers: ModMask) -> KeyNotation {
    key.notation_with(modifiers, &Editor::CURRENT)
}

/// [`key_notation`], and the chord taken apart.
pub(crate) fn key_chord(key: Key, modifiers: ModMask) -> (KeyNotation, ::keys::KeyChord) {
    key.chord_with(modifiers, &Editor::CURRENT)
}

/// One `<>` name at the start of `text`: [`keys::parse_key`]. `Ok(None)`
/// when `text` does not start with a name this understands, and `Err` when
/// it starts with a `<Char->` name whose number is missing, E474 said --
/// which every caller then reads as no name, keeping the text.
pub fn parse_key(text: &[u8], flags: ParseFlags) -> Result<Option<ParsedKey>, Failed> {
    ::keys::parse_key(text, flags).map_err(|error| {
        report(error);
        Failed
    })
}

/// The encoding of the `<>` name at the start of `text` and how many bytes
/// of `text` the name took: [`keys::translate_key`]. `Ok(None)` and `Err`
/// as [`parse_key`]'s.
pub fn translate_key(
    text: &[u8],
    flags: ParseFlags,
    literal: KsBytes,
) -> Result<Option<(KeyBytes, usize)>, Failed> {
    ::keys::translate_key(text, flags, literal).map_err(|error| {
        report(error);
        Failed
    })
}

/// Encode `<key>` notation into the editor's internal key representation:
/// [`keys::replace_termcodes`], with E81 and E474 said where the
/// translation meets them (it carries on past either).
///
/// `sid_arg` is the script id `<SID>` stands for, or 0 to take the current
/// one. Only `CpoFlag::BSLASH` is read out of `cpo`, as
/// [`ReplaceFlags::BACKSLASH`].
///
/// `room` is the fixed buffer a mapping's lhs is read into (128 bytes): the
/// answer is `None` when the translation would not leave 64 bytes of it free
/// at the start of a step, which is upstream's test. With no `room` the
/// answer is never `None`.
pub fn replace_termcodes(
    from: &[u8],
    sid_arg: ScriptId,
    flags: ReplaceFlags,
    cpo: &CStr,
    room: Option<usize>,
) -> Option<Vec<u8>> {
    replace_termcodes_simplified(from, sid_arg, flags, cpo, room).map(|(keys, _)| keys)
}

/// [`replace_termcodes`], and whether a Ctrl modifier was folded into a
/// key.
pub fn replace_termcodes_simplified(
    from: &[u8],
    sid_arg: ScriptId,
    flags: ReplaceFlags,
    cpo: &CStr,
    room: Option<usize>,
) -> Option<(Vec<u8>, bool)> {
    // A backslash is a special character unless 'cpoptions' contains B.
    let flags = flags | ReplaceFlags::BACKSLASH.when(!CpoFlag::BSLASH.is_in(cpo));
    ::keys::replace_termcodes_with(from, flags, room, &Editor { sid: sid_arg }, report)
}

/// [`simplify_key`] applied to the global `MOD_MASK`.
pub(crate) fn simplify_mod_mask(key: Key) -> Key {
    let (simplified, modifiers) = simplify_key(key, crate::input::state::MOD_MASK.get());
    crate::input::state::MOD_MASK.set(modifiers);
    simplified
}

/// Which mouse button an event is about.
pub const MOUSE_LEFT: c_int = 0x00;
pub const MOUSE_MIDDLE: c_int = 0x01;
pub const MOUSE_RIGHT: c_int = 0x02;
pub const MOUSE_X1: c_int = 0x300;
pub const MOUSE_X2: c_int = 0x400;
/// Not a button: a release or a move with no button down.
pub const MOUSE_RELEASE: c_int = 0x03;

/// Which button a mouse key is about, and whether it was a click or a drag:
/// [`Key::mouse_event`] as the integers the mouse code carries. A key that
/// is not a mouse event answers button 0, neither.
pub(crate) fn mouse_button(key: Key) -> (c_int, bool, bool) {
    let Some(event) = key.mouse_event() else {
        return (0, false, false);
    };
    let button = match event.button {
        Some(MouseButton::Left) => MOUSE_LEFT,
        Some(MouseButton::Middle) => MOUSE_MIDDLE,
        Some(MouseButton::Right) => MOUSE_RIGHT,
        Some(MouseButton::X1) => MOUSE_X1,
        Some(MouseButton::X2) => MOUSE_X2,
        None => MOUSE_RELEASE,
    };
    (
        button,
        event.action == MouseAction::Press,
        event.action == MouseAction::Drag,
    )
}
