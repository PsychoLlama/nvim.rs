//! `:restart`, `:detach` and `:connect` — the commands that hand the
//! session to another process or take it back.
#![forbid(unsafe_code)]

use crate::autocmd::defs::AutoEvent;
use crate::channel::channel_job_start;
use crate::channel::channel_job_stop_wait;
use crate::channel::open::JobOptions;
use crate::eval::funcs::create_environment;
use crate::eval::typval::tv_dict_alloc;
use crate::lua::executor::nlua_call_excmd;
use crate::memory::{ThinCString, XString};
use crate::message::emsg;
use crate::message_fmt::{msg_bytes, msg_cstr};
use crate::msgpack_rpc::channel::rpc_call_with;
use crate::narrow::as_index;
use crate::os::env::ENV_STARTREASON;
use crate::os::state::GLOBALDIR;
use crate::shell::Argv;
use crate::types::TypVal;
use core::ffi::CStr;

use crate::semsg;

use crate::api::ui::{remote_ui_connect, remote_ui_restart, ui_detach_channel, ui_detach_others};
use crate::api::vimscript::nvim_command;
use crate::channel::{channel_event, with_channel};

use crate::eval::typval::{NumBuf, list_items, list_len};
use crate::eval::vars::{get_vim_var_list_handle, set_vim_var_string, vim_var_bytes};

use crate::event::socket::{socket_address_is_tcp, socket_alive};
use crate::ex_cmds2::check_changed_any;
use crate::ex_docmd::cmdmod_has;
use crate::log::{LOGLVL_INF, logmsg};
use crate::lua::executor::nlua_call_typval;
use crate::message::{E_INVRANGE, E_NOBANG, E_NOUI, msg};
use crate::os::cshim::gettext;
use crate::path::full_name_save;
use crate::path::path_is_absolute;
use crate::smsg;
use crate::startup::{EXITING, getout};
use crate::types::{BOOL_VAR_TRUE, LineNr};
use crate::ui::state::CURRENT_UI;
use crate::ui::ui_is_attached;
use crate::winlayer::Buf;
use std::ffi::CString;

use crate::msgpack_rpc::server::{server_start, server_stop};

use crate::channel::defs::CallbackReader;
use crate::strings::has_bytes;
use crate::types::{
    ApiDict, ApiString, Array, Callback, CmdModFlags, Error, ExArg, KeyValuePair, Object, Vv,
    key_value_pair,
};
use crate::ui::{ui_active, ui_flush};

/// An `Object` holding a copy of a string.
fn obj_str(s: &CStr) -> Object {
    Object::string(ApiString::from_cstr(s))
}

/// An `Object` holding a boolean.
fn obj_bool(b: bool) -> Object {
    Object::Boolean(b)
}

/// An `Array` of `items`.
fn array_of<const N: usize>(items: [Object; N]) -> Array {
    Array::from(Vec::from(items))
}

/// An `ApiDict` of `items`.
fn dict_of<const N: usize>(items: [KeyValuePair; N]) -> ApiDict {
    ApiDict::from(Vec::from(items))
}

/// A `key = value` entry for a borrowed `ApiDict`.
fn entry(key: &'static CStr, value: Object) -> KeyValuePair {
    key_value_pair {
        key: key.into(),
        value,
    }
}

/// `:restart` — save the session, then `:restart!` into a server that
/// restores it.
///
/// The session half is Lua (`vim._core.server.ex_session_restart`), which
/// writes the session and calls back into `:restart! +::: {quit} {after}`;
/// the `:::` tells [`restart_server`] that it is the second half of this
/// command, not a `:restart!` of the user's own.
pub(crate) fn ex_restart(excmd: &mut ExArg) {
    if excmd.forceit {
        restart_server(excmd);
        return;
    }
    // `+cmd` goes as the second argument, `{quit_cmd = cmd}`; the session
    // half reads the rest of the command line from `excmd` itself.
    let quit_cmd = excmd.do_ecmd_cmd.cstr(&excmd.line).unwrap_or(c"");
    let extra = tv_dict_alloc();
    let _ = extra.edit().add_str(b"quit_cmd", Some(quit_cmd));
    let extra = TypVal::dict(Some(extra));
    let _ = nlua_call_excmd(
        c"vim._core.server",
        c"ex_session_restart",
        excmd,
        Some(&extra),
    );
}

/// Tell the new server `id` to outlive this one and what to run once a UI
/// arrives, send every UI to it, and quit this server.
///
/// `Err` is a failed exchange with the new server, which the caller reports
/// before killing it. A quit that fails is reported here, while
/// `v:exitreason` still says why it was tried.
///
/// `listen_arg` is the `--listen` address this server gave up for the new
/// one, if any.
fn hand_over(
    id: u64,
    reason: &'static CStr,
    quit_cmd: Vec<u8>,
    after_cmd: &[u8],
    listen_arg: Option<&CStr>,
) -> Result<(), Error> {
    // Stop the new server exiting when this channel closes.
    let detach_opts = [entry(c"detach", obj_bool(true))];
    let detach_items = [Object::integer(0), Object::dict(dict_of(detach_opts))];
    rpc_call_with(id, c"nvim_chan_set", array_of(detach_items), None, drop)?;

    // `:restart {cmd}` runs {cmd} over there, once a UI has arrived.
    if !after_cmd.is_empty() {
        let opt_items = [
            entry(c"once", obj_bool(true)),
            entry(c"nested", obj_bool(true)),
            entry(c"command", Object::string(ApiString::from_bytes(after_cmd))),
        ];
        let autocmd_items = [obj_str(c"UIEnter"), Object::dict(dict_of(opt_items))];
        rpc_call_with(
            id,
            c"nvim_create_autocmd",
            array_of(autocmd_items),
            None,
            drop,
        )?;
    }

    // Where the UIs are to reconnect.
    let name_items = [obj_str(c"servername")];
    let servername = rpc_call_with(id, c"nvim_get_vvar", array_of(name_items), None, |r| {
        r.into_string()
    })?
    .filter(|s| !s.is_empty())
    .ok_or_else(|| {
        Error::exception(c"restart failed: could not get listen address from new server")
    })?;

    // If the new server took over the `--listen` address (TODO: not on
    // Windows, which rebinds on exit), a UI reconnects through the `addr`
    // (e.g. a tunnel) stored on its channel by `nvim_chan_set`.
    let reuse_addr = listen_arg.is_some_and(|arg| arg.to_bytes() == servername.as_bytes());
    remote_ui_restart(&servername, reuse_addr);
    ui_flush();

    set_vim_var_string(Vv::Exitreason, Some(reason.to_bytes()));

    let quit_cmd = if cmdmod_has(CmdModFlags::CONFIRM) {
        [&b"confirm "[..], &quit_cmd].concat()
    } else {
        quit_cmd
    };
    match nvim_command(ApiString::from_bytes(&quit_cmd)) {
        Err(e) => {
            emsg(e.message_or_empty());
        }
        Ok(()) if !EXITING.get() => report_quit_failed(&quit_cmd),
        Ok(()) => {}
    }
    Ok(())
}

/// E5201: the quit command ran and this server is still here.
fn report_quit_failed(quit_cmd: &[u8]) {
    let quit_cmd = msg_bytes(quit_cmd);
    semsg!("E5201: Restart failed: +cmd did not quit server: {quit_cmd}");
}

/// `:restart!` — start a second Nvim, hand every UI over to it, and quit.
///
/// The new server is started as an embedded RPC job so that this one can
/// talk to it: it has to be told not to exit when the channel closes, told
/// what to run once a UI arrives, and asked for the address to send the
/// UIs to. Only then does this server try to quit — and if it *cannot*
/// (an unsaved buffer, a `+cmd` that did not quit), the new server is
/// killed again and nothing has changed.
fn restart_server(excmd: &mut ExArg) {
    let Some(RestartPlan {
        reason,
        quit_cmd,
        after_cmd,
    }) = restart_plan(excmd)
    else {
        return;
    };
    let no_ui = ui_active() == 0;
    // A copy: the variable is held across the job start below.
    let exepath = ThinCString::from_vec(vim_var_bytes(Vv::Progpath));
    let (words, listen_arg) = restart_argv(no_ui);
    let server_stopped = listen_arg
        .as_ref()
        .is_some_and(|addr| server_stop(addr.as_cstr(), true));

    let mut on_err = blank_reader();
    // The stderr fd is inherited, so forwarding still works after this
    // server exits.
    on_err.fwd_err = true;
    // The new server's environment is this one's, plus why it started:
    // set on the job, not here, where anything else this server starts
    // would see it too.
    let env = create_environment(None, false, false, false, None);
    let _ = env.edit().add_str(ENV_STARTREASON.to_bytes(), Some(reason));
    // `v:argv` names at least the program; an empty one starts nothing, as
    // a vector with no program cannot.
    // The new server starts in this one's global directory, not in
    // whatever local one (`:lcd`, `:tcd`, `:bcd`) is in effect now: it would
    // take that for its global one. `None`, the process's own directory,
    // when no local one is in effect.
    let globaldir = GLOBALDIR.with(Clone::clone);
    let channel = (!words.is_empty())
        .then(|| {
            let options = JobOptions {
                cwd: globaldir.as_ref().map(XString::as_cstr),
                exepath: Some(exepath.as_cstr()),
                on_stdout: blank_reader(),
                on_stderr: on_err,
                on_exit: blank_callback(),
                rpc: true,
                overlapped: true,
                // The new server outlives this one.
                detach: true,
                env: Some(env),
                ..JobOptions::new(Argv::from_words(words))
            };
            channel_job_start(options).ok()
        })
        .flatten();

    if let Some(id) = channel {
        let listen = listen_arg.as_ref().map(ThinCString::as_cstr);
        let handed = hand_over(id, reason, quit_cmd, &after_cmd, listen);

        // Reached both on success — where `exiting` is set and this is
        // the last thing that runs — and on every failure.
        set_vim_var_string(Vv::Exitreason, None);
        if let Err(err) = handed {
            emsg(err.message_or_empty());
        }

        // Close the new server's stderr before killing it, or its dying
        // words land on this UI.
        let chanclose_items = [obj_str(c"chanclose(v:stderr)")];
        drop(rpc_call_with(
            id,
            c"nvim_eval",
            array_of(chanclose_items),
            None,
            drop,
        ));

        if channel_job_stop_wait(id, -1).is_some_and(|status| status < 0) {
            emsg(c"killing new nvim server failed");
        }
    } else {
        emsg(c"cannot create a channel job");
    }

    // The address was released for a server that is not going to use it.
    if server_stopped
        && let Some(addr) = &listen_arg
        && server_start(Some(addr.as_cstr())) != 0
    {
        let listen_arg = msg_cstr(addr.as_cstr());
        semsg!("couldn't resume listening on {listen_arg}");
    }
}

/// What `:restart!` was asked to do.
#[derive(Debug)]
struct RestartPlan {
    /// What the new server's `v:startreason` and this one's `v:exitreason`
    /// say: `restart` for a plain `:restart`, `restart!` otherwise.
    reason: &'static CStr,
    /// The command that quits this server.
    quit_cmd: Vec<u8>,
    /// The command the new server runs once a UI arrives; may be empty.
    after_cmd: Vec<u8>,
}

/// Read [`RestartPlan`] off `:restart!`'s arguments. `None` (with the error
/// given) for a `+:::` without its quit command.
fn restart_plan(excmd: &ExArg) -> Option<RestartPlan> {
    let given_quit_cmd = excmd.do_ecmd_cmd.cstr(&excmd.line);
    if given_quit_cmd == Some(c":::") {
        // The second half of a plain `:restart`, whose arguments come
        // pre-split from `nvim_cmd`: `+:::`, the quit command, and the
        // rest.
        let Some(&(at, len)) = excmd.line.args.get(1) else {
            report_quit_failed(b":::");
            return None;
        };
        let after_cmd = excmd
            .line
            .args
            .get(2)
            .map_or(&[][..], |&(at, _)| excmd.line.rest_of(at));
        Some(RestartPlan {
            reason: c"restart",
            quit_cmd: excmd.line.slice_at(at, len).to_vec(),
            after_cmd: after_cmd.to_vec(),
        })
    } else {
        Some(RestartPlan {
            reason: c"restart!",
            quit_cmd: given_quit_cmd.unwrap_or(c"qall").to_bytes().to_vec(),
            after_cmd: excmd.line.arg().to_vec(),
        })
    }
}

/// The new server's argument vector: this one's `v:argv`, less what would
/// make it a different session (files, `-s`/`-S` scripts) or a different
/// kind of server, with `--embed` (and `--headless` when no UI is
/// attached). Also the address after `--listen`: in use by *this* server,
/// so it has to be released before the new one can take it.
fn restart_argv(no_ui: bool) -> (Vec<ThinCString>, Option<ThinCString>) {
    let mut numbuf = NumBuf::new();
    let argv_list = get_vim_var_list_handle(Vv::Argv);

    let mut words: Vec<ThinCString> =
        Vec::with_capacity(as_index(list_len(argv_list.as_ref().map(|l| l.read()).as_deref())) + 2);
    let mut listen_arg: Option<ThinCString> = None;

    let held = argv_list.as_ref().map(|l| l.read());
    let items = list_items(held.as_deref());
    let mut at = 0;
    while at < items.len() {
        let arg = ThinCString::from_cstr(numbuf.string(&items[at].li_tv));
        let first = words.is_empty();
        // `-- [files…]` is dropped: it is almost never wanted, and
        // `:mksession` is the way to carry a session over.
        if !first && arg.as_cstr() == c"--" {
            break;
        }
        // `-S [session]` is dropped: it conflicts with `:restart`, and is
        // seldom wanted for `:restart!`. The session file is optional, so
        // the next word goes too only when it is not an option.
        if !first && arg.as_cstr() == c"-S" {
            let session_follows = items
                .get(at + 1)
                .is_some_and(|next| numbuf.string(&next.li_tv).to_bytes().first() != Some(&b'-'));
            at += if session_follows { 2 } else { 1 };
            continue;
        }
        // `-s <scriptfile>` is dropped, script file and all.
        if !first && arg.as_cstr() == c"-s" {
            if at + 1 >= items.len() {
                break;
            }
            at += 2;
            continue;
        }
        if !first
            && arg.as_cstr() == c"--listen"
            && let Some(next_li) = items.get(at + 1)
            && let text = numbuf.string(&next_li.li_tv)
            && (has_bytes(text, b":") || has_bytes(text, b"/") || has_bytes(text, b"\\"))
        {
            listen_arg = Some(ThinCString::from_cstr(text));
        }
        // `--embed`, `--headless` and `-` are replaced by exactly one
        // `--embed` (plus `--headless` when there is no UI), inserted
        // right after argv[0].
        let dropped = [c"--embed", c"--headless", c"-"].contains(&arg.as_cstr());
        if first || !dropped {
            words.push(arg);
            if first {
                words.push(ThinCString::from_cstr(c"--embed"));
                // Without `--headless`, an embedded server waits for a
                // UI to attach.
                if no_ui {
                    words.push(ThinCString::from_cstr(c"--headless"));
                }
            }
        }
        at += 1;
    }
    drop(held);
    (words, listen_arg)
}

/// A `CallbackReader` that reads nothing.
fn blank_reader() -> CallbackReader {
    CallbackReader {
        cb: blank_callback(),
        ..CallbackReader::none()
    }
}

/// A `Callback` that calls nothing.
fn blank_callback() -> Callback {
    Callback::None
}

/// `:detach` — let the current UI go, and keep running headless.
///
/// `:detach!` keeps the UI attached but marks its channel `detach`: the
/// server goes on running when that UI disconnects. `:%detach` detaches
/// every UI *but* the current one.
pub(crate) fn ex_detach(excmd: &mut ExArg) {
    let current = CURRENT_UI.get();
    if !ui_is_attached(current) {
        emsg(gettext(E_NOUI));
        return;
    }

    if excmd.forceit {
        if with_channel(current, |channel| channel.detach = true).is_some() {
            channel_event(current, AutoEvent::ChanInfo);
        }
        msg(
            gettext(c"Nvim will continue running if the UI disconnects"),
            0,
        );
        return;
    }

    if excmd.addr_count > 0 {
        // Only the whole-buffer range, `%`, means "the other UIs".
        if excmd.line1 != LineNr::ONE || excmd.line2 != Buf::current().line_count() {
            emsg(gettext(E_INVRANGE));
            return;
        }
        let detached = ui_detach_others(current);
        if detached == 0 {
            msg(gettext(c"No other UIs are attached"), 0);
        } else {
            smsg!(0, "Detached {detached} non-current UIs");
        }
        logmsg!(
            LOGLVL_INF,
            c"ex_detach",
            line!(),
            "%detach current_ui={current} detached={detached}"
        );
    } else {
        detach_ui(current);
    }
}

/// Let the UI on `chan` go without taking the server down with it: it is
/// sent "error_exit" (with the address to come back by), and its channel
/// closed.
fn detach_ui(chan: u64) {
    if let Err(err) = ui_detach_channel(chan) {
        // The UI went away already?
        emsg(err.message_or_empty());
        return;
    }
    logmsg!(
        LOGLVL_INF,
        c"ex_detach",
        line!(),
        "detach current_ui={chan}"
    );
}

/// `:connect` — attach the current UI to another server, then detach it
/// from this one, which stops when that loses nothing.
///
/// `:connect` with no address offers a menu of known servers (peers, and
/// `ssh://` hosts); `:connect ssh://{uri}` starts a remote Nvim over SSH
/// first and connects through the tunnel.
///
/// Refused (E162) when this is the last UI, it is not detachable, and
/// `:qall` would fail (a modified buffer).
pub(crate) fn ex_connect(excmd: &mut ExArg) {
    let arg = excmd.line.cstr_from(excmd.line.arg).to_owned();
    let is_tcp = socket_address_is_tcp(&arg);
    let is_ssh = arg
        .to_bytes()
        .get(..6)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case(b"ssh://"));

    // No `!` for the menu or SSH: the tunnel is this server's, and stopping
    // it would end the session.
    if excmd.forceit && (arg.is_empty() || is_ssh) {
        emsg(gettext(E_NOBANG));
        return;
    }
    let current = CURRENT_UI.get();
    if !ui_is_attached(current) {
        emsg(gettext(E_NOUI));
        return;
    }
    // The last UI, not detachable, and something would be lost: refuse.
    let detachable = with_channel(current, |channel| channel.detach);
    if ui_active() == 1 && detachable == Some(false) && check_changed_any(false, false) {
        return;
    }

    if arg.is_empty() {
        nlua_call_typval("vim._core.server", "select_connect", &[], None);
        return;
    }

    let addr: CString = if is_ssh {
        // Starts the remote Nvim; answers the local end of the tunnel.
        let ssh_args = [
            TypVal::string(Some(ThinCString::from_cstr(&arg))),
            TypVal::Number(current.cast_signed()),
        ];
        let mut tunnel = TypVal::Unknown;
        nlua_call_typval("vim.net._ssh", "connect", &ssh_args, Some(&mut tunnel));
        match &tunnel {
            TypVal::String(addr) if let Some(addr) = &**addr => addr.as_cstr().to_owned(),
            // Declined, interrupted (CTRL-C), or failed (E6101 shown).
            _ => return,
        }
    } else {
        // Relative to the current directory (not the UI's), like any other
        // file argument.
        let addr = if !is_tcp && !path_is_absolute(&arg) {
            full_name_save(&arg, true).as_cstr().to_owned()
        } else {
            arg
        };
        if let Err(why) = socket_alive(is_tcp, &addr) {
            let (addr, why) = (msg_cstr(&addr), msg_cstr(why));
            semsg!("E6102: Cannot connect to {addr}: {why}");
            return;
        }
        // remote-ssh: the UI reconnects through the tunnel it came by,
        // relinked to `addr`.
        let tunnel = with_channel(current, |channel| channel.addr.clone()).flatten();
        match tunnel {
            Some(tunnel) if !is_tcp => {
                let relink_args = [
                    TypVal::string(Some(ThinCString::from_cstr(&tunnel))),
                    TypVal::string(Some(ThinCString::from_cstr(&addr))),
                ];
                let mut relinked = TypVal::Unknown;
                nlua_call_typval("vim.net._ssh", "relink", &relink_args, Some(&mut relinked));
                match relinked {
                    TypVal::Bool(BOOL_VAR_TRUE) => tunnel.as_c_str().to_owned(),
                    TypVal::Bool(_) => addr,
                    // An error, already shown.
                    _ => return,
                }
            }
            _ => addr,
        }
    };

    let detachable = with_channel(current, |channel| channel.detach);
    let stop_server = !is_ssh && ui_active() == 1 && detachable == Some(false);

    if let Err(err) = remote_ui_connect(current, &addr) {
        emsg(err.message_or_empty());
        return;
    }
    detach_ui(current);
    // `stop_server` was decided before connecting; probing the socket and
    // relinking ran the event loop meanwhile, so ask about unsaved changes
    // again before going.
    if stop_server && !check_changed_any(false, false) {
        EXITING.set(true);
        getout(0);
    }
}
