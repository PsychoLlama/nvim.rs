//! The msgpack token: one value, and the byte-level codec over it.
//!
//! A [`Token`] is one item of the wire format taken on its own: a scalar
//! with its value, or the header of a container or of a string with its
//! count. What a header announces -- an array's items, a string's bytes --
//! follows it as further tokens, so a document is a flat sequence of them
//! and nothing here recurses or allocates.
//!
//! Everything in this module is pure: bytes in, a [`Token`] out
//! ([`decode`]), or a [`Token`] in and at most [`MAX_TOKEN_LEN`] bytes out
//! ([`Token::encode`]). There is no buffering and no cursor -- [`Reader`]
//! and [`Writer`] own the streaming half.
//!
//! [`Reader`]: crate::Reader
//! [`Writer`]: crate::Writer
//!
//! Ported from libmpack, Copyright (c) 2016 Thiago de Arruda, under the
//! MIT license; the notice is reproduced in licenses/libmpack-LICENSE.txt.

use crate::narrow::{float_as_f32, float_as_i64, float_as_u64, i64_as_float, u64_as_float};

/// The longest encoded token: a one-byte type code plus a 64-bit payload.
pub const MAX_TOKEN_LEN: usize = 9;

/// 2^63: the magnitude of the smallest msgpack integer.
const POW2_63: f64 = 9223372036854775808.0;
/// 2^64: one past the largest msgpack integer.
const POW2_64: f64 = 18446744073709551616.0;

/// What a [`Token`] is, without its value.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
    Nil,
    Bool,
    Uint,
    Int,
    Float,
    Array,
    Map,
    Bin,
    Str,
    Ext,
    Chunk,
}

impl Kind {
    /// An array or a map: what follows is whole items.
    pub const fn is_container(self) -> bool {
        matches!(self, Kind::Array | Kind::Map)
    }

    /// A `bin`, `str` or `ext`: what follows is bytes, as chunks.
    pub const fn has_body(self) -> bool {
        matches!(self, Kind::Bin | Kind::Str | Kind::Ext)
    }
}

/// One item of a msgpack stream.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Token {
    #[default]
    Nil,
    Bool(bool),
    /// An integer that is not negative, whichever integer format carried
    /// it: a signed format holding `5` decodes as `Uint(5)`.
    Uint(u64),
    /// A negative integer. ([`Token::int`] builds the right one of the two
    /// from an `i64`; one built by hand around a non-negative value encodes
    /// as the `Uint` it should have been.)
    Int(i64),
    /// A float of either width. It is written as a `float 32` when that
    /// holds it exactly and as a `float 64` otherwise.
    Float(f64),
    /// An array of this many items, which follow.
    Array(u32),
    /// A map of this many pairs: twice as many items follow, key then value.
    Map(u32),
    /// Binary data of this many bytes, which follow as chunks.
    Bin(u32),
    /// A string of this many bytes, which follow as chunks.
    Str(u32),
    /// An extension value of type `ty`, `len` bytes long; they follow as
    /// chunks. The format reserves `ty` above 127 and [`Token::encode`]
    /// writes whatever it is given.
    Ext {
        ty: u8,
        len: u32,
    },
    /// This many bytes of the body of the `bin`, `str` or `ext` being read
    /// or written. A chunk has no encoding of its own: the bytes travel
    /// beside it ([`Event::Chunk`], [`Writer::write`]).
    ///
    /// [`Event::Chunk`]: crate::Event::Chunk
    /// [`Writer::write`]: crate::Writer::write
    Chunk(u32),
}

impl Token {
    /// What this token is.
    pub const fn kind(&self) -> Kind {
        match self {
            Token::Nil => Kind::Nil,
            Token::Bool(_) => Kind::Bool,
            Token::Uint(_) => Kind::Uint,
            Token::Int(_) => Kind::Int,
            Token::Float(_) => Kind::Float,
            Token::Array(_) => Kind::Array,
            Token::Map(_) => Kind::Map,
            Token::Bin(_) => Kind::Bin,
            Token::Str(_) => Kind::Str,
            Token::Ext { .. } => Kind::Ext,
            Token::Chunk(_) => Kind::Chunk,
        }
    }

    /// The count a header or a chunk carries: an array's items, a map's
    /// pairs, the bytes of a `bin`/`str`/`ext` or of a chunk. `None` for a
    /// scalar.
    pub const fn count(&self) -> Option<u32> {
        match *self {
            Token::Array(len)
            | Token::Map(len)
            | Token::Bin(len)
            | Token::Str(len)
            | Token::Ext { len, .. }
            | Token::Chunk(len) => Some(len),
            _ => None,
        }
    }

    /// How many body bytes follow this token as chunks: its length for a
    /// `bin`, `str` or `ext`, nothing for anything else.
    pub const fn body_len(&self) -> u32 {
        match *self {
            Token::Bin(len) | Token::Str(len) | Token::Ext { len, .. } => len,
            _ => 0,
        }
    }

    /// The token for an integer of either sign.
    pub const fn int(v: i64) -> Token {
        if v < 0 {
            Token::Int(v)
        } else {
            Token::Uint(v.cast_unsigned())
        }
    }

    /// The token for a number kept in a `double`: an integer token when `v`
    /// is one exactly and msgpack has an integer that wide (`-2^63` up to
    /// `2^64 - 1`), a float token otherwise -- a fraction, an infinity, a
    /// NaN, anything further out.
    pub fn number(v: f64) -> Token {
        if !(-POW2_63..POW2_64).contains(&v) || v.fract() != 0.0 {
            Token::Float(v)
        } else if v < 0.0 {
            Token::Int(float_as_i64(v))
        } else {
            // Negative zero lands here too, and is the integer zero.
            Token::Uint(float_as_u64(v))
        }
    }

    /// The value of an integer or float token as a `double`, rounded to
    /// the nearest one when it is an integer past 2^53. `None` for
    /// anything that is not a number.
    pub fn as_number(&self) -> Option<f64> {
        match *self {
            Token::Uint(v) => Some(u64_as_float(v)),
            Token::Int(v) => Some(i64_as_float(v)),
            Token::Float(v) => Some(v),
            _ => None,
        }
    }

    /// The value of an integer token, when an `i64` holds it.
    pub fn as_i64(&self) -> Option<i64> {
        match *self {
            Token::Uint(v) => i64::try_from(v).ok(),
            Token::Int(v) => Some(v),
            _ => None,
        }
    }

    /// The bytes of this token: the shortest form msgpack has for it.
    /// Nothing for a [`Token::Chunk`], which has no header.
    pub fn encode(&self) -> Encoded {
        let out = Encoded::new();
        match *self {
            Token::Nil => out.byte(0xc0),
            Token::Bool(false) => out.byte(0xc2),
            Token::Bool(true) => out.byte(0xc3),
            Token::Uint(v) => encode_uint(out, v),
            Token::Int(v) => match u64::try_from(v) {
                Ok(v) => encode_uint(out, v),
                Err(_) => encode_negative(out, v),
            },
            Token::Float(v) => {
                let single = float_as_f32(v);
                // False for a NaN, which goes out eight bytes wide.
                if f64::from(single) == v {
                    out.byte(0xca).bytes(&single.to_be_bytes())
                } else {
                    out.byte(0xcb).bytes(&v.to_be_bytes())
                }
            }
            Token::Bin(len) => out.counted([None, Some(0xc4), Some(0xc5), Some(0xc6)], len),
            Token::Str(len) => match u8::try_from(len) {
                Ok(short) if short < 0x20 => out.byte(0xa0 | short),
                _ => out.counted([None, Some(0xd9), Some(0xda), Some(0xdb)], len),
            },
            Token::Array(len) => match u8::try_from(len) {
                Ok(short) if short < 0x10 => out.byte(0x90 | short),
                _ => out.counted([None, None, Some(0xdc), Some(0xdd)], len),
            },
            Token::Map(len) => match u8::try_from(len) {
                Ok(short) if short < 0x10 => out.byte(0x80 | short),
                _ => out.counted([None, None, Some(0xde), Some(0xdf)], len),
            },
            Token::Ext { ty, len } => match len {
                // The five `fixext` widths have type codes of their own.
                1 => out.byte(0xd4),
                2 => out.byte(0xd5),
                4 => out.byte(0xd6),
                8 => out.byte(0xd7),
                16 => out.byte(0xd8),
                // Everything else spells the length *before* the type.
                len => out.counted([None, Some(0xc7), Some(0xc8), Some(0xc9)], len),
            }
            .byte(ty),
            Token::Chunk(_) => out,
        }
    }

    /// Decode the token at the front of `input` and step past it. The
    /// whole token has to be there: this buffers nothing, and on an error
    /// `input` is left where it was. For input that arrives in pieces, see
    /// [`Reader`](crate::Reader).
    #[inline]
    pub fn take(input: &mut &[u8]) -> Result<Token, DecodeError> {
        let (token, used) = decode(input)?;
        *input = &input[used..];
        Ok(token)
    }
}

/// Why [`decode`] found no token.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecodeError {
    /// The buffer ends inside the token, which is `len` bytes long in all.
    Incomplete { len: usize },
    /// The first byte is not a msgpack type code (only `0xc1` is not).
    Invalid,
}

/// Decode the token at the head of `buf`: the token, and how many bytes it
/// spans. The body of a `bin`, `str` or `ext` is not part of its token.
pub fn decode(buf: &[u8]) -> Result<(Token, usize), DecodeError> {
    let Some((&code, rest)) = buf.split_first() else {
        return Err(DecodeError::Incomplete { len: 1 });
    };
    // A type code's position in its run of formats is the width of what
    // follows it: 1, 2, 4 or 8 bytes.
    let width = |first: u8| 1usize << (code - first);
    Ok(match code {
        0x00..=0x7f => (Token::Uint(u64::from(code)), 1),
        0x80..=0x8f => (Token::Map(u32::from(code & 0xf)), 1),
        0x90..=0x9f => (Token::Array(u32::from(code & 0xf)), 1),
        0xa0..=0xbf => (Token::Str(u32::from(code & 0x1f)), 1),
        0xc0 => (Token::Nil, 1),
        0xc1 => return Err(DecodeError::Invalid),
        0xc2 => (Token::Bool(false), 1),
        0xc3 => (Token::Bool(true), 1),
        0xc4..=0xc6 => {
            let (len, used) = count(rest, width(0xc4), 0)?;
            (Token::Bin(len), used)
        }
        0xc7..=0xc9 => {
            let w = width(0xc7);
            let (len, used) = count(rest, w, 1)?;
            (Token::Ext { ty: rest[w], len }, used)
        }
        0xca => {
            let bytes = payload::<4>(rest)?;
            (Token::Float(f64::from(f32::from_be_bytes(bytes))), 5)
        }
        0xcb => (Token::Float(f64::from_be_bytes(payload::<8>(rest)?)), 9),
        0xcc => (Token::Uint(u64::from(payload::<1>(rest)?[0])), 2),
        0xcd => (
            Token::Uint(u64::from(u16::from_be_bytes(payload(rest)?))),
            3,
        ),
        0xce => (
            Token::Uint(u64::from(u32::from_be_bytes(payload(rest)?))),
            5,
        ),
        0xcf => (Token::Uint(u64::from_be_bytes(payload(rest)?)), 9),
        0xd0 => (Token::int(i64::from(i8::from_be_bytes(payload(rest)?))), 2),
        0xd1 => (Token::int(i64::from(i16::from_be_bytes(payload(rest)?))), 3),
        0xd2 => (Token::int(i64::from(i32::from_be_bytes(payload(rest)?))), 5),
        0xd3 => (Token::int(i64::from_be_bytes(payload(rest)?)), 9),
        // fixext: the body's length is in the type code, and the ext type
        // still costs a byte.
        0xd4..=0xd8 => match rest.first() {
            None => return Err(DecodeError::Incomplete { len: 2 }),
            Some(&ty) => (
                Token::Ext {
                    ty,
                    len: 1 << (code - 0xd4),
                },
                2,
            ),
        },
        0xd9..=0xdb => {
            let (len, used) = count(rest, width(0xd9), 0)?;
            (Token::Str(len), used)
        }
        0xdc..=0xdd => {
            let (len, used) = count(rest, width(0xdb), 0)?;
            (Token::Array(len), used)
        }
        0xde..=0xdf => {
            let (len, used) = count(rest, width(0xdd), 0)?;
            (Token::Map(len), used)
        }
        0xe0..=0xff => (Token::Int(i64::from(code.cast_signed())), 1),
    })
}

/// The `N` payload bytes after a type code.
fn payload<const N: usize>(rest: &[u8]) -> Result<[u8; N], DecodeError> {
    rest.first_chunk::<N>()
        .copied()
        .ok_or(DecodeError::Incomplete { len: 1 + N })
}

/// A `width`-byte big-endian count after a type code, with `extra` more
/// bytes of header behind it (an `ext`'s type): the count, and the length
/// of the whole header.
fn count(rest: &[u8], width: usize, extra: usize) -> Result<(u32, usize), DecodeError> {
    let len = 1 + width + extra;
    if rest.len() < width + extra {
        return Err(DecodeError::Incomplete { len });
    }
    let count = rest[..width]
        .iter()
        .fold(0u32, |acc, &b| (acc << 8) | u32::from(b));
    Ok((count, len))
}

/// An encoded token: at most [`MAX_TOKEN_LEN`] bytes, on the stack.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Encoded {
    buf: [u8; MAX_TOKEN_LEN],
    len: usize,
}

impl Encoded {
    const fn new() -> Self {
        Self {
            buf: [0; MAX_TOKEN_LEN],
            len: 0,
        }
    }

    fn byte(mut self, byte: u8) -> Self {
        self.buf[self.len] = byte;
        self.len += 1;
        self
    }

    fn bytes(mut self, bytes: &[u8]) -> Self {
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        self
    }

    /// A type code and a count at the narrowest of the 1-, 2- and 4-byte
    /// widths the format has a code for. `codes[w]` is the code of the
    /// `1 << (w - 1)`-byte form; `codes[0]` is unused.
    fn counted(self, codes: [Option<u8>; 4], len: u32) -> Self {
        let be = len.to_be_bytes();
        match (u8::try_from(len), u16::try_from(len), codes) {
            (Ok(_), _, [_, Some(code), ..]) => self.byte(code).bytes(&be[3..]),
            (_, Ok(_), [_, _, Some(code), _]) => self.byte(code).bytes(&be[2..]),
            (_, _, [.., Some(code)]) => self.byte(code).bytes(&be),
            _ => unreachable!("every counted format has a 32-bit form"),
        }
    }

    /// The bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl AsRef<[u8]> for Encoded {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

/// The narrowest unsigned form.
fn encode_uint(out: Encoded, v: u64) -> Encoded {
    let be = v.to_be_bytes();
    match v {
        0..=0x7f => out.byte(be[7]),
        0x80..=0xff => out.byte(0xcc).bytes(&be[7..]),
        0x100..=0xffff => out.byte(0xcd).bytes(&be[6..]),
        0x1_0000..=0xffff_ffff => out.byte(0xce).bytes(&be[4..]),
        _ => out.byte(0xcf).bytes(&be),
    }
}

/// The narrowest signed form for a negative `v`.
fn encode_negative(out: Encoded, v: i64) -> Encoded {
    let be = v.to_be_bytes();
    match v {
        -0x20.. => out.byte(be[7]),
        -0x80.. => out.byte(0xd0).bytes(&be[7..]),
        -0x8000.. => out.byte(0xd1).bytes(&be[6..]),
        -0x8000_0000.. => out.byte(0xd2).bytes(&be[4..]),
        _ => out.byte(0xd3).bytes(&be),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Encode a token and answer its bytes, for terse assertions.
    fn enc(tok: Token) -> Vec<u8> {
        tok.encode().as_bytes().to_vec()
    }

    /// Decode a whole token, asserting the buffer was exactly consumed.
    fn dec(bytes: &[u8]) -> Token {
        let (tok, used) = decode(bytes).expect("a token");
        assert_eq!(used, bytes.len(), "trailing bytes");
        tok
    }

    #[test]
    fn integer_widths_match_the_msgpack_spec() {
        assert_eq!(enc(Token::Uint(0)), [0x00]);
        assert_eq!(enc(Token::Uint(0x7f)), [0x7f]);
        assert_eq!(enc(Token::Uint(0x80)), [0xcc, 0x80]);
        assert_eq!(enc(Token::Uint(0xff)), [0xcc, 0xff]);
        assert_eq!(enc(Token::Uint(0x100)), [0xcd, 0x01, 0x00]);
        assert_eq!(enc(Token::Uint(0xffff)), [0xcd, 0xff, 0xff]);
        assert_eq!(enc(Token::Uint(0x10000)), [0xce, 0, 1, 0, 0]);
        assert_eq!(enc(Token::Uint(0xffff_ffff)), [0xce, 255, 255, 255, 255]);
        assert_eq!(
            enc(Token::Uint(0x1_0000_0000)),
            [0xcf, 0, 0, 0, 1, 0, 0, 0, 0]
        );
        assert_eq!(
            enc(Token::Uint(u64::MAX)),
            [0xcf, 255, 255, 255, 255, 255, 255, 255, 255]
        );
        assert_eq!(enc(Token::int(-1)), [0xff]);
        assert_eq!(enc(Token::int(-32)), [0xe0]);
        assert_eq!(enc(Token::int(-33)), [0xd0, 0xdf]);
        assert_eq!(enc(Token::int(-128)), [0xd0, 0x80]);
        assert_eq!(enc(Token::int(-129)), [0xd1, 0xff, 0x7f]);
        assert_eq!(enc(Token::int(-32768)), [0xd1, 0x80, 0x00]);
        assert_eq!(enc(Token::int(-32769)), [0xd2, 0xff, 0xff, 0x7f, 0xff]);
        assert_eq!(enc(Token::int(-2147483648)), [0xd2, 0x80, 0, 0, 0]);
        assert_eq!(
            enc(Token::int(-2147483649)),
            [0xd3, 255, 255, 255, 255, 127, 255, 255, 255]
        );
        assert_eq!(enc(Token::int(i64::MIN)), [0xd3, 0x80, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn int_is_unsigned_unless_negative() {
        assert_eq!(Token::int(5), Token::Uint(5));
        assert_eq!(Token::int(0), Token::Uint(0));
        assert_eq!(Token::int(-5), Token::Int(-5));
        // One built by hand the wrong way round still goes out right.
        assert_eq!(enc(Token::Int(5)), [0x05]);
        assert_eq!(enc(Token::Int(300)), [0xcd, 0x01, 0x2c]);
    }

    /// The width a number is written at is the wire format: a token one
    /// byte too wide is a silent regression nothing else notices.
    #[test]
    fn number_picks_the_narrowest_width() {
        for (v, len) in [
            (-1.0, 1),
            (-32.0, 1),
            (-128.0, 2),
            (-129.0, 3),
            (-32768.0, 3),
            (-32769.0, 5),
            (-2147483648.0, 5),
            (-2147483649.0, 9),
        ] {
            let tok = Token::number(v);
            assert_eq!(tok.kind(), Kind::Int, "{v}");
            assert_eq!(enc(tok).len(), len, "{v}");
        }
        for (v, len) in [
            (0.0, 1),
            (127.0, 1),
            (255.0, 2),
            (256.0, 3),
            (65535.0, 3),
            (65536.0, 5),
            (4294967295.0, 5),
            (4294967296.0, 9),
        ] {
            let tok = Token::number(v);
            assert_eq!(tok.kind(), Kind::Uint, "{v}");
            assert_eq!(enc(tok).len(), len, "{v}");
        }
    }

    #[test]
    fn containers_and_strings_use_the_short_form_when_they_fit() {
        assert_eq!(enc(Token::Str(31)), [0xbf]);
        assert_eq!(enc(Token::Str(32)), [0xd9, 32]);
        assert_eq!(enc(Token::Str(255)), [0xd9, 255]);
        assert_eq!(enc(Token::Str(256)), [0xda, 1, 0]);
        assert_eq!(enc(Token::Str(0x10000)), [0xdb, 0, 1, 0, 0]);
        assert_eq!(enc(Token::Bin(1)), [0xc4, 1]);
        assert_eq!(enc(Token::Bin(0x100)), [0xc5, 1, 0]);
        assert_eq!(enc(Token::Bin(0x10000)), [0xc6, 0, 1, 0, 0]);
        assert_eq!(enc(Token::Array(15)), [0x9f]);
        assert_eq!(enc(Token::Array(16)), [0xdc, 0, 16]);
        assert_eq!(enc(Token::Array(0x10000)), [0xdd, 0, 1, 0, 0]);
        assert_eq!(enc(Token::Map(15)), [0x8f]);
        assert_eq!(enc(Token::Map(16)), [0xde, 0, 16]);
        assert_eq!(enc(Token::Map(0x10000)), [0xdf, 0, 1, 0, 0]);
        assert_eq!(enc(Token::Ext { ty: 7, len: 4 }), [0xd6, 7]);
        assert_eq!(enc(Token::Ext { ty: 7, len: 16 }), [0xd8, 7]);
        assert_eq!(enc(Token::Ext { ty: 7, len: 3 }), [0xc7, 3, 7]);
        assert_eq!(enc(Token::Ext { ty: 7, len: 0x100 }), [0xc8, 1, 0, 7]);
        assert_eq!(
            enc(Token::Ext {
                ty: 7,
                len: 0x10000
            }),
            [0xc9, 0, 1, 0, 0, 7]
        );
    }

    #[test]
    fn decode_inverts_encode() {
        for v in [
            0u64,
            1,
            0x7f,
            0x80,
            0xffff,
            0x1_0000,
            u64::from(u32::MAX),
            u64::MAX,
        ] {
            assert_eq!(dec(&enc(Token::Uint(v))), Token::Uint(v));
        }
        for v in [
            -1i64,
            -32,
            -33,
            -128,
            -129,
            -32768,
            -32769,
            i64::from(i32::MIN),
            -4294967297,
            i64::MIN,
        ] {
            assert_eq!(dec(&enc(Token::int(v))), Token::Int(v));
        }
        for tok in [
            Token::Nil,
            Token::Bool(true),
            Token::Bool(false),
            Token::Array(0),
            Token::Array(70000),
            Token::Map(3),
            Token::Map(300),
            Token::Str(5),
            Token::Str(50),
            Token::Bin(0),
            Token::Bin(70000),
            Token::Ext { ty: 1, len: 8 },
            Token::Ext { ty: 127, len: 9 },
            Token::Ext { ty: 0, len: 70000 },
        ] {
            assert_eq!(dec(&enc(tok)), tok);
        }
    }

    #[test]
    fn a_signed_format_with_a_clear_sign_bit_decodes_as_unsigned() {
        assert_eq!(
            dec(&[0xd2, 0x7f, 0xff, 0xff, 0xff]),
            Token::Uint(0x7fff_ffff)
        );
        assert_eq!(dec(&[0xd0, 0x05]), Token::Uint(5));
        assert_eq!(dec(&[0xd1, 0xff, 0xff]), Token::Int(-1));
    }

    #[test]
    fn floats_round_trip_through_both_widths() {
        for v in [
            0.5f64,
            -0.5,
            1.0,
            f64::MAX,
            f64::MIN_POSITIVE,
            f64::INFINITY,
        ] {
            assert_eq!(dec(&enc(Token::Float(v))), Token::Float(v), "{v}");
        }
        assert_eq!(enc(Token::Float(0.5)).len(), 5, "0.5 fits a float 32");
        assert_eq!(enc(Token::Float(0.1)).len(), 9, "0.1 does not");
        let nan = enc(Token::Float(f64::NAN));
        assert_eq!(nan.len(), 9);
        assert!(matches!(dec(&nan), Token::Float(v) if v.is_nan()));
    }

    #[test]
    fn number_falls_back_to_float_for_a_non_integer() {
        for v in [0.5f64, -0.5, 1.0 / 3.0, -1e-9] {
            assert_eq!(Token::number(v), Token::Float(v), "{v}");
            assert_eq!(Token::number(v).as_number(), Some(v), "{v}");
        }
    }

    /// Upstream's `assert()` claimed 2^53 - 1 as the ceiling, but every
    /// double past it is already an integer and the msgpack integer types
    /// run to 2^64 - 1. None of these needs the float fallback.
    #[test]
    fn number_keeps_integers_integral_past_2_53() {
        for v in [
            9007199254740991.0f64,
            9007199254740992.0,
            1e16,
            1e18,
            -1e16,
            -9.2e18,
        ] {
            let tok = Token::number(v);
            assert!(
                matches!(tok.kind(), Kind::Uint | Kind::Int),
                "{v} should be an integer, got {tok:?}"
            );
            assert_eq!(dec(&enc(tok)).as_number(), Some(v), "{v} round trip");
        }
        // 1e16 is 0x2386F26FC10000, a uint 64 on the wire.
        assert_eq!(
            enc(Token::number(1e16)),
            [0xcf, 0, 0x23, 0x86, 0xf2, 0x6f, 0xc1, 0, 0]
        );
    }

    #[test]
    fn number_falls_back_to_float_past_the_integer_types() {
        for v in [
            1e300f64,
            -1e300,
            1.9e19,
            -1.9e19,
            POW2_64,
            -POW2_64,
            -POW2_63 - 2048.0,
            -1.5 * POW2_63,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            assert_eq!(Token::number(v), Token::Float(v), "{v}");
            assert_eq!(dec(&enc(Token::number(v))).as_number(), Some(v), "{v}");
        }
        assert!(matches!(Token::number(f64::NAN), Token::Float(v) if v.is_nan()));
    }

    /// A negative whose magnitude spans both 32-bit halves may not use a
    /// narrow form, however "small" its low word looks (libmpack read the
    /// low word alone until v0.12.6 and wrote `-4294967297` as `-1`).
    #[test]
    fn a_negative_past_32_bits_encodes_at_full_width() {
        assert_eq!(
            enc(Token::number(-4294967297.0)),
            [0xd3, 255, 255, 255, 254, 255, 255, 255, 255]
        );
        for v in [
            -4294967297.0f64,
            -4294967296.0,
            -4294967298.0,
            -1e15,
            -9007199254740991.0,
        ] {
            assert_eq!(dec(&enc(Token::number(v))).as_number(), Some(v), "{v}");
        }
    }

    #[test]
    fn the_smallest_int64_is_an_integer_and_one_below_it_a_float() {
        assert_eq!(Token::number(-POW2_63), Token::Int(i64::MIN));
        assert_eq!(Token::number(-1.5 * POW2_63), Token::Float(-1.5 * POW2_63));
        assert_eq!(Token::number(-0.0), Token::Uint(0));
    }

    #[test]
    fn a_decoded_int32_reencodes_at_its_own_width() {
        let bytes = [0xd2, 0x80, 0, 0, 0];
        assert_eq!(enc(dec(&bytes)), bytes);
    }

    #[test]
    fn a_short_buffer_reports_how_long_the_token_is() {
        let incomplete = |len| Err(DecodeError::Incomplete { len });
        assert_eq!(decode(&[]), incomplete(1));
        assert_eq!(decode(&[0xcf]), incomplete(9));
        assert_eq!(decode(&[0xcf, 1, 2]), incomplete(9));
        assert_eq!(decode(&[0xc4]), incomplete(2));
        assert_eq!(decode(&[0xc7]), incomplete(3), "ext 8: len + type");
        assert_eq!(decode(&[0xc7, 3]), incomplete(3));
        assert_eq!(decode(&[0xd4]), incomplete(2), "fixext 1: type only");
        assert_eq!(decode(&[0xdd, 0, 0]), incomplete(5));
        assert_eq!(decode(&[0xc1]), Err(DecodeError::Invalid));
    }

    #[test]
    fn a_blob_header_reports_its_length_not_its_body() {
        assert_eq!(decode(b"\xa3abc"), Ok((Token::Str(3), 1)));
        assert_eq!(
            decode(&[0xc7, 3, 42, 1, 2, 3]),
            Ok((Token::Ext { ty: 42, len: 3 }, 3))
        );
        assert_eq!(
            decode(&[0xd5, 200, 1, 2]),
            Ok((Token::Ext { ty: 200, len: 2 }, 2))
        );
    }

    #[test]
    fn take_steps_past_a_token_and_leaves_a_short_one() {
        let mut input: &[u8] = &[0x01, 0xcd, 0x01];
        assert_eq!(Token::take(&mut input), Ok(Token::Uint(1)));
        assert_eq!(
            Token::take(&mut input),
            Err(DecodeError::Incomplete { len: 3 })
        );
        assert_eq!(input, [0xcd, 0x01]);
    }

    #[test]
    fn a_chunk_has_no_header() {
        assert!(Token::Chunk(4).encode().as_bytes().is_empty());
    }
}
