//! `vim.schedule()` and the loop bindings under `vim.wait()`.
//!
//! [`schedule`] defers a Lua reference onto the main loop's event queue,
//! which is how a fast callback reaches anything that is not fast.
//! [`loop_poll`] is the other direction: `vim.wait` (Lua, in
//! `vim._core.editor`) pumps the loop through it until its condition holds,
//! its timeout expires or [`check_interrupt`] reports CTRL-C.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use super::{IN_FAST_CALLBACK, nlua_error, nlua_pcall, with_main_stack};
use crate::eval::funcs::find_builtin;
use crate::guard::Allow;
use crate::input::state::GOT_INT;
use crate::lua::refs::StackRefs;
use crate::types::LuaRef;
use crate::ui::state::UI_EVENT_NS_ID;
use crate::ui::{ui_flush, ui_remove_cb};
use eventloop::Drain;
use eventloop::queue::put_id_event_on_main_loop;
use luajit::stack::{At, Kind, Raise, Stack};

/// Run a deferred callback on the main loop: `callback` is the reference
/// [`schedule`] took, `ns_id` the UI event namespace it was scheduled from.
///
/// A callback scheduled from a UI event handler (`ns_id > 0`) is let out of
/// the text and expression locks, because it is not running inside whatever
/// held them; if it fails, that handler is detached.
fn run_scheduled(callback: u64, ns_id: u64) {
    let callback = LuaRef::try_from(callback).expect("a reference `schedule` took");
    let ns_id = u32::try_from(ns_id).expect("a namespace `schedule` read");
    with_main_stack(|stack| {
        stack.push_reference(callback);
        stack.unreference(callback);

        // A UI-event callback is arbitrary Lua and may legitimately want to move
        // the cursor or set a variable, so the locks come off for it. They go
        // back either way: the callback ran unsupervised.
        let _unlocked_expr_map = Allow::expr_map_when(ns_id > 0);
        let _unlocked_text = Allow::text_changes_when(ns_id > 0);
        if nlua_pcall(stack, 0, 0).is_err() {
            nlua_error(stack, c"vim.schedule callback: %.*s");
            ui_remove_cb(ns_id, true);
        }
    })
}

/// `vim.schedule(fn)`.
///
/// Answers `nil, nil` on success and `nil, "main loop is closing"` when there
/// is no queue left to defer onto — the second value is the reason, so a
/// caller can tell the two apart.
pub(crate) fn schedule(stack: &mut Stack) -> Result<c_int, Raise> {
    if stack.kind(At::arg(1)) != Kind::Function {
        stack.push_bytes(b"vim.schedule: expected function");
        return Err(Raise::top_value());
    }
    stack.push_nil();
    if eventloop::is_closing() {
        stack.push_bytes(b"main loop is closing");
        return Ok(2);
    }

    let callback = stack.reference(At::arg(1));
    let callback = u64::try_from(callback).expect("a function's reference is positive");
    put_id_event_on_main_loop(run_scheduled, callback, u64::from(UI_EVENT_NS_ID.get()));
    stack.push_nil();
    Ok(2)
}

/// `vim._core.loop_poll(timeout, fast_only)`: one pass of the event loop
/// (upstream's `LOOP_PROCESS_EVENTS`), draining the main queue -- or only
/// the fast one -- if it has anything, else polling for up to `timeout`
/// milliseconds (negative: until something arrives). `vim.wait` is Lua
/// now and drives the loop through this.
pub(crate) fn loop_poll(stack: &mut Stack) -> Result<c_int, Raise> {
    let timeout = stack.check_integer(At::arg(1))?;
    let drain = if stack.to_boolean(At::arg(2)) {
        Drain::FastOnly
    } else {
        Drain::Events
    };
    eventloop::process_events(drain.queue(), i64::try_from(timeout).unwrap_or(i64::MAX));
    Ok(0)
}

/// `vim._core.ui_flush()`: send pending screen updates before `vim.wait`
/// blocks.
pub(crate) fn core_ui_flush(_: &mut Stack) -> Result<c_int, Raise> {
    ui_flush();
    Ok(0)
}

/// `vim._core.check_interrupt()`: whether CTRL-C arrived, clearing it so
/// it does not escape into whatever called `vim.wait`.
pub(crate) fn check_interrupt(stack: &mut Stack) -> Result<c_int, Raise> {
    let interrupted = GOT_INT.replace(false);
    stack.push_boolean(interrupted);
    Ok(1)
}

/// `vim.in_fast_event()`.
pub(crate) fn in_fast_event(stack: &mut Stack) -> Result<c_int, Raise> {
    stack.push_boolean(IN_FAST_CALLBACK.get() > 0);
    Ok(1)
}

/// Whether the named Vimscript builtin is marked `fast`, i.e. callable from
/// a fast callback.
pub(crate) fn viml_func_is_fast(name: &[u8]) -> bool {
    find_builtin(name).is_some_and(|fdef| fdef.fast)
}

/// Whether anything that is not `fast` may run right now.
pub fn nlua_is_deferred_safe() -> bool {
    IN_FAST_CALLBACK.get() == 0
}
