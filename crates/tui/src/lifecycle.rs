//! The terminal user interface.
//!
//! This is the UI process's driver: it owns the connection to the terminal,
//! the terminfo entry describing what that terminal can do, and the state
//! needed to decide what to send it. The editor talks to it in UI events —
//! grid updates, mode changes, option changes — which arrive as the `tui_*`
//! functions the UI client dispatches to.
//!
//! What lives where: painting and the grid are in [`paint`](super::paint),
//! attribute state in [`attrs`](super::attrs), the write path in
//! [`output`](super::output), cursor shape in [`cursor`](super::cursor),
//! terminal quirks in `terminfo::quirks`, and input in
//! [`input`](super::input). This module keeps the shared state and the
//! lifecycle: starting the terminal up, negotiating what it supports,
//! and putting it back the way it was found.
//!
//! The state lives in one cell for the life of the process. Everything takes
//! `&mut TUIData`, borrowed from the cell for one step; the lifecycle steps
//! that turn the event loop (waiting for the terminal's answers) hold
//! nothing of it while they wait, because the loop's callbacks -- the input
//! layer's reads and timers, the resize watcher -- look it up themselves.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `crates/tui/src/` row in docs/perimeter.md.
#![allow(unsafe_code)]

use crate::client;
use crate::cursor;
use crate::describe::{apply_termdefs, has_termdefs};
use crate::events::{tui_mode_change, tui_mouse_off, tui_mouse_on, tui_set_title};
use crate::input::{tinput_destroy, tinput_init, tinput_start, tinput_stop};
use crate::negotiate::{
    BRACKETED_PASTE, GRAPHEME_CLUSTERS, LEFT_AND_RIGHT_MARGINS, RESIZE_EVENTS, SYNCHRONIZED_OUTPUT,
    THEME_UPDATES, tui_enable_extended_underline, tui_query_bg_color_noflush,
    tui_query_extended_underline, tui_query_kitty_keyboard, tui_request_term_mode,
    tui_reset_key_encoding, tui_set_term_mode,
};
use crate::output::{flush, out, out_cstr, terminfo_out};
use crate::paint::cursor_goto;
use crate::state::{KEY_ENCODING_XTERM, Staging, TUIData, TermInput, TermModes, TerminfoExt};
use crate::ugrid::UGrid;
use apivalue::ApiString;
use cells::HlAttrs;
use core::cell::{Cell, UnsafeCell};
use core::ffi::{CStr, c_int};
use core::marker::PhantomPinned;
use eventloop::Drain;
use eventloop::signal::SignalWatcher;
use eventloop::strerror;
use globalcell::GlobalCell;
use libc::{STDOUT_FILENO, kill};
use logmsg::arg::msg_cstr;
use logmsg::{LOGLVL_ERR, LOGLVL_WRN, logmsg};
use std::borrow::Cow;
use std::ffi::CString;
use std::os::unix::ffi::OsStringExt;
use std::pin::Pin;
use std::process::abort;
use streams::rstream::ReadStream;
use streams::stream::stream_set_blocking;
use terminfo::quirks::{self, Terminal};
use terminfo::{Builtin, Cap, Entry};
use uv::{UV_EINTR, UV_TTY, uv_guess_handle};
use uv::{UV_RUN_DEFAULT, UV_TTY_MODE_IO};
use uv::{
    uv_close, uv_loop_close, uv_loop_init, uv_pipe_init, uv_pipe_open, uv_run, uv_timer_init,
    uv_timer_start, uv_tty_get_winsize, uv_tty_init, uv_tty_reset_mode, uv_tty_set_mode,
};
use uv::{uv_file, uv_handle_t, uv_loop_t, uv_pipe_t, uv_stream_t, uv_timer_t, uv_tty_t};

// ------------------------------------------------------------- the lifecycle

/// The TUI's state, from [`start`] for the life of the process.
///
/// Boxed, because libuv keeps the addresses of the handles inside it; the
/// handles' callbacks carry no address back, they look the state up here.
/// Every step borrows it for its own length and none across a turn of the
/// event loop, so a callback the loop runs finds it free -- and the cell's
/// debug borrow tracking says so loudly if one ever does not.
static STATE: GlobalCell<Option<Box<TUIData>>> = GlobalCell::new(None);

/// Run `f` on the started TUI's state. `f` must not run the event loop.
pub(crate) fn with_tui<R>(f: impl FnOnce(&mut TUIData) -> R) -> R {
    let mut f = Some(f);
    let mut answer = None;
    lend_state(&mut |tui| answer = f.take().map(|f| f(tui)));
    answer.expect("the state was lent")
}

/// [`with_tui`]'s one body that names the cell: not generic, so the cell
/// is only ever reached from this module's code and stays unexported.
#[inline(never)]
fn lend_state(f: &mut dyn FnMut(&mut TUIData)) {
    STATE.with_mut(|state| f(state.as_mut().expect("the TUI is started")));
}

/// The handles libuv keeps by address, apart from the state the TUI's
/// modules borrow.
///
/// A [`TUIData`] holds its one `Handles` pinned in a box: built only by
/// [`TUIData::new`], with private fields, no `Default` or `Clone`, and
/// `!Unpin`, so safe code handed the state can neither move one, swap in
/// another, nor reach inside it. What it lends are raw pointers, for the
/// `unsafe` libuv calls in the TUI's four libuv files; each handle sits in
/// an [`UnsafeCell`] because libuv writes it while the state is borrowed.
/// The read stream is lent as the [`ReadStream`] it is, whose operations
/// take `&self` for the same reason.
pub(crate) struct Handles {
    /// The loop writes run on, private to the TUI so a flush can be
    /// synchronous without pumping the editor's loop.
    write_loop: UnsafeCell<uv_loop_t>,
    /// The output when it is a terminal...
    tty: UnsafeCell<uv_tty_t>,
    /// ...and when it is not.
    pipe: UnsafeCell<uv_pipe_t>,
    /// Which of the two is open: set by [`open_output`] and
    /// [`terminfo_stop`] only, so no painter can make a write go through a
    /// handle libuv never initialised.
    output: Cell<Output>,
    /// `SIGWINCH`.
    winch: SignalWatcher,
    /// Fires once, shortly after startup, for the sequences that must not
    /// be sent until the terminal has settled.
    startup_delay_timer: UnsafeCell<uv_timer_t>,
    /// Fires when an incomplete input sequence has waited long enough.
    input_timer: UnsafeCell<uv_timer_t>,
    /// Rations the background-colour queries that a terminal announcing a
    /// theme change would otherwise provoke one of per announcement.
    bg_query_timer: UnsafeCell<uv_timer_t>,
    /// stdin.
    read_stream: ReadStream,
    _pinned: PhantomPinned,
}

/// Which output handle is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Output {
    Unopened,
    Tty,
    Pipe,
    Closed,
}

impl core::fmt::Debug for Handles {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Handles")
            .field("output", &self.output.get())
            .finish_non_exhaustive()
    }
}

impl Handles {
    /// Handles libuv has not been given yet.
    fn new() -> Pin<Box<Self>> {
        // SAFETY: libuv handles, loops and the read stream are C layouts for
        // which all-zero is the state their `*_init` initialises from, as it
        // was when the TUI's struct was xcalloc'ed.
        let zeroed = unsafe {
            Self {
                write_loop: core::mem::zeroed(),
                tty: core::mem::zeroed(),
                pipe: core::mem::zeroed(),
                output: Cell::new(Output::Unopened),
                winch: SignalWatcher::unopened(),
                startup_delay_timer: core::mem::zeroed(),
                input_timer: core::mem::zeroed(),
                bg_query_timer: core::mem::zeroed(),
                read_stream: ReadStream::unopened(),
                _pinned: PhantomPinned,
            }
        };
        Box::pin(zeroed)
    }

    /// The TUI's private write loop.
    pub(crate) fn write_loop(&self) -> *mut uv_loop_t {
        self.write_loop.get()
    }

    /// The open output handle, as a stream to write to; `None` before
    /// [`open_output`] and after [`terminfo_stop`].
    pub(crate) fn output_stream(&self) -> Option<*mut uv_stream_t> {
        match self.output.get() {
            Output::Tty => Some(self.tty.get().cast::<uv_stream_t>()),
            Output::Pipe => Some(self.pipe.get().cast::<uv_stream_t>()),
            Output::Unopened | Output::Closed => None,
        }
    }

    /// The output handle when it is an open terminal.
    pub(crate) fn output_tty(&self) -> Option<*mut uv_tty_t> {
        (self.output.get() == Output::Tty).then(|| self.tty.get())
    }

    /// The startup timer.
    fn startup_delay_timer(&self) -> *mut uv_timer_t {
        self.startup_delay_timer.get()
    }

    /// The input layer's sequence timer.
    pub(crate) fn input_timer(&self) -> *mut uv_timer_t {
        self.input_timer.get()
    }

    /// The input layer's background-query timer.
    pub(crate) fn bg_query_timer(&self) -> *mut uv_timer_t {
        self.bg_query_timer.get()
    }

    /// stdin's read stream.
    pub(crate) fn read_stream(&self) -> &ReadStream {
        &self.read_stream
    }

    /// Has stdin's read stream seen the end of its input?
    fn input_at_eof(&self) -> bool {
        self.read_stream.at_eof()
    }
}

/// Take over the terminal.
///
/// The queries whose answers the client needs — size, name, colour depth —
/// have been sent but not answered when this returns; [`wait_ready`]
/// collects them.
///
/// # Panics
/// If the TUI was started before: there is one terminal.
pub(crate) fn start() {
    let fresh = STATE.with_mut(|state| state.replace(TUIData::new()).is_none());
    assert!(fresh, "the TUI is started once");
    with_tui(|tui| {
        // SAFETY: the watcher inside the boxed state, which never moves; its
        // callback looks the state up again.
        unsafe { tui.handles.winch.open() };
        tui.handles.winch.start(sigwinch_cb, libc::SIGWINCH);
        tui_terminal_start(tui);
        let timer = tui.handles.startup_delay_timer();
        // SAFETY: as above, for the startup timer.
        unsafe {
            uv_timer_init(eventloop::uv_loop(), timer);
            uv_timer_start(timer, Some(after_startup_cb), STARTUP_DELAY_MS, 0);
        }
    });
}

/// Wait for the terminal to answer what [`start`] asked it.
///
/// One turn of the event loop, so that what the client is told is the
/// terminal's answer rather than the guess. That turn can run any callback
/// the loop has pending, including the one that stops this TUI when its
/// channel is already at EOF.
pub(crate) fn wait_ready() -> Found {
    eventloop::poll(1);
    with_tui(|tui| Found::of(tui))
}

/// Whether the TUI has the terminal: started, and not stopped.
pub(crate) fn is_running() -> bool {
    STATE.with(|state| state.as_ref().is_some_and(|tui| !tui.stopped))
}

/// The terminal a started TUI found, as its client describes it to a
/// server.
#[derive(Clone, Default, Debug)]
pub(crate) struct Found {
    pub(crate) width: c_int,
    pub(crate) height: c_int,
    /// A copy of the `TERM` the TUI resolved: the [`TUIData`]'s own is freed
    /// when the terminal stops.
    pub(crate) term: Option<CString>,
    /// How many colours its description gives it.
    pub(crate) colors: c_int,
    /// Whether it was found to do 24-bit colour.
    pub(crate) rgb: bool,
}

impl Found {
    fn of(tui: &TUIData) -> Self {
        Self {
            width: tui.width,
            height: tui.height,
            term: tui.term.as_deref().map(CStr::to_owned),
            colors: tui.colors,
            rgb: tui.rgb,
        }
    }
}

/// How long to wait before sending the sequences that must not race the
/// terminal's own startup.
const STARTUP_DELAY_MS: u64 = 100;

impl TUIData {
    /// A TUI that has not been started yet: no terminal, no handles, and
    /// nothing on the screen.
    ///
    /// The editor's own highlight exists from the start, because anything
    /// can be painted under it.
    fn new() -> Box<Self> {
        {
            Box::new(Self {
                staging: Staging::new(),
                input: TermInput::new(),
                handles: Handles::new(),
                ti: Entry::default(),
                term: None,
                out_isatty: false,
                grid: UGrid::default(),
                invalid_regions: Vec::new(),
                row: 0,
                col: 0,
                out_fd: 0,
                pending_resize_events: 0,
                terminfo_found_in_db: false,
                can_change_scroll_region: false,
                has_left_and_right_margin_mode: false,
                has_sync_mode: false,
                can_set_lr_margin: false,
                can_scroll: false,
                can_erase_chars: false,
                immediate_wrap_after_last_column: false,
                bce: false,
                mouse_enabled: false,
                mouse_move_enabled: false,
                mouse_enabled_save: false,
                title_enabled: false,
                sync_output: false,
                sync_output_active: false,
                busy: false,
                is_invisible: false,
                want_invisible: false,
                set_cursor_color_as_str: false,
                cursor_has_color: false,
                is_starting: true,
                resize_events_enabled: false,
                modes: TermModes::default(),
                screenshot: None,
                cursor_shapes: [cursor::Cursor::PLAIN; cursor::MODES],
                clear_attrs: HlAttrs {
                    rgb_fg_color: 0,
                    rgb_bg_color: 0,
                    rgb_sp_color: 0,
                    hl_blend: 0,
                    url: 0,
                    font: 0,
                    ..HlAttrs::NONE
                },
                attrs: vec![HlAttrs::NONE],
                print_attr_id: 0,
                default_attr: false,
                set_default_colors: false,
                can_clear_attr: false,
                showing_mode: 0,
                verbose: 0,
                terminfo_ext: TerminfoExt::default(),
                can_set_title: false,
                can_set_underline_color: false,
                can_resize_screen: false,
                stopped: false,
                width: 0,
                height: 0,
                colors: 256,
                rgb: false,
                screen_or_tmux: false,
                url: -1,
            })
        }
    }
}

/// Bring the terminal up: resolve its terminfo, negotiate what it can do,
/// and open the write path.
fn terminfo_start(tui: &mut TUIData) {
    tui.staging.clear();
    tui.default_attr = false;
    tui.can_clear_attr = false;
    tui.is_invisible = true;
    tui.want_invisible = false;
    tui.busy = false;
    tui.set_cursor_color_as_str = false;
    tui.cursor_has_color = false;
    tui.resize_events_enabled = false;
    tui.modes.grapheme_clusters = false;
    tui.modes.resize_events = false;
    tui.modes.theme_updates = false;
    tui.showing_mode = 0;
    tui.terminfo_ext = TerminfoExt::default();
    tui.out_fd = STDOUT_FILENO;
    tui.out_isatty = uv_guess_handle(tui.out_fd) == UV_TTY;
    assert!(tui.term.is_none(), "terminfo already resolved");

    let term = env_text("TERM").and_then(|name| CString::new(name).ok());
    let term_name = term.as_deref();
    tui.terminfo_found_in_db = false;
    // `$NVIM_TERMDEFS` overrides the built-in description, never the
    // database's.
    if let Some(name) = term_name
        && !has_termdefs()
        && let Ok(entry) = Entry::from_database(name.to_bytes())
    {
        tui.ti = entry;
        tui.term = Some(Cow::Owned(name.to_owned()));
        tui.terminfo_found_in_db = true;
    }
    if !tui.terminfo_found_in_db {
        // The fallback for termcap systems, an unrecognised `$TERM`, and
        // anything else that leaves the database empty-handed; nvim reports
        // the terminal under the built-in description's name.
        let builtin = Builtin::for_term(term_name.map_or(&b""[..], CStr::to_bytes));
        tui.ti = builtin.entry();
        tui.term = Some(Cow::Owned(
            CString::new(builtin.name()).expect("a built-in name has no NUL"),
        ));
    }

    let quirks = Terminal::identify(term_name.map_or(&b""[..], CStr::to_bytes), env_text);
    tui.screen_or_tmux = quirks.screen || quirks.tmux;
    tui.rgb = quirks.has_truecolor(&tui.ti);
    quirks::patch(&mut tui.ti, &quirks);
    let augmented = quirks::augment(&mut tui.ti, &quirks);
    tui.can_resize_screen = augmented.can_resize_screen;
    tui.can_set_title = augmented.can_set_title;
    tui.set_cursor_color_as_str = augmented.set_cursor_color_as_str;
    tui.terminfo_ext = augmented.extensions;
    tui.input.key_encoding = match augmented.key_encoding {
        quirks::KeyEncoding::Legacy => 0,
        quirks::KeyEncoding::Xterm => KEY_ENCODING_XTERM,
    };
    if augmented.extended_underline {
        tui_enable_extended_underline(tui);
    }
    apply_termdefs(&mut tui.ti);

    let defined = |tui: &TUIData, cap: Cap| tui.ti.has(cap);
    tui.can_change_scroll_region = defined(tui, Cap::ChangeScrollRegion);
    tui.can_set_lr_margin = defined(tui, Cap::SetLrMargin);
    tui.can_scroll = defined(tui, Cap::DeleteLine)
        && defined(tui, Cap::ParmDeleteLine)
        && defined(tui, Cap::InsertLine)
        && defined(tui, Cap::ParmInsertLine);
    tui.can_erase_chars = defined(tui, Cap::EraseChars);
    tui.immediate_wrap_after_last_column = quirks.wraps_after_last_column;
    tui.bce = tui.ti.back_color_erase();
    tui.colors = tui.ti.max_colors();

    terminfo_out(tui, Cap::EnterCaMode);
    terminfo_out(tui, Cap::KeypadXmit);
    terminfo_out(tui, Cap::ClearScreen);
    tui_set_term_mode(tui, BRACKETED_PASTE, true);

    // What the terminal supports is only known once it answers; assume
    // nothing until then.
    tui.has_left_and_right_margin_mode = false;
    tui.has_sync_mode = false;
    if !quirks.nsterm {
        // Terminal.app answers mode queries with gibberish that ends up
        // in the editor as typed input, so it is never asked.
        for mode in [
            LEFT_AND_RIGHT_MARGINS,
            SYNCHRONIZED_OUTPUT,
            GRAPHEME_CLUSTERS,
            THEME_UPDATES,
            RESIZE_EVENTS,
        ] {
            tui_request_term_mode(tui, mode);
        }
    }
    if !defined(tui, Cap::SetUnderlineStyle) && !quirks.screen && !quirks.tmux && !quirks.nsterm {
        tui_query_extended_underline(tui);
    }
    tui_query_kitty_keyboard(tui);
    tui_query_bg_color_noflush(tui);

    open_output(tui);
    flush(tui);
}

/// Attach the output file descriptor to the TUI's own write loop.
fn open_output(tui: &mut TUIData) {
    let out_fd = tui.out_fd as uv_file;
    let handles = &tui.handles;
    let write_loop = handles.write_loop();
    // SAFETY: the TUI's pinned write loop; libuv keeps its address from
    // here until `terminfo_stop` closes it.
    unsafe { uv_loop_init(write_loop) };
    if !tui.out_isatty {
        let pipe = handles.pipe.get();
        // SAFETY: as above, for the pinned pipe handle and the write loop.
        let ret = unsafe { uv_pipe_init(write_loop, pipe, 0) };
        log_uv_error(ret, "uv_pipe_init");
        // SAFETY: as above.
        let ret = unsafe { uv_pipe_open(pipe, out_fd) };
        log_uv_error(ret, "uv_pipe_open");
        handles.output.set(Output::Pipe);
        return;
    }
    let tty = handles.tty.get();
    // SAFETY: as above, for the pinned tty handle and the write loop.
    let ret = unsafe { uv_tty_init(write_loop, tty, out_fd, 0) };
    log_uv_error(ret, "uv_tty_init");
    handles.output.set(Output::Tty);
    // Setting the mode can be interrupted by a signal, which says nothing
    // about whether it would succeed.
    let mut retries = 10;
    let mut ret = UV_EINTR;
    while ret == UV_EINTR && retries > 0 {
        // SAFETY: the tty handle just initialised.
        ret = unsafe { uv_tty_set_mode(tty, UV_TTY_MODE_IO) };
        retries -= 1;
    }
    log_uv_error(ret, "uv_tty_set_mode");
}

/// Log a libuv failure, if `ret` is one.
///
/// One `LOGLVL_ERR` line naming the libuv call that answered `ret`.
fn log_uv_error(ret: c_int, call: &str) {
    if ret == 0 {
        return;
    }
    let why = msg_cstr(strerror(ret));
    logmsg!(LOGLVL_ERR, c"tui", 0, "{call} failed: {why}");
}

/// Put the terminal back the way it was found, short of closing it.
///
/// Every mode this TUI turned on is turned off, in the reverse of the order
/// it was turned on, and the terminal is asked for its device attributes —
/// the reply is what tells the caller the resets have been processed.
fn terminfo_disable(tui: &mut TUIData) {
    if tui.modes.theme_updates {
        tui_set_term_mode(tui, THEME_UPDATES, false);
    }
    tui_mode_change(tui, ApiString::NULL, 0);
    tui_mouse_off(tui);
    terminfo_out(tui, Cap::ExitAttributeMode);
    terminfo_out(tui, Cap::CursorNormal);
    terminfo_out(tui, Cap::ResetCursorStyle);
    terminfo_out(tui, Cap::KeypadLocal);
    tui_reset_key_encoding(tui);
    if tui.modes.resize_events {
        tui_set_term_mode(tui, RESIZE_EVENTS, false);
    }
    if tui.modes.grapheme_clusters {
        tui_set_term_mode(tui, GRAPHEME_CLUSTERS, false);
    }
    tui_set_title(tui, ApiString::NULL);
    if tui.cursor_has_color {
        terminfo_out(tui, Cap::ResetCursorColor);
    }
    tui_set_term_mode(tui, BRACKETED_PASTE, false);
    let focus_off = tui.terminfo_ext.disable_focus_reporting;
    out_cstr(tui, focus_off);
    out(tui, b"\x1b[c");
    flush(tui);
}

/// Close the terminal down and give back everything terminfo allocated.
fn terminfo_stop(tui: &mut TUIData, keep_altscreen: bool) {
    // The cursor is left on the last line, so whatever the shell prints
    // next starts below the editor's output rather than over it. Kept on
    // the alternate screen, the screen is left as it is.
    if !keep_altscreen {
        cursor_goto(tui, tui.height - 1, 0);
        terminfo_out(tui, Cap::ExitCaMode);
    }
    flush(tui);
    let handles = &tui.handles;
    let output = handles
        .output_stream()
        .expect("the output handle is open until the terminal stops");
    let write_loop = handles.write_loop();
    handles.output.set(Output::Closed);
    // SAFETY: the output handle and the write loop `open_output` opened;
    // the loop runs the close to completion before it is closed itself.
    unsafe {
        uv_tty_reset_mode();
        uv_close(output.cast::<uv_handle_t>(), None);
        uv_run(write_loop, UV_RUN_DEFAULT);
        if uv_loop_close(write_loop) != 0 {
            // A loop that will not close has a handle still open, which
            // would mean writing to a terminal that is being reset.
            abort();
        }
    }
    tui.ti = Entry::default();
    tui.term = None;
}

/// Start the terminal and the input layer on top of it.
fn tui_terminal_start(tui: &mut TUIData) {
    tui.print_attr_id = -1;
    terminfo_start(tui);
    if tui.input.tk.is_none() {
        tinput_init(&mut tui.input, &tui.handles, &tui.ti);
    }
    tui_guess_size(tui);
    tinput_start(&tui.handles);
}

/// The startup delay timer's callback.
///
/// # Safety
/// libuv's timer callback, on the TUI's startup timer.
unsafe extern "C" fn after_startup_cb(_handle: *mut uv_timer_t) {
    with_tui(tui_terminal_after_startup);
}

/// Send what had to wait until the terminal had settled.
fn tui_terminal_after_startup(tui: &mut TUIData) {
    let focus_on = tui.terminfo_ext.enable_focus_reporting;
    out_cstr(tui, focus_on);
    flush(tui);
}

/// Stop the TUI: reset the terminal, wait for it to say so, and let go of
/// everything.
///
/// The wait turns the event loop, whose read callback reaches the state, so
/// it holds nothing of it: the state is borrowed before and after.
/// `keep_altscreen` stays on the alternate screen, so that what a crashed
/// server printed there stays visible.
pub(crate) fn stop(keep_altscreen: bool) {
    let stopping = with_tui(|tui| {
        if tui.handles.output_stream().is_none() {
            logmsg!(LOGLVL_ERR, c"tui_stop", 0, "TUI already stopped (race?)");
            tui.stopped = true;
            return false;
        }
        // The terminal's answer to the device-attributes query terminfo
        // disable ends with is what says the resets have been processed.
        tui.input.callbacks.primary_device_attr = Some(stopped_cb);
        terminfo_disable(tui);
        true
    });
    if !stopping {
        return;
    }
    let answered = || with_tui(|tui| tui.stopped || tui.handles.input_at_eof());
    eventloop::wait(Drain::Events, DA1_TIMEOUT_MS, answered);
    with_tui(|tui| {
        if !tui.stopped && !tui.handles.input_at_eof() {
            logmsg!(
                LOGLVL_WRN,
                c"tui_stop",
                0,
                "TUI: timed out waiting for DA1 response"
            );
        }
        tui.stopped = true;
        tui_terminal_stop(tui, keep_altscreen);
        stream_set_blocking(tui.input.in_fd, true);
        tinput_destroy(&mut tui.input, &tui.handles);
        tui.handles.winch.stop();
        tui.handles.winch.close();
        let timer = tui.handles.startup_delay_timer();
        // SAFETY: the TUI's own timer, open until here.
        unsafe { uv_close(timer.cast::<uv_handle_t>(), None) };
    });
}

/// The size of a terminal nothing says the size of.
const FALLBACK_SIZE: (c_int, c_int) = (80, 24);

/// How long to wait for the terminal to answer the shutdown query.
const DA1_TIMEOUT_MS: i64 = 1000;

/// The device-attributes reply that ends [`stop`]'s wait.
fn stopped_cb(tui: &mut TUIData) {
    tui.stopped = true;
}

/// Stop reading input and close the terminal.
fn tui_terminal_stop(tui: &mut TUIData, keep_altscreen: bool) {
    tinput_stop(&tui.handles);
    terminfo_stop(tui, keep_altscreen);
}

/// Suspend the editor, giving the terminal back to the shell.
///
/// The terminal is reset first, and — as in [`stop`] — the actual stop
/// waits for the terminal to answer, so the shell does not get the terminal
/// mid-reset.
pub(crate) fn tui_suspend(tui: &mut TUIData) {
    client::detach();
    tui.mouse_enabled_save = tui.mouse_enabled;
    tui.input.callbacks.primary_device_attr = Some(tui_suspend_cb);
    terminfo_disable(tui);
}

/// Actually suspend, once the terminal has confirmed the reset.
fn tui_suspend_cb(tui: &mut TUIData) {
    tui_terminal_stop(tui, false);
    stream_set_blocking(tui.input.in_fd, true);
    stop_parent_in_own_group();
    // Stop the whole process group, which is what returns to the shell.
    // SAFETY: signals this process's own group.
    unsafe { kill(0, libc::SIGSTOP) };
    // Execution resumes here on SIGCONT. Restarting the terminal
    // re-registers its handles, which keep their addresses in the box.
    tui_terminal_start(tui);
    tui_terminal_after_startup(tui);
    if tui.mouse_enabled_save {
        tui_mouse_on(tui);
    }
    stream_set_blocking(tui.input.in_fd, false);
    client::attach(Found::of(tui));
}

/// Stops the parent process if it shares this process's group, as a shell
/// running `fish -c nvim` does. Done before stopping the group itself, so
/// such a parent cannot see this process stop while it still runs, and
/// then exit instead of waiting when the group resumes.
fn stop_parent_in_own_group() {
    let parent = std::os::unix::process::parent_id();
    let ours = process_group(std::process::id());
    if ours.is_some()
        && process_group(parent) == ours
        && let Ok(parent) = c_int::try_from(parent)
    {
        // SAFETY: `kill` takes no pointers.
        unsafe { kill(parent, libc::SIGSTOP) };
    }
}

/// The process group of process `pid`, from `/proc/<pid>/stat`.
fn process_group(pid: u32) -> Option<i64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_stat_pgrp(&stat)
}

/// The `pgrp` field of a `/proc/<pid>/stat` line: the fifth, counting past
/// the command name, which may itself hold spaces and parentheses.
fn parse_stat_pgrp(stat: &str) -> Option<i64> {
    let after_comm = &stat[stat.rfind(')')? + 1..];
    // state, ppid, pgrp
    after_comm.split_ascii_whitespace().nth(2)?.parse().ok()
}

// ------------------------------------------------------------------- sizing

/// The terminal was resized; the TUI's state is looked up again.
fn sigwinch_cb(_signum: c_int) {
    with_tui(|tui| {
        // Terminals that report resizes themselves have already told us.
        if tui.stopped || tui.resize_events_enabled {
            return;
        }
        tui_guess_size(tui);
    });
}

/// Tell the editor the terminal is `width` by `height`.
pub(crate) fn tui_set_size(tui: &mut TUIData, width: c_int, height: c_int) {
    tui.pending_resize_events += 1;
    tui.width = width;
    tui.height = height;
    client::set_size(width, height);
}

/// Work out how big the terminal is, from the best source that answers.
///
/// The terminal itself is authoritative; `$LINES`/`$COLUMNS` come next (they
/// are how a terminal-less run says what to pretend), then whatever terminfo
/// claimed, and finally a plain 80x24.
fn tui_guess_size(tui: &mut TUIData) {
    let (mut width, mut height) = (0, 0);
    // SAFETY: the open tty handle, and two ints of this frame's for libuv
    // to fill.
    let from_tty = tui.handles.output_tty().is_some_and(|tty| unsafe {
        uv_tty_get_winsize(tty, &raw mut width, &raw mut height) == 0
    });
    if !from_tty {
        match (env_size("LINES"), env_size("COLUMNS")) {
            (Some(lines), Some(columns)) => (height, width) = (lines, columns),
            _ => (height, width) = (tui.ti.lines(), tui.ti.columns()),
        }
    }
    if width <= 0 || height <= 0 {
        (width, height) = FALLBACK_SIZE;
    }
    tui_set_size(tui, width, height);
}

/// The environment variable `name`; an empty one is as good as none.
fn env_text(name: &str) -> Option<Vec<u8>> {
    let value = std::env::var_os(name)?.into_vec();
    (!value.is_empty()).then_some(value)
}

/// Read a size out of the environment variable `name`: what `sscanf`'s
/// `%d` reads -- leading whitespace, a sign, at least one digit -- or `None`.
/// A number past `c_int`'s range is `None` too, where `sscanf` was undefined.
fn env_size(name: &str) -> Option<c_int> {
    let value = env_text(name)?;
    let text = value.trim_ascii_start();
    let sign = usize::from(matches!(text.first(), Some(b'+' | b'-')));
    let digits = text[sign..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits == 0 {
        return None;
    }
    core::str::from_utf8(&text[..sign + digits])
        .ok()?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_process_group_is_read_past_the_command_name() {
        assert_eq!(parse_stat_pgrp("42 (nvim) S 1 42 42 0"), Some(42));
        assert_eq!(parse_stat_pgrp("42 (a) b (c) S 7 99 42 0"), Some(99));
        assert_eq!(parse_stat_pgrp("42 (nvim) S 1"), None);
        assert_eq!(parse_stat_pgrp(""), None);

        assert!(process_group(std::process::id()).is_some());
        assert!(process_group(std::os::unix::process::parent_id()).is_some());
    }
}
