//! Reading the terminal.
//!
//! Bytes arrive from the terminal in whatever chunks the read gives us, and
//! carry three different things tangled together: keys, the terminal's
//! answers to the questions [`negotiate`](super::negotiate) asked, and
//! pasted text. This module untangles them.
//!
//! Keys go through termkey, which turns byte sequences into parsed keys;
//! [`keys`](super::keys) then names them, and the names are staged in
//! `key_buffer` and sent to the editor as `nvim_input`. Paste brackets
//! switch the stream into a mode where nothing is parsed and everything is
//! forwarded as `nvim_paste`. Focus events are recognised here directly --
//! termkey has no notion of them -- and everything else the terminal says
//! reaches the editor as `nvim_ui_term_event` or, for the modes and sizes
//! the TUI cares about itself, as a call into the TUI.
//!
//! A sequence can be split across reads. termkey holds the partial one and
//! says `AGAIN`; what happens then is `'ttimeoutlen'`: wait that long for
//! the rest, and if it does not come, take what is there. That is what the
//! timer here is for, and why a lone `<Esc>` takes a moment to arrive.
//!
//! Everything here takes `&mut TUIData` or `&mut TermInput`, borrowed from
//! the TUI's state cell for one step: the read and timer callbacks look the
//! state up themselves, and the device-attributes reply that
//! [`Tui::stop`](super::tui::Tui::stop) and [`tui_suspend`] wait for reaches
//! their callbacks as the same borrow, handed down.
//!
//! [`tui_suspend`]: super::tui::tui_suspend

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `tui/{tui,input,output,events}.rs` row in docs/perimeter.md.
#![allow(unsafe_code)]

use crate::ascii::ESC;
use crate::event::rstream::Arrived;
use crate::log::{LOGLVL_DBG, logmsg};
use crate::message_fmt::msg_bytes;
use crate::msgpack_rpc::channel::rpc_send_event;
use crate::option::vars::{p_ttimeout, p_ttm};
use crate::os::libc::{STDIN_FILENO, termios};
use crate::startup::{EXITING, UI_CLIENT_CHANNEL_ID, os_exit};
use crate::tui::keys::{KEYMOD_RECOGNIZED, KeyText, modified_utf8, mouse_event, simple_utf8};
use crate::tui::negotiate::{
    tui_enable_extended_underline, tui_handle_term_mode, tui_query_bg_color, tui_tk_ti_getstr,
};
use crate::tui::state::{KEY_BUFFER_SIZE, TermInput, TermInputCallbacks, TermMode, TermModeState};
use crate::tui::state::{KEY_ENCODING_KITTY, TUIData};
use crate::tui::tui::{Handles, tui_set_size, with_started_tui};
use crate::types::builders::ArrayBuf;
use crate::types::{ApiString, Array, Integer, Object};
use crate::ui_client::ui_client_stop;
use ::libc::tcgetattr;
use ::terminfo::Entry;
use ::termkey::{Canon, EventKind, Flags, Key, Read, Reader, UnknownCsi};
use core::ffi::{CStr, c_int};
use core::fmt::Write;
use eventloop::schedule_fast_job;
use uv::{uv_close, uv_timer_get_due_in, uv_timer_init, uv_timer_start, uv_timer_stop};
use uv::{uv_handle_t, uv_timer_t};

// ------------------------------------------------------------------ the state

// -------------------------------------------------------------- the constants

/// termkey's buffer, holding the sequence being parsed. It is grown for a
/// paste-sized burst and shrunk back to this afterwards.
const INPUT_BUFFER_SIZE: usize = 256;

/// Not inside a paste.
pub const PASTE_NONE: i8 = 0;
/// The phases of a paste, as `nvim_paste` numbers them.
const PASTE_FIRST: i8 = 1;
const PASTE_MIDDLE: i8 = 2;
const PASTE_LAST: i8 = 3;
/// A paste that began and ended within one flush: first and last at once.
const PASTE_ONLY: i8 = -1;

/// What a terminal in bracketed-paste mode wraps pasted text in.
const START_PASTE: &[u8; 6] = b"\x1b[200~";
const END_PASTE: &[u8; 6] = b"\x1b[201~";

/// What a terminal reporting focus sends when its window gains or loses it.
const FOCUS_GAINED: &[u8; 3] = b"\x1b[I";
const FOCUS_LOST: &[u8; 3] = b"\x1b[O";

/// What introduces each kind of string a terminal answers a query with.
const OSC: &[u8; 2] = b"\x1b]";
const DCS: &[u8; 2] = b"\x1bP";
const APC: &[u8; 2] = b"\x1b_";

/// How long to sit on background-colour queries before making another.
const BG_QUERY_DELAY_MS: u64 = 100;

// -------------------------------------------------------------- the lifecycle

impl TermInput {
    /// An input layer that has not been initialised: no parser, no loop, and
    /// libuv's handles not yet registered.
    pub(crate) fn new() -> Self {
        Self {
            in_fd: 0,
            paste: PASTE_NONE,
            ttimeout: false,
            callbacks: TermInputCallbacks {
                primary_device_attr: None,
            },
            key_encoding: 0,
            ttimeoutlen: 0,
            tk: None,
            key_buffer: [0; KEY_BUFFER_SIZE],
            key_buffer_len: 0,
        }
    }

    /// How long an incomplete sequence waits for the rest of it, in ms, or
    /// `None` when `'ttimeout'` is off or `'ttimeoutlen'` is negative (wait
    /// for good).
    fn ttimeout_ms(&self) -> Option<u64> {
        u64::try_from(self.ttimeoutlen)
            .ok()
            .filter(|_| self.ttimeout)
    }
}

/// Set up the input layer on the editor's loop, parsing keys as `ti`
/// describes them.
///
/// `handles` are the started TUI's own, pinned: the timers and the read
/// stream registered here keep their addresses, and their callbacks look
/// the TUI up again rather than carrying one.
pub fn tinput_init(input: &mut TermInput, handles: &Handles, ti: &Entry) {
    assert!(input.tk.is_none(), "input layer initialised twice");
    input.paste = PASTE_NONE;
    input.in_fd = STDIN_FILENO;
    input.ttimeout = p_ttimeout();
    input.ttimeoutlen = p_ttm();
    // SAFETY: stdin is open, and the TUI's read stream stays put in its
    // pinned `Handles` until the TUI is dropped, after its loop has closed
    // every handle.
    unsafe { handles.read_stream().open_fd(input.in_fd) };

    // The line discipline's erase character decides what backspace is,
    // whatever terminfo says; it is read once, here, before termkey loads
    // its keys.
    let erase = stty_erase(input.in_fd);
    // UTF-8 because that is all nvim reads; C0 kept because the editor wants
    // the control characters themselves rather than termkey's names for
    // them.
    let mut tk =
        Reader::for_terminal_with(Some(ti), Flags::UTF8 | Flags::KEEPC0, move |name, value| {
            tui_tk_ti_getstr(erase, name, value)
        });
    tk.set_buffer_size(INPUT_BUFFER_SIZE);
    // Backspace and delete are one key as far as the editor is concerned,
    // whichever byte this terminal sends for it.
    tk.set_canon(tk.canon() | Canon::DELBS);
    input.tk = Some(tk);

    // SAFETY: the editor's loop, and the TUI's own two timers.
    unsafe {
        uv_timer_init(eventloop::uv_loop(), handles.input_timer());
        uv_timer_init(eventloop::uv_loop(), handles.bg_query_timer());
    }
}

/// Let go of the terminal and everything read from it.
pub fn tinput_destroy(input: &mut TermInput, handles: &Handles) {
    // SAFETY: the input layer's own handles, open since `tinput_init`.
    unsafe {
        uv_close(handles.input_timer().cast::<uv_handle_t>(), None);
        uv_close(handles.bg_query_timer().cast::<uv_handle_t>(), None);
    }
    handles.read_stream().close();
    input.tk = None;
}

/// The line discipline's erase character on `fd`, or 0 when it names none
/// or `fd` is not a terminal.
fn stty_erase(fd: c_int) -> u8 {
    // SAFETY: `tcgetattr` fills the `termios` this frame owns, and an
    // all-zero `termios` is a valid one for it to overwrite.
    let erase = unsafe {
        let mut t: termios = core::mem::zeroed();
        if tcgetattr(fd, &raw mut t) == -1 {
            return 0;
        }
        t.c_cc[libc::VERASE]
    };
    logmsg!(
        LOGLVL_DBG,
        c"tui_get_stty_erase",
        0,
        "stty/termios:erase={}",
        msg_bytes(&[erase][..usize::from(erase != 0)])
    );
    erase
}

/// Start reading.
pub fn tinput_start(handles: &Handles) {
    // The callback looks the TUI up again.
    handles
        .read_stream()
        .start(tinput_read_cb, core::ptr::null_mut());
}

/// Stop reading, and stop waiting for anything half-read.
pub fn tinput_stop(handles: &Handles) {
    handles.read_stream().stop();
    // SAFETY: the input layer's own timers.
    unsafe {
        uv_timer_stop(handles.input_timer());
        uv_timer_stop(handles.bg_query_timer());
    }
}

// ----------------------------------------------------------------- sending on

/// Send everything staged to the editor, as a paste or as typed keys.
fn tinput_flush(input: &mut TermInput) {
    let keys = ApiString::from_bytes(&input.key_buffer[..input.key_buffer_len]);
    if input.paste != PASTE_NONE {
        let mut args = ArrayBuf::<3>::new();
        args.push(Object::string(keys));
        // Pasted text always keeps its line structure, whatever mode the
        // editor is in.
        args.push(Object::boolean(true));
        args.push(Object::integer(Integer::from(input.paste)));
        send(c"nvim_paste", args.array());
        // Whatever comes next belongs to the same paste.
        if input.paste == PASTE_FIRST {
            input.paste = PASTE_MIDDLE;
        }
    } else if input.key_buffer_len > 0 {
        let mut args = ArrayBuf::<1>::new();
        args.push(Object::string(keys));
        send(c"nvim_input", args.array());
    }
    input.key_buffer_len = 0;
}

/// Stage `keys` for the editor.
///
/// They go out when the buffer fills or the read ends, so a burst of input
/// costs one message rather than one per key.
fn tinput_enqueue(input: &mut TermInput, keys: &[u8]) {
    if input.key_buffer_len + keys.len() > KEY_BUFFER_SIZE {
        tinput_flush(input);
    }
    // What still does not fit is dropped rather than split. Nothing this
    // layer produces is that long: a read hands over at most a buffer's
    // worth, and a named key is a few dozen bytes.
    let room = KEY_BUFFER_SIZE - input.key_buffer_len;
    let taken = keys.len().min(room);
    let end = input.key_buffer_len + taken;
    input.key_buffer[input.key_buffer_len..end].copy_from_slice(&keys[..taken]);
    input.key_buffer_len = end;
}

/// Send an event to the editor over the UI client's channel.
fn send(name: &CStr, args: Array) {
    rpc_send_event(UI_CLIENT_CHANNEL_ID.get(), name, args);
}

/// Tell the editor what the terminal said, verbatim.
fn send_term_event(response: &mut [u8]) {
    let mut args = ArrayBuf::<2>::new();
    args.push(Object::literal("termresponse"));
    args.push(Object::string(ApiString::from_bytes(response)));
    send(c"nvim_ui_term_event", args.array());
}

// -------------------------------------------------------------------- reading

/// The read callback: take what arrived, and ask for the rest. The bytes
/// are the stream's own block, which is not part of the TUI's state.
fn tinput_read_cb(arrived: &Arrived<'_>) -> usize {
    with_started_tui(|tui| take_arrived(tui, arrived.bytes, arrived.eof))
}

/// [`tinput_read_cb`] on the TUI's state: hand on what `arrived` holds, and
/// answer how much of it went.
fn take_arrived(tui: &mut TUIData, arrived: &[u8], eof: bool) -> usize {
    let consumed = handle_raw_buffer(tui, false, arrived);
    tinput_flush(&mut tui.input);
    if eof {
        // The terminal is gone; there is nothing to go on reading. The exit
        // runs on the editor's loop rather than here, so this read finishes
        // first.
        schedule_fast_job(Box::new(|| {
            // Leave the alternate screen.
            ui_client_stop(0);
            os_exit(1);
        }));
        return consumed;
    }
    // Wait for the rest of an incomplete sequence (left in the raw buffer,
    // or in the parser): `'ttimeoutlen'` for a key, and at least a second
    // for a terminal response, which may arrive in fragments with pauses
    // (over SSH, say), like Vim's 'osctimeoutlen'. Decided once per read,
    // so a response ending in `ESC \` is not forced at its `ESC`.
    stop_timer(&tui.handles);
    let tk = parser(&mut tui.input);
    let (half_read, response_pending) = (
        tk.buffer_remaining() < tk.buffer_size(),
        tk.response_pending(),
    );
    if consumed < arrived.len() || half_read {
        let ms = tui.input.ttimeout_ms().unwrap_or(0);
        let ms = if response_pending { ms.max(1000) } else { ms };
        restart_timer(&tui.handles, ms);
    }
    consumed
}

/// Stop waiting for the rest of a sequence.
fn stop_timer(handles: &Handles) {
    // SAFETY: the input layer's own timer.
    unsafe { uv_timer_stop(handles.input_timer()) };
}

/// Wait `ms` for the rest of a sequence, from now.
fn restart_timer(handles: &Handles, ms: u64) {
    let timer = handles.input_timer();
    // SAFETY: the input layer's own timer.
    unsafe {
        uv_timer_stop(timer);
        uv_timer_start(timer, Some(tinput_timer_cb), ms, 0);
    }
}

/// An incomplete sequence has waited long enough: take it as it stands.
///
/// # Safety
/// libuv's timer callback, on the input layer's timer.
unsafe extern "C" fn tinput_timer_cb(_handle: *mut uv_timer_t) {
    with_started_tui(|tui| {
        let unread = tui.handles.read_stream().unread();
        if !unread.is_empty() {
            let consumed = handle_raw_buffer(tui, true, &unread);
            tui.handles.read_stream().consume(consumed);
        }
        tk_getkeys(tui, true);
        tinput_flush(&mut tui.input);
    });
}

/// Time to ask the terminal for its background colour again.
///
/// # Safety
/// libuv's timer callback, on the input layer's background-query timer.
unsafe extern "C" fn bg_query_timer_cb(_handle: *mut uv_timer_t) {
    with_started_tui(tui_query_bg_color);
}

/// Take what can be taken out of `data`, and say how much that was.
///
/// Bytes are handed on a sequence at a time, so that a paste bracket or a
/// focus event arriving mid-stream is recognised before the parser swallows
/// it. `force` skips those two checks: it is the timeout path, where what is
/// left is known not to be either.
fn handle_raw_buffer(tui: &mut TUIData, force: bool, data: &[u8]) -> usize {
    let mut rest = data;
    loop {
        let mut consumed = 0;
        if !force {
            consumed = handle_focus_event(rest);
            if consumed == 0 {
                let (taken, incomplete) = handle_bracketed_paste(&mut tui.input, rest);
                if incomplete {
                    // Half a paste bracket: leave it for the next read to
                    // complete rather than typing it into the editor.
                    return data.len() - rest.len();
                }
                consumed = taken;
            }
        }
        if consumed == 0 {
            consumed = take_one_sequence(tui, rest);
        }
        rest = &rest[consumed..];
        if rest.is_empty() {
            break;
        }
    }
    shrink_parser_buffer(parser(&mut tui.input));
    data.len() - rest.len()
}

/// Hand over the next sequence in `rest`, returning how many bytes went.
///
/// Everything up to the next escape belongs to one sequence, since an escape
/// can only begin one. Mid-paste there is nothing to parse and the bytes go
/// to the editor as they are.
fn take_one_sequence(tui: &mut TUIData, rest: &[u8]) -> usize {
    let input = &mut tui.input;
    let count = rest
        .iter()
        .skip(1)
        .position(|&byte| byte == ESC)
        .map_or(rest.len(), |offset| offset + 1);
    if input.paste != PASTE_NONE {
        tinput_enqueue(input, &rest[..count]);
        return count;
    }
    let tk = parser(input);
    grow_parser_buffer(tk, count);
    let pushed = tk.push_bytes(&rest[..count]);
    assert!(pushed > 0, "the parser's buffer was grown to fit");
    tk_getkeys(tui, false);
    pushed
}

/// The input layer's parser, which exists from [`tinput_init`] to
/// [`tinput_destroy`].
fn parser(input: &mut TermInput) -> &mut Reader {
    input.tk.as_mut().expect("the input layer is initialised")
}

/// Make room in the parser's buffer for `wanted` more bytes.
fn grow_parser_buffer(tk: &mut Reader, wanted: usize) {
    let remaining = tk.buffer_remaining();
    if wanted <= remaining {
        return;
    }
    let size = tk.buffer_size();
    tk.set_buffer_size((size + (wanted - remaining)).max(size * 2));
}

/// Give back the room a burst of input needed.
fn shrink_parser_buffer(tk: &mut Reader) {
    let size = tk.buffer_size();
    let used = size - tk.buffer_remaining();
    if used < INPUT_BUFFER_SIZE && size > INPUT_BUFFER_SIZE {
        tk.set_buffer_size(INPUT_BUFFER_SIZE);
    }
}

// ----------------------------------------------------------------- whole keys

/// Send on every key the parser has finished.
///
/// `force` takes an incomplete sequence as whatever it already spells, which
/// is how a lone `<Esc>` eventually arrives.
fn tk_getkeys(tui: &mut TUIData, force: bool) {
    loop {
        let tk = parser(&mut tui.input);
        let read = if force {
            tk.read_forced().map_or(Read::None, Read::Key)
        } else {
            tk.read()
        };
        // Half a sequence waits in the parser: the read callback decides
        // how long it may.
        let Read::Key(key) = read else {
            return;
        };
        // A key going up is not something the editor has a notion of.
        if !matches!(key.event(), EventKind::Press | EventKind::Repeat) {
            continue;
        }
        // The key borrows the parser, and so the TUI: what it asks for is
        // worked out first and acted on once the key is let go.
        let said = Said::by(&key);
        dispatch(tui, said);
    }
}

/// What a key asks of the TUI, copied out of the parser's buffers.
#[derive(Debug)]
enum Said {
    /// Typed: the key's name, for the editor.
    Typed(KeyText),
    /// The terminal answering a question about one of its modes.
    ModeReport {
        mode: TermMode,
        state: TermModeState,
    },
    /// Anything else the terminal says in a CSI sequence: the values of its
    /// parameters, its final byte and its private-use marker.
    Csi {
        args: Vec<c_int>,
        command: u8,
        initial: u8,
        intermediate: u8,
    },
    /// Everything the terminal says outside a CSI sequence: the string, and
    /// the introducer of its kind.
    Response {
        introducer: &'static [u8; 2],
        text: Vec<u8>,
    },
    /// Nothing the editor or the TUI has a use for.
    Nothing,
}

impl Said {
    fn by(key: &Key<'_>) -> Self {
        match *key {
            Key::Char { modifiers, .. } if !modifiers.intersects(KEYMOD_RECOGNIZED) => {
                Said::Typed(simple_utf8(key))
            }
            Key::Char { .. } | Key::Function { .. } | Key::Sym { .. } => {
                Said::Typed(modified_utf8(key))
            }
            Key::Mouse { .. } => mouse_event(key).map_or(Said::Nothing, Said::Typed),
            Key::ModeReport { mode, value, .. } => Said::ModeReport {
                mode: TermMode::from(mode),
                state: TermModeState::from(value),
            },
            Key::UnknownCsi(csi) => Said::csi(&csi),
            Key::Osc(text) => Said::response(OSC, text),
            Key::Dcs(text) => Said::response(DCS, text),
            Key::Apc(text) => Said::response(APC, text),
            Key::Position { .. } => Said::Nothing,
        }
    }

    fn csi(csi: &UnknownCsi<'_>) -> Self {
        Said::Csi {
            args: csi.values().collect(),
            command: csi.final_byte(),
            initial: csi.initial(),
            intermediate: csi.intermediate(),
        }
    }

    fn response(introducer: &'static [u8; 2], text: &[u8]) -> Self {
        Said::Response {
            introducer,
            text: text.to_vec(),
        }
    }
}

/// Send what a key said where it belongs: to the editor, or to the TUI.
fn dispatch(tui: &mut TUIData, said: Said) {
    match said {
        Said::Typed(text) => tinput_enqueue(&mut tui.input, text.as_bytes()),
        Said::ModeReport { mode, state } => tui_handle_term_mode(tui, mode, state),
        Said::Csi {
            args,
            command,
            initial,
            intermediate,
        } => handle_unknown_csi(tui, &args, command, initial, intermediate),
        Said::Response { introducer, text } => handle_term_response(tui, introducer, &text),
        Said::Nothing => {}
    }
}

// ---------------------------------------------------------- what is not a key

/// The terminal telling us its window gained or lost focus.
///
/// Returns how many bytes that took, or zero if this is not one.
fn handle_focus_event(data: &[u8]) -> usize {
    let Some(head) = data.get(..FOCUS_GAINED.len()) else {
        return 0;
    };
    if head != FOCUS_GAINED && head != FOCUS_LOST {
        return 0;
    }
    let mut args = ArrayBuf::<1>::new();
    args.push(Object::boolean(head == FOCUS_GAINED));
    send(c"nvim_ui_set_focus", args.array());
    FOCUS_GAINED.len()
}

/// A paste bracket: everything between the two is pasted rather than typed.
///
/// Returns how many bytes the bracket took, and whether what is there is the
/// beginning of one whose rest has not arrived yet.
fn handle_bracketed_paste(input: &mut TermInput, data: &[u8]) -> (usize, bool) {
    let Some(head) = data.get(..START_PASTE.len()) else {
        // Too short to be a whole bracket: either the beginning of one, and
        // worth waiting for, or ordinary input.
        let incomplete = START_PASTE.starts_with(data) || END_PASTE.starts_with(data);
        return (0, incomplete);
    };
    if head != START_PASTE && head != END_PASTE {
        return (0, false);
    }
    let starting = head == START_PASTE;
    let pasting = input.paste != PASTE_NONE;
    if pasting && starting {
        // A paste bracket inside a paste is text: whatever is being pasted
        // contains one, and it goes through untouched.
        return (0, false);
    }
    if pasting == starting {
        // An end with no beginning: swallow it and carry on.
        return (START_PASTE.len(), false);
    }
    if starting {
        // What was typed before the paste belongs to the editor, not to it.
        tinput_flush(input);
        input.paste = PASTE_FIRST;
    } else {
        // A paste short enough never to have been flushed was never
        // announced, so it is the only chunk rather than the last one.
        input.paste = if input.paste == PASTE_MIDDLE {
            PASTE_LAST
        } else {
            PASTE_ONLY
        };
        tinput_flush(input);
        input.paste = PASTE_NONE;
    }
    (START_PASTE.len(), false)
}

/// Anything else the terminal says in a CSI sequence: its parameters'
/// values, its final byte and its private-use marker.
fn handle_unknown_csi(
    tui: &mut TUIData,
    args: &[c_int],
    command: u8,
    initial: u8,
    intermediate: u8,
) {
    match (command, initial) {
        // The kitty multiple-cursors protocol's answer to a query:
        // `CSI > shape;shape;… SP q`, forwarded as a TermResponse.
        (b'q', b'>') if intermediate == b' ' => {
            let mut response = b"\x1b[>".to_vec();
            for (i, &arg) in args.iter().enumerate() {
                if i > 0 {
                    response.push(b';');
                }
                let _ = write!(Bytes(&mut response), "{arg}");
            }
            response.extend_from_slice(b" q");
            send_term_event(&mut response);
        }
        // The terminal supports the kitty keyboard protocol, which the TUI
        // has by now asked it to speak.
        (b'u', b'?') => tui.input.key_encoding = KEY_ENCODING_KITTY,
        (b'c', b'?') => handle_primary_device_attr(tui, args),
        // A resize the terminal is reporting itself.
        (b't', _) if args.len() == 5 => {
            if args[0] == REPORT_SIZE_IN_CELLS {
                let (height, width) = (args[1], args[2]);
                tui_set_size(tui, width, height);
            }
        }
        (b'n', _) if args.len() == 1 => {
            let mut response = Vec::new();
            let _ = write!(Bytes(&mut response), "\x1b[{}n", args[0]);
            send_term_event(&mut response);
        }
        // The terminal's colour scheme changed. Terminals send a flurry of
        // these, so the query it provokes is rationed.
        (b'n', _) if args.len() == 2 && args[0] == THEME_CHANGED => {
            let timer = tui.handles.bg_query_timer();
            // SAFETY: the input layer's own timer.
            if unsafe { uv_timer_get_due_in(timer) } == 0 {
                // SAFETY: as above.
                unsafe { uv_timer_start(timer, Some(bg_query_timer_cb), BG_QUERY_DELAY_MS, 0) };
            }
        }
        _ => {}
    }
}

/// The first parameter of the resize report that carries a size in cells,
/// as opposed to one in pixels or a window-state change.
const REPORT_SIZE_IN_CELLS: c_int = 48;

/// The first parameter of the report a terminal sends when its colour
/// scheme changes.
const THEME_CHANGED: c_int = 997;

/// The terminal's device attributes: what it is and what it can do.
/// `params` are the values of a device-attributes reply's parameters.
fn handle_primary_device_attr(tui: &mut TUIData, params: &[c_int]) {
    // The callback is taken before it is called: it runs once.
    if let Some(callback) = tui.input.callbacks.primary_device_attr.take() {
        callback(tui);
    }
    // The reply to the DA1 `tui_stop()` sends arrives while the RPC
    // channel is already closing: the server has no use for it then.
    if params.is_empty() || EXITING.get() {
        return;
    }
    let mut response = Vec::new();
    response.extend_from_slice(b"\x1b[?");
    for (i, &param) in params.iter().enumerate() {
        if i > 0 {
            response.push(b';');
        }
        let _ = write!(Bytes(&mut response), "{param}");
    }
    response.push(b'c');
    send_term_event(&mut response);
}

/// Everything the terminal says outside a CSI sequence: the answers to
/// colour and capability queries, and whatever else it volunteers.
/// `introducer` says which kind of string `text` came in.
fn handle_term_response(tui: &mut TUIData, introducer: &[u8; 2], text: &[u8]) {
    // A terminal that answers the underline-style query with a style has
    // extended underlines, whatever its terminfo entry says.
    if introducer == DCS && (text.starts_with(b"1$r4:3m") || text.starts_with(b"1$r0;4:3m")) {
        tui_enable_extended_underline(tui);
    }

    // The editor is told what was said, introducer and all, so that a
    // plugin can recognise the answer to its own query.
    let mut response = Vec::with_capacity(introducer.len() + text.len());
    response.extend_from_slice(introducer);
    response.extend_from_slice(text);
    send_term_event(&mut response);
}

/// [`core::fmt`] over a byte vector, for building a response out of numbers.
#[derive(Debug)]
struct Bytes<'a>(&'a mut Vec<u8>);

impl Write for Bytes<'_> {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        self.0.extend_from_slice(text.as_bytes());
        Ok(())
    }
}
