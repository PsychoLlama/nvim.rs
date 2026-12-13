#![forbid(unsafe_code)]

//! The receiving half of an RPC channel: the read callback, the drain loop,
//! and where each decoded message goes.
//!
//! Split out of [`super`] because the two halves of the channel barely touch:
//! everything here starts at bytes the transport handed over and ends at a
//! handler, a waiting call frame or a closed channel.
//!
//! Each message is decoded, and routed as far as routing runs no user code,
//! inside one borrow of the channel ([`next_message`]); what is left — a
//! handler run on the spot, a refusal sent back, a redraw applied — runs
//! after the borrow ends, so it may reach the channel table itself.

use crate::types::api::{ERROR_TYPE_EXCEPTION, MESSAGE_TYPE_NOTIFICATION};
use crate::types::api::{MESSAGE_TYPE_REDRAW_EVENT, MESSAGE_TYPE_REQUEST, MESSAGE_TYPE_RESPONSE};
use core::ffi::{CStr, c_int, c_void};

use crate::api::private::dispatch_wrappers::{
    handle_nvim_error_event, handle_nvim_get_mode, handle_nvim_ui_try_resize,
};
use crate::api_error;
use crate::channel::defs::{Channel, RpcState};
use crate::channel::{channel_decref, with_channel};
use crate::grid::defs::GridLineEvent;
use crate::log::{LOGLVL_DBG, LOGLVL_ERR, LOGLVL_INF, logmsg};
use crate::message_fmt::msg_cstr_opt;
use crate::message_fmt::{msg_addr, msg_bytes};
use crate::msgpack_rpc::channel::CH_BEFORE_BLOCKING_EVENTS;
use crate::msgpack_rpc::handler::{ApiDispatchFn, MsgpackRpcRequestHandler};
use crate::os::input::input_blocking;
use crate::os::libc::{uint32_t, uint64_t};
use crate::startup::UI_CLIENT_ATTACHED;
use crate::startup::UI_CLIENT_CHANNEL_ID;
use crate::types::{Array, Error, MessageType, Object};
use crate::ui::state::RESIZE_EVENTS;
use crate::ui_client::{ui_client_event_raw_line, ui_client_set_error_exit};
use eventloop::queue::{put_job, put_job_in, put_job_on_either};

use super::envelope::serialize_response;
use super::known::*;
use super::{chan_close_on_err, close_message, trace};

// ---------------------------------------------------------------------------
// Receiving
// ---------------------------------------------------------------------------

/// The channel's read callback: decodes as much of `bytes` as it can and
/// reports how many were consumed. `from` is the stream, for the log.
pub(crate) fn receive_msgpack(id: uint64_t, from: *const c_void, bytes: &[u8], eof: bool) -> usize {
    logmsg!(
        LOGLVL_DBG,
        c"receive_msgpack",
        211,
        "ch {}: parsing {} bytes from msgpack Stream: {}",
        id,
        bytes.len(),
        msg_addr(from)
    );

    let mut consumed = 0;
    if !bytes.is_empty() {
        let (left, rejected) = parse_msgpack_reporting(id, bytes);
        // A rejected message leaves the position meaningless; consuming
        // nothing keeps the buffer for the close path to report on.
        if !rejected {
            consumed = bytes.len() - left;
        }
    }
    if eof {
        let msg = close_message(c"ch %lu was closed by the peer", &[id.into()]);
        chan_close_on_err(id, &msg, LOGLVL_INF);
    }
    consumed
}

/// Drains whole messages out of `bytes` and routes each one; answers how
/// many bytes are left over.
pub(super) fn parse_msgpack(id: uint64_t, bytes: &[u8]) -> usize {
    parse_msgpack_reporting(id, bytes).0
}

/// [`parse_msgpack`], and whether the decoder rejected the stream.
fn parse_msgpack_reporting(id: uint64_t, bytes: &[u8]) -> (usize, bool) {
    let mut input = bytes;
    loop {
        // Messages that route without running anything -- a response, a
        // queued request -- are drained inside the one borrow.
        let step = with_channel(id, |chan| {
            loop {
                match next_message(chan, &mut input) {
                    Step::Routed => {}
                    step => break step,
                }
            }
        });
        let Some(step) = step else {
            return (input.len(), false);
        };
        match step {
            Step::Wait => return (input.len(), false),
            Step::Rejected(why) => {
                server_sent_invalid(id, why.to_bytes());
                chan_close_on_err(id, why.to_bytes(), LOGLVL_INF);
                return (input.len(), true);
            }
            Step::Close(why, level) => {
                server_sent_invalid(id, &why);
                chan_close_on_err(id, &why, level);
                return (input.len(), false);
            }
            Step::Routed => unreachable!("drained above"),
            Step::Run(request) => request_event(request),
            Step::Refuse(request, error) => send_error(&request, &error),
            Step::Redraw(redraw) => dispatch_redraw(redraw),
        }
    }
}

/// What the decoder made of the next message, once it has been routed as
/// far as can be done with the channel borrowed.
#[derive(Debug)]
enum Step {
    /// No whole message yet.
    Wait,
    /// The stream is not msgpack-rpc, and why.
    Rejected(std::ffi::CString),
    /// The message breaks the protocol: close the channel with this message.
    Close(Vec<u8>, c_int),
    /// Answered a call, or queued a request: nothing left to do.
    Routed,
    /// A fast request, to run right here.
    Run(Request),
    /// A request whose method did not resolve, and why.
    Refuse(Request, Error),
    /// A `redraw` event for this UI client.
    Redraw(Redraw),
}

/// One `redraw` event, decoded.
#[derive(Debug)]
enum Redraw {
    /// A `grid_line`, decoded straight into the shared line buffers.
    Line(GridLineEvent),
    /// Any other event, with its arguments.
    Event(Option<fn(Array)>, Object),
}

/// A request or notification on its way to its handler. It holds a
/// reference to its channel, which [`request_event`] drops.
#[derive(Debug)]
struct Request {
    channel: uint64_t,
    type_0: MessageType,
    handler: MsgpackRpcRequestHandler,
    args: Array,
    request_id: uint32_t,
}

/// Decode the next message out of `input` and route it.
fn next_message(chan: &mut Channel, input: &mut &[u8]) -> Step {
    let id = chan.id;
    let RpcState {
        unpacker,
        call_stack,
        client_type,
        next_request_id,
        ..
    } = &mut chan.rpc;
    let Some(p) = unpacker.as_deref_mut() else {
        return Step::Wait;
    };
    if !p.advance(input) {
        if p.state < 0 {
            let why = p.unpack_error.message_or_empty().to_owned();
            p.unpack_error.clear();
            return Step::Rejected(why);
        }
        return Step::Wait;
    }
    match p.type_0 {
        MESSAGE_TYPE_REDRAW_EVENT => Step::Redraw(if p.has_grid_line_event {
            p.has_grid_line_event = false;
            Redraw::Line(core::mem::take(&mut p.grid_line_event))
        } else {
            Redraw::Event(p.ui_handler.fn_0, p.result.take())
        }),
        MESSAGE_TYPE_RESPONSE => {
            // Hand the response to the call that is waiting for it.
            let found = call_stack.find(p.request_id);
            if found.is_none() && p.request_id < *next_request_id {
                // The answer to a request that timed out: drop it.
                logmsg!(
                    LOGLVL_DBG,
                    c"parse_msgpack",
                    271,
                    "ch {}: discarding response id={}",
                    id,
                    p.request_id
                );
                drop(p.result.take());
                drop(p.error.take());
                return Step::Routed;
            }
            let frame = found.and_then(|(frame, newest)| {
                (*client_type == CLIENT_TYPE_MSGPACK_RPC || newest).then_some(frame)
            });
            let Some(frame) = frame else {
                let msg = close_message(
                    c"ch %lu (type=%u) returned a response with an unknown request id %u. Ensure the client is properly synchronized",
                    &[id.into(), client_type.cast_unsigned().into(), p.request_id.into()],
                );
                return Step::Close(msg, LOGLVL_ERR);
            };
            frame.returned = true;
            frame.errored = !p.error.is_nil();
            frame.result = if frame.errored {
                p.error.take()
            } else {
                p.result.take()
            };
            trace::log_response(trace::RECV, id, frame.errored, p.request_id);
            Step::Routed
        }
        _ => {
            let req_id = (p.type_0 != MESSAGE_TYPE_NOTIFICATION).then_some(p.request_id);
            trace::log_call(trace::RECV, id, req_id, p.handler.name);
            let Some(args) = p.result.take().into_array() else {
                let why = b"msgpack-rpc request args must be an array".to_vec();
                return Step::Close(why, LOGLVL_ERR);
            };
            let request = Request {
                channel: id,
                type_0: p.type_0,
                handler: p.handler,
                args,
                request_id: p.request_id,
            };
            // SECURITY: refuse API calls from an untrusted peer, or a
            // malicious (remote) server could run arbitrary code in this
            // process. Its error events are still taken.
            if !chan.trust
                && let Some(handler_fn) = request.handler.fn_0
                && !core::ptr::fn_addr_eq(handler_fn, handle_nvim_error_event as ApiDispatchFn)
            {
                let name = msg_cstr_opt(request.handler.name);
                let why = api_error!(
                    ERROR_TYPE_EXCEPTION,
                    "Rejected API call from untrusted peer: {name}"
                );
                return Step::Refuse(request, why);
            }
            // The decoder could not resolve a handler, so `unpack_error` says
            // why.
            if request.handler.fn_0.is_none() {
                let why = core::mem::take(&mut p.unpack_error);
                return Step::Refuse(request, why);
            }
            let method_name_len = p.method_name_len;
            schedule(chan, request, method_name_len)
        }
    }
}

/// Decides where a request runs: here, on the channel's queue, or on the
/// queue that is drained just before the editor blocks for input. The
/// request takes a reference to the channel, whichever it is.
fn schedule(chan: &mut Channel, request: Request, method_name_len: usize) -> Step {
    debug_assert!(
        request.type_0 == MESSAGE_TYPE_REQUEST || request.type_0 == MESSAGE_TYPE_NOTIFICATION
    );
    let handler = request.handler;
    let handler_fn = handler.fn_0.expect("a resolved handler");
    chan.refcount.retain();
    if handler.fast {
        // A "fast" handler may run from the read callback — except
        // `nvim_get_mode`, whose answer is only meaningful once the editor is
        // about to wait for input.
        let is_get_mode = core::ptr::fn_addr_eq(handler_fn, handle_nvim_get_mode as ApiDispatchFn);
        if is_get_mode && !input_blocking() {
            put_job_in(&CH_BEFORE_BLOCKING_EVENTS, job(request));
            return Step::Routed;
        }
        return Step::Run(request);
    }

    // A resize has to be seen by whichever of the two queues is drained
    // first, and run only once.
    let is_resize = core::ptr::fn_addr_eq(handler_fn, handle_nvim_ui_try_resize as ApiDispatchFn);
    if is_resize {
        put_job_on_either(&chan.events, &RESIZE_EVENTS, job(request));
        return Step::Routed;
    }
    put_job(&chan.events, job(request));
    // The handler's name is the method's, of which the wire carried
    // `method_name_len` bytes.
    let name = handler.name.map_or(&b""[..], CStr::to_bytes);
    let name = msg_bytes(&name[..method_name_len.min(name.len())]);
    logmsg!(LOGLVL_DBG, c"handle_request", 347, "RPC: scheduled {name}");
    Step::Routed
}

/// The queued form of a request.
fn job(request: Request) -> impl FnOnce() + 'static {
    move || request_event(request)
}

/// Applies a `redraw` event from the server this UI client is attached to.
fn dispatch_redraw(redraw: Redraw) {
    if !UI_CLIENT_ATTACHED.get() {
        return;
    }
    match redraw {
        Redraw::Line(event) => ui_client_event_raw_line(&event),
        Redraw::Event(Some(handler), args) => {
            if let Some(args) = args.into_array() {
                handler(args);
            }
        }
        Redraw::Event(None, _) => {}
    }
}

/// Runs one dispatched request and answers it, then drops the reference to
/// the channel the request held.
fn request_event(request: Request) {
    let Request {
        channel: id,
        type_0,
        handler,
        args,
        request_id,
    } = request;
    let mut error = Error::none();

    // A channel closed while the request sat on a queue is simply dropped —
    // there is nowhere left to send the answer.
    if with_channel(id, |chan| !chan.rpc.closed) == Some(true) {
        // A refused call answers nil, as every wrapper's own refusal paths
        // did, and the failure travels in `error` for the response below.
        let dispatch = handler.fn_0.expect("dispatched with a handler");
        let mut answer = match dispatch(id, args) {
            Ok(rv) => rv,
            Err(e) => {
                error = e;
                Object::Nil
            }
        };
        // A notification is only answered when it failed, and then with
        // `nvim_error_event` rather than a response.
        if type_0 == MESSAGE_TYPE_REQUEST || error.is_set() {
            serialize_response(id, handler, type_0, request_id, &error, &mut answer);
        }
    }
    channel_decref(id);
}

/// Answers a request that never reached a handler.
fn send_error(request: &Request, why: &Error) {
    let mut answer = Object::Nil;
    let e = Error::from_message(ERROR_TYPE_EXCEPTION, why.message_or_empty());
    serialize_response(
        request.channel,
        request.handler,
        request.type_0,
        request.request_id,
        &e,
        &mut answer,
    );
}

/// The peer on `id` sent invalid (malicious?) data, `why`: when that peer
/// is this UI client's server, the client exits with 1 and says so.
fn server_sent_invalid(id: uint64_t, why: &[u8]) {
    if id == UI_CLIENT_CHANNEL_ID.get() {
        ui_client_set_error_exit(
            1,
            &[&b"Server sent invalid msgpack-rpc: "[..], why].concat(),
        );
    }
}
