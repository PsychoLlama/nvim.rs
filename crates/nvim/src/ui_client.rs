//! The editor's executable as a terminal client's host.
//!
//! The client, and the terminal it draws on, are the `nvim-tui` crate.
//! What it cannot do itself is here: reach or start a server over a
//! channel, and answer for this binary.

#![forbid(unsafe_code)]

use crate::api::keysets::KeyDict_highlight;
use crate::api::private::helpers::{api_dict_to_keydict, api_metadata};
use crate::channel::defs::CallbackReader;
use crate::channel::open::JobOptions;
use crate::channel::{channel_connect, channel_job_start, with_channel};
use crate::charset::transstr_owned;
use crate::event::socket::socket_address_is_tcp;
use crate::highlight::{HlAttrs, dict2hlattrs};
use crate::lua::executor::{LuaRetMode, nlua_exec};
use crate::memory::ThinCString;
use crate::msgpack_rpc::channel::rpc_send_event;
use crate::option::vars::{p_ttimeout, p_ttm};
use crate::os::libc::{STDERR_FILENO, STDOUT_FILENO};
use crate::os::proc::os_dup2;
use crate::profile::{time_finish, time_msg_at};
use crate::shell::Argv;
use crate::startup::{EXITING, NVIM_TESTING, STDERR_ISATTY, STDIN_ISATTY, STDOUT_ISATTY, os_exit};
use crate::types::{ApiDict, ApiString, Array, Error, Object};
use ::attrtable::MAX_ATTRS;
use core::ffi::{CStr, c_int};
use std::ffi::CString;
use tui::{Host, client};

// The client refuses what no server of this build sends.
const _: () = assert!(client::MAX_ATTR_ID == MAX_ATTRS);

/// How long to wait for the server's socket, in milliseconds: long enough
/// for a slow network (#42331).
pub(crate) const CONNECT_TIMEOUT_MS: c_int = 500;

/// Run the built-in UI on the channel the client was given. `server_addr` is
/// the server's address (`--server`), or `None` when this process started
/// the server (stdio).
pub(crate) fn run(server_addr: Option<&CStr>) -> ! {
    let host = Host {
        stdin_is_tty: STDIN_ISATTY.get(),
        stdout_is_tty: STDOUT_ISATTY.get(),
        ttimeout: p_ttimeout(),
        ttimeoutlen: p_ttm(),
        testing: NVIM_TESTING.get(),
        notify: |channel, method, args| {
            rpc_send_event(channel, method, args);
        },
        connect,
        start_server,
        exiting: || EXITING.get(),
        exit: |status| os_exit(status),
        version,
        highlight,
        termdefs,
        printable: |text| transstr_owned(text, false).to_vec(),
        startup_step: time_msg_at,
        startup_done: time_finish,
    };
    client::run(host, server_addr)
}

/// Open a channel to the server listening at `address`.
fn connect(address: &CStr) -> Result<u64, &'static CStr> {
    channel_connect(
        socket_address_is_tcp(address),
        address,
        true,
        false,
        CallbackReader::none(),
        CONNECT_TIMEOUT_MS,
    )
}

/// Start the server a client will talk to, returning its channel.
///
/// The server gets `argv` with `--embed` inserted after `argv[0]`: this
/// process's own argv at startup, so that every option the user typed
/// reaches the process that will act on it; or the argv a server asked for
/// with `nvim__set_restart_on_crash`.
pub(crate) fn start_server(exepath: &CStr, argv: &[CString]) -> Option<u64> {
    // A copy of `argv[0]`, `--embed`, then of the rest.
    let words = argv.iter().map(CString::as_c_str);
    let words = words
        .clone()
        .take(1)
        .chain([c"--embed"])
        .chain(words.skip(1))
        .map(ThinCString::from_cstr)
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
    let channel = channel_job_start(options).ok()?;
    // Security: the server may not call this process's API.
    with_channel(channel, |chan| chan.trust = false);
    if client::forwards_stdin() {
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
    Some(channel)
}

/// This binary's own `version` dict, out of its API metadata.
fn version() -> ApiDict {
    let metadata = api_metadata();
    let metadata = metadata.as_dict().expect("API metadata is a dict");
    metadata
        .get(b"version")
        .and_then(Object::as_dict)
        .expect("API metadata has a version")
        .clone()
}

/// The attributes `dict` describes, as `hl_attr_define` spells them; none
/// for a dictionary that does not.
fn highlight(dict: ApiDict, rgb: bool) -> (HlAttrs, Option<ApiString>) {
    // Every key unset, which is the state `api_dict_to_keydict` fills in
    // over -- and the only one that lets `dict2hlattrs` tell "the UI said
    // `bold = false`" from "the UI said nothing about `bold`".
    let mut keys = KeyDict_highlight::default();
    if api_dict_to_keydict(&mut keys, dict).is_err() {
        return (HlAttrs::NONE, None);
    }
    match dict2hlattrs(&keys, rgb, None, None) {
        Ok(attrs) => (attrs, keys.url.take()),
        Err(_) => (HlAttrs::NONE, None),
    }
}

/// `$NVIM_TERMDEFS` (JSON), decoded by `vim.tty`, which reports an error in
/// it.
fn termdefs() -> Option<Object> {
    let code = b"return require('vim.tty')._get_termdefs()";
    nlua_exec(code, None, Default::default(), LuaRetMode::Object).ok()
}

/// Refuses a `redraw` sent as a request rather than a notification.
///
/// Its address is also what the decoder compares against to recognise the
/// `redraw` method at all, which is why this exists rather than a null
/// entry in the dispatch table.
pub(crate) fn handle_ui_client_redraw(_channel_id: u64, _args: Array) -> Result<Object, Error> {
    Err(Error::validation(c"'redraw' cannot be sent as a request"))
}
