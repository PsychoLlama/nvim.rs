//! The TUI as a client of a separate server process.
//!
//! `nvim` in a terminal is two processes: this one draws, and a headless
//! `--embed` server edits. This module is the client half. It starts or
//! connects to the server, attaches as a UI, and then does one thing
//! forever: turn each `redraw` event the server sends into a call on the
//! [`tui`](crate::tui) that owns the terminal.
//!
//! The event side is [`EVENT_HANDLERS`] and the wrappers it names. Each
//! wrapper takes the untyped [`Array`] the msgpack decoder produced,
//! checks it against the event's declared shape, and calls the TUI
//! function with typed arguments — the same shape upstream generates from
//! `ui_events.in.h`, spelled here as a table so that both names of every
//! event are greppable.
//!
//! `grid_line` is the exception and never reaches a wrapper: the decoder
//! recognises it and writes cells straight into the shared buffers
//! [`ui_client_event_raw_line`] reads, because building an `Array` per
//! cell is most of a redraw's cost.
//!
//! What is *not* here: anything about the terminal. This module knows only
//! the protocol.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::api::keysets::KeyDict_highlight;
use crate::api::private::helpers::{api_dict_to_keydict, api_metadata};
use crate::channel::defs::CallbackReader;
use crate::channel::open::JobOptions;
use crate::channel::{channel_connect, channel_job_start, with_channel};
use crate::cursor_shape::SHAPE_IDX_COUNT;
use crate::event::socket::socket_address_is_tcp;
use crate::global_cell::GlobalCell;
use crate::highlight::HlAttrs;
use crate::highlight::{HLATTRS_INIT, MAX_TYPENR, dict2hlattrs};
use crate::log::{LOGLVL_ERR, LOGLVL_INF, logmsg};
use crate::message_fmt::msg_cstr;
use crate::msgpack_rpc::channel::rpc_send_event;
use crate::narrow::{as_index, number_as_int};
use crate::os::cshim::write_c_stderr;
use crate::os::env::{ENV_TEST_LOG, env_exists, process_id};
use crate::os::libc::{STDERR_FILENO, STDOUT_FILENO};
use crate::os::proc::os_dup2;
use crate::profile::{time_finish, time_msg_at};
use crate::shell::Argv;
use crate::startup::{
    STDERR_ISATTY, STDIN_ISATTY, STDOUT_ISATTY, UI_CLIENT_ATTACHED, UI_CLIENT_CHANNEL_ID,
    UI_CLIENT_ERROR_EXIT, UI_CLIENT_FORWARD_STDIN, os_exit,
};
use crate::tui::attrs::{tui_add_url, tui_default_colors_set, tui_hl_attr_define};
use crate::tui::events::{
    tui_bell, tui_busy_start, tui_busy_stop, tui_chdir, tui_mode_change, tui_mode_info_set,
    tui_mouse_off, tui_mouse_on, tui_option_set, tui_set_icon, tui_set_title, tui_ui_send,
    tui_update_menu, tui_visual_bell,
};
use crate::tui::paint::{tui_flush, tui_screenshot};
use crate::tui::state::TUIData;
use crate::tui::tui::Tui;
use crate::tui::tui::tui_suspend;
use crate::types::builders::{ArrayBuf, DictBuf};
use crate::types::{
    ApiDict, ApiString, Array, Error, Integer, OBJECT_TYPE_ARRAY, OBJECT_TYPE_BOOLEAN,
    OBJECT_TYPE_DICT, OBJECT_TYPE_INTEGER, OBJECT_TYPE_STRING, Object, ObjectType,
};
use crate::ui::state::T_COLORS;
use crate::ui::state::UIClientHandler;
use core::ffi::{CStr, c_int};
use eventloop::Drain;
use eventloop::queue::put_job_on_fast_events;
use std::ffi::CString;

/// The descriptor the client hands the server as `STDIN_FD` when the user
/// piped something in: stdin has been moved there so that the terminal can
/// take slot 0.
const FORWARDED_STDIN_FD: Integer = 3;

/// How long to wait for the server's socket, in milliseconds: long enough
/// for a slow network (#42331).
const UI_CONNECT_TIMEOUT_MS: c_int = 500;

/// The TUI this client draws through, and the size and terminal it was
/// started with. Attaching needs all four, and so does re-attaching after
/// `:restart`, which is why they outlive `ui_client_run`.
static TUI: GlobalCell<Option<Tui>> = GlobalCell::new(None);

/// Run `sink` on the started TUI's state.
fn tui_state<R>(sink: impl FnOnce(&mut TUIData) -> R) -> R {
    TUI.with(|started| {
        started
            .as_ref()
            .expect("the TUI is started")
            .with_state(sink)
    })
}
static TUI_WIDTH: GlobalCell<c_int> = GlobalCell::new(0);
static TUI_HEIGHT: GlobalCell<c_int> = GlobalCell::new(0);
/// The terminal name, **owned**. `tui_wait_ready` answers a pointer into
/// the TUI's own arena, which `tui_terminal_stop` frees; a re-attach can
/// run after that (a `:restart` that fails, or a close event during
/// shutdown), so this keeps a copy rather than the TUI's pointer.
static TUI_TERM: GlobalCell<ApiString> = GlobalCell::new(ApiString::NULL);
static TUI_RGB: GlobalCell<bool> = GlobalCell::new(false);

/// Spawns the server this client will talk to, returning its channel, or
/// 0 when it could not be started.
///
/// The server gets `argv` with `--embed` inserted after `argv[0]`: this
/// process's own argv at startup, so that every option the user typed
/// reaches the process that will act on it; or the argv a server asked for
/// with `nvim__set_restart_on_crash`.
pub(crate) fn ui_client_start_server(exepath: &CStr, argv: &[CString]) -> u64 {
    // A copy of `argv[0]`, `--embed`, then of the rest.
    let words = argv.iter().map(CString::as_c_str);
    let words = words
        .clone()
        .take(1)
        .chain([c"--embed"])
        .chain(words.skip(1))
        .map(crate::memory::ThinCString::from_cstr)
        .collect();

    // The server's stderr is forwarded so that a Lua error at startup
    // is seen even though this process owns the terminal.
    let mut on_err = CallbackReader::none();
    on_err.fwd_err = true;
    let options = JobOptions {
        exepath: Some(exepath),
        on_stderr: on_err,
        rpc: true,
        overlapped: true,
        detach: true,
        ..JobOptions::new(Argv::from_words(words))
    };
    let Ok(channel) = channel_job_start(options) else {
        return 0;
    };
    // Security: the server may not call this process's API.
    with_channel(channel, |chan| chan.trust = false);
    if UI_CLIENT_FORWARD_STDIN.get() {
        // The user piped something in, which the server will read from
        // the descriptor `dup` lands on; this process needs slot 0 for
        // the terminal.
        let keep = if STDERR_ISATTY.get() {
            STDERR_FILENO
        } else {
            STDOUT_FILENO
        };
        os_dup2(keep, 0);
    }
    channel
}

/// Attaches this client to the server as a UI, remembering the terminal
/// description for a later [`ui_client_reattach`]. A channel must be set.
pub(crate) fn ui_client_attach(width: c_int, height: c_int, term: Option<&CStr>, rgb: bool) {
    TUI_WIDTH.set(width);
    TUI_HEIGHT.set(height);
    TUI_RGB.set(rgb);
    // A copy, not a borrow: `term` names the TUI's own arena, which
    // stopping the terminal frees, and a re-attach can run after that.
    TUI_TERM.set(term.map_or(ApiString::NULL, ApiString::from_cstr));
    ui_client_reattach();
}

/// Attaches with the terminal description the last attach remembered.
pub(crate) fn ui_client_reattach() {
    let (width, height, term, rgb) = (
        TUI_WIDTH.get(),
        TUI_HEIGHT.get(),
        TUI_TERM.with(ApiString::clone),
        TUI_RGB.get(),
    );
    let mut opts = DictBuf::<8>::new();
    opts.insert(c"rgb", Object::boolean(rgb));
    // A TUI is always on the modern protocol and always owns its own
    // palette, so it never has to be told the fallback colours.
    opts.insert(c"ext_linegrid", Object::boolean(true));
    opts.insert(c"ext_termcolors", Object::boolean(true));
    if !term.is_null() {
        opts.insert(c"term_name", Object::string(term));
    }
    opts.insert(
        c"term_colors",
        Object::integer(Integer::from(T_COLORS.get())),
    );
    opts.insert(c"stdin_tty", Object::boolean(STDIN_ISATTY.get()));
    opts.insert(c"stdout_tty", Object::boolean(STDOUT_ISATTY.get()));
    if UI_CLIENT_FORWARD_STDIN.get() {
        opts.insert(c"stdin_fd", Object::integer(FORWARDED_STDIN_FD));
        // Only the first attach forwards it; a re-attach after
        // `:restart` has nothing left to hand over.
        UI_CLIENT_FORWARD_STDIN.set(false);
    }

    let mut args = ArrayBuf::<3>::new();
    args.push(Object::integer(Integer::from(width)));
    args.push(Object::integer(Integer::from(height)));
    args.push(opts.object());
    rpc_send_event(UI_CLIENT_CHANNEL_ID.get(), c"nvim_ui_attach", args.array());
    UI_CLIENT_ATTACHED.set(true);
    log_startup_step(c"nvim_ui_attach");

    // Tell the server who is drawing for it, which is what
    // `nvim_get_chan_info` reports and what `:checkhealth` reads.
    let mut info = DictBuf::<3>::new();
    info.insert(
        c"website",
        Object::string(ApiString::from_cstr(c"https://neovim.io")),
    );
    info.insert(
        c"license",
        Object::string(ApiString::from_cstr(c"Apache 2")),
    );
    info.insert(c"pid", Object::integer(process_id()));

    let mut client = ArrayBuf::<5>::new();
    client.push(Object::string(ApiString::from_cstr(c"nvim-tui")));
    client.push(Object::dict(api_version()));
    client.push(Object::string(ApiString::from_cstr(c"ui")));
    // A UI exposes no methods of its own.
    client.push(Object::array(Array::new()));
    client.push(info.object());
    rpc_send_event(
        UI_CLIENT_CHANNEL_ID.get(),
        c"nvim_set_client_info",
        client.array(),
    );
    log_startup_step(c"nvim_set_client_info");
}

/// This binary's own `version` dict, out of its API metadata.
fn api_version() -> ApiDict {
    let metadata = api_metadata();
    let metadata = metadata.as_dict().expect("API metadata is a dict");
    assert!(!metadata.is_empty(), "API metadata is empty");
    for entry in metadata {
        if entry.key.bytes() == b"version" {
            // Copied: the metadata this walked is released on the way out.
            return entry
                .value
                .as_dict()
                .expect("API `version` is a dict")
                .clone();
        }
    }
    panic!("API metadata has no version");
}

/// Notes in `--startuptime` that `step` has been sent.
fn log_startup_step(step: &'static CStr) {
    time_msg_at(step);
}

/// Detaches from the server without stopping this process.
pub(crate) fn ui_client_detach() {
    rpc_send_event(UI_CLIENT_CHANNEL_ID.get(), c"nvim_ui_detach", Array::new());
    UI_CLIENT_ATTACHED.set(false);
}

/// Starts the TUI, attaches, and runs until the process exits.
/// Sets `addr` on the server's end of this client's channel
/// (`nvim_chan_set`): the address this client reached it by, which may be
/// a tunnel to it. `:restart` sends it back, so the UI reconnects through
/// it.
fn set_chan_addr(addr: &CStr) {
    let mut config = DictBuf::<1>::new();
    config.insert(c"addr", Object::string(ApiString::from_cstr(addr)));
    let mut args = ArrayBuf::<2>::new();
    args.push(Object::integer(0));
    args.push(config.object());
    rpc_send_event(UI_CLIENT_CHANNEL_ID.get(), c"nvim_chan_set", args.array());
}

/// Runs the built-in UI. `server_addr` is the server's address
/// (`--server`), or `None` when this client started the server (stdio).
pub(crate) fn ui_client_run(server_addr: Option<&CStr>) -> ! {
    if let Some(addr) = server_addr {
        set_chan_addr(addr);
    }
    // Published before the loop turns: a callback that runs during
    // `tui_wait_ready` can reach `ui_client_stop`, which needs it.
    TUI.set(Some(Tui::start()));
    let started = TUI.with(|started| {
        started
            .as_ref()
            .expect("the TUI was published on the line above")
            .wait_ready()
    });
    let term = started.term.as_deref();
    ui_client_attach(started.width, started.height, term, started.rgb);

    // The test harness waits for a line in the log before it starts
    // driving the terminal, so that it is not racing startup.
    if env_exists(ENV_TEST_LOG, true) {
        logmsg!(LOGLVL_ERR, c"ui_client_run", line!(), "test log message");
    }
    time_finish();

    // Never returns: the client exits from a callback, either because
    // the server said so or because the channel closed.
    loop {
        eventloop::wait(Drain::Events, -1, || false);
    }
}

/// Stops drawing, on the way out, and prints the exit message if there is
/// one ("Detached from", a fatal error).
///
/// `status` is the server's exit code, or 0. Answers the exit code: `status`
/// when nonzero, else the one "error_exit" announced.
pub(crate) fn ui_client_stop(status: c_int) -> c_int {
    UI_CLIENT_ATTACHED.set(false);
    let announced = UI_CLIENT_ERROR_EXIT.get().max(0);
    TUI.with(|started| {
        if let Some(started) = started
            && !started.is_stopped()
        {
            // A nonzero status "error_exit" did not announce (as `:1cquit`
            // would) is likely a server crash: stay on the alternate screen,
            // so that what it printed there stays visible. #21608
            started.stop(status != 0 && status != announced);
        }
    });
    if let Some(msg) = EXIT_MSG.take() {
        write_c_stderr(&[msg.as_bytes(), b"\n"].concat());
    }
    if status != 0 { status } else { announced }
}

/// What to print once the TUI has stopped: how to reattach after a detach,
/// or why the client is giving up.
static EXIT_MSG: GlobalCell<Option<CString>> = GlobalCell::new(None);

/// The client will exit with `status` and print `msg`.
pub(crate) fn ui_client_set_error_exit(status: c_int, msg: &[u8]) {
    UI_CLIENT_ERROR_EXIT.set(status);
    EXIT_MSG.set(Some(CString::new(msg).unwrap_or_default()));
}

/// Reports a new terminal size to the server, and remembers it for a
/// re-attach.
pub(crate) fn ui_client_set_size(width: c_int, height: c_int) {
    if UI_CLIENT_ATTACHED.get() {
        let mut args = ArrayBuf::<2>::new();
        args.push(Object::integer(Integer::from(width)));
        args.push(Object::integer(Integer::from(height)));
        rpc_send_event(
            UI_CLIENT_CHANNEL_ID.get(),
            c"nvim_ui_try_resize",
            args.array(),
        );
    }
    TUI_WIDTH.set(width);
    TUI_HEIGHT.set(height);
}

/// The wrapper for the `redraw` event named by `name`, or an empty handler.
///
/// Called by the msgpack decoder for every event in a batch, so the lookup
/// is on the hot path; a `match` on the bytes compiles to the same
/// length-then-prefix dispatch the generated perfect hash did.
pub(crate) fn ui_client_get_redraw_handler(name: &[u8]) -> UIClientHandler {
    EVENT_HANDLERS
        .iter()
        .find(|handler| handler.event.to_bytes() == name)
        .map_or(
            UIClientHandler {
                name: core::ptr::null(),
                fn_0: None,
            },
            |handler| UIClientHandler {
                name: handler.event.as_ptr(),
                fn_0: Some(handler.wrapper),
            },
        )
}

/// Refuses a `redraw` sent as a request rather than a notification.
///
/// Its address is also what the decoder compares against to recognise the
/// `redraw` method at all, which is why this exists rather than a null
/// entry in the dispatch table.
pub(crate) fn handle_ui_client_redraw(_channel_id: u64, _args: Array) -> Result<Object, Error> {
    Err(Error::validation(c"'redraw' cannot be sent as a request"))
}

/// One event's name and the wrapper that decodes it.
#[derive(Debug)]
struct Handler {
    event: &'static CStr,
    wrapper: fn(Array),
}

/// Every `redraw` event this client understands.
///
/// Ordered by name length and then by name, which is the order the
/// generated perfect hash imposed; nothing depends on it now, but it keeps
/// the table diffable against upstream's.
static EVENT_HANDLERS: [Handler; 28] = {
    macro_rules! handlers {
        ($($event:literal => $wrapper:ident),* $(,)?) => {
            [$(Handler { event: $event, wrapper: $wrapper }),*]
        };
    }
    handlers! {
        c"bell" => ui_client_event_bell,
        c"chdir" => ui_client_event_chdir,
        c"flush" => ui_client_event_flush,
        c"connect" => ui_client_event_connect,
        c"restart" => ui_client_event_restart,
        c"suspend" => ui_client_event_suspend,
        c"ui_send" => ui_client_event_ui_send,
        c"mouse_on" => ui_client_event_mouse_on,
        c"set_icon" => ui_client_event_set_icon,
        c"busy_stop" => ui_client_event_busy_stop,
        c"grid_line" => ui_client_event_grid_line,
        c"mouse_off" => ui_client_event_mouse_off,
        c"set_title" => ui_client_event_set_title,
        c"busy_start" => ui_client_event_busy_start,
        c"error_exit" => ui_client_event_error_exit,
        c"grid_clear" => ui_client_event_grid_clear,
        c"option_set" => ui_client_event_option_set,
        c"screenshot" => ui_client_event_screenshot,
        c"mode_change" => ui_client_event_mode_change,
        c"update_menu" => ui_client_event_update_menu,
        c"visual_bell" => ui_client_event_visual_bell,
        c"grid_resize" => ui_client_event_grid_resize,
        c"grid_scroll" => ui_client_event_grid_scroll,
        c"mode_info_set" => ui_client_event_mode_info_set,
        c"hl_attr_define" => ui_client_event_hl_attr_define,
        c"grid_cursor_goto" => ui_client_event_grid_cursor_goto,
        c"default_colors_set" => ui_client_event_default_colors_set,
        c"_set_restart_on_crash_exit" => ui_client_event_set_restart_on_crash_exit,
    }
};

/// The `index`th argument of `args`, if it is there and has type `want`.
///
/// `want` of `None` accepts anything, for the one event whose argument is
/// declared as an untyped `Object`.
///
/// The value is **taken** out of the array: an event's arguments are handed
/// on to the sink, which owns what it is given.
fn take_arg(args: &mut [Object], index: usize, want: Option<ObjectType>) -> Option<Object> {
    let value = args.get_mut(index)?;
    match want {
        Some(ty) if value.kind() != ty => None,
        _ => Some(value.take()),
    }
}

/// Notes that an event arrived with arguments it could not have.
///
/// A server of this build never sends one, so this is a corrupt stream or
/// a `--remote-ui` server that is not this build; there is nothing to do
/// about it but skip the event.
fn bad_event(event: &'static CStr, wrapper: &'static CStr) {
    let name = msg_cstr(event);
    logmsg!(
        LOGLVL_ERR,
        wrapper,
        line!(),
        "Error handling ui event '{name}'"
    );
}

/// A `&'static CStr` from a name the macros have as a `&str`.
macro_rules! cstr {
    ($text:expr) => {
        match CStr::from_bytes_with_nul(concat!($text, "\0").as_bytes()) {
            Ok(name) => name,
            Err(_) => panic!("a Rust identifier holds no NUL"),
        }
    };
}

/// The [`ObjectType`] an argument declared as `$ty` must arrive as.
macro_rules! tag {
    (Boolean) => {
        Some(OBJECT_TYPE_BOOLEAN)
    };
    (Integer) => {
        Some(OBJECT_TYPE_INTEGER)
    };
    (ApiString) => {
        Some(OBJECT_TYPE_STRING)
    };
    (Array) => {
        Some(OBJECT_TYPE_ARRAY)
    };
    (Dict) => {
        Some(OBJECT_TYPE_DICT)
    };
    (Object) => {
        None
    };
}

/// The payload of a checked argument, as the declared type. [`arg`] has
/// already compared the tag against [`tag`], so the variant is the one the
/// declaration names.
macro_rules! payload {
    (Boolean, $v:expr) => {
        $v.as_boolean().expect("`take_arg` checked the tag")
    };
    (Integer, $v:expr) => {
        $v.as_integer().expect("`take_arg` checked the tag")
    };
    (ApiString, $v:expr) => {
        $v.into_string().expect("`take_arg` checked the tag")
    };
    (Array, $v:expr) => {
        $v.into_array().expect("`take_arg` checked the tag")
    };
    (Dict, $v:expr) => {
        $v.into_dict().expect("`arg` checked the tag")
    };
    (Object, $v:expr) => {
        $v
    };
}

/// Defines a wrapper that checks an event's arguments and forwards them.
///
/// Both names are spelled out: the event as it arrives on the wire, and
/// the TUI function it ends at. Anything that needs to do more than
/// forward is written out below instead.
macro_rules! forward {
    ($(
        $(#[$attr:meta])*
        fn $wrapper:ident($($arg:ident: $ty:ident),* $(,)?) => $sink:ident, $event:expr;
    )*) => {$(
        $(#[$attr])*
        // `pub(crate)`, not `pub`: the module is not reachable from outside
        // the crate, so a `pub` here is `unreachable_pub` at the macro's own
        // line, once for all of its expansions.
        pub(crate) fn $wrapper(mut args: Array) {
            // An event may take no arguments, in which case neither of
            // these is read; borrowing them keeps that case warning-free
            // without an allow on every wrapper.
            let mut index = 0usize;
            let _ = (&mut args, &mut index);
            $(
                let Some($arg) = take_arg(&mut args, index, tag!($ty)) else {
                    return bad_event($event, cstr!(stringify!($wrapper)));
                };
                index += 1;
            )*
            // The last repetition's `index += 1` has no reader; this is it,
            // rather than an `unused_assignments` allow per wrapper.
            let _ = index;
            let () = tui_state(|t| $sink(t $(, payload!($ty, $arg))*));
        }
    )*};
}

// After the macros, which it uses: `macro_rules!` scope is textual.
mod grid;
use grid::{
    ui_client_event_grid_clear, ui_client_event_grid_cursor_goto, ui_client_event_grid_resize,
    ui_client_event_grid_scroll,
};
pub(crate) use grid::{ui_client_event_grid_line, ui_client_event_raw_line};

forward! {
    fn ui_client_event_update_menu() => tui_update_menu, c"update_menu";
    fn ui_client_event_busy_start() => tui_busy_start, c"busy_start";
    fn ui_client_event_busy_stop() => tui_busy_stop, c"busy_stop";
    fn ui_client_event_mouse_on() => tui_mouse_on, c"mouse_on";
    fn ui_client_event_mouse_off() => tui_mouse_off, c"mouse_off";
    fn ui_client_event_bell() => tui_bell, c"bell";
    fn ui_client_event_visual_bell() => tui_visual_bell, c"visual_bell";
    /// Everything since the last flush may now be shown.
    fn ui_client_event_flush() => tui_flush, c"flush";
    fn ui_client_event_suspend() => tui_suspend, c"suspend";
    fn ui_client_event_set_title(title: ApiString) => tui_set_title, c"set_title";
    fn ui_client_event_set_icon(icon: ApiString) => tui_set_icon, c"set_icon";
    /// Write the screen to a file, for the screen tests.
    fn ui_client_event_screenshot(path: ApiString) => tui_screenshot, c"screenshot";
    /// A UI option changed. Its value keeps whatever type the option has,
    /// so it is the one argument that is not type-checked here.
    fn ui_client_event_option_set(name: ApiString, value: Object) => tui_option_set, c"option_set";
    /// The server's working directory changed.
    fn ui_client_event_chdir(path: ApiString) => tui_chdir, c"chdir";
    /// A control sequence the server produced, to be written through.
    fn ui_client_event_ui_send(content: ApiString) => tui_ui_send, c"ui_send";
    /// The colours `Normal` resolves to.
    fn ui_client_event_default_colors_set(
        rgb_fg: Integer,
        rgb_bg: Integer,
        rgb_sp: Integer,
        cterm_fg: Integer,
        cterm_bg: Integer,
    ) => tui_default_colors_set, c"default_colors_set";
}

// The events below carry an index the TUI uses as one. The server is not
// necessarily this build (`--remote-ui` connects to whatever listens), so
// an index out of range is a bad event, skipped, not a panic in the TUI.

/// The cursor shapes and blink timings for each mode: one dict per mode,
/// and no more modes than the TUI keeps shapes for.
pub(crate) fn ui_client_event_mode_info_set(mut args: Array) {
    let (Some(enabled), Some(styles)) = (
        take_arg(&mut args, 0, tag!(Boolean)),
        take_arg(&mut args, 1, tag!(Array)),
    ) else {
        return bad_event(c"mode_info_set", c"ui_client_event_mode_info_set");
    };
    let (enabled, styles) = (payload!(Boolean, enabled), payload!(Array, styles));
    let fits = !styles.is_empty() && styles.len() <= as_index(SHAPE_IDX_COUNT);
    if enabled && !(fits && styles.iter().all(|style| style.as_dict().is_some())) {
        return bad_event(c"mode_info_set", c"ui_client_event_mode_info_set");
    }
    tui_state(|t| tui_mode_info_set(t, enabled, styles));
}

/// The editor changed mode, which it names by its index into the shapes
/// `mode_info_set` sent.
pub(crate) fn ui_client_event_mode_change(mut args: Array) {
    let (Some(mode), Some(mode_idx)) = (
        take_arg(&mut args, 0, tag!(ApiString)),
        take_arg(&mut args, 1, tag!(Integer)),
    ) else {
        return bad_event(c"mode_change", c"ui_client_event_mode_change");
    };
    let (mode, mode_idx) = (payload!(ApiString, mode), payload!(Integer, mode_idx));
    if !(0..Integer::from(SHAPE_IDX_COUNT)).contains(&mode_idx) {
        return bad_event(c"mode_change", c"ui_client_event_mode_change");
    }
    tui_state(|t| tui_mode_change(t, mode, mode_idx));
}

/// Announces a highlight attribute id, converting both dicts back into the
/// attribute entry the TUI keeps. The TUI's table is indexed by id, so an
/// id past any the server's attribute table reaches is refused rather
/// than grown to.
pub(crate) fn ui_client_event_hl_attr_define(mut args: Array) {
    let (Some(id), Some(rgb), Some(cterm), Some(info)) = (
        take_arg(&mut args, 0, Some(OBJECT_TYPE_INTEGER)),
        take_arg(&mut args, 1, Some(OBJECT_TYPE_DICT)),
        take_arg(&mut args, 2, Some(OBJECT_TYPE_DICT)),
        take_arg(&mut args, 3, Some(OBJECT_TYPE_ARRAY)),
    ) else {
        return bad_event(c"hl_attr_define", c"ui_client_event_hl_attr_define");
    };
    let expect = "`arg` checked the tag";
    let (id, rgb, cterm, info) = (
        id.as_integer().expect(expect),
        rgb.into_dict().expect(expect),
        cterm.into_dict().expect(expect),
        info.into_array().expect(expect),
    );
    if !usize::try_from(id).is_ok_and(|id| id <= MAX_TYPENR) {
        return bad_event(c"hl_attr_define", c"ui_client_event_hl_attr_define");
    }
    // Both conversions intern URLs in the TUI, so they run before the
    // state is lent to the definition.
    let (rgb, cterm) = (dict_to_hlattrs(&rgb, true), dict_to_hlattrs(&cterm, false));
    tui_state(|t| tui_hl_attr_define(t, id, rgb, cterm, info));
}

/// The attribute entry `d` describes, as the server's `hl_attr_define`
/// spelled it.
fn dict_to_hlattrs(d: &ApiDict, rgb: bool) -> HlAttrs {
    // Every key unset, which is the state `api_dict_to_keydict` fills in
    // over -- and the only one that lets `dict2hlattrs` tell "the UI said
    // `bold = false`" from "the UI said nothing about `bold`".
    let mut dict = KeyDict_highlight::default();
    if api_dict_to_keydict(&mut dict, d.clone()).is_err() {
        return HLATTRS_INIT;
    }
    let Ok(mut attrs) = dict2hlattrs(&dict, rgb, None, None) else {
        return HLATTRS_INIT;
    };
    // A URL is not an attribute the terminal understands; the TUI
    // interns it and the entry keeps the index.
    if let Some(url) = &dict.url {
        let url = (!url.is_null()).then(|| url.as_cstr());
        attrs.url = tui_state(|t| tui_add_url(t, url));
    }
    attrs
}

/// Records the exit status the server asked for; the client exits when the
/// channel closes. An address with it is where the client may reattach,
/// which is what it will say on the way out.
pub(crate) fn ui_client_event_error_exit(mut args: Array) {
    let Some(status) = take_arg(&mut args, 0, Some(OBJECT_TYPE_INTEGER)) else {
        return bad_event(c"error_exit", c"ui_client_event_error_exit");
    };
    let status = status.as_integer().expect("`arg` checked the tag");
    UI_CLIENT_ERROR_EXIT.set(number_as_int(status));
    let addr = take_arg(&mut args, 1, Some(OBJECT_TYPE_STRING));
    let addr = addr
        .as_ref()
        .and_then(Object::as_string)
        .filter(|a| !a.is_empty());
    EXIT_MSG.set(addr.map(|addr| {
        let msg = [
            &b"Detached from: "[..],
            addr.as_bytes(),
            b"\nTo reattach run :connect or nvim +\"connect <address>\"",
        ]
        .concat();
        CString::new(msg).unwrap_or_default()
    }));
}

/// Moves this client to the server listening at the given address.
///
/// Sent by `:restart`, whose new server is a different process; the
/// connect is queued rather than done here because this runs from inside
/// the decode of the old server's stream.
pub(crate) fn ui_client_event_connect(mut args: Array) {
    let Some(address) = take_arg(&mut args, 0, Some(OBJECT_TYPE_STRING)) else {
        return bad_event(c"connect", c"ui_client_event_connect");
    };
    let address = address.as_string().expect("`arg` checked the tag");
    let address = CString::from(address.as_cstr());
    put_job_on_fast_events(Box::new(move || connect_and_reattach(&address)));
    // No channel until the queued connect runs; anything sent meanwhile
    // would go to the server that is going away.
    UI_CLIENT_CHANNEL_ID.set(u64::MAX);
}

/// Connects to the address `ui_client_event_connect` queued, and re-attaches.
fn connect_and_reattach(address: &CStr) {
    let is_tcp = socket_address_is_tcp(address);
    let connected = channel_connect(
        is_tcp,
        address,
        true,
        false,
        CallbackReader::none(),
        UI_CONNECT_TIMEOUT_MS,
    );
    let chan = match connected {
        Ok(chan) => chan,
        Err(err) => {
            let line = line!();
            logmsg!(
                LOGLVL_ERR,
                c"channel_connect_event",
                line,
                "Cannot connect to server {}: {}",
                msg_cstr(address),
                msg_cstr(err)
            );
            // Leave the alternate screen, and print the "Detached from"
            // hint.
            ui_client_stop(0);
            write_c_stderr(
                &[
                    &b"Cannot connect to server "[..],
                    address.to_bytes(),
                    b": ",
                    err.to_bytes(),
                    b"\n",
                ]
                .concat(),
            );
            os_exit(1);
        }
    };
    // Attached to the new server instead.
    EXIT_MSG.set(None);
    UI_CLIENT_CHANNEL_ID.set(chan);
    set_chan_addr(address);
    ui_client_reattach();
    let line = line!();
    logmsg!(
        LOGLVL_INF,
        c"channel_connect_event",
        line,
        "Connected to server {} on channel {}",
        msg_cstr(address),
        chan
    );
}

/// The copied `restart` event arguments, owned.
///
/// Deliberately not `Copy`: `RESTART_ARGS.get()` handed every caller a
/// second owner of the same `items` pointer, so the cell and the caller both
/// believed they had to free it. Owning them here makes the free this type's
/// `Drop` and the one genuine move `GlobalCell::take`.
#[derive(Debug)]
struct RestartArgs(Vec<Object>);

impl RestartArgs {
    const EMPTY: RestartArgs = RestartArgs(Vec::new());
}

impl Default for RestartArgs {
    fn default() -> Self {
        RestartArgs::EMPTY
    }
}

/// The address the restarted server will listen on, kept until the old
/// server's channel has finished closing.
static RESTART_ARGS: GlobalCell<RestartArgs> = GlobalCell::new(RestartArgs::EMPTY);
static RESTART_PENDING: GlobalCell<bool> = GlobalCell::new(false);
/// How to start a new server should this one crash
/// (`nvim__set_restart_on_crash`): the program and its argv.
static RESTART_ARGS_AFTER_CRASH: GlobalCell<RestartArgs> = GlobalCell::new(RestartArgs::EMPTY);

/// Remembers where to reconnect after `:restart`.
pub(crate) fn ui_client_event_restart(args: Array) {
    // `set` drops what the cell held, which frees the previous arguments.
    RESTART_ARGS.set(RestartArgs(args.into_vec()));
    RESTART_PENDING.set(true);
}

/// Remembers how to start a server should this one crash.
pub(crate) fn ui_client_event_set_restart_on_crash_exit(args: Array) {
    RESTART_ARGS_AFTER_CRASH.set(RestartArgs(args.into_vec()));
}

/// Connects to the restarted server, if one was announced; or, when the
/// server failed (`error_restart`) without announcing an exit status and
/// asked for it, starts a new one.
///
/// Called once the old channel is gone, which is why this is separate from
/// [`ui_client_event_restart`].
pub(crate) fn ui_client_attach_to_restarted_server(error_restart: bool) {
    let after_crash = !RESTART_PENDING.get()
        && error_restart
        && UI_CLIENT_ERROR_EXIT.get() == -1
        && RESTART_ARGS_AFTER_CRASH.with(|args| !args.0.is_empty());
    if !RESTART_PENDING.get() && !after_crash {
        return;
    }
    RESTART_PENDING.set(false);
    // The arguments move out here, so the cells have nothing left to free
    // and dropping them at the end of the scope is the only free.
    let restart_args = RESTART_ARGS.take();
    let crash_args = RESTART_ARGS_AFTER_CRASH.take();
    let mut args = if after_crash {
        crash_args
    } else {
        restart_args
    };
    let Some(first) = take_arg(&mut args.0, 0, Some(OBJECT_TYPE_STRING)) else {
        return bad_event(c"restart", c"ui_client_attach_to_restarted_server");
    };
    let first = first
        .as_string()
        .expect("`take_arg` checked the tag")
        .as_cstr();

    let chan_id = if after_crash {
        // `first` is the program; the argv follows.
        let Some(argv) = take_arg(&mut args.0, 1, Some(OBJECT_TYPE_ARRAY)) else {
            return bad_event(c"restart", c"ui_client_attach_to_restarted_server");
        };
        let argv: Vec<CString> = argv
            .into_array()
            .expect("`take_arg` checked the tag")
            .iter()
            .map(|word| {
                word.as_string()
                    .map_or_else(CString::default, |w| w.as_cstr().to_owned())
            })
            .collect();
        ui_client_start_server(first, &argv)
    } else {
        // The "restart" event: connect to the new server.
        let connected = channel_connect(
            socket_address_is_tcp(first),
            first,
            true,
            false,
            CallbackReader::none(),
            UI_CONNECT_TIMEOUT_MS,
        );
        match connected {
            Err(err) => {
                let line = line!();
                logmsg!(
                    LOGLVL_ERR,
                    c"ui_client_attach_to_restarted_server",
                    line,
                    "cannot connect to server {}: {}",
                    msg_cstr(first),
                    msg_cstr(err)
                );
                return;
            }
            Ok(chan_id) => {
                // Restore the channel properties the old server had. Before
                // attaching, so a `:detach!` in the user's config wins.
                if let Some(chan_config) = take_arg(&mut args.0, 1, Some(OBJECT_TYPE_DICT)) {
                    let mut chan_args = ArrayBuf::<2>::new();
                    chan_args.push(Object::integer(0));
                    chan_args.push(chan_config);
                    rpc_send_event(chan_id, c"nvim_chan_set", chan_args.array());
                }
                chan_id
            }
        }
    };

    // Client-side re-attach.
    UI_CLIENT_CHANNEL_ID.set(chan_id);
    // Attached to the new server instead.
    UI_CLIENT_ERROR_EXIT.set(-1);
    EXIT_MSG.set(None);
    ui_client_reattach();
    let line = line!();
    logmsg!(
        LOGLVL_INF,
        c"ui_client_attach_to_restarted_server",
        line,
        "restarted server address={} id={}",
        msg_cstr(first),
        chan_id
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_cell::editor_state_lock;
    use core::mem::ManuallyDrop;

    fn array(items: Vec<Object>) -> Object {
        Object::Array(ManuallyDrop::new(Array::from(items)))
    }

    fn dict() -> Object {
        Object::Dict(ManuallyDrop::new(ApiDict::new()))
    }

    fn string(text: &str) -> Object {
        Object::String(ManuallyDrop::new(ApiString::from_bytes(text.as_bytes())))
    }

    /// An index from the server the TUI would use as one is range-checked
    /// before it gets there. No TUI is started here, so an event that got
    /// past its check would panic in `tui_state`.
    #[test]
    fn an_index_out_of_range_is_a_bad_event() {
        let _held = editor_state_lock();
        for idx in [-1, Integer::from(SHAPE_IDX_COUNT), Integer::MAX] {
            ui_client_event_mode_change(Array::from(vec![string("n"), Object::Integer(idx)]));
        }
        let too_big = Integer::try_from(MAX_TYPENR).expect("a small table") + 1;
        for id in [-1, too_big, Integer::MIN] {
            ui_client_event_hl_attr_define(Array::from(vec![
                Object::Integer(id),
                dict(),
                dict(),
                array(vec![]),
            ]));
        }
        let modes = as_index(SHAPE_IDX_COUNT) + 1;
        for styles in [vec![], vec![Object::Integer(1)], vec![dict(); modes]] {
            ui_client_event_mode_info_set(Array::from(vec![Object::Boolean(true), array(styles)]));
        }
    }
}
