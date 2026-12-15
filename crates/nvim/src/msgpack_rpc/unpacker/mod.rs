#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

//! Incremental msgpack-rpc decoding.
//!
//! The unpacker is fed whatever bytes have arrived and resumes wherever it
//! stopped, so it must never advance past a point it cannot recover from: the
//! read cursor is only committed once a stage has been decoded in full. See
//! [`protocol`] for the stages.
//!
//! Message bodies go through the codec's tree walk ([`Parser`]), with
//! [`BodyWalk`] building owned `Object`s as the tokens arrive: each node of
//! the walk holds the object it is building, and hands it to its parent when
//! it is complete. `redraw` notifications from a UI server bypass that — a
//! `grid_line` event would otherwise allocate an object per screen cell —
//! and are decoded a token at a time straight into the shared line buffers.

use crate::types::api::{
    MESSAGE_TYPE_NOTIFICATION, MESSAGE_TYPE_REDRAW_EVENT, MESSAGE_TYPE_RESPONSE,
};
use core::ffi::c_int;

use crate::api::private::dispatch::{NO_HANDLER, msgpack_rpc_get_handler_for};
use crate::grid::defs::GridLineEvent;
use crate::msgpack_rpc::handler::{ApiDispatchFn, MsgpackRpcRequestHandler};
use crate::narrow::msgpack_uint_as_u32;
use crate::types::{Error, MessageType, Object};
use crate::ui::state::UIClientHandler;
use crate::ui_client::handle_ui_client_redraw;
pub(crate) use apivalue::unpack::unpack_integer_token;
use apivalue::unpack::{BodyWalk, Building};
use msgpack::{Event, Parser, Reader, Stop, Token};

pub mod protocol;
pub mod redraw;

pub const UNPACK_TYPE_STRING_ARRAY: c_int = -1;

/// A channel's decoder: the walk in progress, the header it read, and the
/// message it is assembling.
#[derive(Debug)]
pub struct Unpacker {
    pub(crate) parser: Parser<Building>,
    /// The header's own tokenizer, reset whenever a header has to wait for
    /// more bytes.
    reader: Reader,
    pub state: c_int,
    pub type_0: MessageType,
    pub request_id: u32,
    pub method_name_len: usize,
    pub handler: MsgpackRpcRequestHandler,
    pub error: Object,
    pub result: Object,
    pub unpack_error: Error,
    pub nevents: c_int,
    pub ncalls: c_int,
    pub ui_handler: UIClientHandler,
    pub grid_line_event: GridLineEvent,
    pub has_grid_line_event: bool,
}

impl Default for Unpacker {
    fn default() -> Self {
        Self::new()
    }
}

impl Unpacker {
    /// A decoder between messages.
    pub fn new() -> Self {
        Unpacker {
            parser: Parser::new(),
            reader: Reader::new(),
            state: protocol::HEADER,
            type_0: 0,
            request_id: 0,
            method_name_len: 0,
            handler: NO_HANDLER,
            error: Object::Nil,
            result: Object::Nil,
            unpack_error: Error::none(),
            nevents: 0,
            ncalls: 0,
            ui_handler: UIClientHandler {
                name: core::ptr::null(),
                fn_0: None,
            },
            grid_line_event: GridLineEvent::default(),
            has_grid_line_event: false,
        }
    }

    /// Decodes as far as `input` allows, advancing it past what was used.
    ///
    /// Returns whether a whole message — or, for a redraw batch, a whole
    /// event — is now available in the unpacker.
    ///
    /// Once the stream has been refused (`state` is `INVALID`) nothing more
    /// is decoded: the channel is closing, but bytes already queued for it
    /// (an internal channel's writes, a read in flight) still arrive here.
    /// Upstream asserts instead.
    pub fn advance(&mut self, input: &mut &[u8]) -> bool {
        if self.state < 0 {
            return false;
        }
        self.has_grid_line_event = false;

        if self.state == protocol::HEADER {
            if !self.parse_header(input) {
                return false;
            }
            // `handle_ui_client_redraw` is the handler the dispatch table
            // hands back for the `redraw` method.
            let is_redraw = self.handler.fn_0.is_some_and(|f| {
                core::ptr::fn_addr_eq(f, handle_ui_client_redraw as ApiDispatchFn)
            });
            if self.type_0 == MESSAGE_TYPE_NOTIFICATION && is_redraw {
                self.type_0 = MESSAGE_TYPE_REDRAW_EVENT;
                self.state = protocol::REDRAW_EVENTS;
            } else {
                self.state = if self.type_0 == MESSAGE_TYPE_RESPONSE {
                    protocol::RESPONSE_ERROR
                } else {
                    protocol::BODY
                };
            }
        }

        // A grid_line event decodes itself; every other body goes through
        // the tree walk below.
        let mut body_is_unpacked = false;
        if self.state >= protocol::REDRAW_EVENTS && self.state != protocol::REDRAW_ARGS_DONE {
            if !redraw::unpacker_parse_redraw(self, input) {
                return false;
            }
            if self.state == protocol::GRID_LINE_WRAP {
                self.has_grid_line_event = true;
                body_is_unpacked = true;
            } else {
                debug_assert!(self.state == protocol::REDRAW_ARGS);
                self.state = protocol::REDRAW_ARGS_DONE;
            }
        }

        loop {
            if !body_is_unpacked {
                let Unpacker { parser, result, .. } = self;
                let status = parser.parse(input, &mut BodyWalk::new(result));
                if status == Err(Stop::Pending) {
                    return false;
                }
                if status.is_err() {
                    self.unpack_error = Error::validation(c"failed to parse msgpack");
                    self.state = protocol::INVALID;
                    return false;
                }
            }
            body_is_unpacked = false;

            match self.state {
                protocol::RESPONSE_ERROR => {
                    self.error = self.result.take();
                    self.state = protocol::BODY;
                }
                protocol::BODY => {
                    self.state = protocol::HEADER;
                    return true;
                }
                protocol::REDRAW_ARGS_DONE | protocol::GRID_LINE_WRAP => {
                    self.ncalls -= 1;
                    self.state =
                        protocol::stage_after_redraw_call(self.state, self.ncalls, self.nevents);
                    return true;
                }
                _ => unreachable!("the unpacker lost track of its stage"),
            }
        }
    }

    /// Reads `[type, id?, method?, ...]` and leaves `input` on the body.
    ///
    /// The header is assumed to be small — around ten bytes plus the method
    /// name — so rather than tracking sub-states it refuses to advance the
    /// stream until the whole thing has arrived.
    fn parse_header(&mut self, input: &mut &[u8]) -> bool {
        debug_assert!(!self.unpack_error.is_set());
        let mut data = *input;
        match self.read_header(&mut data) {
            Ok(()) => {
                *input = data;
                true
            }
            Err(HeaderStop::Incomplete) => {
                // Recover by retrying from scratch once more data is
                // available.
                self.reader = Reader::new();
                false
            }
            Err(HeaderStop::Invalid) => {
                self.unpack_error = Error::validation(c"failed to decode msgpack");
                self.state = protocol::INVALID;
                false
            }
        }
    }

    /// The header's tokens, in order. Every refusal is an error except
    /// running out of bytes; see [`HeaderStop`].
    fn read_header(&mut self, data: &mut &[u8]) -> Result<(), HeaderStop> {
        let reader = &mut self.reader;
        let Event::Token(Token::Array(array_length @ 3..=4)) = next_header_event(reader, data)?
        else {
            return Err(HeaderStop::Invalid);
        };

        let Event::Token(Token::Uint(message_type)) = next_header_event(reader, data)? else {
            return Err(HeaderStop::Invalid);
        };
        let message_type = msgpack_uint_as_u32(message_type);
        if !protocol::header_shape_is_valid(array_length as usize, message_type) {
            return Err(HeaderStop::Invalid);
        }
        self.type_0 = message_type.cast_signed();
        self.request_id = 0;

        if self.type_0 != MESSAGE_TYPE_NOTIFICATION {
            let Event::Token(Token::Uint(id)) = next_header_event(reader, data)? else {
                return Err(HeaderStop::Invalid);
            };
            self.request_id = msgpack_uint_as_u32(id);
        }

        if self.type_0 != MESSAGE_TYPE_RESPONSE {
            let len = match next_header_event(reader, data)? {
                Event::Token(Token::Str(len) | Token::Bin(len))
                    if len <= protocol::METHOD_NAME_MAX =>
                {
                    len as usize
                }
                _ => return Err(HeaderStop::Invalid),
            };
            self.method_name_len = len;
            // An empty name has no bytes to wait for.
            let mut name = &[][..];
            if len > 0 {
                let Event::Chunk(bytes) = next_header_event(reader, data)? else {
                    unreachable!("a string's bytes follow its header");
                };
                name = bytes;
            }
            if name.len() < len {
                return Err(HeaderStop::Incomplete);
            }
            // An unknown method leaves `handler.fn` null, which the dispatch
            // layer reports once the arguments have been read; why it did
            // not resolve waits in the unpacker's own error slot.
            self.handler = match msgpack_rpc_get_handler_for(name) {
                Ok(handler) => handler,
                Err(e) => {
                    self.unpack_error = e;
                    NO_HANDLER
                }
            };
        }
        Ok(())
    }
}

/// Why a header could not be read yet.
#[derive(Debug)]
enum HeaderStop {
    /// Not all of it has arrived; it is read again from the start.
    Incomplete,
    /// It is not a msgpack-rpc header.
    Invalid,
}

/// The header's next token, or the bytes of its method name.
fn next_header_event<'a>(
    reader: &mut Reader,
    data: &mut &'a [u8],
) -> Result<Event<'a>, HeaderStop> {
    reader.read(data).map_err(|stop| match stop {
        Stop::Invalid => HeaderStop::Invalid,
        _ => HeaderStop::Incomplete,
    })
}

/// Decodes one complete object from `data`.
///
/// Unlike the streaming path this needs the whole value up front; anything
/// left over is an error rather than the start of the next message.
pub fn unpack(data: &[u8]) -> Result<Object, Error> {
    apivalue::unpack(data).map_err(|refused| Error::exception(refused.message()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A refused stream stays refused: the next bytes, valid or not, decode
    /// nothing and leave the state alone (it was a `debug_assert!` that a
    /// closing self-connected channel tripped).
    #[test]
    fn a_refused_stream_decodes_nothing_more() {
        let mut unpacker = Unpacker::new();
        let mut input: &[u8] = &[0xc1];
        assert!(!unpacker.advance(&mut input));
        assert_eq!(unpacker.state, protocol::INVALID);
        assert!(unpacker.unpack_error.is_set());

        // A whole notification, `[2, "nvim_get_mode", []]`.
        let mut input: &[u8] = b"\x93\x02\xadnvim_get_mode\x90";
        assert!(!unpacker.advance(&mut input));
        assert_eq!(unpacker.state, protocol::INVALID);
        assert_eq!(input.len(), 17);
    }
}
