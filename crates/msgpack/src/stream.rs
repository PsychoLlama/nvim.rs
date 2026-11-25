//! The streaming half of the token codec.
//!
//! [`crate::token`] turns bytes into a [`Token`] and back with no state at
//! all. This module adds the state: a [`Reader`] that can be handed a byte
//! at a time and still produce whole tokens, and a [`Writer`] that can be
//! handed an output a byte long and still write them -- which is what lets
//! a codec sit on a socket that splits wherever it likes.
//!
//! Both work over slices they advance. [`Reader::read`] steps a `&[u8]`
//! past what it consumed and hands the body of a `bin`, `str` or `ext`
//! back as borrows of it ([`Event::Chunk`]), so bodies are never copied.
//! [`Writer::write`] steps a `&mut [u8]` past what it filled; a chunk
//! being written is the one token whose bytes live elsewhere, so the
//! writer is handed them beside the token.
//!
//! Ported from libmpack, Copyright (c) 2016 Thiago de Arruda, under the
//! MIT license; the notice is reproduced in licenses/libmpack-LICENSE.txt.

use crate::token::{DecodeError, MAX_TOKEN_LEN, Token, decode};

/// Why a step of the codec did not finish: a token read or written, an
/// object walked ([`Parser`](crate::Parser)), an envelope framed
/// ([`Session`](crate::rpc::Session)). `Ok` is "done"; every stop is an
/// `Err`, the one that only asks for more ([`Stop::Pending`]) included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// The input ran out mid-token or mid-object, or the output filled
    /// first: the caller hands over more and goes again.
    Pending,
    /// The input is not msgpack.
    Invalid,
    /// A fixed-size table is full: the parser's node stack (the document
    /// nests deeper than it) or a session's request slots. The caller may
    /// grow it and retry.
    Full,
    /// The walker stopped the walk: it failed, and has its own error to
    /// report.
    Stopped,
}

/// What [`Reader::read`] found.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Event<'a> {
    /// A complete token.
    Token(Token),
    /// The next bytes of the body of the `bin`, `str` or `ext` whose token
    /// came before: as many of them as the input held.
    Chunk(&'a [u8]),
}

/// Reads tokens out of input that arrives in pieces.
///
/// Two pieces of state, never both live: the bytes of a token whose end
/// has not arrived yet, or the count of body bytes still owed after a
/// `bin`, `str` or `ext` token.
#[derive(Clone, Copy, Debug, Default)]
pub struct Reader {
    /// The head of a token the input ended inside.
    partial: [u8; MAX_TOKEN_LEN],
    /// How many bytes of it have arrived,
    have: usize,
    /// and how long it is in all. Zero when no token is partial.
    need: usize,
    /// Body bytes still to come.
    body: u32,
}

impl Reader {
    /// A reader at the start of a token.
    pub const fn new() -> Self {
        Self {
            partial: [0; MAX_TOKEN_LEN],
            have: 0,
            need: 0,
            body: 0,
        }
    }

    /// Read one token or one chunk of a body off the front of `input`,
    /// stepping it past what was consumed.
    ///
    /// [`Stop::Pending`] means the input ran out first; what there was of a
    /// token has been taken and kept, so the next call resumes it.
    /// [`Stop::Invalid`] consumes nothing.
    #[inline]
    pub fn read<'a>(&mut self, input: &mut &'a [u8]) -> Result<Event<'a>, Stop> {
        if input.is_empty() {
            return Err(Stop::Pending);
        }

        if self.body != 0 {
            let len = usize::try_from(self.body).map_or(input.len(), |body| body.min(input.len()));
            let (chunk, rest) = input.split_at(len);
            *input = rest;
            self.body -= u32::try_from(len).expect("no more than the body, which is a u32");
            return Ok(Event::Chunk(chunk));
        }

        // A token already half here is completed from `partial`; a fresh
        // one is decoded out of the caller's buffer directly.
        let token = if self.need != 0 {
            let whole = self.fill(input);
            if !whole {
                return Err(Stop::Pending);
            }
            let (token, _) =
                decode(&self.partial[..self.have]).expect("a whole token with a valid first byte");
            token
        } else {
            match decode(input) {
                Ok((token, used)) => {
                    *input = &input[used..];
                    token
                }
                Err(DecodeError::Incomplete { len }) => {
                    self.need = len;
                    self.have = 0;
                    let whole = self.fill(input);
                    debug_assert!(!whole, "a token that needed more should still need more");
                    return Err(Stop::Pending);
                }
                Err(DecodeError::Invalid) => return Err(Stop::Invalid),
            }
        };
        self.have = 0;
        self.need = 0;
        self.body = token.body_len();
        Ok(Event::Token(token))
    }

    /// Move as much of `input` into `partial` as the token still needs.
    /// Answers whether the token is now whole.
    fn fill(&mut self, input: &mut &[u8]) -> bool {
        debug_assert!(self.have < self.need, "no partial token");
        let count = (self.need - self.have).min(input.len());
        let (taken, rest) = input.split_at(count);
        self.partial[self.have..self.have + count].copy_from_slice(taken);
        self.have += count;
        *input = rest;
        self.have == self.need
    }
}

/// Writes tokens into output that is handed over in pieces.
#[derive(Clone, Copy, Debug, Default)]
pub struct Writer {
    /// An encoded token the output had no room to finish.
    parked: [u8; MAX_TOKEN_LEN],
    /// How much of the parked token -- or of the parked chunk's body -- has
    /// gone,
    pos: usize,
    /// and how long it is. Zero when nothing is parked.
    len: usize,
    /// Whether what is parked is a chunk, whose bytes are the caller's.
    chunk: bool,
}

impl Writer {
    /// A writer with nothing parked.
    pub const fn new() -> Self {
        Self {
            parked: [0; MAX_TOKEN_LEN],
            pos: 0,
            len: 0,
            chunk: false,
        }
    }

    /// Whether a token is parked half-written, so the next [`write`]
    /// resumes it whatever it is handed.
    ///
    /// [`write`]: Self::write
    pub fn is_parked(&self) -> bool {
        self.len != 0
    }

    /// Write one token into `out`, stepping it past what was filled.
    ///
    /// For a [`Token::Chunk`], `chunk` is the bytes it stands for (at
    /// least as many as it counts); for any other token it is not read.
    ///
    /// [`Stop::Pending`] means `out` filled first. The token is parked:
    /// the caller makes room and calls again, and the parked token wins
    /// over whatever `token` that call passes. A parked chunk's bytes are
    /// not kept, so the resuming call hands the same `chunk` over again.
    pub fn write(&mut self, out: &mut &mut [u8], token: Token, chunk: &[u8]) -> Result<(), Stop> {
        if self.len == 0 {
            self.pos = 0;
            match token {
                Token::Chunk(len) => {
                    self.len = len as usize;
                    self.chunk = true;
                }
                token => {
                    let encoded = token.encode();
                    let bytes = encoded.as_bytes();
                    self.parked[..bytes.len()].copy_from_slice(bytes);
                    self.len = bytes.len();
                    self.chunk = false;
                }
            }
        }
        let source = if self.chunk {
            chunk
                .get(..self.len)
                .expect("a chunk's bytes are at least as many as its token counts")
        } else {
            &self.parked[..self.len]
        };
        let rest = &source[self.pos..];
        let count = rest.len().min(out.len());
        let (head, tail) = core::mem::take(out).split_at_mut(count);
        head.copy_from_slice(&rest[..count]);
        *out = tail;
        self.pos += count;
        if self.pos == self.len {
            self.len = 0;
            Ok(())
        } else {
            Err(Stop::Pending)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every event `reader` finds in `input`, a chunk as its token.
    fn drain(reader: &mut Reader, mut input: &[u8], out: &mut Vec<Token>) {
        loop {
            match reader.read(&mut input) {
                Ok(Event::Token(tok)) => out.push(tok),
                Ok(Event::Chunk(bytes)) => out.push(Token::Chunk(
                    u32::try_from(bytes.len()).expect("a chunk of a test message"),
                )),
                Err(Stop::Pending) => break,
                Err(stop) => panic!("unexpected {stop:?}"),
            }
        }
        assert!(input.is_empty());
    }

    #[test]
    fn a_token_split_across_calls_is_reassembled() {
        // [1, "ab", 4294967296]
        let msg = b"\x93\x01\xa2ab\xcf\x00\x00\x00\x01\x00\x00\x00\x00";
        let mut whole = Vec::new();
        drain(&mut Reader::new(), msg, &mut whole);
        assert_eq!(
            whole,
            [
                Token::Array(3),
                Token::Uint(1),
                Token::Str(2),
                Token::Chunk(2),
                Token::Uint(1 << 32),
            ]
        );

        // Byte at a time, the string body arrives as two one-byte chunks
        // instead of one two-byte chunk; everything else must match.
        let mut reader = Reader::new();
        let mut dribbled = Vec::new();
        for byte in msg.chunks(1) {
            drain(&mut reader, byte, &mut dribbled);
        }
        assert_eq!(
            dribbled,
            [
                Token::Array(3),
                Token::Uint(1),
                Token::Str(2),
                Token::Chunk(1),
                Token::Chunk(1),
                Token::Uint(1 << 32),
            ]
        );
    }

    #[test]
    fn every_split_of_a_message_reads_the_same_tokens() {
        // {"k": -70000, ext(5, 3 bytes): [bin(300 bytes), 1.5]}
        let mut msg = b"\x82\xa1k\xd2\xff\xfe\xee\x90\xc7\x03\x05abc\x92\xc5\x01\x2c".to_vec();
        msg.extend_from_slice(&[7; 300]);
        msg.extend_from_slice(b"\xca\x3f\xc0\x00\x00");
        let scalars = |toks: &[Token]| -> Vec<Token> {
            toks.iter()
                .copied()
                .filter(|tok| tok.kind() != crate::Kind::Chunk)
                .collect()
        };
        let mut whole = Vec::new();
        drain(&mut Reader::new(), &msg, &mut whole);
        assert_eq!(
            scalars(&whole),
            [
                Token::Map(2),
                Token::Str(1),
                Token::Int(-70000),
                Token::Ext { ty: 5, len: 3 },
                Token::Array(2),
                Token::Bin(300),
                Token::Float(1.5),
            ]
        );
        for at in 1..msg.len() {
            let mut reader = Reader::new();
            let mut split = Vec::new();
            drain(&mut reader, &msg[..at], &mut split);
            drain(&mut reader, &msg[at..], &mut split);
            assert_eq!(scalars(&split), scalars(&whole), "split at {at}");
        }
    }

    #[test]
    fn a_body_is_handed_back_as_chunks_of_whatever_is_available() {
        let mut reader = Reader::new();
        let mut input: &[u8] = b"\xa5hello";
        assert_eq!(reader.read(&mut input), Ok(Event::Token(Token::Str(5))));
        let mut input: &[u8] = b"hel";
        assert_eq!(reader.read(&mut input), Ok(Event::Chunk(b"hel")));
        let mut input: &[u8] = b"lo\x01";
        assert_eq!(reader.read(&mut input), Ok(Event::Chunk(b"lo")));
        assert_eq!(reader.read(&mut input), Ok(Event::Token(Token::Uint(1))));
        assert!(input.is_empty());
        assert_eq!(reader.read(&mut input), Err(Stop::Pending));
    }

    #[test]
    fn an_invalid_byte_is_not_consumed() {
        let mut bad: &[u8] = b"\xc1";
        assert_eq!(Reader::new().read(&mut bad), Err(Stop::Invalid));
        assert_eq!(bad.len(), 1);
    }

    #[test]
    fn a_token_wider_than_the_output_is_parked_and_resumed() {
        let mut writer = Writer::new();
        let mut buf = [0u8; 4];
        let mut out = &mut buf[..];
        assert_eq!(
            writer.write(&mut out, Token::Uint(u64::MAX), &[]),
            Err(Stop::Pending)
        );
        assert!(out.is_empty());
        assert_eq!(buf, [0xcf, 0xff, 0xff, 0xff]);
        assert!(writer.is_parked());
        // The parked token wins over the argument.
        let mut buf = [0u8; 16];
        let mut out = &mut buf[..];
        assert_eq!(writer.write(&mut out, Token::Nil, &[]), Ok(()));
        assert_eq!(out.len(), 11);
        assert_eq!(&buf[..5], &[0xff, 0xff, 0xff, 0xff, 0xff]);
        assert!(!writer.is_parked());
    }

    #[test]
    fn a_chunk_is_written_from_the_body_it_is_handed_again() {
        let mut writer = Writer::new();
        let body = b"hello";
        let mut first = [0u8; 3];
        let mut out = &mut first[..];
        assert_eq!(
            writer.write(&mut out, Token::Chunk(5), body),
            Err(Stop::Pending)
        );
        assert!(writer.is_parked());
        let mut rest = [0u8; 8];
        let mut out = &mut rest[..];
        assert_eq!(writer.write(&mut out, Token::Nil, body), Ok(()));
        assert_eq!(out.len(), 6);
        assert_eq!((&first[..], &rest[..2]), (&b"hel"[..], &b"lo"[..]));
        assert!(!writer.is_parked());
    }

    #[test]
    fn an_empty_chunk_writes_nothing_and_is_done() {
        let mut writer = Writer::new();
        let mut buf = [0u8; 1];
        let mut out = &mut buf[..];
        assert_eq!(writer.write(&mut out, Token::Chunk(0), &[]), Ok(()));
        assert_eq!(out.len(), 1);
    }
}
