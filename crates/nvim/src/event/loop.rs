//! The editor's side of taking the event loop down: a loop libuv will not
//! let go of is said in the log, with what still holds it.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `event/` row in docs/perimeter.md.
#![allow(unsafe_code)]

use crate::log::{LOGLVL_ERR, log_file_path, logmsg, with_log_lock};
use crate::os::cshim::stderr;
use ::libc::{fclose, fopen};
use uv::uv_loop_t;
use uv::uv_print_all_handles;

/// Close the event loop, giving libuv up to two seconds to finish. Answers
/// false, having logged libuv's handle table, if it did not.
///
/// Once, on the way out, after everything that registered a handle with
/// the loop has closed it.
pub(crate) fn close_main_loop() -> bool {
    let closed = eventloop::close(true);
    if !closed {
        logmsg!(LOGLVL_ERR, c"loop_close", 172, "uv_loop_close() hang?");
        // SAFETY: a loop libuv refused to close is still readable, and
        // `log_uv_handles` takes the log's lock around the write.
        unsafe { log_uv_handles(eventloop::uv_loop()) };
    }
    closed
}

/// Dump libuv's handle table to the log — the `:checkhealth`-adjacent view
/// of what the event loop is still holding.
///
/// This is the one caller that needs the log as a `FILE *`, because
/// `uv_print_all_handles` takes one; `log.rs` writes bytes and hands out only
/// the path. It sat there for that reason and now sits here, on the side of
/// the boundary that already makes libuv calls.
///
/// # Safety
/// `uv_loop` is a live `uv_loop_t *`.
unsafe fn log_uv_handles(uv_loop: *mut uv_loop_t) {
    with_log_lock(|| {
        let path = log_file_path();
        // SAFETY: a NUL-terminated path held alive by `path`; the handle is
        // closed below and never escapes.
        let opened = path
            .as_ref()
            .map(|path| unsafe { fopen(path.as_ptr(), c"a".as_ptr()) })
            .filter(|file| !file.is_null());
        // SAFETY: `stderr` is open for the life of the process.
        let out = opened.unwrap_or(unsafe { stderr });
        // SAFETY: the caller's loop, and a handle open for writing.
        unsafe { uv_print_all_handles(uv_loop, out) };
        if let Some(file) = opened {
            // SAFETY: the handle this call opened, closed once.
            unsafe { fclose(file) };
        }
    });
}
