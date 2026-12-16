//! The connection to the server: attaching, moving to another server, and
//! leaving.

#![forbid(unsafe_code)]

use super::events::{bad_event, take_arg};
use crate::host::{self, Host, host};
use crate::lifecycle::{self, Found};
use crate::num::low_int;
use apivalue::{ApiString, Array, ArrayBuf, DictBuf, Integer, Object};
use apivalue::{OBJECT_TYPE_ARRAY, OBJECT_TYPE_DICT, OBJECT_TYPE_INTEGER, OBJECT_TYPE_STRING};
use core::ffi::{CStr, c_int};
use eventloop::Drain;
use eventloop::queue::put_job_on_fast_events;
use globalcell::GlobalCell;
use logmsg::arg::msg_cstr;
use logmsg::{LOGLVL_ERR, LOGLVL_INF, logmsg};
use std::ffi::CString;
use std::io::Write;

/// The descriptor the client hands the server as `STDIN_FD` when the user
/// piped something in: stdin has been moved there so that the terminal can
/// take slot 0.
const FORWARDED_STDIN_FD: Integer = 3;

/// The channel of a client between two servers: anything sent to it goes
/// nowhere.
const NO_SERVER: u64 = u64::MAX;

/// What the client remembers between one server and the next.
#[derive(Debug)]
struct Session {
    /// The server's channel; 0 in a process that is no client.
    channel: u64,
    attached: bool,
    /// Whether a server is yet to be handed what was piped into this
    /// process.
    forwards_stdin: bool,
    /// The exit status "error_exit" announced.
    announced_exit: Option<c_int>,
    /// What to print once the terminal is given back: how to reattach after
    /// a detach, or why the client is giving up.
    farewell: Option<CString>,
    /// The terminal as it was last described to a server.
    terminal: Option<Found>,
    /// Where `:restart`'s new server will listen, kept until the old one's
    /// channel has closed.
    restart: Option<Vec<Object>>,
    /// How to start a server should this one crash
    /// (`nvim__set_restart_on_crash`): the program and its argv.
    restart_after_crash: Vec<Object>,
}

static SESSION: GlobalCell<Session> = GlobalCell::new(Session {
    channel: 0,
    attached: false,
    forwards_stdin: false,
    announced_exit: None,
    farewell: None,
    terminal: None,
    restart: None,
    restart_after_crash: Vec::new(),
});

/// Lends the session to `f`, which does nothing but read or write it.
fn with_session<R>(f: impl FnOnce(&mut Session) -> R) -> R {
    SESSION.with_mut(f)
}

/// The channel to the server; 0 in a process that is no client.
#[inline(never)]
pub fn channel() -> u64 {
    SESSION.get_field(|session| &session.channel)
}

/// Whether this process is a client, which has no editor in it.
pub fn is_client() -> bool {
    channel() != 0
}

/// Make this process the client of the server at the other end of
/// `channel`.
pub fn set_channel(channel: u64) {
    with_session(|session| session.channel = channel);
}

/// Whether the next server started is to inherit this process's stdin, for
/// what the user piped into it.
pub fn forwards_stdin() -> bool {
    SESSION.get_field(|session| &session.forwards_stdin)
}

/// See [`forwards_stdin`]. The first attach hands it over.
pub fn set_forwards_stdin(forwards: bool) {
    with_session(|session| session.forwards_stdin = forwards);
}

/// The exit status the server said the client is to exit with.
pub fn announced_exit() -> Option<c_int> {
    SESSION.get_field(|session| &session.announced_exit)
}

/// Whether the server is drawing for this client.
pub(super) fn is_attached() -> bool {
    SESSION.get_field(|session| &session.attached)
}

/// Call API function `method` on the server.
pub(crate) fn notify(method: &'static CStr, args: Array) {
    (host().notify)(channel(), method, args);
}

/// Run the client, on the channel [`set_channel`] gave it, until the process
/// exits. `server_addr` is the address the client reached the server by, or
/// `None` when it started the server itself.
pub fn run(host: Host, server_addr: Option<&CStr>) -> ! {
    host::install(host);
    if let Some(addr) = server_addr {
        set_channel_address(addr);
    }
    lifecycle::start();
    attach(lifecycle::wait_ready());

    // The test harness waits for a line in the log before it starts
    // driving the terminal, so that it is not racing startup.
    if std::env::var_os("__NVIM_TEST_LOG").is_some_and(|value| !value.is_empty()) {
        logmsg!(LOGLVL_ERR, c"ui_client_run", line!(), "test log message");
    }
    (self::host().startup_done)();

    // Never returns: the client exits from a callback, either because
    // the server said so or because the channel closed.
    loop {
        eventloop::wait(Drain::Events, -1, || false);
    }
}

/// Tell the server the address this client reached it by, which may be a
/// tunnel to it. `:restart` sends it back, so the client reconnects through
/// it.
fn set_channel_address(addr: &CStr) {
    let mut config = DictBuf::<1>::new();
    config.insert(c"addr", Object::string(ApiString::from_cstr(addr)));
    let mut args = ArrayBuf::<2>::new();
    args.push(Object::integer(0));
    args.push(config.object());
    notify(c"nvim_chan_set", args.array());
}

/// Attach to the server as a UI on `terminal`, which is remembered for the
/// next server.
pub(crate) fn attach(terminal: Found) {
    with_session(|session| session.terminal = Some(terminal));
    reattach();
}

/// Attach with the terminal the last attach remembered.
fn reattach() {
    let host = host();
    let (terminal, stdin_fd) = with_session(|session| {
        (
            session.terminal.clone().unwrap_or_default(),
            // Only the first attach forwards it; a later one has nothing
            // left to hand over.
            core::mem::take(&mut session.forwards_stdin),
        )
    });
    let mut opts = DictBuf::<8>::new();
    opts.insert(c"rgb", Object::boolean(terminal.rgb));
    // A TUI is always on the modern protocol and always owns its own
    // palette, so it never has to be told the fallback colours.
    opts.insert(c"ext_linegrid", Object::boolean(true));
    opts.insert(c"ext_termcolors", Object::boolean(true));
    if let Some(term) = &terminal.term {
        opts.insert(c"term_name", Object::string(ApiString::from_cstr(term)));
    }
    opts.insert(
        c"term_colors",
        Object::integer(Integer::from(terminal.colors)),
    );
    opts.insert(c"stdin_tty", Object::boolean(host.stdin_is_tty));
    opts.insert(c"stdout_tty", Object::boolean(host.stdout_is_tty));
    if stdin_fd {
        opts.insert(c"stdin_fd", Object::integer(FORWARDED_STDIN_FD));
    }

    let mut args = ArrayBuf::<3>::new();
    args.push(Object::integer(Integer::from(terminal.width)));
    args.push(Object::integer(Integer::from(terminal.height)));
    args.push(opts.object());
    notify(c"nvim_ui_attach", args.array());
    with_session(|session| session.attached = true);
    (host.startup_step)(c"nvim_ui_attach");

    // Tell the server who is drawing for it, which is what
    // `nvim_get_chan_info` reports and what `:checkhealth` reads.
    let mut info = DictBuf::<3>::new();
    info.insert(c"website", Object::literal("https://neovim.io"));
    info.insert(c"license", Object::literal("Apache 2"));
    info.insert(c"pid", Object::integer(Integer::from(std::process::id())));

    let mut client = ArrayBuf::<5>::new();
    client.push(Object::literal("nvim-tui"));
    client.push(Object::dict((host.version)()));
    client.push(Object::literal("ui"));
    // A UI exposes no methods of its own.
    client.push(Object::array(Array::new()));
    client.push(info.object());
    notify(c"nvim_set_client_info", client.array());
    (host.startup_step)(c"nvim_set_client_info");
}

/// Detach from the server without stopping this process.
pub(crate) fn detach() {
    notify(c"nvim_ui_detach", Array::new());
    with_session(|session| session.attached = false);
}

/// Report a new terminal size to the server, and remember it for the next
/// one.
pub(crate) fn set_size(width: c_int, height: c_int) {
    let attached = with_session(|session| {
        if let Some(terminal) = &mut session.terminal {
            (terminal.width, terminal.height) = (width, height);
        }
        session.attached
    });
    if attached {
        let mut args = ArrayBuf::<2>::new();
        args.push(Object::integer(Integer::from(width)));
        args.push(Object::integer(Integer::from(height)));
        notify(c"nvim_ui_try_resize", args.array());
    }
}

/// Give the terminal back, on the way out, and print the farewell if there
/// is one ("Detached from", a fatal error).
///
/// `status` is the server's exit code, or 0. Answers the exit code: `status`
/// when nonzero, else the one the server announced.
pub fn stop(status: c_int) -> c_int {
    let announced = with_session(|session| {
        session.attached = false;
        session.announced_exit.unwrap_or(0)
    });
    if lifecycle::is_running() {
        // A nonzero status the server did not announce (as `:1cquit` would)
        // is likely a server crash: stay on the alternate screen, so that
        // what it printed there stays visible. #21608
        lifecycle::stop(status != 0 && status != announced);
    }
    if let Some(farewell) = with_session(|session| session.farewell.take()) {
        print_error(&[farewell.to_bytes()]);
    }
    if status != 0 { status } else { announced }
}

/// One line on stderr, which may be gone.
fn print_error(parts: &[&[u8]]) {
    let mut line = parts.concat();
    line.push(b'\n');
    let _ = std::io::stderr().write_all(&line);
}

/// Have the client exit with `status`, saying `why`.
pub fn stop_with_error(status: c_int, why: &[u8]) {
    let farewell = CString::new(why).unwrap_or_default();
    with_session(|session| {
        session.announced_exit = Some(status);
        session.farewell = Some(farewell);
    });
}

/// The server asked for an exit status; the client exits when the channel
/// closes. An address with it is where the client may reattach, which is
/// what it will say on the way out.
pub(super) fn error_exit(mut args: Array) {
    let Some(status) = take_arg(&mut args, 0, Some(OBJECT_TYPE_INTEGER)) else {
        return bad_event(c"error_exit", c"error_exit");
    };
    let status = status.as_integer().expect("`take_arg` checked the tag");
    let addr = take_arg(&mut args, 1, Some(OBJECT_TYPE_STRING));
    let addr = addr
        .as_ref()
        .and_then(Object::as_string)
        .filter(|a| !a.is_empty());
    let farewell = addr.map(|addr| {
        let msg = [
            &b"Detached from: "[..],
            addr.as_bytes(),
            b"\nTo reattach run :connect or nvim +\"connect <address>\"",
        ]
        .concat();
        CString::new(msg).unwrap_or_default()
    });
    with_session(|session| {
        session.announced_exit = Some(low_int(status)).filter(|&status| status >= 0);
        session.farewell = farewell;
    });
}

/// Move this client to the server listening at the given address.
///
/// The connect is queued rather than done here because this runs from
/// inside the decode of the old server's stream.
pub(super) fn connect(mut args: Array) {
    let Some(address) = take_arg(&mut args, 0, Some(OBJECT_TYPE_STRING)) else {
        return bad_event(c"connect", c"connect");
    };
    let address = address.as_string().expect("`take_arg` checked the tag");
    let address = CString::from(address.as_cstr());
    put_job_on_fast_events(Box::new(move || connect_and_reattach(&address)));
    // Anything sent before the queued connect runs would go to the server
    // that is going away.
    set_channel(NO_SERVER);
}

/// Connect to the address [`connect`] queued, and reattach.
fn connect_and_reattach(address: &CStr) {
    let channel = match (host().connect)(address) {
        Ok(channel) => channel,
        Err(err) => {
            logmsg!(
                LOGLVL_ERR,
                c"connect_and_reattach",
                line!(),
                "Cannot connect to server {}: {}",
                msg_cstr(address),
                msg_cstr(err)
            );
            // Leave the alternate screen, and print the "Detached from"
            // hint.
            stop(0);
            print_error(&[
                b"Cannot connect to server ",
                address.to_bytes(),
                b": ",
                err.to_bytes(),
            ]);
            (host().exit)(1);
        }
    };
    with_session(|session| {
        // Attached to the new server instead.
        session.farewell = None;
        session.channel = channel;
    });
    set_channel_address(address);
    reattach();
    logmsg!(
        LOGLVL_INF,
        c"connect_and_reattach",
        line!(),
        "Connected to server {} on channel {}",
        msg_cstr(address),
        channel
    );
}

/// Remember where to reconnect after `:restart`.
pub(super) fn restart(args: Array) {
    with_session(|session| session.restart = Some(args.into_vec()));
}

/// Remember how to start a server should this one crash.
pub(super) fn set_restart_on_crash_exit(args: Array) {
    with_session(|session| session.restart_after_crash = args.into_vec());
}

/// The old channel is gone: attach to the restarted server, if one was
/// announced. Or, when the server failed (`crashed`) without announcing an
/// exit status and asked for it, start a new one.
pub fn reattach_to_restarted_server(crashed: bool) {
    let next = with_session(|session| {
        let restart = session.restart.take();
        let after_crash = restart.is_none()
            && crashed
            && session.announced_exit.is_none()
            && !session.restart_after_crash.is_empty();
        if restart.is_none() && !after_crash {
            return None;
        }
        // Whichever is used, the other was the old server's too.
        let crash_args = core::mem::take(&mut session.restart_after_crash);
        Some((restart.unwrap_or(crash_args), after_crash))
    });
    let Some((mut args, after_crash)) = next else {
        return;
    };
    let caller = c"reattach_to_restarted_server";
    let Some(first) = take_arg(&mut args, 0, Some(OBJECT_TYPE_STRING)) else {
        return bad_event(c"restart", caller);
    };
    let first = first
        .as_string()
        .expect("`take_arg` checked the tag")
        .as_cstr();

    let channel = if after_crash {
        // `first` is the program; the argv follows.
        let Some(argv) = take_arg(&mut args, 1, Some(OBJECT_TYPE_ARRAY)) else {
            return bad_event(c"restart", caller);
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
        // With none to attach to, the client follows the old one out.
        let Some(channel) = (host().start_server)(first, &argv) else {
            return;
        };
        channel
    } else {
        // The "restart" event: connect to the new server.
        match (host().connect)(first) {
            Err(err) => {
                logmsg!(
                    LOGLVL_ERR,
                    caller,
                    line!(),
                    "cannot connect to server {}: {}",
                    msg_cstr(first),
                    msg_cstr(err)
                );
                return;
            }
            Ok(channel) => {
                // Restore the channel properties the old server had. Before
                // attaching, so a `:detach!` in the user's config wins.
                if let Some(config) = take_arg(&mut args, 1, Some(OBJECT_TYPE_DICT)) {
                    let mut chan_args = ArrayBuf::<2>::new();
                    chan_args.push(Object::integer(0));
                    chan_args.push(config);
                    (host().notify)(channel, c"nvim_chan_set", chan_args.array());
                }
                channel
            }
        }
    };

    with_session(|session| {
        session.channel = channel;
        // Attached to the new server instead.
        session.announced_exit = None;
        session.farewell = None;
    });
    reattach();
    logmsg!(
        LOGLVL_INF,
        caller,
        line!(),
        "restarted server address={} id={}",
        msg_cstr(first),
        channel
    );
}
