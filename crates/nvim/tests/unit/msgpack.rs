//! The streaming side of the RPC decoder, and the width the packer picks.
//!
//! `tests/unit/unpacker.rs` covers `unpack`, which is handed a whole message
//! at once. This is the other half: `Unpacker`, which is fed whatever bytes
//! the socket happened to deliver and has to survive being stopped anywhere
//! in the middle of one.
//!
//! What a `grid_line` decodes to is tested with the decoder, in
//! `crates/tui/src/redraw.rs`; here it is the hand-over between the two.
//!
//! **Not runnable under Miri**, and the reason is worth knowing: the redraw
//! fast path is entered only when `Unpacker::advance` recognises the `redraw`
//! handler, which it does with `ptr::fn_addr_eq`. Miri does not give a
//! function one address across separate reifications, so the comparison is
//! false there and every message here decodes down the ordinary body path
//! with no event to show for it — a silently vacuous pass, not a failure.
//!
//! Ported from `test/unit/msgpack_spec.lua`, which carried two `grid_line`
//! regressions (#25184). Its third case — the width
//! `mpack_pack_number` picks at each signed boundary (#37202) — is pure
//! arithmetic over a token, so it went in beside `pack_number` itself in
//! `crates/msgpack/src/token.rs` and took the unsigned boundaries with it.

#![cfg(not(miri))]

use std::ffi::c_int;

use neovim::msgpack_rpc::unpacker::Unpacker;

/// An unpacker and the bytes it is being fed, of which only a prefix has
/// "arrived".
struct Stream {
    unpacker: Unpacker,
    bytes: Vec<u8>,
    /// How much of `bytes` the unpacker has consumed.
    read: usize,
    /// How much of `bytes` has arrived.
    arrived: usize,
}

impl Stream {
    fn new() -> Stream {
        Stream {
            unpacker: Unpacker::new(),
            bytes: Vec::new(),
            read: 0,
            arrived: 0,
        }
    }

    /// Hand the unpacker `bytes`, pretending only `size` of them have
    /// arrived.
    fn feed(&mut self, bytes: &[u8], size: usize) {
        assert!(size <= bytes.len());
        self.bytes = bytes.to_vec();
        self.read = 0;
        self.arrived = size;
    }

    /// One more byte has arrived.
    fn one_more_byte(&mut self) {
        self.arrived += 1;
    }

    fn advance(&mut self) -> bool {
        let mut input = &self.bytes[self.read..self.arrived];
        let done = self.unpacker.advance(&mut input);
        self.read = self.arrived - input.len();
        done
    }

    /// The parse stage the unpacker stopped at; negative means the stream is
    /// finished and the channel would be closed.
    fn state(&self) -> c_int {
        self.unpacker.state
    }

    /// Whether the last `advance` completed a `redraw` event.
    fn has_event(&self) -> bool {
        self.unpacker.redraw_event.is_some()
    }
}

/// `[kMessageTypeNotification, "redraw", [["flush", []], ["grid_line", [2,
/// 0, 0, [[" ", 0, 77]], false]]]]`: an event whose arguments the tree
/// parser reads, then one the UI client's decoder reads itself.
fn redraw() -> Vec<u8> {
    let mut out = vec![0x93, 0x02];
    out.extend(b"\xa6redraw");
    out.push(0x92);
    out.push(0x92);
    out.extend(b"\xa5flush");
    out.push(0x90);
    out.push(0x92);
    out.extend(b"\xa9grid_line");
    out.extend([0x95, 0x02, 0x00, 0x00]);
    out.extend([0x91, 0x93, 0xa1, b' ', 0x00, 0x4d]);
    out.push(0xc2);
    out
}

/// One message is as many events as its batch has calls, and the stream is
/// back at a message's start after the last.
#[test]
fn a_redraw_batch_reports_each_of_its_events() {
    let payload = [redraw(), redraw()].concat();
    let mut stream = Stream::new();
    stream.feed(&payload, payload.len());
    for _ in 0..4 {
        assert!(stream.advance());
        assert!(stream.has_event());
        stream.unpacker.redraw_event = None;
    }
    assert!(!stream.advance(), "nothing is left");
    assert!(stream.state() >= 0, "the stream is still good");
}

/// Feeding the message one byte at a time, the worst case a socket can
/// produce, reports each event on its last byte and never invalidates the
/// stream. Pausing inside a `grid_line` used to walk off the end of the
/// half-filled event (#25184).
#[test]
fn a_redraw_batch_may_pause_at_any_byte() {
    let payload = redraw();
    let flush_end =
        payload.len() - b"\x92\xa9grid_line\x95\x02\x00\x00\x91\x93\xa1 \x00\x4d\xc2".len();
    let mut stream = Stream::new();
    stream.feed(&payload, 0);
    let mut events = Vec::new();
    for arrived in 1..=payload.len() {
        stream.one_more_byte();
        if stream.advance() {
            assert!(stream.has_event());
            stream.unpacker.redraw_event = None;
            events.push(arrived);
        }
        assert!(stream.state() >= 0, "{arrived} bytes invalidate the stream");
    }
    assert_eq!(events, [flush_end, payload.len()]);
}
