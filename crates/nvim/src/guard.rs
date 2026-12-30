//! RAII guards over the editor's suppression counters and script context.
//!
//! `TEXTLOCK`, `sandbox`, `MSG_SILENT`, `EMSG_OFF`, `EMSG_SKIP`,
//! `NO_WAIT_RETURN`, `NO_MAPPING`, `ALLOW_KEYS` and `REDRAWING_DISABLED` are
//! the globals that say "for the duration of this operation, don't show
//! errors / don't redraw / don't let anything touch the buffer". C bumps
//! them by hand and unbumps them at every exit — which is fine until an
//! exit is missed, and in Rust a `?` or a panic between the two halves
//! leaks the suppression for the rest of the session.
//!
//! Everything here is the same two moves the C makes, with the release
//! attached to a scope instead of to the programmer's memory:
//!
//! - [`Bump`] — the counter shape. `+= 1` on acquire, `-= 1` on drop, so
//!   nesting composes exactly as it does in C.
//! - [`Saved`] — the save/restore shape. Overwrite with a fixed value on
//!   acquire, put the old value back on drop. Not the same thing as a
//!   `Bump`: restoring a *saved* value also undoes whatever the scope's
//!   callees did to the counter, which is deliberate at the sites that use
//!   it (a `:silent` that ends at a prompt, an autocmd window that must
//!   redraw regardless of nesting).
//! - [`Restore`] — [`Saved`] over a cell that holds something other than an
//!   `int`: the running Lua state, a window, an option's string.
//!
//! Neither constructor is public. The vocabulary is the named constructors
//! on [`Suppress`], [`Allow`], [`Lock`] and [`Keys`], which is what makes
//! the counter and its intended direction greppable.
//!
//! ```ignore
//! let _guard = Suppress::emsg();          // emsg_off += 1 for this scope
//! let _guard = cond.then(Suppress::emsg); // ... only when `cond`
//! let _guard = Allow::messages();         // msg_silent = 0, restored after
//! ```
//!
//! [`Script`] is the odd one out: not a counter but the whole `ScriptCtx`
//! saying which script the running code belongs to, overwritten for a
//! scope and put back. It is the same save/restore shape as [`Saved`],
//! over a value rather than an `int`.
//!
//! Bind to a named `_guard`, never to `let _ =`: `_` drops immediately and
//! the scope runs unguarded. Where the C released the counter in the
//! middle of a long body, bind without the underscore and `drop(guard)` at
//! that exact point rather than inventing a block — the release point is
//! load-bearing (an error raised after it is meant to be seen) and the
//! guard is still what runs it on an early exit.
//!
//! # The counters that are still bumped by hand, and why
//!
//! Not every `x += 1` … `x -= 1` pair is a guard. These stay written out,
//! and a reviewer who "finishes the job" by converting one changes
//! behaviour:
//!
//! - **The restore is not the inverse of the bump.** `do_cmdline` raises
//!   `EX_NESTING_LEVEL` when the line came from a function and lowers it
//!   again only if a *re-evaluated* test still says so; `open_scriptin`
//!   and `openscript` raise `curscript` and lower it only on the failure
//!   path, because on success the script stays on the stack past the
//!   return.
//! - **The scope is a state machine, not a block.** `REDRAWING_DISABLED`
//!   under `DISABLED_REDRAW` spans Insert mode's entry and its exit;
//!   `DEBUG_BACKTRACE_LEVEL` is what `:up` and `:down` move; `COMPL_PENDING`
//!   and `PUM_SELECTED` are positions, not depths.
//! - **The lifetime belongs to a caller several frames up.** The
//!   `enter`/`leave` pairs — `try_enter`/`try_leave`,
//!   `block_autocmds`/`unblock_autocmds` (a C-ABI pair a plugin can call),
//!   `apply_cmdmod`/`undo_cmdmod`, `do_cmdline_start`/`do_cmdline_end`,
//!   `verbose_enter`/`verbose_leave`, `incr_quickfix_busy`/`decr_quickfix_busy`,
//!   `save_last_search_pattern`/`restore_last_search_pattern`,
//!   `ui_busy_start`/`ui_busy_stop`, `window_layout_lock`/`window_layout_unlock` — are
//!   the *public* form of a guard already; wrapping the counter would just
//!   move the pairing problem to their own callers.
//! - **`buf_write` releases `NO_WAIT_RETURN` inside a callee.** The
//!   contract is written on `buf_write_do_autocmds`; a guard here would
//!   have to be handed across the call.
//! - **Upstream leaks it on purpose.** `win_float_setup_preview` returns
//!   with `REDRAWING_DISABLED` and `NO_U_SYNC` still raised and says so.
//!
//! Everything else — every counter whose release is the arithmetic inverse
//! of its bump, taken and released inside one body — is a guard, and the
//! ratchet's job is to keep it that way.
//!
//! # The save/restore pairs, and what the audit found
//!
//! `let save = cell.get(); cell.set(x); … cell.set(save)` is the other
//! shape, and there are ~220 of them with both halves in one body. Every
//! one was checked for an exit between the overwrite and the restore that
//! the restore does not cover; three came back, and none of the three is a
//! bug this crate introduced:
//!
//! - **`ops::shift_block`** returns on `bd.is_short` with `State` and
//!   `p_ri` still overwritten, so one blockwise `<` over ragged lines
//!   switches the user's `'revins'` off. Upstream does the same and
//!   restoring it is a user-visible change, so it stays (p24-7).
//! - **`ex_getln::command_line_insert_reg`** abandons `NEW_CMDPOS` at its
//!   "no position asked for" value when `aborting()` cuts the register
//!   insert short, exactly as upstream does. The command line it belonged
//!   to is being thrown away on that path.
//! - **`mouse::ins_mousescroll`** returns without putting `curwin` back —
//!   under a test that has just established `curwin` *is* what was saved.
//!
//! The one family where the shape had really leaked was the generated Lua
//! bindings' active state, 181 of them, each repeating the restore in its
//! failed-call arm; `tools/apigen` emits a guard instead (now the executor's
//! own `ActiveState`).

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::autocmd::state::{AUTOCMD_NO_ENTER, AUTOCMD_NO_LEAVE, AutocmdField};
use crate::buffer_updates::LINE_EVENTS_OFF;
use crate::drawscreen::state::REDRAWING_DISABLED;
use crate::ex_getln::state::CMDLINE_STAR;
use crate::extmark::CURBUF_SPLICE_PENDING;
use crate::fileio::state::NO_CHECK_TIMESTAMPS;
use crate::fold::DISABLE_FOLD_UPDATE;
use crate::global_cell::{GlobalCell, Level};
use crate::input::state::{ALLOW_KEYS, EXPR_MAP_LOCK, GetcharField, NO_MAPPING, NO_ZERO_MAPPING};
use crate::memline::INHIBIT_DELETE_COUNT;
use crate::message::state::{
    EMSG_OFF, EMSG_SILENT, EMSG_SKIP, MSG_LISTDO_OVERWRITE, MSG_SILENT, MsgField, NO_WAIT_RETURN,
};
use crate::runtime::state::CURRENT_SCTX;
use crate::types::{ScriptCtx, ScriptId};
use crate::undo::NO_U_SYNC;
use crate::window::state::TABPAGE_MOVE_DISALLOWED;
use core::ffi::c_int;

/// The four "for the duration of this, don't let anything touch the editor"
/// counters. They are here rather than in `ex_docmd` because this module is
/// what raises and lowers three of them — [`Lock::text`], [`Lock::sandbox`],
/// [`Lock::all_buffers`] — and `secure` is the same vocabulary one step out:
/// the flag those callers test before deciding to take a lock at all.
pub(crate) static SECURE: GlobalCell<c_int> = GlobalCell::new(0 as c_int);
pub(crate) static TEXTLOCK: GlobalCell<c_int> = GlobalCell::new(0 as c_int);
pub(crate) static ALLBUF_LOCK: GlobalCell<c_int> = GlobalCell::new(0 as c_int);
pub static SANDBOX: GlobalCell<c_int> = GlobalCell::new(0 as c_int);

/// A guard that holds a counter one higher for its lifetime.
///
/// Drop subtracts what the constructor added, so a `Bump` nests: the
/// counter is only back at rest once the outermost one is gone.
///
/// Generic over where the counter lives -- a cell of its own (the default)
/// or a field of a state record ([`Level`]) -- so that each guard compiles
/// to its own counter's arithmetic. One enum over every kind made the drop
/// a dispatch, too big to inline: the hundreds of sites that bump a cell
/// of their own went from one `dec` to a guard on the stack and a call.
/// Crate-private, as its constructors are: an inlined drop reachable from
/// outside the crate would export the records it writes.
#[must_use = "the counter is released as soon as the guard is dropped"]
#[derive(Debug)]
pub(crate) struct Bump<C: Level = &'static GlobalCell<c_int>> {
    counter: C,
    by: c_int,
}

impl<C: Level> Bump<C> {
    #[inline(always)]
    fn new(counter: C) -> Self {
        Self::by(counter, 1)
    }

    /// A bump of `by` rather than 1, for the two sites that add a boolean.
    #[inline(always)]
    fn by(counter: C, by: c_int) -> Self {
        counter.set_level(counter.level() + by);
        Bump { counter, by }
    }
}

impl<C: Level> Drop for Bump<C> {
    #[inline(always)]
    fn drop(&mut self) {
        self.counter.set_level(self.counter.level() - self.by);
    }
}

/// A counter overwritten for the lifetime of the guard, then put back.
///
/// Unlike [`Bump`] this does not nest — dropping restores the value the
/// constructor saw, whatever happened in between. That is what the C does
/// at these sites and why they are spelled differently.
#[must_use = "the old value is restored as soon as the guard is dropped"]
#[derive(Debug)]
pub(crate) struct Saved<C: Level = &'static GlobalCell<c_int>> {
    counter: C,
    saved: c_int,
}

impl<C: Level> Saved<C> {
    #[inline(always)]
    fn new(counter: C, value: c_int) -> Self {
        Self::when(true, counter, value)
    }

    /// Save unconditionally, overwrite only when `cond`.
    ///
    /// Not the same as `cond.then(…)`: the restore happens either way,
    /// which is what a scope that hands control to arbitrary Lua wants.
    #[inline(always)]
    fn when(cond: bool, counter: C, value: c_int) -> Self {
        let saved = counter.level();
        if cond {
            counter.set_level(value);
        }
        Saved { counter, saved }
    }
}

impl<C: Level> Drop for Saved<C> {
    #[inline(always)]
    fn drop(&mut self) {
        self.counter.set_level(self.saved);
    }
}

/// A guard over one of [`MsgState`](crate::message::state::MsgState)'s
/// counters.
pub(crate) type MsgBump = Bump<MsgField<c_int>>;
/// A guard over one of
/// [`GetcharState`](crate::input::state::GetcharState)'s counters.
pub(crate) type KeyBump = Bump<GetcharField<c_int>>;
/// A guard over one of
/// [`AutocmdState`](crate::autocmd::state::AutocmdState)'s counters.
pub(crate) type AutocmdBump = Bump<AutocmdField<c_int>>;

/// [`Saved`] over a cell holding something other than an `int`.
///
/// The named constructors below exist because a counter's *direction* is
/// what a reader needs told: `EMSG_OFF += 1` and `MSG_SILENT = 0` are both
/// "one line of arithmetic on a global" until something says which way they
/// point. A cell that holds a value rather than a level has no direction to
/// document -- `Restore::of(&cell, value)` already says what it does -- so
/// this one is used directly, as [`Lock::held`] and
/// [`Suppress::counter`] are for a counter private to one module.
///
/// The save/restore shape is the one where a missed exit is easiest to
/// write: the value is put back on one line at the bottom of a body that
/// may also `return` in the middle. Every generated Lua binding had exactly
/// that shape around the active Lua state, with the restore repeated in the
/// failed-call arm.
#[must_use = "the old value is restored as soon as the guard is dropped"]
#[derive(Debug)]
pub struct Restore<T: Copy + 'static> {
    cell: &'static GlobalCell<T>,
    saved: T,
}

impl<T: Copy + 'static> Restore<T> {
    /// Overwrite `cell` with `value`, and put back what it held when the
    /// guard is dropped.
    pub fn of(cell: &'static GlobalCell<T>, value: T) -> Self {
        Restore {
            cell,
            saved: cell.replace(value),
        }
    }
}

impl<T: Copy + 'static> Drop for Restore<T> {
    fn drop(&mut self) {
        self.cell.set(self.saved);
    }
}

/// Both halves of the "read a key literally" pair, released together.
#[must_use = "the counters are released as soon as the guard is dropped"]
#[derive(Debug)]
pub(crate) struct RawKeys {
    _no_mapping: KeyBump,
    _allow_keys: KeyBump,
}

/// `EMSG_OFF` and `MSG_SILENT` together: "run this and tell me nothing".
#[must_use = "the counters are released as soon as the guard is dropped"]
#[derive(Debug)]
pub(crate) struct Quiet {
    _emsg: MsgBump,
    _messages: MsgBump,
}

/// Guards that turn some part of the editor's output off for a scope.
#[derive(Debug)]
pub struct Suppress;

impl Suppress {
    /// `EMSG_OFF` — error messages are not displayed at all.
    ///
    /// For the caller who evaluates something it expects to fail and does
    /// not want the user to hear about it.
    pub(crate) fn emsg() -> MsgBump {
        Bump::new(EMSG_OFF)
    }

    /// `EMSG_SKIP` — errors from an expression that is only being parsed,
    /// not executed (a skipped `:if` branch, a `:for` over a bad list).
    pub(crate) fn emsg_skip() -> MsgBump {
        Bump::new(EMSG_SKIP)
    }

    /// `MSG_SILENT` — messages are computed but not shown, as under
    /// `:silent`.
    pub(crate) fn messages() -> MsgBump {
        Bump::new(MSG_SILENT)
    }

    /// [`Suppress::messages`] whose release *restores* the level it found
    /// rather than subtracting one.
    ///
    /// The API's two output-capturing entry points do it this way: they
    /// put the whole message state back in one block afterwards, so a
    /// script that leaked a `:silent` cannot escape through them.
    pub(crate) fn messages_saved() -> Saved<MsgField<c_int>> {
        Saved::new(MSG_SILENT, MSG_SILENT.get() + 1)
    }

    /// [`Suppress::messages_saved`] that only raises the level when `cond`,
    /// but restores it either way — `execute()`'s `{silent}` argument, where
    /// an explicit empty value asks for output *and* still resets whatever
    /// the executed commands left behind.
    pub(crate) fn messages_saved_when(cond: bool) -> Saved<MsgField<c_int>> {
        Saved::when(cond, MSG_SILENT, MSG_SILENT.get() + 1)
    }

    /// `NO_WAIT_RETURN` — a message shown in this scope does not stop for
    /// the hit-enter prompt.
    pub(crate) fn wait_return() -> MsgBump {
        Bump::new(NO_WAIT_RETURN)
    }

    /// `REDRAWING_DISABLED` — the screen is not updated while this is held.
    pub(crate) fn redraw() -> Bump {
        Bump::new(&REDRAWING_DISABLED)
    }

    /// `EMSG_OFF = 1` — errors off for the scope, restoring the level that
    /// was in effect rather than decrementing it. The one site spelled this
    /// way compiles a user's tag pattern, where an error raised by a
    /// *nested* evaluation must not survive the scope either.
    pub(crate) fn emsg_outright() -> Saved<MsgField<c_int>> {
        Saved::new(EMSG_OFF, 1)
    }

    /// [`Suppress::emsg`] + [`Suppress::messages`]: the recurring "compile
    /// and run this pattern, and say nothing whatever it does" pair.
    pub(crate) fn output() -> Quiet {
        Quiet {
            _emsg: Self::emsg(),
            _messages: Self::messages(),
        }
    }

    /// `EMSG_SILENT` — an error raised in this scope still sets `v:errmsg`
    /// and still aborts, it is only not *shown*.
    ///
    /// Weaker than [`Suppress::emsg`], which stops the error being raised
    /// at all: `:silent!`, `'debug'` and `assert_fails()` all read this
    /// counter rather than that one.
    pub(crate) fn emsg_silent() -> MsgBump {
        Bump::new(EMSG_SILENT)
    }

    /// Run `f` under [`Suppress::emsg_silent`], for the unit suite.
    ///
    /// The suite links the crate from outside, and the guards are
    /// crate-private (see [`Bump`]), so it cannot hold one. A closure
    /// rather than a generic: a generic body would be shipped for inlining
    /// and export the message record it writes.
    #[doc(hidden)]
    pub fn emsg_silent_during(f: &mut dyn FnMut()) {
        let _silent = Self::emsg_silent();
        f();
    }

    /// Run `f` under [`Suppress::emsg_skip`], for the unit suite; see
    /// [`Suppress::emsg_silent_during`].
    #[doc(hidden)]
    pub fn emsg_skip_during(f: &mut dyn FnMut()) {
        let _skipped = Self::emsg_skip();
        f();
    }

    /// `NO_U_SYNC` — undo does not start a new change while this is held.
    ///
    /// Everything typed inside the scope joins the change that was already
    /// open, which is what makes an expression register, a `CTRL-V` and a
    /// `:s///c` prompt one undoable edit rather than several.
    pub(crate) fn undo_sync() -> Bump {
        Bump::new(&NO_U_SYNC)
    }

    /// `CURBUF_SPLICE_PENDING` — the individual line edits in this scope do
    /// not each announce themselves.
    ///
    /// The scope's caller sends one `extmark_splice` for the whole thing
    /// afterwards, so extmarks and the buffer-update RPC see one change
    /// where the code made three or four.
    pub(crate) fn splice() -> Bump {
        Bump::new(&CURBUF_SPLICE_PENDING)
    }

    /// `LINE_EVENTS_OFF` — nobody hears `on_lines` in this scope.
    ///
    /// For text that is only in the buffer to be worked on and is taken out
    /// again. The caller reports what is left of it afterwards.
    pub(crate) fn line_events() -> Bump {
        Bump::new(&LINE_EVENTS_OFF)
    }

    /// `DISABLE_FOLD_UPDATE` — folds are not recomputed in this scope.
    ///
    /// For the operation that leaves the buffer half-moved part way
    /// through, where a `'foldexpr'` re-evaluated on it would see lines
    /// that are about to move again.
    pub(crate) fn fold_update() -> Bump {
        Bump::new(&DISABLE_FOLD_UPDATE)
    }

    /// `INHIBIT_DELETE_COUNT` — a line deleted in this scope does not count
    /// towards the "N fewer lines" report.
    pub(crate) fn delete_count() -> Bump {
        Bump::new(&INHIBIT_DELETE_COUNT)
    }

    /// `MSG_LISTDO_OVERWRITE` — a file message in this scope does not
    /// overwrite the line above it, whatever `'shortmess'` says.
    ///
    /// `:argdo` and its siblings hold this so that the per-file header
    /// stays on screen above the command's own output.
    pub(crate) fn message_overwrite() -> MsgBump {
        Bump::new(MSG_LISTDO_OVERWRITE)
    }

    /// `CMDLINE_STAR` — the command line shows `*` for each character
    /// instead of what was typed, and nothing typed in the scope is
    /// recorded, echoed or completed. `inputsecret()`'s guard.
    pub(crate) fn cmdline_echo() -> Bump {
        Bump::new(&CMDLINE_STAR)
    }

    /// `NO_CHECK_TIMESTAMPS` — a file whose timestamp changed under the
    /// editor during this scope raises no warning.
    pub(crate) fn timestamp_checks() -> Bump {
        Bump::new(&NO_CHECK_TIMESTAMPS)
    }

    /// `NO_ZERO_MAPPING` — a `0` read in this scope is a count digit, not
    /// the "go to column 0" command, so it must not resolve a mapping.
    pub(crate) fn zero_mapping() -> KeyBump {
        Bump::new(NO_ZERO_MAPPING)
    }

    /// `AUTOCMD_NO_ENTER` — no `WinEnter`/`BufEnter` fires in this scope.
    pub(crate) fn win_enter_autocmds() -> AutocmdBump {
        Bump::new(AUTOCMD_NO_ENTER)
    }

    /// `AUTOCMD_NO_LEAVE` — no `WinLeave`/`BufLeave` fires in this scope.
    pub(crate) fn win_leave_autocmds() -> AutocmdBump {
        Bump::new(AUTOCMD_NO_LEAVE)
    }

    /// Both of the above: the scope walks the window list and enters
    /// windows as bookkeeping, which the user's autocommands must not see.
    ///
    /// Where the two are released at *different* points — the release
    /// order is load-bearing at three sites, which enter a window with one
    /// of the pair already down — take them separately and `drop` each at
    /// the point the C decremented it.
    pub(crate) fn win_enter_leave_autocmds() -> WinAutocmds {
        WinAutocmds {
            _enter: Self::win_enter_autocmds(),
            _leave: Self::win_leave_autocmds(),
        }
    }

    /// A suppression counter that belongs to one module rather than to the
    /// editor as a whole, named by its own `static`.
    ///
    /// The constructors above exist so that a *global* counter's intended
    /// direction is greppable from one file; a `static` private to the
    /// module that reads it is already that, and does not earn a name here.
    pub(crate) fn counter<C: Level>(counter: C) -> Bump<C> {
        Bump::new(counter)
    }
}

/// A recursion or nesting counter, held one higher for a scope.
///
/// The odd guard out: what it protects is not a suppression but a *count of
/// how deep in this operation we are* — the `static RECURSE: GlobalCell<c_int>`
/// a recursive parser keeps inside itself so that a self-referential
/// expression cannot exhaust the C stack, the editor's `EX_NESTING_LEVEL`,
/// and the `..._busy` flags a callee reads to find out that it is being
/// re-entered. The cell is usually the caller's own rather than one of the
/// editor's globals, which is why this one constructor is generic where the
/// rest are named. The shape is [`Bump`]'s; what it buys is that the un-bump
/// can no longer be skipped by a `?` on the way out, which is exactly what
/// happens the moment such a body starts answering `Result`.
#[derive(Debug)]
pub struct Depth;

impl Depth {
    /// Hold `cell` one higher until the guard is dropped.
    pub(crate) fn of<C: Level>(counter: C) -> Bump<C> {
        Bump::new(counter)
    }
}

/// Guards that lift a suppression for a scope and put it back afterwards.
///
/// The mirror of [`Suppress`]: these are the sites where the editor has to
/// reach the user *despite* an enclosing `:silent` or a redraw-disabled
/// operation — a prompt, a dialog, a swap-file question.
#[derive(Debug)]
pub struct Allow;

impl Allow {
    /// `MSG_SILENT = 0` — this scope's messages reach the user even inside
    /// `:silent`.
    pub(crate) fn messages() -> Saved<MsgField<c_int>> {
        Saved::new(MSG_SILENT, 0)
    }

    /// `REDRAWING_DISABLED = 0` — this scope redraws even inside an
    /// operation that had disabled it.
    pub(crate) fn redraw() -> Saved {
        Saved::new(&REDRAWING_DISABLED, 0)
    }

    /// `NO_WAIT_RETURN = 0` — the hit-enter prompt is armed again for this
    /// scope, whatever the caller had asked for.
    pub(crate) fn wait_return() -> Saved<MsgField<c_int>> {
        Saved::new(NO_WAIT_RETURN, 0)
    }

    /// `TEXTLOCK = 0` — the callback about to run is allowed to change
    /// text even though the caller was inside a text-locked operation.
    pub(crate) fn text_changes() -> Saved {
        Saved::new(&TEXTLOCK, 0)
    }

    /// [`Allow::text_changes`], lifting the lock only when `cond`, but
    /// restoring it either way.
    pub(crate) fn text_changes_when(cond: bool) -> Saved {
        Saved::when(cond, &TEXTLOCK, 0)
    }

    /// `EXPR_MAP_LOCK = 0` — [`Allow::text_changes`]'s companion; the two
    /// sites that invite arbitrary Lua in lift both locks together.
    pub(crate) fn expr_map() -> Saved<GetcharField<c_int>> {
        Saved::new(EXPR_MAP_LOCK, 0)
    }

    /// [`Allow::expr_map`], lifting the lock only when `cond`, but
    /// restoring it either way.
    pub(crate) fn expr_map_when(cond: bool) -> Saved<GetcharField<c_int>> {
        Saved::when(cond, EXPR_MAP_LOCK, 0)
    }

    /// `ALLOW_KEYS = 0` — key codes are *not* recognised in this scope, so
    /// a raw `<BS>` byte stays a byte.
    pub(crate) fn no_key_codes() -> Saved<GetcharField<c_int>> {
        Saved::new(ALLOW_KEYS, 0)
    }

    /// `NO_MAPPING -= 1` — the inverse of [`Keys::unmapped`], for the
    /// callee that has to read a *mapped* key back out of a caller that
    /// had suppressed mapping (`'langmap'`, composing characters).
    pub(crate) fn mapping() -> KeyBump {
        Bump::by(NO_MAPPING, -1)
    }

    /// [`Allow::mapping`] for both halves of the pair — the inverse of
    /// [`Keys::unmapped_with_codes`].
    pub(crate) fn mapping_with_codes() -> RawKeys {
        RawKeys {
            _no_mapping: Bump::by(NO_MAPPING, -1),
            _allow_keys: Bump::by(ALLOW_KEYS, -1),
        }
    }

    /// `AUTOCMD_NO_ENTER -= 1` — the inverse of
    /// [`Suppress::win_enter_autocmds`], for the callee that has to let one
    /// `BufEnter` through a caller that had switched them off.
    pub(crate) fn win_enter_autocmds() -> AutocmdBump {
        Bump::by(AUTOCMD_NO_ENTER, -1)
    }

    /// `AUTOCMD_NO_LEAVE -= 1` — the inverse of
    /// [`Suppress::win_leave_autocmds`].
    pub(crate) fn win_leave_autocmds() -> AutocmdBump {
        Bump::by(AUTOCMD_NO_LEAVE, -1)
    }

    /// `NO_CHECK_TIMESTAMPS = 0` — this scope checks file timestamps even
    /// inside an operation that had switched the check off, restoring the
    /// level afterwards.
    pub(crate) fn timestamp_checks() -> Saved {
        Saved::new(&NO_CHECK_TIMESTAMPS, 0)
    }
}

/// Guards over the two locks that say what the code running inside them is
/// allowed to do.
#[derive(Debug)]
pub struct Lock;

impl Lock {
    /// `TEXTLOCK` — buffer text, window layout and the current
    /// buffer/window must not change while this is held.
    pub(crate) fn text() -> Bump {
        Bump::new(&TEXTLOCK)
    }

    /// `sandbox` — the code about to run came from somewhere untrusted
    /// (a modeline, a `'foldexpr'`, a tag command) and the operations
    /// marked unsafe-in-sandbox are refused.
    pub(crate) fn sandbox() -> Bump {
        Bump::new(&SANDBOX)
    }

    /// `EXPR_MAP_LOCK` — [`Lock::text`]'s companion for the `<expr>`
    /// mapping and abbreviation expansions, which additionally must not
    /// change the mapping tables they are being read from.
    pub(crate) fn expr_map() -> KeyBump {
        Bump::new(EXPR_MAP_LOCK)
    }

    /// `ALLBUF_LOCK` — no buffer may be added, removed or renamed while
    /// this is held, and `:cd` is refused.
    ///
    /// The scopes that take it hand control to an autocommand while
    /// holding a raw `Buffer *`.
    pub(crate) fn all_buffers() -> Bump {
        Bump::new(&ALLBUF_LOCK)
    }

    /// `TABPAGE_MOVE_DISALLOWED` — an autocommand fired in this scope may
    /// not reorder the tab pages the scope is walking.
    pub(crate) fn tabpage_move() -> Bump {
        Bump::new(&TABPAGE_MOVE_DISALLOWED)
    }

    /// A lock counter that belongs to one module rather than to the editor
    /// as a whole, named by its own `static` — [`Suppress::counter`]'s
    /// sibling, for a counter whose sense is "refuse this operation".
    pub(crate) fn held<C: Level>(counter: C) -> Bump<C> {
        Bump::new(counter)
    }
}

/// Both halves of the "walk the windows without the user noticing" pair,
/// released together.
#[must_use = "the counters are released as soon as the guard is dropped"]
#[derive(Debug)]
pub(crate) struct WinAutocmds {
    _enter: AutocmdBump,
    _leave: AutocmdBump,
}

/// Guards over how the next key read is decoded.
#[derive(Debug)]
pub struct Keys;

impl Keys {
    /// `NO_MAPPING` — the keys read in this scope do not go through
    /// mappings or abbreviations.
    pub(crate) fn unmapped() -> KeyBump {
        Bump::new(NO_MAPPING)
    }

    /// `NO_MAPPING` + `ALLOW_KEYS`: the recurring pair. Read the next key
    /// literally, but still decode the multi-byte key codes.
    pub(crate) fn unmapped_with_codes() -> RawKeys {
        RawKeys {
            _no_mapping: Self::unmapped(),
            _allow_keys: Bump::new(ALLOW_KEYS),
        }
    }
}

/// The script context put back when the guard is dropped.
#[must_use = "the previous script context is restored as soon as the guard is dropped"]
#[derive(Debug)]
pub(crate) struct SavedSctx {
    saved: ScriptCtx,
}

impl Drop for SavedSctx {
    fn drop(&mut self) {
        CURRENT_SCTX.set(self.saved);
    }
}

/// Guards over `CURRENT_SCTX` — which script the code running now belongs
/// to.
///
/// Every site that hands control to code written somewhere else — an
/// autocommand, a mapping, an option's expression, a sourced file, an API
/// call — points `CURRENT_SCTX` at whoever *wrote* that code, so that
/// `:verbose`, `<SID>`, `<sfile>` and the error messages name the script
/// rather than whatever happened to be running when it fired.
#[derive(Debug)]
pub(crate) struct Script;

impl Script {
    /// Run this scope as `sctx`.
    pub(crate) fn context(sctx: ScriptCtx) -> SavedSctx {
        SavedSctx {
            saved: CURRENT_SCTX.replace(sctx),
        }
    }

    /// [`Script::context`] changing only the script id, leaving the
    /// sequence number and the line where they were.
    pub(crate) fn sid(sid: ScriptId) -> SavedSctx {
        Self::context(CURRENT_SCTX.get().with_sid(sid))
    }

    /// Save the context and leave it alone, for the scope that fills it in
    /// itself or only sometimes.
    pub(crate) fn saved() -> SavedSctx {
        SavedSctx {
            saved: CURRENT_SCTX.get(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Serialises the tests below.
    ///
    /// They assert *absolute* values of process-wide counters, and `cargo
    /// test` runs a binary's tests in parallel threads, so two of them that
    /// touch the same cell -- `a_negative_bump_adds_back` and
    /// `raw_keys_releases_both` both drive `NO_MAPPING` -- interleave and one
    /// of them sees the other's state.
    fn counters() -> crate::global_cell::editor_state::Held {
        crate::global_cell::editor_state_lock()
    }

    #[test]
    fn bump_nests_and_unwinds() {
        let _serial = counters();
        assert_eq!(EMSG_OFF.get(), 0);
        {
            let _outer = Suppress::emsg();
            assert_eq!(EMSG_OFF.get(), 1);
            {
                let _inner = Suppress::emsg();
                assert_eq!(EMSG_OFF.get(), 2);
            }
            assert_eq!(EMSG_OFF.get(), 1);
        }
        assert_eq!(EMSG_OFF.get(), 0);
    }

    #[test]
    fn saved_restores_what_it_saw() {
        let _serial = counters();
        MSG_SILENT.set(3);
        {
            let _guard = Allow::messages();
            assert_eq!(MSG_SILENT.get(), 0);
            // A callee bumping it does not survive the restore.
            let inner = Suppress::messages();
            assert_eq!(MSG_SILENT.get(), 1);
            core::mem::forget(inner);
        }
        assert_eq!(MSG_SILENT.get(), 3);
        MSG_SILENT.set(0);
    }

    #[test]
    fn a_panic_releases_the_guard() {
        let _serial = counters();
        // The whole point: no path out of the scope can leak the counter.
        let caught = std::panic::catch_unwind(|| {
            let _guard = Lock::text();
            assert_eq!(TEXTLOCK.get(), 1);
            panic!("the callee failed");
        });
        assert!(caught.is_err());
        assert_eq!(TEXTLOCK.get(), 0);
    }

    #[test]
    fn a_negative_bump_adds_back() {
        let _serial = counters();
        NO_MAPPING.set(2);
        {
            let _lifted = Allow::mapping();
            assert_eq!(NO_MAPPING.get(), 1);
        }
        assert_eq!(NO_MAPPING.get(), 2);
        NO_MAPPING.set(0);
    }

    #[test]
    fn win_autocmds_releases_both() {
        let _serial = counters();
        {
            let _guard = Suppress::win_enter_leave_autocmds();
            assert_eq!((AUTOCMD_NO_ENTER.get(), AUTOCMD_NO_LEAVE.get()), (1, 1));
        }
        assert_eq!((AUTOCMD_NO_ENTER.get(), AUTOCMD_NO_LEAVE.get()), (0, 0));
    }

    #[test]
    fn allow_is_the_inverse_of_suppress() {
        let _serial = counters();
        let _outer = Suppress::win_enter_autocmds();
        assert_eq!(AUTOCMD_NO_ENTER.get(), 1);
        {
            let _lifted = Allow::win_enter_autocmds();
            assert_eq!(AUTOCMD_NO_ENTER.get(), 0);
        }
        assert_eq!(AUTOCMD_NO_ENTER.get(), 1);
    }

    #[test]
    fn a_module_counter_needs_no_name_here() {
        let _serial = counters();
        static PRIVATE: GlobalCell<c_int> = GlobalCell::new(0);
        {
            let _held = Lock::held(&PRIVATE);
            let _deeper = Suppress::counter(&PRIVATE);
            assert_eq!(PRIVATE.get(), 2);
        }
        assert_eq!(PRIVATE.get(), 0);
    }

    #[test]
    fn raw_keys_releases_both() {
        let _serial = counters();
        {
            let _guard = Keys::unmapped_with_codes();
            assert_eq!((NO_MAPPING.get(), ALLOW_KEYS.get()), (1, 1));
        }
        assert_eq!((NO_MAPPING.get(), ALLOW_KEYS.get()), (0, 0));
    }
}
