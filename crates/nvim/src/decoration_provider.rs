#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

//! Decoration providers: the Lua callbacks a plugin registers with
//! `nvim_set_decoration_provider` to decorate a redraw as it happens.
//!
//! A provider is a bundle of callbacks keyed by namespace. The redraw calls
//! them in a fixed order — `on_start` once per redraw, then `on_buf` per
//! buffer, `on_win` per window, then `on_line`/`on_range` per line or span
//! while `win_line` is drawing, and `on_end` at the end — and each of them
//! can turn the provider off for the rest of the redraw by answering `false`
//! or by raising an error.
//!
//! Two rules run through the whole file:
//!
//! * **Every callback pumps.** `nlua_call_ref` runs arbitrary Lua, which can
//!   register another provider and so grow [`PROVIDERS`]. Nothing here holds
//!   a reference or an index-derived pointer across a call: the provider is
//!   re-resolved by index afterwards, which is exactly what the C does with
//!   its `kv_A(decor_providers, i)` re-fetch and the comment explaining it.
//! * **Errors are budgeted.** A provider that raises is reported at most
//!   [`CB_MAX_ERROR`] times and then disabled, so a broken plugin cannot
//!   flood the message area on every redraw.

use crate::api::extmark::describe_ns;
use crate::api::private::helpers::api_object_to_bool;
use crate::decoration::defs::{DecorProvider, DecorProvider_state};
use crate::decoration::{decor_check_to_be_deleted, decor_lists, decor_row_has_conceal};
use crate::drawscreen::state::{UPDATING_SCREEN, display_tick};
use crate::global_cell::GlobalCell;
use crate::guard::Lock;
use crate::highlight::hl_check_ns;
use crate::highlight::state::NS_HL_ACTIVE;
use crate::log::{LOGLVL_ERR, logmsg};
use crate::lua::executor::LuaRetMode;
use crate::lua::executor::{nlua_call_ref_reporting, release_luaref};
use crate::message_fmt::msg_bytes;
use crate::r#move::validate_botline_win;
use crate::msg_schedule_semsg_multiline;
use crate::narrow::number_as_int;
use crate::types::Handle;
use crate::types::builders::ArrayBuf;
use crate::types::{Array, Error, Integer, LineNr, LuaRef, NS, Object};
use crate::winlayer::{Buf, Win};
use luajit::ffi::LUA_NOREF;

use core::ffi::{CStr, c_int};

// The provider's own lifecycle state. `Disabled` is sticky (only a fresh
// `nvim_set_decoration_provider` clears it); the other two are per-redraw.
/// Set up for this redraw and taking calls.
pub(crate) const DECOR_PROVIDER_ACTIVE: DecorProvider_state = 1;
/// Turned off for the rest of *this window* — `on_win` or `on_line` declined.
pub(crate) const DECOR_PROVIDER_WIN_DISABLED: DecorProvider_state = 2;
/// Turned off for the rest of *this redraw* — `on_start` declined.
pub(crate) const DECOR_PROVIDER_REDRAW_DISABLED: DecorProvider_state = 3;
/// Turned off until it is registered again.
pub(crate) const DECOR_PROVIDER_DISABLED: DecorProvider_state = 4;

/// Errors reported from one provider before it is disabled.
const CB_MAX_ERROR: u8 = 3;

/// The registered providers, in registration order — which is the order every
/// callback runs in. Entries are never removed: unregistering clears the
/// callbacks and marks the provider disabled, because `w_ns_hl_winhl` and the
/// namespace highlight cache keep referring to it by namespace id.
static PROVIDERS: GlobalCell<Vec<DecorProvider>> = GlobalCell::new(Vec::new());

/// How many providers are registered. Read fresh on every loop iteration: a
/// callback can register one more.
fn provider_count() -> usize {
    PROVIDERS.with(Vec::len)
}

/// A copy of provider `idx`: the loops here take a snapshot rather than
/// hold a borrow across a Lua call.
fn provider(idx: usize) -> DecorProvider {
    PROVIDERS.with(|providers| providers[idx].clone())
}

/// Runs `f` on provider `idx`. The borrow must not outlive `f` — in
/// particular `f` must not call Lua.
fn with_provider<R>(idx: usize, f: impl FnOnce(&mut DecorProvider) -> R) -> R {
    PROVIDERS.with_mut(|providers| f(&mut providers[idx]))
}

fn set_state(idx: usize, state: DecorProvider_state) {
    with_provider(idx, |p| p.state = state);
}

/// Report a provider's error, both to the log and to the message area.
fn decor_provider_error(ns_id: NS, name: &CStr, msg: &CStr) {
    let ns = describe_ns(ns_id, b"(UNKNOWN PLUGIN)");
    let shown_ns = msg_bytes(&ns);
    let (shown_name, shown_msg) = (msg_bytes(name.to_bytes()), msg_bytes(msg.to_bytes()));
    logmsg!(
        LOGLVL_ERR,
        c"decor_provider_error",
        29,
        "Error in decoration provider \"{shown_name}\" (ns={shown_ns}):\n{shown_msg}"
    );
    msg_schedule_semsg_multiline!(
        "Decoration provider \"{shown_name}\" (ns={shown_ns}):\n{shown_msg}"
    );
}

/// Call one provider callback and answer whether the provider is still good.
///
/// `res`, when given, asks for the callback's whole return list and receives
/// it; otherwise the single return value is read as a boolean, with
/// `default_true` standing in for `nil`.
///
/// The provider is named by *index*, not by pointer: the call below can
/// register another provider and move the vector out from under us. The
/// callee consumes `args`.
fn decor_provider_invoke(
    idx: usize,
    name: &CStr,
    callback: LuaRef,
    args: Array,
    default_true: bool,
    res: Option<&mut Array>,
) -> bool {
    let mut err = Error::none();
    let want_list = res.is_some();

    let locked = Lock::text();
    let mode = if want_list {
        LuaRetMode::Multi
    } else {
        LuaRetMode::NilBool
    };
    // The call owns `args` from here; a reference that names nothing pushes
    // nil, which the protected call reports.
    let ret = match nlua_call_ref_reporting(callback, Some(name), args, mode) {
        Ok(value) => value,
        Err(e) => {
            err = e;
            Object::Nil
        }
    };
    drop(locked);

    if !err.is_set() {
        with_provider(idx, |p| p.error_count = 0);
        if let Some(res) = res {
            // `LuaRetMode::Multi` is what asked for an array, so this is the shape
            // `nlua_call_ref` promises back.
            *res = ret.into_array().unwrap_or(Array::new());
            return true;
        }
        match api_object_to_bool(&ret, c"provider %s retval", default_true) {
            Ok(true) => return true,
            Ok(false) => {}
            Err(e) => err = e,
        }
    }

    if err.is_set() {
        let (ns_id, count) = with_provider(idx, |p| (p.ns_id, p.error_count));
        if count < CB_MAX_ERROR {
            decor_provider_error(ns_id, name, err.message_or_empty());
            // The report can reach Lua through the message area, so the
            // count is bumped through a fresh borrow.
            with_provider(idx, |p| {
                p.error_count = count + 1;
                if p.error_count >= CB_MAX_ERROR {
                    p.state = DECOR_PROVIDER_DISABLED;
                }
            });
        }
    }

    err.clear();
    // TODO(bfredl): wants to be on an arena
    drop(ret);
    false
}

/// Tell every provider with an `_on_spell_nav` callback that the spell
/// checker is looking at this span.
#[inline(never)]
pub(crate) fn decor_providers_invoke_spell(
    window: Win,
    start_row: c_int,
    start_col: c_int,
    end_row: c_int,
    end_col: c_int,
) {
    // the caller's window; the callbacks re-enter the editor.
    for idx in 0..provider_count() {
        let p = provider(idx);
        if p.state != DECOR_PROVIDER_DISABLED && p.spell_nav != LUA_NOREF {
            let mut args = ArrayBuf::<6>::new();
            args.push(Object::integer(window.handle().into()));
            args.push(Object::integer(window.w_buffer().handle().into()));
            args.push(Object::integer(start_row.into()));
            args.push(Object::integer(start_col.into()));
            args.push(Object::integer(end_row.into()));
            args.push(Object::integer(end_col.into()));
            let (name, cb, args) = (c"spell", p.spell_nav, args.array());
            // The provider is named by index, so the vector may move under
            // the call; `args` is handed over.
            decor_provider_invoke(idx, name, cb, args, true, None);
        }
    }
}

/// Invokes the `_on_conceal_line` (if `lines`) or `_on_conceal` callback for
/// buffer row `row`, so a provider can add the row's conceal to the marktree,
/// where both drawing and geometry read it.
///
/// `_on_conceal` is a no-op unless 'conceallevel' is set and the buffer has
/// such a provider (see `nvim__buf_set_conceal_provider`). Under 'nowrap',
/// which does not reflow conceal, it only refreshes rows with conceal marks
/// (an edit may have moved them). Providers cache their per-row work, so
/// repeated calls are cheap.
#[inline(never)]
pub(crate) fn decor_providers_invoke_conceal(window: Win, row: c_int, lines: bool) {
    if !lines
        && (row < 0
            || window.wo_cole() < 1
            || window.buffer().read().b_conceal_providers == 0
            || (window.wo_wrap() == 0 && !decor_row_has_conceal(window, row)))
    {
        return;
    }
    // While drawing, `win_line` may still use marks the provider deletes (see
    // `decor_free`). This can run inside `on_line` callbacks, so restore the
    // flag instead of resetting it.
    let running = decor_provider_running();
    set_provider_running(running || UPDATING_SCREEN.get());
    for idx in 0..provider_count() {
        let p = provider(idx);
        let cb = if lines { p.conceal_line } else { p.conceal };
        if p.state != DECOR_PROVIDER_DISABLED && cb != LUA_NOREF {
            let mut args = ArrayBuf::<3>::new();
            args.push(Object::integer(window.handle().into()));
            args.push(Object::integer(window.w_buffer().handle().into()));
            args.push(Object::integer(row.into()));
            let name = if lines { c"conceal_line" } else { c"conceal" };
            // The provider is named by index, so the vector may move under
            // the call; `args` is handed over.
            decor_provider_invoke(idx, name, cb, args.array(), true, None);
        }
    }
    set_provider_running(running);
}

/// Start a redraw: run every `on_start` callback and put the providers that
/// did not decline into the active state.
pub(crate) fn decor_providers_start() {
    // the callbacks re-enter the editor.
    for idx in 0..provider_count() {
        let p = provider(idx);
        if p.state == DECOR_PROVIDER_DISABLED {
            continue;
        }
        if p.redraw_start != LUA_NOREF {
            let mut args = ArrayBuf::<2>::new();
            args.push(Object::integer(Integer::from(number_as_int(
                display_tick.get().cast_signed(),
            ))));
            let (name, cb, args) = (c"start", p.redraw_start, args.array());
            // the provider is named by index, so the vector may move
            // under the call; `args` is handed over.
            let active = decor_provider_invoke(idx, name, cb, args, true, None);
            set_state(
                idx,
                if active {
                    DECOR_PROVIDER_ACTIVE
                } else {
                    DECOR_PROVIDER_REDRAW_DISABLED
                },
            );
        } else {
            set_state(idx, DECOR_PROVIDER_ACTIVE);
        }
    }
}

/// Whether a decoration provider's Lua callback is on the stack, which is
/// what tells [`decor_free`](crate::decoration::decor_free) that a decoration
/// it is asked to delete may still be referenced by the ranges being drawn.
///
/// Upstream keeps this in `DecorState`, and it is the one field there that is
/// not about the window being drawn: it is read from every extmark deletion,
/// which is nowhere near the draw pass, and it stays true across the whole
/// callback rather than across a row. Leaving it in the state would have
/// forced the state handle down every path that can delete a mark; a cell of
/// its own, reached by `get`/`set`, costs nothing and says what it is.
static PROVIDER_RUNNING: GlobalCell<bool> = GlobalCell::new(false);

/// Whether a decoration provider's callback is on the stack; see
/// [`PROVIDER_RUNNING`].
pub(crate) fn decor_provider_running() -> bool {
    PROVIDER_RUNNING.get()
}

/// Announce that a decoration provider's callback is (no longer) running.
fn set_provider_running(running: bool) {
    PROVIDER_RUNNING.set(running);
}

/// Start a window: run every `on_win` callback. A provider that declines is
/// skipped for the rest of this window.
pub(crate) fn decor_providers_invoke_win(window: Win) {
    // This might change in the future; then this would need
    // `set_provider_running` just like "on_line" below.
    debug_assert!({
        let lists = decor_lists();
        lists.current_end == 0 && lists.future_begin == lists.count
    });

    if provider_count() > 0 {
        validate_botline_win(window);
    }
    let botline: LineNr = window.w_botline().min(window.w_buffer().line_count());

    for idx in 0..provider_count() {
        let p = with_provider(idx, |p| {
            if p.state == DECOR_PROVIDER_WIN_DISABLED {
                p.state = DECOR_PROVIDER_ACTIVE;
            }
            p.win_skip_row = 0;
            p.win_skip_col = 0;
            p.clone()
        });

        if p.state == DECOR_PROVIDER_ACTIVE && p.redraw_win != LUA_NOREF {
            let mut args = ArrayBuf::<4>::new();
            args.push(Object::window(window.handle()));
            args.push(Object::buffer(window.w_buffer().handle()));
            // TODO(bfredl): we are not using this, but should be first drawn line?
            args.push(Object::integer((window.w_topline() - 1).into()));
            args.push(Object::integer((botline - 1).into()));
            // TODO(bfredl): could skip a call if retval was interpreted like range?
            if !decor_provider_invoke(idx, c"win", p.redraw_win, args.array(), true, None) {
                set_state(idx, DECOR_PROVIDER_WIN_DISABLED);
            }
        }
    }
}

/// Run every `on_line` callback for one window row.
// Out of line, with `_conceal_line` and `_spell` below: `win_line` calls the
// three, and each holds an inline argument builder (`ArrayBuf`) whose
// elements, inlined into `win_line`, cost it +0.48 % scrbench Ir in spills
// even with no provider registered.
#[inline(never)]
pub(crate) fn decor_providers_invoke_line(window: Win, row: c_int) {
    // the caller's window; the callbacks re-enter the editor and may
    // place ephemeral decorations, which is what the flag below announces.
    set_provider_running(true);
    for idx in 0..provider_count() {
        let p = provider(idx);
        if p.state == DECOR_PROVIDER_ACTIVE && p.redraw_line != LUA_NOREF {
            let mut args = ArrayBuf::<3>::new();
            args.push(Object::window(window.handle()));
            args.push(Object::buffer(window.w_buffer().handle()));
            args.push(Object::integer(row.into()));
            let (name, cb, args) = (c"line", p.redraw_line, args.array());
            // as above.
            if !decor_provider_invoke(idx, name, cb, args, true, None) {
                // returned 'false' or errored: skip the rest of this window
                set_state(idx, DECOR_PROVIDER_WIN_DISABLED);
            }
            hl_check_ns();
        }
    }
    set_provider_running(false);
}

/// Run every `on_range` callback for one span.
///
/// A callback may answer `false` to be skipped for the rest of the window, or
/// a `(row, col)` pair saying "everything up to here is already decorated",
/// which the next call for an earlier span skips on.
pub(crate) fn decor_providers_invoke_range(
    window: Win,
    start_row: c_int,
    start_col: c_int,
    end_row: c_int,
    end_col: c_int,
) {
    set_provider_running(true);
    for idx in 0..provider_count() {
        let p = provider(idx);
        if p.state != DECOR_PROVIDER_ACTIVE || p.redraw_range == LUA_NOREF {
            continue;
        }
        if p.win_skip_row > end_row || (p.win_skip_row == end_row && p.win_skip_col >= end_col) {
            continue;
        }

        let mut args = ArrayBuf::<6>::new();
        args.push(Object::window(window.handle()));
        args.push(Object::buffer(window.w_buffer().handle()));
        args.push(Object::integer(start_row.into()));
        args.push(Object::integer(start_col.into()));
        args.push(Object::integer(end_row.into()));
        args.push(Object::integer(end_col.into()));

        let mut res = Array::new();
        let (name, cb, args) = (c"range", p.redraw_range, args.array());
        // as above; `res` receives the callback's return list.
        let status = decor_provider_invoke(idx, name, cb, args, true, Some(&mut res));

        // The Lua call may have reallocated the provider vector, so
        // everything below goes through the index again.
        if !status {
            // errored: skip the rest of this window
            set_state(idx, DECOR_PROVIDER_WIN_DISABLED);
        } else if !res.is_empty() {
            match res[0] {
                Object::Boolean(false) => set_state(idx, DECOR_PROVIDER_WIN_DISABLED),
                Object::Boolean(true) => {}
                Object::Integer(row) => {
                    let mut col = 0;
                    if res.len() >= 2
                        && let Some(n) = res[1].as_integer()
                    {
                        col = n;
                    }
                    with_provider(idx, |p| {
                        p.win_skip_row = number_as_int(row);
                        p.win_skip_col = number_as_int(col);
                    });
                }
                _ => {}
            }
        }

        drop(res);
        hl_check_ns();
    }
    set_provider_running(false);
}

/// Run every `on_buf` callback for one buffer.
pub(crate) fn decor_providers_invoke_buf(buffer: Buf) {
    // the caller's buffer; the callbacks re-enter the editor.
    for idx in 0..provider_count() {
        let p = provider(idx);
        if p.state == DECOR_PROVIDER_ACTIVE && p.redraw_buf != LUA_NOREF {
            let mut args = ArrayBuf::<2>::new();
            args.push(Object::buffer(buffer.handle()));
            args.push(Object::integer(display_tick.get().cast_signed()));
            decor_provider_invoke(idx, c"buf", p.redraw_buf, args.array(), true, None);
        }
    }
}

/// Finish a redraw: run every `on_end` callback, then free the decorations a
/// callback asked to delete while they were still being drawn.
pub(crate) fn decor_providers_invoke_end() {
    // the callbacks re-enter the editor.
    for idx in 0..provider_count() {
        let p = provider(idx);
        if p.state != DECOR_PROVIDER_DISABLED && p.redraw_end != LUA_NOREF {
            let mut args = ArrayBuf::<1>::new();
            args.push(Object::integer(Integer::from(number_as_int(
                display_tick.get().cast_signed(),
            ))));
            decor_provider_invoke(idx, c"end", p.redraw_end, args.array(), true, None);
        }
    }
    decor_check_to_be_deleted();
}

/// Mark all cached state of per-namespace highlights as invalid, and
/// revalidate the current namespace.
///
/// Expensive! Should only be called by an already throttled validity check
/// like `highlight_changed()` (throttled to the next redraw or mode change).
pub(crate) fn decor_provider_invalidate_hl() {
    PROVIDERS.with_mut(|providers| {
        for p in providers.iter_mut() {
            p.hl_cached = false;
        }
    });

    if NS_HL_ACTIVE.get() != Handle::NONE {
        NS_HL_ACTIVE.set(Handle::new(-1));
        hl_check_ns();
    }
}

/// Runs `f` on the provider for namespace `ns_id`, registering an empty one
/// if `force` and there is none. Answers `None` when there is no provider and
/// `force` is false.
///
/// It resolves the provider afresh, so a callback that registered another
/// provider in between cannot leave a stale index behind; `f` must not run
/// Lua.
///
/// Namespace 0 is the global one and is not meant to have a provider, but
/// input reaches here with a non-positive id (`nvim_set_decoration_provider(0,
/// {})`, `nvim_set_hl(-1, …)`), so it is not an invariant. Upstream's
/// `assert(ns_id > 0)` (`v0.12.4:src/nvim/decoration_provider.c:305`)
/// vanishes under `NDEBUG`, and a release upstream nvim appends a provider
/// with that id and carries on; so does this.
pub(crate) fn with_decor_provider<R>(
    ns_id: NS,
    force: bool,
    f: impl FnOnce(&mut DecorProvider) -> R,
) -> Option<R> {
    let idx = provider_index(ns_id, force)?;
    Some(with_provider(idx, f))
}

/// The index of `ns_id`'s provider, appending a fresh one if `force`.
fn provider_index(ns_id: NS, force: bool) -> Option<usize> {
    PROVIDERS.with_mut(|providers| {
        if let Some(idx) = providers.iter().position(|p| p.ns_id == ns_id) {
            return Some(idx);
        }
        if !force {
            return None;
        }
        providers.push(new_provider(ns_id));
        Some(providers.len() - 1)
    })
}

/// A provider with no callbacks, disabled until one is registered
/// (`DECORATION_PROVIDER_INIT`).
const fn new_provider(ns_id: NS) -> DecorProvider {
    DecorProvider {
        ns_id,
        state: DECOR_PROVIDER_DISABLED,
        win_skip_row: 0,
        win_skip_col: 0,
        redraw_start: LUA_NOREF,
        redraw_buf: LUA_NOREF,
        redraw_win: LUA_NOREF,
        redraw_line: LUA_NOREF,
        redraw_range: LUA_NOREF,
        redraw_end: LUA_NOREF,
        hl_def: LUA_NOREF,
        spell_nav: LUA_NOREF,
        conceal_line: LUA_NOREF,
        conceal: LUA_NOREF,
        hl_valid: -1,
        hl_cached: false,
        error_count: 0,
    }
}

/// Drop every callback `p` holds and disable it.
///
/// Giving a reference up only touches the Lua registry, so this runs no Lua
/// and is fine inside [`with_decor_provider`].
pub(crate) fn decor_provider_clear(p: &mut DecorProvider) {
    let slots = [
        &mut p.redraw_start,
        &mut p.redraw_buf,
        &mut p.redraw_win,
        &mut p.redraw_line,
        &mut p.redraw_range,
        &mut p.redraw_end,
        &mut p.spell_nav,
        &mut p.conceal_line,
        &mut p.conceal,
    ];
    for slot in slots {
        if *slot != LUA_NOREF {
            release_luaref(*slot);
            *slot = LUA_NOREF;
        }
    }
    p.state = DECOR_PROVIDER_DISABLED;
}
