//! The TUI's write path.
//!
//! Everything the TUI emits is staged in one buffer and leaves in a single
//! `uv_write` per flush, wrapped in whatever this terminal needs around a
//! screen update: synchronised-output brackets when it has them, and a
//! cursor hide/show pair when it does not, so a repaint is not watched
//! happening a cell at a time.
//!
//! The wrappers are why a flush writes three buffers rather than one -- a
//! prologue, the staged bytes, an epilogue -- and why [`flush`] is the
//! only function here that talks to libuv.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `crates/tui/src/` row in docs/perimeter.md.
#![allow(unsafe_code)]
//
// Everything here takes `&mut TUIData` and is safe on the strength of that
// type's invariant (see `TUIData`): the handles, staging buffer and terminfo
// entry it holds are the ones `lifecycle::start` set up. What stays `unsafe` is the
// one `uv_write` a flush makes.

use crate::state::{BUF_SIZE, TUIData};
use core::ffi::{CStr, c_int};
use eventloop::strerror;
use logmsg::arg::msg_cstr;
use logmsg::{LOGLVL_ERR, logmsg};
use std::io::Write;
use terminfo::{Cap, Param, expand_into};
use uv::UV_RUN_DEFAULT;
use uv::{uv_buf_t, uv_write_t};
use uv::{uv_run, uv_write};

/// How much room a parameterised capability is assumed to need. If less than
/// this is left in the buffer, flush first rather than risk a short write.
pub(crate) const TERMINFO_SEQ_LIMIT: usize = 128;

/// The prologue/epilogue scratch buffers. Large enough for a
/// synchronised-output bracket plus a cursor visibility change.
const WRAP_BUF: usize = 32;

/// DECSET/DECRST 2026: begin and end a synchronised update, so the terminal
/// paints the whole frame at once instead of as it arrives.
const SYNC_START: &CStr = c"\x1b[?2026h";
const SYNC_END: &CStr = c"\x1b[?2026l";

/// Should the cursor be hidden right now? It is, while the editor is busy
/// and whenever the editor has asked for it.
fn should_invisible(tui: &TUIData) -> bool {
    tui.busy || tui.want_invisible
}

// ------------------------------------------------------------------ staging

/// Stage `bytes` for the next flush.
///
/// A write that does not fit flushes first; one larger than the whole buffer
/// is written directly rather than copied in, since staging it could never
/// work however much room were made.
pub(crate) fn out(tui: &mut TUIData, bytes: &[u8]) {
    if bytes.len() > tui.staging.room() {
        flush_part(tui);
        if bytes.len() > BUF_SIZE {
            write_out(tui, Some(bytes), Finish::Partial);
            return;
        }
    }
    tui.staging.push(bytes);
}

/// Stage a NUL-terminated string, doing nothing when there is none.
pub(crate) fn out_cstr(tui: &mut TUIData, s: Option<&CStr>) {
    if let Some(s) = s {
        out(tui, s.to_bytes());
    }
}

/// Format up to three integers into `fmt` and stage the result.
///
/// This replaces a `printf` variadic whose callers pass small integers;
/// `fmt` is applied by [`core::fmt`], so the format string is checked at
/// compile time rather than trusted at runtime.
pub(crate) fn out_fmt(tui: &mut TUIData, args: core::fmt::Arguments<'_>) {
    use core::fmt::Write;

    /// Enough for any escape sequence these callers build: the longest is a
    /// 24-bit underline colour, at 22 bytes.
    #[derive(Debug)]
    struct Scratch {
        buf: [u8; 64],
        len: usize,
    }
    impl Write for Scratch {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            let end = self.len + s.len();
            if end > self.buf.len() {
                return Err(core::fmt::Error);
            }
            self.buf[self.len..end].copy_from_slice(s.as_bytes());
            self.len = end;
            Ok(())
        }
    }

    let mut scratch = Scratch {
        buf: [0; 64],
        len: 0,
    };
    // A sequence that does not fit is dropped rather than truncated: half an
    // escape sequence is worse on the wire than none.
    if scratch.write_fmt(args).is_ok() {
        out(tui, &scratch.buf[..scratch.len]);
    }
}

// -------------------------------------------------------------- capabilities

/// Stage capability `what`, which takes no parameters.
pub(crate) fn terminfo_out(tui: &mut TUIData, what: Cap) {
    terminfo_print(tui, what, &[]);
}

/// Stage `count` copies of `byte`.
///
/// Flushing as often as it takes, so a run longer than the staging buffer is
/// written in whole buffers rather than refused.
pub(crate) fn out_repeat(tui: &mut TUIData, byte: u8, count: usize) {
    let mut left = count;
    loop {
        left -= tui.staging.fill(byte, left);
        if left == 0 {
            return;
        }
        flush_part(tui);
    }
}

/// Stage capability `what` with numeric parameters.
///
/// terminfo's parameter stack holds nine; anything the caller does not give
/// is zero, which is what a capability that ignores a parameter expects to
/// find.
///
pub(crate) fn terminfo_print_nums(tui: &mut TUIData, what: Cap, nums: &[c_int]) {
    let mut params = [Param::Num(0); 9];
    for (slot, &n) in params.iter_mut().zip(nums) {
        *slot = Param::from(n);
    }
    terminfo_print(tui, what, &params[..nums.len().min(9)]);
}

/// Stage capability `what` with a single string parameter.
///
/// The parameter is read during the expansion and not kept, which is why a
/// borrow is enough.
pub(crate) fn terminfo_print_str(tui: &mut TUIData, what: Cap, s: &[u8]) {
    terminfo_print(tui, what, &[Param::Str(s)]);
}

/// Expand capability `what` against `params` and stage the result.
///
/// The expansion writes straight into the staging buffer, so it is tried
/// twice: once where the buffer stands, and -- if there was not obviously
/// room -- again after a flush.
///
fn terminfo_print(tui: &mut TUIData, what: Cap, params: &[Param<'_>]) {
    if tui.ti.get(what).is_none_or(<[u8]>::is_empty) {
        return;
    }
    if tui.staging.room() > TERMINFO_SEQ_LIMIT {
        let len = expand_staged(tui, what, params);
        if len > 0 {
            tui.staging.commit(len);
            return;
        }
    }
    flush_part(tui);
    let len = expand_staged(tui, what, params);
    if len > 0 {
        tui.staging.commit(len);
    }
}

/// Expand capability `what` into the staging buffer's spare room, answering
/// how much it wrote; [`Staging::commit`](crate::state::Staging::commit)
/// stages it.
fn expand_staged(tui: &mut TUIData, what: Cap, params: &[Param<'_>]) -> usize {
    let TUIData { ti, staging, .. } = tui;
    terminfo_fmt(staging.spare(), ti.get(what).unwrap_or_default(), params)
}

/// Expand a parameterised capability into `buf`.
///
/// Returns the number of bytes written, or 0 for any failure -- an output
/// that would not fit, or a capability that overflows the operand stack.
fn terminfo_fmt(buf: &mut [u8], capability: &[u8], params: &[Param<'_>]) -> usize {
    expand_into(capability, params, buf).unwrap_or(0)
}

/// Expand a no-parameter capability into `buf`, returning how much it used.
fn fmt_into(capability: &[u8], buf: &mut [u8]) -> usize {
    terminfo_fmt(buf, capability, &[])
}

// ------------------------------------------------------------------ flushing

/// Build the bytes that precede a flush: open a synchronised update if the
/// terminal has one and none is open, and otherwise hide the cursor for the
/// duration.
fn flush_buf_start(tui: &mut TUIData, buf: &mut [u8]) -> usize {
    if tui.sync_output_active {
        return 0;
    }
    if tui.sync_output && tui.has_sync_mode {
        let bytes = SYNC_START.to_bytes();
        buf[..bytes.len()].copy_from_slice(bytes);
        tui.sync_output_active = true;
        return bytes.len();
    }
    if !tui.is_invisible {
        tui.is_invisible = true;
        if let Some(seq) = tui.ti.get(Cap::CursorInvisible) {
            return fmt_into(seq, buf);
        }
    }
    0
}

/// Build the bytes that follow a flush: on the final one, close the
/// synchronised update; then, once none is open, bring the cursor back to
/// whatever visibility the editor last asked for.
fn flush_buf_end(tui: &mut TUIData, buf: &mut [u8], finish: Finish) -> usize {
    let mut offset = 0;
    if finish == Finish::Final && tui.sync_output_active {
        let bytes = SYNC_END.to_bytes();
        buf[..bytes.len()].copy_from_slice(bytes);
        offset += bytes.len();
        tui.sync_output_active = false;
    }
    if tui.sync_output_active {
        return offset;
    }
    let want_hidden = should_invisible(tui);
    let slot = if tui.is_invisible && !want_hidden {
        tui.is_invisible = false;
        Some(Cap::CursorNormal)
    } else if !tui.is_invisible && want_hidden {
        tui.is_invisible = true;
        Some(Cap::CursorInvisible)
    } else {
        None
    };
    if let Some(seq) = slot.and_then(|slot| tui.ti.get(slot)) {
        offset += fmt_into(seq, &mut buf[offset..]);
    }
    offset
}

/// Whether a flush ends the frame. A partial one (the staging buffer filled
/// mid-frame) keeps a synchronised update open, so the terminal does not
/// paint half a frame.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Finish {
    Partial,
    Final,
}

/// [`flush`] in the middle of a frame: see [`Finish::Partial`].
fn flush_part(tui: &mut TUIData) {
    write_out(tui, None, Finish::Partial);
}

/// Write everything staged, wrapped in its prologue and epilogue.
///
/// Nothing is written when there is nothing staged *and* the cursor is
/// already in the right state -- the second half matters because a flush
/// with an empty buffer is still how a visibility change reaches the
/// terminal.
///
pub(crate) fn flush(tui: &mut TUIData) {
    write_out(tui, None, Finish::Final);
}

/// [`flush`], writing `oversized` in place of what is staged.
///
/// Nothing is staged when there is an oversized write: it got here through
/// [`out`], which flushes before handing one over.
fn write_out(tui: &mut TUIData, oversized: Option<&[u8]>, finish: Finish) {
    // Nothing to write, unless a final flush must end an open synchronised
    // update.
    if oversized.is_none()
        && tui.staging.is_empty()
        && tui.is_invisible == should_invisible(tui)
        && !(finish == Finish::Final && tui.sync_output_active)
    {
        return;
    }

    let mut pre = [0u8; WRAP_BUF];
    let mut post = [0u8; WRAP_BUF];
    // The wrappers first: both decide what to send from the cursor state,
    // and both change it.
    let pre_len = flush_buf_start(tui, &mut pre);
    let post_len = flush_buf_end(tui, &mut post, finish);

    if let Some(file) = tui.screenshot.as_mut() {
        let body = oversized.unwrap_or_else(|| tui.staging.as_bytes());
        // A screenshot is a test's record; a short write shows up there.
        let _ = file
            .write_all(&pre[..pre_len])
            .and_then(|()| file.write_all(body))
            .and_then(|()| file.write_all(&post[..post_len]));
    } else if let Some(output) = tui.handles.output_stream() {
        // No output handle open (before the terminal starts or after it
        // stops) drops what was staged, as a closed terminal would.
        let (body, body_len) = match oversized {
            Some(bytes) => (bytes.as_ptr().cast_mut().cast(), bytes.len()),
            None => tui.staging.staged(),
        };
        let bufs = [
            uv_buf_t {
                base: pre.as_mut_ptr().cast(),
                len: pre_len,
            },
            uv_buf_t {
                base: body,
                len: body_len,
            },
            uv_buf_t {
                base: post.as_mut_ptr().cast(),
                len: post_len,
            },
        ];
        // Trailing empty buffers are pointless, and libuv cannot finish a
        // write ending in one without a trip through the poller, which an
        // output the poller cannot watch (`/dev/null`) fails at
        // (https://github.com/libuv/libuv/issues/5182).
        let nbufs = bufs
            .iter()
            .rposition(|buf| buf.len != 0)
            .map_or(0, |last| last + 1);
        if nbufs > 0 {
            // SAFETY: the output handle is this TUI's own, open since
            // `lifecycle::start`; the three buffers are this frame's scratch, the
            // staging buffer and the caller's slice, all of which outlive the
            // write, which the loop below runs to completion. The request is
            // zeroed rather than filled field by field: `uv_write` fills it in,
            // and every field starts as null or zero.
            unsafe {
                let mut req: uv_write_t = core::mem::zeroed();
                let ret = uv_write(
                    &raw mut req,
                    output,
                    bufs.as_ptr(),
                    nbufs.try_into().expect("`bufs` holds three buffers"),
                    None,
                );
                if ret != 0 {
                    logmsg!(
                        LOGLVL_ERR,
                        c"flush_buf",
                        0,
                        "uv_write failed: {}",
                        msg_cstr(strerror(ret))
                    );
                }
                // The write loop is private to the TUI and runs to completion
                // here, which is what makes the flush synchronous.
                uv_run(tui.handles.write_loop(), UV_RUN_DEFAULT);
            }
        }
    }

    tui.staging.clear();
}
