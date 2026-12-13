//! Turning a Lua error into an editor error.
//!
//! [`nlua_get_error`] renders whatever is on the stack as text -- through
//! Lua's own `tostring` when it is no string -- and [`nlua_error`] prints it
//! through the
//! multiline message path. [`nlua_pcall`] is the protected call every entry
//! point in this module funnels through, [`fast_pcall`] the one a libuv
//! callback on the main loop runs through, and [`report_luv_error`] reports
//! an error raised there, or on a luv thread, where there is no caller to
//! return to.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};
use std::io::Write;
use std::sync::atomic::Ordering;

use super::{IN_FAST_CALLBACK, IN_SCRIPT, LUA_ERRMEM, LUVF_CALLBACK_NOEXIT};
use crate::guard::Depth;
use crate::message::E_OUTOFMEM;
use crate::message::msg_ext_no_fast;
use crate::message_fmt::{msg_bytes, report_emsg_multiline};
use crate::os::cshim::gettext;
use crate::startup::preserve_exit;
use crate::tr_c;
use eventloop::queue::put_job_on_main_loop;
use luajit::ffi::LUA_MULTRET;
use luajit::lua_functions;
use luajit::stack::{At, Kind, LuaFailed, Raise, Stack};

/// The message kind every Lua error is reported under.
const LUA_ERROR_KIND: &CStr = c"lua_error";
/// What an error object reads as when even `tostring` cannot render it.
const UNPRINTABLE_ERROR: &[u8] = b"[UNPRINTABLE ERROR]";
/// Appended to a failure's message when `debug.traceback` could not be used.
const NO_TRACEBACK: &[u8] = b"\nNo traceback: debug.traceback is not a function";
/// `lua_pcall`'s "runtime error" status: the failure a message handler ran for.
const LUA_ERRRUN: c_int = 2;

lua_functions! {
    /// The message handler [`nlua_pcall`] falls back to.
    enum Handler in HANDLER_FUNCTIONS {
        0 => c"no_traceback": no_traceback,
    }
}

/// The message handler [`nlua_pcall`] installs when `_G.debug.traceback` is
/// broken: answers the error object unchanged.
fn no_traceback(_: &mut Stack) -> Result<c_int, Raise> {
    Ok(1)
}

/// The bytes a C string's copy of `bytes` would keep: up to the first NUL.
pub(crate) fn until_nul(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    &bytes[..end]
}

/// The error on top of the stack as text, replacing it in place (the stack
/// height does not change).
///
/// A string is its own text; anything else -- `nil`, `false`, a number, a
/// table -- goes through Lua's `tostring` in protected mode, so a
/// `__tostring` that raises (or answers no string) cannot escape: such an
/// error reads `[UNPRINTABLE ERROR]`.
pub(crate) fn nlua_get_error(stack: &mut Stack) -> &[u8] {
    if stack.kind(At::TOP) != Kind::String {
        stack.get_global(c"tostring");
        stack.push_value(At::from_top(2));
        if stack.pcall(1, 1, None).is_err() || stack.kind(At::TOP) != Kind::String {
            stack.pop(1);
            stack.push_bytes(UNPRINTABLE_ERROR);
        }
        stack.replace(At::from_top(2));
    }
    stack
        .to_bytes(At::TOP)
        .expect("the error was just made a string")
}

/// Report the error on top of the stack, and pop it. `template` is the
/// message, with one `%.*s` for the error's own text.
///
/// A `-l` script has no editor to show a message in, so its errors go to
/// stderr.
pub fn nlua_error(stack: &mut Stack, template: &'static CStr) {
    let text = nlua_get_error(stack);
    if IN_SCRIPT.load(Ordering::Relaxed) {
        // `fprintf(stderr, template, len, text)`: the bytes as they are,
        // `%.*s` stopping at a NUL.
        let template = gettext(template).to_bytes();
        let at = template
            .windows(4)
            .position(|w| w == b"%.*s")
            .unwrap_or(template.len());
        let rest = template.get(at + 4..).unwrap_or_default();
        let text = until_nul(text);
        let line = [&template[..at], text, rest, b"\n"].concat();
        let _ = std::io::stderr().write_all(&line);
    } else {
        let len = c_int::try_from(text.len()).unwrap_or(c_int::MAX);
        msg_ext_no_fast();
        report_emsg_multiline(LUA_ERROR_KIND, || tr_c!(template, len, msg_bytes(text)));
    }
    stack.pop(1);
}

/// `lua_pcall` with `debug.traceback` installed as the message handler, so a
/// failure carries the Lua stack that produced it. The entry point of `:lua`,
/// `luaeval()`, `v:lua`, API calls and most others; not of `pcall()` itself.
///
/// The handler is inserted below the function and its arguments, and removed
/// again whichever way the call went — so the stack effect is exactly
/// `lua_pcall`'s. Expects a function and `nargs` arguments on top.
///
/// User code may break `_G.debug` (#41504): when `debug.traceback` is no
/// function, the error goes out unchanged, and a runtime error's message says
/// why it has no traceback.
pub fn nlua_pcall(stack: &mut Stack, nargs: c_int, mut nresults: c_int) -> Result<(), LuaFailed> {
    stack.get_global(c"debug");
    if stack.kind(At::TOP) == Kind::Table {
        stack.get_field(At::TOP, c"traceback");
        stack.remove(At::from_top(2));
    }
    let no_traceback = stack.kind(At::TOP) != Kind::Function;
    if no_traceback {
        stack.pop(1);
        stack.push_function(HANDLER_FUNCTIONS[0].entry());
    }
    stack.insert(At::from_top(2 + nargs));
    let pre_top = stack.top().index();
    let status = stack.pcall(nargs, nresults, Some(At::from_top(2 + nargs)));
    if let Err(LuaFailed(code)) = status {
        stack.remove(At::from_top(2));
        if no_traceback && code == LUA_ERRRUN && stack.is_string(At::TOP) {
            stack.push_bytes(NO_TRACEBACK);
            stack.concat(2);
        }
    } else {
        if nresults == LUA_MULTRET {
            nresults = stack.top().index() - (pre_top - nargs - 1);
        }
        stack.remove(At::from_top(1 + nresults));
    }
    status
}

/// Where an error [`report_luv_error`] reports was raised.
#[derive(Clone, Copy, Debug)]
pub(crate) enum LuvError {
    /// A libuv callback on the main loop.
    Callback,
    /// A luv thread's own code.
    Thread,
    /// A callback on a luv thread.
    ThreadCallback,
}

/// Report an error raised where no caller can see it: a luv callback, a luv
/// thread, or a callback on one. `error` is its text, already cut at its
/// first NUL.
///
/// Scheduled onto the main loop by whoever raised it.
pub(crate) fn report_luv_error(kind: LuvError, error: &[u8]) {
    let template = match kind {
        LuvError::Callback => c"Lua callback:\n%s",
        LuvError::Thread => c"Luv thread:\n%s",
        LuvError::ThreadCallback => c"Luv callback, thread:\n%s",
    };
    // Upstream takes only a callback's error out of fast context.
    if matches!(kind, LuvError::Callback) {
        msg_ext_no_fast();
    }
    report_emsg_multiline(LUA_ERROR_KIND, || tr_c!(template, msg_bytes(error)));
}

/// Run a libuv callback on the main loop: [`nlua_pcall`] with
/// `IN_FAST_CALLBACK` raised for its duration. Expects the callback and
/// `nargs` arguments on top; answers how many results it left, or a failure's
/// negated status.
///
/// A failure is *reported* rather than propagated — there is no caller to
/// return an error to — so its text is copied and queued onto the main loop.
pub(crate) fn fast_pcall(
    stack: &mut Stack,
    nargs: c_int,
    mut nresult: c_int,
    flags: c_int,
) -> c_int {
    let _fast = Depth::of(&IN_FAST_CALLBACK);
    let top = stack.top().index();
    if let Err(LuaFailed(status)) = nlua_pcall(stack, nargs, nresult) {
        if status == LUA_ERRMEM && flags & LUVF_CALLBACK_NOEXIT == 0 {
            preserve_exit(Some(E_OUTOFMEM));
        }
        let error = until_nul(nlua_get_error(stack)).to_vec();
        put_job_on_main_loop(Box::new(move || {
            report_luv_error(LuvError::Callback, &error);
        }));
        stack.pop(1);
        return -status;
    }
    if nresult == LUA_MULTRET {
        nresult = stack.top().index() - top + nargs + 1;
    }
    nresult
}
