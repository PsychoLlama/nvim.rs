//! `json_encode()`: a value as JSON text.
//!
//! What JSON cannot say is refused ([`EncodeError`]): NaN and infinity,
//! msgpack extensions, functions, keys that are not strings, and strings
//! that are not UTF-8. A container inside itself is the odd one out: the
//! inner one is left out, so the text is not JSON, and
//! [`Encoded::self_reference`] says it happened.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};
use core::num::FpCategory;

use memory::ThinCString;
use typval::{Float, TypVal};
use unicode::{Codepoint, char_at, char_len, is_printable};

use super::refusal::EncodeError;
use super::{
    SURROGATE_FIRST_CHAR, SURROGATE_HI_END, SURROGATE_HI_START, SURROGATE_LO_END,
    SURROGATE_LO_START,
};
use crate::place::Place;
use crate::sink::{Container, Flow, Frames, Refused, Sink};
use crate::special;
use crate::text::{HEX_DIGITS, push_decimal, push_float};
use crate::walk::walk;

/// The two-character escape for every character that
/// has one, indexed by the character itself.  A zero first byte means none.
static JSON_ESCAPES: [[u8; 2]; 0x5d] = {
    let mut table = [[0u8; 2]; 0x5d];
    table[8] = *b"\\b";
    table[9] = *b"\\t";
    table[10] = *b"\\n";
    table[12] = *b"\\f";
    table[13] = *b"\\r";
    table[b'"' as usize] = *b"\\\"";
    table[b'\\' as usize] = *b"\\\\";
    table
};

/// The two-character escape JSON spells `ch` with, if it has one.
#[inline(always)]
fn json_escape_of(ch: c_int) -> Option<&'static [u8; 2]> {
    let escape = JSON_ESCAPES.get(usize::try_from(ch).ok()?)?;
    (escape[0] != 0).then_some(escape)
}

/// May `ch` go into the output as itself?
///
/// Everything else becomes `\uNNNN`, so that a JSON value stays displayable
/// outside Neovim.  0x7F is caught by `is_printable`, not by the range.
#[inline(always)]
fn json_encode_raw(ch: Codepoint) -> bool {
    ch >= 0x20 && is_printable(ch)
}

/// `\uNNNN` for a code unit.
#[inline(always)]
fn json_unicode_escape(unit: c_int) -> [u8; 6] {
    let digit = |shift: u32| HEX_DIGITS[usize::try_from((unit >> (4 * shift)) & 0xf).unwrap_or(0)];
    [b'\\', b'u', digit(3), digit(2), digit(1), digit(0)]
}

/// The UTF-16 surrogate pair for a character above the BMP.
///
/// The low half is upstream's: it counts up from `SURROGATE_LO_END`, not from
/// `SURROGATE_LO_START`, so `U+10000` would come out as `𐏿` rather
/// than `𐀀`.  Kept as it is because the arm is **unreachable**:
/// reaching it needs a character above the BMP that `is_printable` refuses,
/// and its table stops at `U+FFFF`.  Should that table ever grow, this is
/// where to look.
#[inline(always)]
fn json_surrogate_pair(ch: c_int) -> (c_int, c_int) {
    let tmp = ch - SURROGATE_FIRST_CHAR;
    (
        SURROGATE_HI_START + ((tmp >> 10) & 0x3ff),
        SURROGATE_LO_END + (tmp & 0x3ff),
    )
}

/// How long the escaped form of `text` will be, or why it cannot be JSON.
///
/// This is the pass that decides whether the string can be JSON at all.
#[inline(always)]
fn json_escaped_len(text: &[u8]) -> Result<usize, EncodeError> {
    let mut str_len = 0;
    let mut i = 0;
    while i < text.len() {
        let ch = char_at(&text[i..]);
        let shift = if ch == 0 { 1 } else { char_len(&text[i..]) };
        debug_assert!(shift > 0, "shift > 0");
        i += shift;
        if json_escape_of(ch.get()).is_some() {
            str_len += 2;
        } else if ch > 0x7f && shift == 1 {
            return Err(EncodeError::BadUtf8(ThinCString::from_bytes(
                &text[i - shift..],
            )));
        } else if (SURROGATE_HI_START..=SURROGATE_HI_END).contains(&ch.get())
            || (SURROGATE_LO_START..=SURROGATE_LO_END).contains(&ch.get())
        {
            return Err(EncodeError::Surrogate(ThinCString::from_bytes(
                &text[i - shift..],
            )));
        } else if json_encode_raw(ch) {
            str_len += shift;
        } else {
            // Six bytes per `\uNNNN`, and twice that for a surrogate pair.
            str_len += 6 * (1 + usize::from(ch.get() >= SURROGATE_FIRST_CHAR));
        }
    }
    Ok(str_len)
}

/// Append `text` as a JSON string, quotes included.
///
/// Two passes: the first sizes the result and is where the refusals happen,
/// the second writes it.
#[inline(always)]
fn push_json_string(gap: &mut Vec<u8>, text: &[u8]) -> Result<(), EncodeError> {
    let str_len = json_escaped_len(text)?;
    gap.push(b'"');
    gap.reserve(str_len);
    let mut i = 0;
    while i < text.len() {
        let ch = char_at(&text[i..]);
        // The write pass measures the *character*, not the bytes; the two
        // agree except at a NUL, which is one byte and not one character.
        let shift = if ch == 0 { 1 } else { ch.utf8_len() };
        debug_assert!(shift > 0, "shift > 0");
        debug_assert!(
            ch == 0 || shift == char_len(&text[i..]),
            "ch == 0 || shift == char_len(rest)"
        );
        if let Some(escape) = json_escape_of(ch.get()) {
            gap.extend_from_slice(escape);
        } else if json_encode_raw(ch) {
            gap.extend_from_slice(&text[i..i + shift]);
        } else if ch.get() < SURROGATE_FIRST_CHAR {
            gap.extend_from_slice(&json_unicode_escape(ch.get()));
        } else {
            let (hi, lo) = json_surrogate_pair(ch.get());
            gap.extend_from_slice(&json_unicode_escape(hi));
            gap.extend_from_slice(&json_unicode_escape(lo));
        }
        i += shift;
    }
    gap.push(b'"');
    Ok(())
}

#[derive(Debug)]
struct JsonSink<'a> {
    gap: Vec<u8>,
    /// What is being dumped, for a refusal to name.
    what: &'a CStr,
    self_reference: bool,
}

impl Sink for JsonSink<'_> {
    type Refusal = EncodeError;
    const READ_SPECIAL: bool = true;

    fn nil(&mut self) {
        self.gap.extend_from_slice(b"null");
    }

    fn bool(&mut self, num: bool) {
        self.gap.extend_from_slice(if num {
            b"true".as_slice()
        } else {
            b"false".as_slice()
        });
    }

    fn number(&mut self, num: i64) {
        push_decimal(&mut self.gap, num);
    }

    fn unsigned(&mut self, num: u64) {
        push_decimal(&mut self.gap, num);
    }

    fn float(&mut self, flt: Float) -> Flow<EncodeError> {
        match flt.classify() {
            FpCategory::Nan => Flow::Refuse(EncodeError::Nan),
            FpCategory::Infinite => Flow::Refuse(EncodeError::Infinity),
            _ => {
                push_float(&mut self.gap, flt);
                Flow::Go
            }
        }
    }

    /// Escaped, quoted UTF-8.  A string that is not valid UTF-8 is a failure,
    /// which is what makes this the hook JSON most often refuses on.
    fn string(&mut self, bytes: &[u8]) -> Flow<EncodeError> {
        match push_json_string(&mut self.gap, bytes) {
            Ok(()) => Flow::Go,
            Err(refusal) => Flow::Refuse(refusal),
        }
    }

    fn ext(&mut self, _bytes: &[u8], _ext_type: i8) -> Flow<EncodeError> {
        Flow::Refuse(EncodeError::ExtString)
    }

    /// A blob becomes an array of byte values — JSON has nothing shorter.
    fn blob(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            self.gap.extend_from_slice(b"[]");
            return;
        }
        self.gap.push(b'[');
        for (at, &byte) in bytes.iter().enumerate() {
            if at > 0 {
                self.gap.extend_from_slice(b", ");
            }
            push_decimal(&mut self.gap, byte);
        }
        self.gap.push(b']');
    }

    fn func_start(
        &mut self,
        _name: Option<&CStr>,
        _prefix: &'static CStr,
        path: &Frames<'_>,
    ) -> Flow<EncodeError> {
        Flow::Refuse(EncodeError::Funcref(Place::new(self.what, path)))
    }

    fn empty_list(&mut self) {
        self.gap.extend_from_slice(b"[]");
    }

    fn empty_dict(&mut self) {
        self.gap.extend_from_slice(b"{}");
    }

    fn list_start(&mut self, _len: usize) -> Flow<EncodeError> {
        self.gap.push(b'[');
        Flow::Go
    }

    fn list_next(&mut self) {
        self.gap.extend_from_slice(b", ");
    }

    fn list_end(&mut self) {
        self.gap.push(b']');
    }

    fn dict_start(&mut self, _len: usize) -> Flow<EncodeError> {
        self.gap.push(b'{');
        Flow::Go
    }

    /// A special map may carry any typval as a key; JSON may not.
    fn check_map_key(&mut self, key: &TypVal) -> Flow<EncodeError> {
        if special::is_string(key) {
            Flow::Go
        } else {
            Flow::Refuse(EncodeError::InvalidKey)
        }
    }

    fn dict_after_key(&mut self) {
        self.gap.extend_from_slice(b": ");
    }

    fn dict_next(&mut self) {
        self.gap.extend_from_slice(b", ");
    }

    fn dict_end(&mut self) {
        self.gap.push(b'}');
    }

    /// Left out, and remembered.
    fn recurse(&mut self, _container: Container<'_>, _path: &Frames<'_>) -> Flow<EncodeError> {
        self.self_reference = true;
        Flow::Go
    }
}

/// What [`encode`] made of a value.
#[derive(Debug)]
pub struct Encoded {
    /// The text, or why there is none.
    pub text: Result<Vec<u8>, Refused<EncodeError>>,
    /// Whether a container holding itself was left out on the way.
    pub self_reference: bool,
}

/// `tv` as JSON. `what` names it in a refusal.
pub fn encode(tv: &TypVal, what: &CStr) -> Encoded {
    let mut sink = JsonSink {
        gap: Vec::new(),
        what,
        self_reference: false,
    };
    let walked = walk(&mut sink, tv);
    Encoded {
        text: walked.map(|()| sink.gap),
        self_reference: sink.self_reference,
    }
}
