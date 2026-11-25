//! The msgpack-RPC framing layer.
//!
//! A msgpack-RPC message is an array of three or four items whose first two
//! are always `[type, id]` (`[type]` for a notification). This module reads
//! and writes exactly that envelope; the method name, the arguments and the
//! result are the *caller's* to read from or write to the same stream, which
//! is why [`Session::receive`] hands the input back mid-message.
//!
//! Writing one needs no state but the next request id: an envelope is a
//! handful of bytes ([`Envelope`]) the caller puts in front of the body.
//! Reading needs a [`Session`], which also remembers what each outstanding
//! request left with it, so a response comes back with its request's own
//! handle.
//!
//! Ported from libmpack, Copyright (c) 2016 Thiago de Arruda, under the
//! MIT license; the notice is reproduced in licenses/libmpack-LICENSE.txt.

use std::collections::HashMap;

use crate::stream::{Event, Reader, Stop};
use crate::token::Token;

/// The envelope's `type` field.
const TYPE_REQUEST: u64 = 0;
const TYPE_RESPONSE: u64 = 1;
const TYPE_NOTIFICATION: u64 = 2;

/// An incoming message's envelope. Its body -- a request's method and
/// arguments, a response's error and result, a notification's method and
/// arguments -- is what the input holds next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Message<T> {
    Request {
        id: u32,
    },
    /// The answer to the request [`Session::request`] sent as `id`, with
    /// what that call left for it.
    Response {
        id: u32,
        data: T,
    },
    Notification,
}

/// Why an incoming envelope is not (yet) a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unreceived {
    /// The input ran out first: hand over more.
    Pending,
    /// The bytes are not msgpack.
    NotMsgpack,
    /// The envelope is not an array.
    NotArray,
    /// The array's length does not fit its type.
    ArrayLength,
    /// The type is not 0, 1 or 2.
    Type,
    /// The id is not an unsigned integer of at most 32 bits.
    MessageId,
    /// A response names no outstanding request.
    ResponseId,
}

/// The head of an outgoing message: its bytes, to be followed by the body.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Envelope {
    /// An array header, a type and a 32-bit id at their widest.
    buf: [u8; 7],
    len: usize,
}

impl Envelope {
    fn new(len: u32, msg_type: u64, id: Option<u32>) -> Envelope {
        let mut envelope = Envelope {
            buf: [0; 7],
            len: 0,
        };
        let id = id.map(|id| Token::Uint(u64::from(id)));
        for token in [Some(Token::Array(len)), Some(Token::Uint(msg_type)), id]
            .into_iter()
            .flatten()
        {
            let encoded = token.encode();
            let bytes = encoded.as_bytes();
            envelope.buf[envelope.len..envelope.len + bytes.len()].copy_from_slice(bytes);
            envelope.len += bytes.len();
        }
        envelope
    }

    /// The bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl AsRef<[u8]> for Envelope {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}

/// The envelope of a response to the request `id`: `[1, id`, and the error
/// and the result follow.
pub fn reply(id: u32) -> Envelope {
    Envelope::new(4, TYPE_RESPONSE, Some(id))
}

/// The envelope of a notification: `[2`, and the method and its arguments
/// follow.
pub fn notification() -> Envelope {
    Envelope::new(3, TYPE_NOTIFICATION, None)
}

/// How far into an incoming envelope a session is.
#[derive(Clone, Copy, Debug, Default)]
enum Receiving {
    /// At the array that opens a message.
    #[default]
    Array,
    /// At the type, in an array of this many items.
    Type { len: u32 },
    /// At the id of a request, or else of a response.
    Id { request: bool },
}

/// One connection's envelope state: where the incoming stream is, the next
/// request id, and what each outstanding request left to be handed back
/// with its response (a `T`).
#[derive(Clone, Debug)]
pub struct Session<T> {
    reader: Reader,
    receiving: Receiving,
    request_id: u32,
    outstanding: HashMap<u32, T>,
}

impl<T> Default for Session<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Session<T> {
    /// No partial message, no request outstanding.
    pub fn new() -> Self {
        Session {
            reader: Reader::new(),
            receiving: Receiving::Array,
            request_id: 0,
            outstanding: HashMap::new(),
        }
    }

    /// The envelope of a new request: `[0, id`, and the method and its
    /// arguments follow. `data` is kept until the response to that id
    /// arrives, and comes back with it.
    pub fn request(&mut self, data: T) -> Envelope {
        // Skip an id that is still outstanding from before the counter
        // last wrapped.
        let id = loop {
            let id = self.request_id;
            // `% 0xffffffff` (not `+ 1`) is upstream's: id 0xffffffff never
            // appears, which costs one id out of four billion.
            self.request_id = self.request_id.wrapping_add(1) % 0xffff_ffff;
            if !self.outstanding.contains_key(&id) {
                break id;
            }
        };
        self.outstanding.insert(id, data);
        Envelope::new(4, TYPE_REQUEST, Some(id))
    }

    /// How many requests are waiting for their response.
    pub fn outstanding(&self) -> usize {
        self.outstanding.len()
    }

    /// Read an envelope off the front of `input`, stepping it past what
    /// was consumed: on `Ok`, to the message's body.
    ///
    /// [`Unreceived::Pending`] asks for more input and resumes. After any
    /// other error the stream is not a msgpack-RPC stream and the session
    /// does not try to find the next message in it.
    pub fn receive(&mut self, input: &mut &[u8]) -> Result<Message<T>, Unreceived> {
        loop {
            let token = match self.reader.read(input) {
                Ok(Event::Token(token)) => token,
                Ok(Event::Chunk(bytes)) => Token::Chunk(
                    u32::try_from(bytes.len()).expect("a chunk is at most a body's length"),
                ),
                Err(Stop::Invalid) => return Err(Unreceived::NotMsgpack),
                Err(_) => return Err(Unreceived::Pending),
            };
            if let Some(message) = self.receive_token(token)? {
                return Ok(message);
            }
        }
    }

    /// Feed one token of an incoming envelope: the message it closes, or
    /// `None` while there is more of the envelope to come.
    fn receive_token(&mut self, token: Token) -> Result<Option<Message<T>>, Unreceived> {
        let message = match self.receiving {
            Receiving::Array => {
                let Token::Array(len) = token else {
                    return Err(Unreceived::NotArray);
                };
                if !(3..=4).contains(&len) {
                    return Err(Unreceived::ArrayLength);
                }
                self.receiving = Receiving::Type { len };
                return Ok(None);
            }
            Receiving::Type { len } => {
                let Token::Uint(msg_type @ TYPE_REQUEST..=TYPE_NOTIFICATION) = token else {
                    return Err(Unreceived::Type);
                };
                // The type also fixes the array's length.
                let notification = msg_type == TYPE_NOTIFICATION;
                if len != if notification { 3 } else { 4 } {
                    return Err(Unreceived::ArrayLength);
                }
                if !notification {
                    self.receiving = Receiving::Id {
                        request: msg_type == TYPE_REQUEST,
                    };
                    return Ok(None);
                }
                Message::Notification
            }
            Receiving::Id { request } => {
                let id = match token {
                    Token::Uint(id) => u32::try_from(id).ok(),
                    _ => None,
                };
                let id = id.ok_or(Unreceived::MessageId)?;
                if request {
                    Message::Request { id }
                } else {
                    // A response has to name a request that is still open;
                    // that is what carries the caller's own handle back.
                    let data = self.outstanding.remove(&id);
                    Message::Response {
                        id,
                        data: data.ok_or(Unreceived::ResponseId)?,
                    }
                }
            }
        };
        self.receiving = Receiving::Array;
        Ok(Some(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn envelopes_are_the_array_the_type_and_the_id() {
        let mut session = Session::new();
        assert_eq!(session.request(()).as_bytes(), b"\x94\x00\x00");
        assert_eq!(session.request(()).as_bytes(), b"\x94\x00\x01");
        assert_eq!(reply(7).as_bytes(), b"\x94\x01\x07");
        assert_eq!(
            reply(u32::MAX).as_bytes(),
            b"\x94\x01\xce\xff\xff\xff\xff",
            "the widest envelope"
        );
        assert_eq!(notification().as_bytes(), b"\x93\x02");
    }

    #[test]
    fn a_response_comes_back_with_its_request_s_handle() {
        let mut session = Session::new();
        assert_eq!(session.request(42).as_bytes(), b"\x94\x00\x00");
        assert_eq!(session.request(43).as_bytes(), b"\x94\x00\x01");
        assert_eq!(session.outstanding(), 2);
        let mut input: &[u8] = b"\x94\x01\x01\xc0\xc0";
        assert_eq!(
            session.receive(&mut input),
            Ok(Message::Response { id: 1, data: 43 })
        );
        assert_eq!(input, b"\xc0\xc0", "the body is the caller's");
        let mut input: &[u8] = b"\x94\x01\x00";
        assert_eq!(
            session.receive(&mut input),
            Ok(Message::Response { id: 0, data: 42 })
        );
        assert_eq!(session.outstanding(), 0);
    }

    #[test]
    fn a_response_to_nothing_is_refused() {
        let mut session = Session::<()>::new();
        let mut input: &[u8] = b"\x94\x01\x00";
        assert_eq!(session.receive(&mut input), Err(Unreceived::ResponseId));
    }

    #[test]
    fn an_id_still_outstanding_is_skipped_when_the_counter_wraps() {
        let mut session = Session::new();
        session.request(0);
        session.request_id = 0;
        assert_eq!(session.request(1).as_bytes(), b"\x94\x00\x01");
        session.request_id = 0xffff_fffe;
        assert_eq!(
            session.request(2).as_bytes(),
            b"\x94\x00\xce\xff\xff\xff\xfe"
        );
        assert_eq!(session.request_id, 0, "0xffffffff is never an id");
    }

    #[test]
    fn requests_and_notifications_are_received() {
        let mut session = Session::<()>::new();
        let mut input: &[u8] = b"\x94\x00\xcd\x01\x00\x93\x02\xa1m";
        assert_eq!(
            session.receive(&mut input),
            Ok(Message::Request { id: 256 })
        );
        assert_eq!(session.receive(&mut input), Ok(Message::Notification));
        assert_eq!(input, b"\xa1m");
    }

    #[test]
    fn an_envelope_split_anywhere_resumes() {
        let bytes = b"\x94\x00\xce\x00\x01\x00\x00";
        for at in 0..bytes.len() {
            let mut session = Session::<()>::new();
            let mut first = &bytes[..at];
            assert_eq!(
                session.receive(&mut first),
                Err(Unreceived::Pending),
                "{at}"
            );
            let mut rest = &bytes[at..];
            assert_eq!(
                session.receive(&mut rest),
                Ok(Message::Request { id: 65536 }),
                "{at}"
            );
        }
    }

    #[test]
    fn an_envelope_is_rejected_before_its_body_is_read() {
        let receive = |bytes: &[u8]| {
            let mut input = bytes;
            Session::<()>::new().receive(&mut input)
        };
        assert_eq!(receive(b"\x03"), Err(Unreceived::NotArray));
        assert_eq!(receive(b"\x92"), Err(Unreceived::ArrayLength));
        assert_eq!(receive(b"\x95"), Err(Unreceived::ArrayLength));
        assert_eq!(receive(b"\x94\x03"), Err(Unreceived::Type));
        assert_eq!(receive(b"\x94\xff"), Err(Unreceived::Type));
        // A four-item array is a request or a response, not a notification,
        // and a three-item one is nothing else.
        assert_eq!(receive(b"\x94\x02"), Err(Unreceived::ArrayLength));
        assert_eq!(receive(b"\x93\x00"), Err(Unreceived::ArrayLength));
        assert_eq!(receive(b"\x94\x00\xff"), Err(Unreceived::MessageId));
        assert_eq!(receive(b"\x94\x00\xa1"), Err(Unreceived::MessageId));
        assert_eq!(
            receive(b"\x94\x00\xcf\x00\x00\x00\x01\x00\x00\x00\x00"),
            Err(Unreceived::MessageId)
        );
        assert_eq!(receive(b"\xc1"), Err(Unreceived::NotMsgpack));
    }
}
