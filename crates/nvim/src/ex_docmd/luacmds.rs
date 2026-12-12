//! The builtin Ex commands whose body is Lua: each hands its [`ExArg`] to a
//! runtime module through [`nlua_call_excmd`], which passes the command as
//! the table a Lua `:command` receives.
//!
//! `:checkhealth` (`vim.health._check`), `:terminal`, `:log`, `:lsp`,
//! `:packdel`, `:packupdate` and `:uptime` (`vim._core.ex_cmd`). `:restart`,
//! `:oldfiles`, `:marks` and `:tselect` use the same bridge from their own
//! modules.
#![forbid(unsafe_code)]

use crate::eval::typval::tv_list_alloc;
use crate::ex_cmds2::autowrite_all;
use crate::guard::Suppress;
use crate::lua::executor::nlua_call_excmd;
use crate::message::state::MSG_SCROLL;
use crate::message::{E_SHELLEMPTY, emsg};
use crate::message_fmt::msg_cstr;
use crate::option::vars::{p_rtp, p_sh};
use crate::os::cshim::gettext;
use crate::os::env::getenv_owned;
use crate::semsg;
use crate::shell::Argv;
use crate::strings::has_bytes;
use crate::types::{ExArg, TypVal};
use core::ffi::CStr;

/// The module most Lua-implemented commands live in.
const EX_CMD: &CStr = c"vim._core.ex_cmd";

/// `:checkhealth [plugins]`.
pub(crate) fn ex_checkhealth(excmd: &mut ExArg) {
    // The Lua error (E5108) is suppressed: the `$VIMRUNTIME` diagnosis below
    // is what the user needs to read.
    let quiet = Suppress::emsg();
    let ran = nlua_call_excmd(c"vim.health", c"_check", excmd, None);
    drop(quiet);
    if ran.is_ok() {
        return;
    }

    // The check failed to load at all, which almost always means the
    // runtime files are not where the editor thinks.
    match getenv_owned(c"VIMRUNTIME") {
        None => {
            emsg(gettext(c"E5009: $VIMRUNTIME is empty or unset"));
        }
        Some(vimruntime) if p_rtp(|value| has_bytes(value, vimruntime.as_cstr().to_bytes())) => {
            // Upstream's, and it reads backwards: finding $VIMRUNTIME
            // *inside* 'runtimepath' is what makes it report $VIMRUNTIME as
            // the invalid one. Left alone — it is a message, not behaviour.
            let vimruntime = msg_cstr(vimruntime.as_cstr());
            semsg!("E5009: Invalid $VIMRUNTIME: {vimruntime}");
        }
        Some(_) => {
            emsg(gettext(c"E5009: Invalid 'runtimepath'"));
        }
    }
}

/// `:terminal [cmd]`: open a terminal buffer running `cmd` through
/// `'shell'`, or `'shell'` itself.
pub(crate) fn ex_terminal(excmd: &mut ExArg) {
    let scroll_save = MSG_SCROLL.get();
    MSG_SCROLL.set(0);
    autowrite_all();
    MSG_SCROLL.set(scroll_save);

    if !excmd.line.arg().is_empty() {
        let _ = nlua_call_excmd(EX_CMD, c"ex_terminal", excmd, None);
        return;
    }
    // No command: run 'shell', tokenized here (quoting included) and passed
    // as a list so that Lua does not re-split it.
    if p_sh(CStr::is_empty) {
        emsg(gettext(E_SHELLEMPTY));
        return;
    }
    let shell = tv_list_alloc(0);
    for word in Argv::interactive_shell().words() {
        shell.edit().push_bytes(Some(word.to_bytes()));
    }
    let shell = TypVal::list(Some(shell));
    let _ = nlua_call_excmd(EX_CMD, c"ex_terminal", excmd, Some(&shell));
}

/// `:log [name]`.
pub(crate) fn ex_log(excmd: &mut ExArg) {
    let _ = nlua_call_excmd(EX_CMD, c"ex_log", excmd, None);
}

/// `:lsp {subcmd} [clients]`.
pub(crate) fn ex_lsp(excmd: &mut ExArg) {
    let _ = nlua_call_excmd(EX_CMD, c"ex_lsp", excmd, None);
}

/// `:packdel {name}`.
pub(crate) fn ex_packdel(excmd: &mut ExArg) {
    let _ = nlua_call_excmd(EX_CMD, c"ex_packdel", excmd, None);
}

/// `:packupdate [name]`.
pub(crate) fn ex_packupdate(excmd: &mut ExArg) {
    let _ = nlua_call_excmd(EX_CMD, c"ex_packupdate", excmd, None);
}

/// `:uptime`.
pub(crate) fn ex_uptime(excmd: &mut ExArg) {
    let _ = nlua_call_excmd(EX_CMD, c"ex_uptime", excmd, None);
}
