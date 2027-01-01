//! Reading OS input, and the buffer it lands in.
//!
//! # Boundary
//!
//! Input arrives from a UI or an API call through [`input_enqueue`] (and its
//! raw sibling); everything else here is bytes moving between a fixed buffer
//! and the input engine's typeahead ([`crate::input`]).
//!
//! The buffer is a plain array plus a read and a write offset into it. It is
//! never a ring: [`input_enqueue_raw`] compacts what is unread back to the
//! front when it needs the room, which is why the two offsets only ever move
//! forward between compactions.
//!
//! This file also owns the CursorHold timer (there is nowhere better for it
//! yet — upstream's TODO wants it to become a `state_check` timer) and the
//! `<`*col*`,`*row*`>` suffix that a mouse key sequence may carry.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `os/` row in docs/perimeter.md.
#![allow(unsafe_code)]
// Casts: perimeter: option widths, mouse codes, key bytes (a `CAST_ALLOW_FLOOR` row, scripts/ratchet.py).
#![allow(
    clippy::cast_lossless,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::ptr_as_ptr
)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::ascii::CTRL_C;
use crate::autocmd::Fire;
use crate::autocmd::defs::AutoEvent;
use crate::autocmd::state::DID_CURSORHOLD;
use crate::autocmd::trigger_cursorhold;
use crate::eval::vars::set_vim_var_nr;
use crate::global_cell::GlobalCell;
use crate::input::state::{GOT_INT, TYPEBUF_WAS_FILLED};
use crate::input::{before_blocking, typeahead, typebuf_changed};
use crate::insexpand::ins_compl_autocomplete_pending;
use crate::insexpand::{ins_compl_active, ins_compl_autocomplete_elapsed};
use crate::keycodes::ParseFlags;
use crate::keycodes::{
    K_SPECIAL, KE_EVENT, KE_FILLER, KE_LEFTDRAG, KE_LEFTMOUSE, KE_MIDDLEDRAG, KE_MIDDLEMOUSE,
    KE_MOUSEDOWN, KE_MOUSEMOVE, KE_MOUSERIGHT, KE_RIGHTDRAG, KE_RIGHTMOUSE, KE_RIGHTRELEASE,
    KE_X1DRAG, KE_X1MOUSE, KE_X2DRAG, KE_X2MOUSE, KE_X2RELEASE, KS_EXTRA, KS_MODIFIER, KS_SPECIAL,
};
use crate::keycodes::{KsBytes, ModMask, SpecialKey, key_escape, translate_key};
use crate::log::LOGLVL_WRN;
use crate::log::{LOGLVL_DBG, logmsg};
use crate::mouse::state::{MOUSE_COL, MOUSE_GRID, MOUSE_ROW};
use crate::msgpack_rpc::channel::CH_BEFORE_BLOCKING_EVENTS;
use crate::option::vars::{p_acl, p_mouset, p_ut};
use crate::os::libc::{size_t, uint8_t, uint64_t};
use crate::os::time::{os_hrtime, os_realtime};
use crate::profile::{DO_PROFILING, PROF_YES};
use crate::profile::{prof_input_end, prof_input_start};
use crate::startup::input_unanswerable;
use crate::startup::{SILENT_MODE, getout};
use crate::state::MODE_INSERT;
use crate::state::mode::STATE;
use crate::state::mode::STATE_WAITING;
use crate::state::{get_mode, get_real_state};
use crate::types::ApiString;
use crate::types::eval::Vv;
use crate::ui::state::{COLUMNS, CURRENT_UI, ROWS};
use crate::winlayer::Buf;
use core::ffi::{c_int, c_uint};
use eventloop::Drain;
use eventloop::Event;
use eventloop::queue::{self as event_queue, ChildQueue, QueueId, queue_in};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU32, Ordering};
use uv::UV_TTY;
use uv::uv_guess_handle;

/// The longest byte sequence one key can become: `K_SPECIAL KS_MODIFIER mod`
/// plus `K_SPECIAL KS_EXTRA code`.
const MAX_KEY_CODE_LEN: usize = 6;
const READ_BUFFER_SIZE: usize = 0xfff;
const INPUT_BUFFER_SIZE: usize = READ_BUFFER_SIZE * 4 + MAX_KEY_CODE_LEN;

/// Bytes read from the OS and not yet handed to the typeahead.
///
/// `INPUT_BUFFER[read_pos..write_pos]` is the unread run; see the module docs
/// for why those are offsets and not pointers.
static INPUT_BUFFER: GlobalCell<[u8; INPUT_BUFFER_SIZE]> = GlobalCell::new([0; INPUT_BUFFER_SIZE]);
static INPUT_READ_POS: GlobalCell<usize> = GlobalCell::new(0);
static INPUT_WRITE_POS: GlobalCell<usize> = GlobalCell::new(0);

/// Whether a wait for input with no end panics: see [`refuse_endless_waits`].
static REFUSE_ENDLESS_WAITS: GlobalCell<bool> = GlobalCell::new(false);
/// What [`inbuf_poll`] is doing.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Polling {
    None,
    /// Polling input; the caller processes the main loop's events.
    Input,
    /// Waiting for input; nobody processes the main loop's events.
    Blocking,
}
static POLLING: GlobalCell<Polling> = GlobalCell::new(Polling::None);
/// Time (ns) already spent waiting for a CursorHold, and the
/// `tb_change_cnt` that wait started under — a change to the typeahead
/// restarts the clock. Nanoseconds, so frequent sub-millisecond wakeups
/// still add up.
static CURSORHOLD_TIME: GlobalCell<u64> = GlobalCell::new(0);
static CURSORHOLD_TB_CHANGE_CNT: GlobalCell<c_int> = GlobalCell::new(0);

/// From now on, a wait for input that only a key could end panics instead
/// of waiting, for the unit suite.
///
/// The suite's editor reads no stdin and has no UI or channel attached, so
/// once its typeahead is empty no key can ever arrive: a hit-enter or more
/// prompt, or a `getchar()` the case did not feed, would block the test
/// process forever. The panic fails the case instead, and says why. It
/// fires where the wait would become indefinite, after the 'updatetime'
/// poll that gives a CursorHold its turn.
///
/// Never inlined: a small call-free `pub` body is shipped to other crates,
/// which exports the cell it names (`just state-exports`).
#[doc(hidden)]
#[inline(never)]
pub fn refuse_endless_waits() {
    REFUSE_ENDLESS_WAITS.set(true);
}

/// The queued CursorHold, fired once the event loop gets to it.
fn cursorhold_event() {
    let event = if STATE.get() & MODE_INSERT != 0 {
        AutoEvent::CursorHoldI
    } else {
        AutoEvent::CursorHold
    } as AutoEvent;
    Fire::new(event, Buf::current_or_none()).run();
    DID_CURSORHOLD.set(true);
}

fn create_cursorhold_event(events_enabled: bool) {
    // If events are enabled and the queue has any items, this should not
    // have been reached — `inbuf_poll` would have answered `Ready`.
    debug_assert!(!events_enabled || !main_loop_has_events());
    event_queue::put(event_queue::MAIN, Event::Job(Box::new(cursorhold_event)));
}

fn reset_cursorhold_wait(tb_change_cnt: c_int) {
    CURSORHOLD_TIME.set(0);
    CURSORHOLD_TB_CHANGE_CNT.set(tb_change_cnt);
}

/// Move as many buffered bytes into `buf` as fit, or `None` if there are
/// none (or `buf` is empty).
fn try_read(buf: &mut [u8], tb_change_cnt: c_int) -> Option<usize> {
    if buf.is_empty() || input_available() == 0 {
        return None;
    }
    reset_cursorhold_wait(tb_change_cnt);
    let to_read = buf.len().min(input_available());
    let from = INPUT_READ_POS.get();
    INPUT_BUFFER.with(|input| buf[..to_read].copy_from_slice(&input[from..from + to_read]));
    INPUT_READ_POS.set(from + to_read);
    Some(to_read)
}

/// Which event queue [`input_get`] processes while it waits.
#[derive(Clone, Copy, Debug)]
pub(crate) enum InputEvents {
    /// None: only input wakes the wait.
    None,
    /// The main loop's.
    MainLoop,
    /// A child queue, for as long as its cell holds one.
    Queue(&'static GlobalCell<Option<ChildQueue>>),
}

impl InputEvents {
    /// The queue as the poll takes it, if there is one.
    fn queue(self) -> Option<QueueId> {
        match self {
            InputEvents::None => None,
            InputEvents::MainLoop => Some(event_queue::MAIN),
            InputEvents::Queue(cell) => queue_in(cell),
        }
    }

    /// Whether the queue holds events to process: never when there is none.
    fn pending(self) -> bool {
        self.queue()
            .is_some_and(|queue| !event_queue::is_empty(queue))
    }

    /// Whether this is the main loop's own queue.
    fn is_main_loop(self) -> bool {
        matches!(self, InputEvents::MainLoop)
    }
}

/// Whether the main loop's event queue holds anything.
pub(crate) fn main_loop_has_events() -> bool {
    !event_queue::is_empty(event_queue::MAIN)
}

/// Read OS input into `buf`, consuming pending events while waiting (when
/// `ms != 0`), and answer how many bytes came.
///
/// Consumes available OS input and pending events, manages CursorHold, and
/// handles EOF. Originally based on Vim's `mch_inchar`. An empty `buf` only
/// waits.
///
/// `ms` is a timeout in milliseconds: -1 waits indefinitely, 0 does not wait.
/// `tb_change_cnt` is how typeahead changes are detected, and `events` the
/// queue to process.
pub(crate) fn input_get(
    buf: &mut [u8],
    ms: c_int,
    tb_change_cnt: c_int,
    events: InputEvents,
) -> usize {
    // Needed so that feeding typeahead over RPC can prevent CursorHold.
    if tb_change_cnt != CURSORHOLD_TB_CHANGE_CNT.get() {
        reset_cursorhold_wait(tb_change_cnt);
    }

    if let Some(n) = try_read(buf, tb_change_cnt) {
        return n;
    }

    if ms >= 0 {
        if !inbuf_poll(ms, events) {
            return 0;
        }
    } else {
        let wait_start = os_hrtime();
        let updatetime_ns = u64::try_from(p_ut()).unwrap_or(0).saturating_mul(1_000_000);
        CURSORHOLD_TIME.set(CURSORHOLD_TIME.get().min(updatetime_ns));
        let waited_ms = c_int::try_from(CURSORHOLD_TIME.get() / 1_000_000).unwrap_or(c_int::MAX);
        // With an autocompletion pending, wake at the sooner of
        // 'autocompletedelay' and 'updatetime', so the delay does not put
        // CursorHold off; once CursorHold has fired only the delay is left.
        // Gated like `trigger_cursorhold`, so the key cannot come outside
        // Insert mode -- but it does while recording a register (the
        // recording drops it).
        let delay_pending = ins_compl_autocomplete_pending()
            && p_acl() > 0
            && typeahead().is_empty()
            && !ins_compl_active()
            && get_real_state() & MODE_INSERT != 0;
        let mut wait_time = i64::from(p_ut() as c_int - waited_ms);
        if delay_pending {
            // Measured from when it was armed (the keystroke), so a
            // CursorHold in between does not push the menu back.
            let delay_left = p_acl() - ins_compl_autocomplete_elapsed();
            wait_time = delay_left.max(0).min(wait_time);
        }
        if !inbuf_poll(c_int::try_from(wait_time).unwrap_or(c_int::MAX), events) {
            if GOT_INT.get() {
                // Interrupted while waiting.
                return 0;
            }
            if SILENT_MODE.get() {
                // Ran out of input: exit silent/batch mode (`-es`/`-Es`).
                getout(0);
            }
            // The 'autocompletedelay' expired: ask for the menu. When
            // 'updatetime' is the shorter, CursorHold comes first instead.
            if delay_pending
                && ins_compl_autocomplete_elapsed() >= p_acl()
                && (buf.is_empty() || buf.len() >= 3)
                && !typebuf_changed(tb_change_cnt)
            {
                let key = key_escape(SpecialKey::CompleteDelay.into());
                if buf.is_empty() {
                    input_enqueue_raw(&key);
                    return 0;
                }
                buf[..3].copy_from_slice(&key);
                return 3;
            }
            reset_cursorhold_wait(tb_change_cnt);
            if trigger_cursorhold() && !typebuf_changed(tb_change_cnt) {
                create_cursorhold_event(events.is_main_loop());
            } else {
                assert!(
                    !REFUSE_ENDLESS_WAITS.get(),
                    "the editor is waiting for a key that nothing can send \
                     (a hit-enter or more prompt?); see the messages above"
                );
                before_blocking();
                inbuf_poll(-1, events);
            }
        } else {
            let waited = os_hrtime().wrapping_sub(wait_start);
            CURSORHOLD_TIME.set(CURSORHOLD_TIME.get().wrapping_add(waited));
        }
    }

    // If input went straight into the typeahead buffer, bail out here.
    if typebuf_changed(tb_change_cnt) {
        return 0;
    }

    if let Some(n) = try_read(buf, tb_change_cnt) {
        return n;
    }

    // With events pending, hand back the keys directly.
    if !buf.is_empty() && events.pending() {
        return push_event_key(buf);
    }

    0
}

/// Whether a character is available for reading.
pub fn os_char_avail() -> bool {
    inbuf_poll(0, InputEvents::None)
}

/// Poll for fast events; sets `GOT_INT` if CTRL-C was typed.
///
/// This runs a full libuv loop iteration, which is expensive — prefer
/// [`line_breakcheck`] in a busy inner loop. The caller must at least check
/// `GOT_INT` before calling again, and often wants `input_available()` too,
/// to throttle idle processing while there is user input waiting.
///
/// A no-op in a Lua callback where deferred events are unsafe, and (as every
/// non-blocking poll is) nested in `uv_run`: the loop is already running and
/// will see a CTRL-C, and polling from here would yield to other requests
/// mid-operation.
pub(crate) fn os_breakcheck() {
    if GOT_INT.get() || !crate::lua::executor::nlua_is_deferred_safe() {
        return;
    }
    #[cfg(test)]
    if !test_loop_up() {
        return;
    }
    eventloop::poll(0);
}

/// Bring the event loop up the first time a lib test polls it: nothing ran
/// startup there, and a directory walk breaks out to check for CTRL-C.
/// Under Miri there is no libuv to bring up, and nothing to poll.
#[cfg(test)]
fn test_loop_up() -> bool {
    if cfg!(miri) {
        return false;
    }
    static UP: std::sync::Once = std::sync::Once::new();
    // Initialised once and never closed.
    UP.call_once(|| {
        eventloop::init();
        crate::event::host::job_control_init();
    });
    true
}

/// How long the loop may go unpolled before [`line_breakcheck`] polls it:
/// CTRL-C is caught within about this long.
const BREAKCHECK_NS: u64 = 20_000_000;

/// Calls of [`fast_breakcheck`], which reads the clock once every 1024. An
/// atomic rather than a `GlobalCell`: it is never lent, so the cell's borrow
/// check would only cost the matchers' inner loops a compare per step.
/// Main-thread only all the same; `Relaxed` is a plain load and store.
/// Wraps.
static BREAKCHECK_COUNT: AtomicU32 = AtomicU32::new(0);

/// Start the [`fast_breakcheck`] count over, so a lib test that adds matches
/// never reaches the event loop it has not got.
#[cfg(test)]
pub(crate) fn reset_breakcheck_count() {
    BREAKCHECK_COUNT.store(0, Ordering::Relaxed);
}

/// [`os_breakcheck`] if the main loop has not polled for 20 ms. For loops
/// that check per line or per command: CTRL-C is caught after about 20 ms
/// or one iteration, however slow or fast the iterations are.
pub fn line_breakcheck() {
    // No libuv clock to read under Miri, and no loop to poll.
    #[cfg(test)]
    if cfg!(miri) {
        return;
    }
    if os_hrtime().wrapping_sub(eventloop::poll_time()) >= BREAKCHECK_NS {
        os_breakcheck();
    }
}

/// [`line_breakcheck`], reading the clock only once every 1024 calls: for
/// tight loops where a call does under about a microsecond of work (and
/// runs no user code).
pub fn fast_breakcheck() {
    let count = BREAKCHECK_COUNT.load(Ordering::Relaxed).wrapping_add(1);
    BREAKCHECK_COUNT.store(count, Ordering::Relaxed);
    if count & 1023 == 0 {
        line_breakcheck();
    }
}

/// Whether file descriptor `fd` refers to a terminal.
pub fn os_isatty(fd: c_int) -> bool {
    uv_guess_handle(fd) == UV_TTY
}

/// Wait until everything written to the terminal on `fd` has gone out --
/// `tcdrain()`. Nothing to do for a descriptor that is not a terminal.
pub(crate) fn tty_drain(fd: c_int) {
    // SAFETY: `tcdrain` takes a descriptor and dereferences nothing.
    unsafe { ::libc::tcdrain(fd) };
}

/// How many bytes are buffered and unread.
pub fn input_available() -> usize {
    INPUT_WRITE_POS.get() - INPUT_READ_POS.get()
}

/// How much room is left at the end of the buffer.
fn input_space() -> usize {
    INPUT_BUFFER_SIZE - INPUT_WRITE_POS.get()
}

/// Append `data` to the input buffer, dropping whatever does not fit.
pub fn input_enqueue_raw(data: &[u8]) {
    INPUT_BUFFER.with_mut(|input| {
        let (read, write) = (INPUT_READ_POS.get(), INPUT_WRITE_POS.get());
        // Reclaim the room already consumed by moving the unread run to the
        // front. The buffer is a window, not a ring.
        let write = if read > 0 {
            input.copy_within(read..write, 0);
            INPUT_READ_POS.set(0);
            write - read
        } else {
            write
        };
        let to_write = data.len().min(INPUT_BUFFER_SIZE - write);
        input[write..write + to_write].copy_from_slice(&data[..to_write]);
        INPUT_WRITE_POS.set(write + to_write);
    });
}

/// A `<x>` form takes at least one character and produces at most nineteen
/// (one plus five times three for the character, three for a modifier).
const MAX_TRANS_SPECIAL: usize = 19;

/// Feed `keys` — key *notation*, not raw bytes — from channel `chan_id`.
///
/// Returns how many bytes of `keys` were consumed; an incomplete trailing
/// `<...>` is left for the next call.
pub fn input_enqueue(chan_id: uint64_t, keys: ApiString) -> size_t {
    CURRENT_UI.set(chan_id);
    let old_available = input_available();

    // A drained buffer starts over at the front. Reading never moves the
    // unread run back, so a buffer drained within `MAX_TRANS_SPECIAL` bytes
    // of the top would otherwise fail the room check below for good, and
    // all further input would be dropped.
    if INPUT_READ_POS.get() == INPUT_WRITE_POS.get() {
        INPUT_READ_POS.set(0);
        INPUT_WRITE_POS.set(0);
    }

    let keys = keys.as_bytes();
    if !keys.is_empty() {
        set_vim_var_nr(Vv::Useractive, os_realtime());
    }
    let mut at = 0;
    while input_space() >= MAX_TRANS_SPECIAL && at < keys.len() {
        // Sized for the longest sequence `trans_special` can produce, and no
        // `did_simplify` answer is wanted: simplification happens later, in
        // the typeahead.
        let mut buf = [0u8; MAX_TRANS_SPECIAL];
        let (used, new_size) = trans_key(&keys[at..], &mut buf);
        at += used;

        if new_size > 0 {
            let (new_size, advance) = handle_mouse_event(&keys[at..], &mut buf, new_size);
            at += advance;
            if new_size > 0 {
                input_enqueue_raw(&buf[..new_size as usize]);
            }
            continue;
        }

        let Some(&byte) = keys.get(at) else {
            break;
        };
        if byte == b'<' {
            // An invalid or incomplete key sequence: skip past the next '>',
            // or, with none, hand it back unconsumed.
            match keys[at + 1..].iter().position(|&b| b == b'>') {
                Some(close) => {
                    at += close + 2;
                    continue;
                }
                None => break,
            }
        }

        // Copy the character across, escaping K_SPECIAL.
        if byte == K_SPECIAL {
            input_enqueue_raw(&[K_SPECIAL, KS_SPECIAL, KE_FILLER]);
        } else {
            input_enqueue_raw(&[byte]);
        }
        at += 1;
    }

    process_ctrl_c(old_available);
    at
}

/// How many clicks in a row, and where the last one was.
static ORIG_NUM_CLICKS: GlobalCell<c_int> = GlobalCell::new(0);
static ORIG_MOUSE_CODE: GlobalCell<c_int> = GlobalCell::new(0);
static ORIG_MOUSE_GRID: GlobalCell<c_int> = GlobalCell::new(0);
static ORIG_MOUSE_COL: GlobalCell<c_int> = GlobalCell::new(0);
static ORIG_MOUSE_ROW: GlobalCell<c_int> = GlobalCell::new(0);
/// When the previous click was, in nanoseconds.
static ORIG_MOUSE_TIME: GlobalCell<uint64_t> = GlobalCell::new(0);

/// The `MOD_MASK_*CLICK` modifier this mouse event carries, or `None` when the
/// event should be dropped entirely — which happens for a mouse *move* that
/// did not move.
fn check_multiclick(code: c_int, grid: c_int, row: c_int, col: c_int) -> Option<uint8_t> {
    if (KE_MOUSEDOWN as c_int..=KE_MOUSERIGHT as c_int).contains(&code) {
        return Some(0);
    }

    let no_move =
        ORIG_MOUSE_GRID.get() == grid && ORIG_MOUSE_COL.get() == col && ORIG_MOUSE_ROW.get() == row;

    let byte = u8::try_from(code).ok();
    let is_click = byte.is_some_and(|b| {
        [
            KE_LEFTMOUSE,
            KE_RIGHTMOUSE,
            KE_MIDDLEMOUSE,
            KE_X1MOUSE,
            KE_X2MOUSE,
        ]
        .contains(&b)
    });
    // A bare move is a drag without a click.
    let is_drag = byte.is_some_and(|b| {
        [
            KE_LEFTDRAG,
            KE_RIGHTDRAG,
            KE_MIDDLEDRAG,
            KE_X1DRAG,
            KE_X2DRAG,
            KE_MOUSEMOVE,
        ]
        .contains(&b)
    });

    // A drag that did not move is dropped, as gVim does.
    if is_drag && no_move {
        return None;
    }

    if is_click {
        // For a click event the run length is updated.
        let mouse_time = os_hrtime();
        let timediff = mouse_time.wrapping_sub(ORIG_MOUSE_TIME.get());
        // 'mousetime' is in milliseconds, `os_hrtime` in nanoseconds.
        let mouset = (p_mouset() as uint64_t).wrapping_mul(1_000_000);
        let same_click = code == ORIG_MOUSE_CODE.get()
            && no_move
            && timediff < mouset
            && ORIG_NUM_CLICKS.get() != 4;
        ORIG_NUM_CLICKS.set(if same_click {
            ORIG_NUM_CLICKS.get() + 1
        } else {
            1
        });
        ORIG_MOUSE_CODE.set(code);
        ORIG_MOUSE_TIME.set(mouse_time);
    } else if !no_move {
        // A drag or a release keeps the run length; but once the mouse has
        // moved, the next click starts a new run.
        ORIG_MOUSE_CODE.set(code);
    }

    ORIG_MOUSE_GRID.set(grid);
    ORIG_MOUSE_COL.set(col);
    ORIG_MOUSE_ROW.set(row);

    if code == KE_MOUSEMOVE as c_int {
        return Some(0);
    }
    Some(match ORIG_NUM_CLICKS.get() {
        2 => ModMask::TWO_CLICK.bits() as uint8_t,
        3 => ModMask::THREE_CLICK.bits() as uint8_t,
        4 => ModMask::FOUR_CLICK.bits() as uint8_t,
        _ => 0,
    })
}

/// The `<`*col*`,`*row*`>` suffix a mouse key sequence may carry, and how many
/// bytes it took — upstream's `sscanf(*ptr, "<%d,%d>%n", …)`, with `%d`'s
/// leading whitespace and optional sign.
///
/// `None` means the format did not match, which upstream distinguishes only
/// by `%n` never being reached.
fn scan_mouse_pos(s: &[u8]) -> Option<(c_int, c_int, usize)> {
    /// `%d`: whitespace, an optional sign, then at least one digit. Saturates
    /// rather than wrapping, which is the one place this is *not* `sscanf`:
    /// C leaves an out-of-range conversion undefined.
    fn scan_int(s: &[u8]) -> Option<(c_int, usize)> {
        let mut at = 0;
        while s.get(at).is_some_and(u8::is_ascii_whitespace) {
            at += 1;
        }
        let negative = match s.get(at) {
            Some(b'-') => {
                at += 1;
                true
            }
            Some(b'+') => {
                at += 1;
                false
            }
            _ => false,
        };
        let digits = at;
        let mut value: i64 = 0;
        while let Some(d) = s.get(at).filter(|b| b.is_ascii_digit()) {
            value = value.saturating_mul(10).saturating_add((d - b'0') as i64);
            at += 1;
        }
        if at == digits {
            return None;
        }
        let value = if negative { -value } else { value };
        Some((
            value.clamp(c_int::MIN as i64, c_int::MAX as i64) as c_int,
            at,
        ))
    }

    let after_lt = s.strip_prefix(b"<")?;
    let (col, col_len) = scan_int(after_lt)?;
    let after_comma = after_lt[col_len..].strip_prefix(b",")?;
    let (row, row_len) = scan_int(after_comma)?;
    // What `%n` records: how far into `s` — not into whatever the last step
    // stripped — the whole format reached.
    let rest = after_comma[row_len..].strip_prefix(b">")?;
    Some((col, row, s.len() - rest.len()))
}

/// Extract a mouse event's row and column from the `<col,row>` suffix that
/// may start `rest`, and detect multiple clicks.
///
/// Answers the new length of `buf`, which is zero when the event is to be
/// dropped, and how many bytes of `rest` the suffix took.
fn handle_mouse_event(
    rest: &[u8],
    buf: &mut [u8; MAX_TRANS_SPECIAL],
    bufsize: c_uint,
) -> (c_uint, usize) {
    // A modifier prefix, if there is one, pushes the event three bytes along.
    let (mouse_code, kind) = match bufsize {
        3 => (buf[2] as c_int, buf[1]),
        6 => (buf[5] as c_int, buf[4]),
        _ => (0, 0),
    };

    let is_mouse = (KE_LEFTMOUSE as c_int..=KE_RIGHTRELEASE as c_int).contains(&mouse_code)
        || (KE_X1MOUSE as c_int..=KE_X2RELEASE as c_int).contains(&mouse_code)
        || (KE_MOUSEDOWN as c_int..=KE_MOUSERIGHT as c_int).contains(&mouse_code)
        || mouse_code == KE_MOUSEMOVE as c_int;
    if kind != KS_EXTRA || !is_mouse {
        return (bufsize, 0);
    }

    // A `<col,row>` sequence can follow, and sets the mouse_row/mouse_col
    // globals. That is ugly, but it is how the rest of the code expects to
    // find mouse coordinates.
    let mut advance = 0;
    if let Some((col, row, used)) = scan_mouse_pos(rest) {
        if col >= 0 && row >= 0 {
            // Some terminals report positions off the screen.
            MOUSE_GRID.set(0);
            MOUSE_ROW.set(row.min(ROWS.get() - 1));
            MOUSE_COL.set(col.min(COLUMNS.get() - 1));
        }
        advance = used;
    }

    let Some(modifiers) = check_multiclick(
        mouse_code,
        MOUSE_GRID.get(),
        MOUSE_ROW.get(),
        MOUSE_COL.get(),
    ) else {
        return (0, advance);
    };

    if modifiers == 0 {
        return (bufsize, advance);
    }
    if buf[1] == KS_MODIFIER {
        buf[2] |= modifiers;
        return (bufsize, advance);
    }
    // No modifiers in the buffer yet: shift the event three bytes along and
    // write the modifier sequence in front of it.
    buf.copy_within(0..3, 3);
    buf[0] = K_SPECIAL;
    buf[1] = KS_MODIFIER;
    buf[2] = modifiers;
    (bufsize + 3, advance)
}

/// Feed a mouse event that arrived already decoded — over RPC, rather than as
/// key notation.
pub fn input_enqueue_mouse(code: c_int, modifier: uint8_t, grid: c_int, row: c_int, col: c_int) {
    let Some(clicks) = check_multiclick(code, grid, row, col) else {
        return;
    };
    let modifier = modifier | clicks;

    let mut buf = [0u8; 6];
    let at = if modifier != 0 {
        buf[..3].copy_from_slice(&[K_SPECIAL, KS_MODIFIER, modifier]);
        3
    } else {
        0
    };
    buf[at..at + 3].copy_from_slice(&[K_SPECIAL, KS_EXTRA, code as u8]);

    MOUSE_GRID.set(grid);
    MOUSE_ROW.set(row);
    MOUSE_COL.set(col);

    input_enqueue_raw(&buf[..at + 3]);
}

/// Whether the main loop is blocked waiting for input.
pub fn input_blocking() -> bool {
    POLLING.get() == Polling::Blocking
}

/// Whether the editor is waiting for user input: a state waits
/// (`STATE_WAITING`) and [`inbuf_poll`] polls for it.
fn input_waiting() -> bool {
    STATE_WAITING.get() && POLLING.get() != Polling::None
}

/// Check for (but do not read) available input, consuming `MAIN_LOOP.events`
/// while waiting. Stops waiting on an interrupt (`GOT_INT`).
///
/// `ms` is a timeout in milliseconds; -1 waits indefinitely and 0 does not
/// wait. `events` is an optional queue to check for pending events.
/// Answers whether input or events are available.
fn inbuf_poll(ms: c_int, events: InputEvents) -> bool {
    if input_ready(events) {
        return true;
    }

    if ms == 0 {
        // A non-blocking poll waits for nobody, so nothing below applies:
        // it is never interrupted for want of a UI. It may run nested in
        // an input wait (`getchar(0)` in a `%{F()}` while idle), so the
        // outer wait's state is restored rather than reset.
        let prev = POLLING.get();
        POLLING.set(Polling::Input);
        eventloop::process_events(None, 0);
        POLLING.set(prev);
        return input_ready(events);
    }

    if DO_PROFILING.get() == PROF_YES {
        prof_input_start();
    }

    let polling = if !events.is_main_loop() {
        Polling::Blocking
    } else {
        Polling::Input
    };
    POLLING.set(polling);
    if polling == Polling::Blocking {
        // The pending input provoked a blocking wait. Do special events
        // now. #6247
        event_queue::process_events_in(&CH_BEFORE_BLOCKING_EVENTS);
    }
    let has_events = if events.queue().is_none() {
        "false"
    } else {
        "true"
    };
    logmsg!(
        LOGLVL_DBG,
        c"inbuf_poll",
        514,
        "blocking... events={has_events}"
    );
    // Upstream polls with a NULL queue here, so the macro's "drain this
    // queue instead" branch is dead: `events` is only read by
    // `input_ready`.
    eventloop::wait(Drain::Nothing, i64::from(ms), || {
        input_ready(events) || GOT_INT.get() || input_unanswerable()
    });
    POLLING.set(Polling::None);

    if DO_PROFILING.get() == PROF_YES {
        prof_input_end();
    }

    if !GOT_INT.get() && input_unanswerable() && !input_ready(events) {
        // The editor is exiting: instead of waiting forever, dismiss the
        // prompt and interrupt the code that prompted. Skips the remaining
        // exit autocommands.
        static DID_LOG: AtomicBool = AtomicBool::new(false);
        if !DID_LOG.swap(true, Ordering::Relaxed) {
            let mode = get_mode();
            let len = mode.iter().position(|&c| c == 0).unwrap_or(mode.len());
            let mode = String::from_utf8_lossy(&mode[..len]);
            logmsg!(
                LOGLVL_WRN,
                c"inbuf_poll",
                553,
                "Interrupted prompt (mode={mode}): user input is unlikely"
            );
        }
        GOT_INT.set(true);
    }

    input_ready(events)
}

/// Turn the last CTRL-C in the input enqueued after the first `start` unread
/// bytes into an interrupt: consume it and all the input before it (the
/// typeahead), and set `GOT_INT`. Unless the editor is waiting for user
/// input ([`input_waiting`]): then it is a key.
///
/// Classified once, on arrival, rather than when read: work that peeks for
/// typed keys (incsearch, completion) polls far more often than it checks
/// for an interrupt, so read as a key it would abandon the command line
/// instead of interrupting the search.
fn process_ctrl_c(start: usize) {
    if input_waiting() {
        return;
    }
    let read = INPUT_READ_POS.get();
    let write = INPUT_WRITE_POS.get();
    let Some(at) = INPUT_BUFFER.with(|input| {
        let unread = &input[read..write];
        (start..unread.len()).rev().find(|&i| {
            unread[i] == CTRL_C
                || (unread[i] == b'C'
                    && i >= 3
                    && unread[i - 3] == K_SPECIAL
                    && unread[i - 2] == KS_MODIFIER
                    && unread[i - 1] == ModMask::CTRL.bits() as u8)
        })
    }) else {
        return;
    };
    INPUT_READ_POS.set(read + at + 1);
    GOT_INT.set(true);
}

/// Push bytes of the `KE_EVENT` key sequence, a partial one at a time when
/// `buf` holds fewer than three. `buf` must not be empty.
fn push_event_key(buf: &mut [u8]) -> usize {
    const KEY: [uint8_t; 3] = [K_SPECIAL, KS_EXTRA, KE_EVENT];
    static KEY_IDX: GlobalCell<usize> = GlobalCell::new(0);

    let mut buf_idx = 0;
    loop {
        buf[buf_idx] = KEY[KEY_IDX.get()];
        KEY_IDX.set((KEY_IDX.get() + 1) % KEY.len());
        buf_idx += 1;
        if KEY_IDX.get() == 0 || buf_idx >= buf.len() {
            break;
        }
    }
    buf_idx
}

/// Whether there is input waiting, in the typeahead, the buffer or
/// `events`.
pub(crate) fn input_ready(events: InputEvents) -> bool {
    TYPEBUF_WAS_FILLED.get()      // an API call filled the typeahead
        || input_available() != 0 // the input buffer holds something
        || events.pending() // events must be processed
}

/// The `<>` key name `text` starts with, encoded into `buf`: how many bytes
/// of `text` it took, and how many of `buf` its encoding fills -- both zero
/// when `text` does not start with one.
fn trans_key(text: &[u8], buf: &mut [u8; MAX_TRANS_SPECIAL]) -> (usize, c_uint) {
    match translate_key(text, ParseFlags::KEYCODE, KsBytes::Escaped) {
        Ok(Some((encoded, used))) => {
            let encoded = encoded.as_bytes();
            buf[..encoded.len()].copy_from_slice(encoded);
            (used, c_uint::try_from(encoded.len()).unwrap_or(0))
        }
        Ok(None) | Err(_) => (0, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mouse_position_suffix_is_col_then_row() {
        assert_eq!(scan_mouse_pos(b"<10,20>rest"), Some((10, 20, 7)));
        assert_eq!(scan_mouse_pos(b"<0,0>"), Some((0, 0, 5)));
        assert_eq!(scan_mouse_pos(b"<-1,-2>"), Some((-1, -2, 7)));
    }

    #[test]
    fn a_mouse_position_suffix_takes_percent_d_verbatim() {
        // `%d` skips leading whitespace and accepts a sign, so `sscanf` does
        // too, however unlikely a terminal is to send it.
        assert_eq!(scan_mouse_pos(b"< 10, +20>"), Some((10, 20, 10)));
        // Out of range saturates rather than wrapping.
        assert_eq!(
            scan_mouse_pos(b"<99999999999,0>"),
            Some((c_int::MAX, 0, 15))
        );
    }

    #[test]
    fn anything_else_is_not_a_mouse_position() {
        assert_eq!(scan_mouse_pos(b""), None);
        assert_eq!(scan_mouse_pos(b"<10,20"), None);
        assert_eq!(scan_mouse_pos(b"<10;20>"), None);
        assert_eq!(scan_mouse_pos(b"<,20>"), None);
        assert_eq!(scan_mouse_pos(b"10,20>"), None);
    }
}
