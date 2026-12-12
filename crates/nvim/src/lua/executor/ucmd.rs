//! A user command whose implementation is a Lua function.
//!
//! [`nlua_do_ucmd`] builds the command's argument table -- the builtin
//! commands' (`exarg`'s `push_eap`) with the user command's own name,
//! default count, single-argument `fargs` and `nargs` -- and calls the
//! registered `LuaRef` with it.  [`nlua_set_sctx`] is what
//! makes an error inside that function report the Lua file and line it was
//! defined at rather than the command's.

#![forbid(unsafe_code)]

use crate::types::{Failed, LineNr};
use core::ffi::c_int;
use std::ffi::CString;

use super::exarg::{push_eap, set};
use super::{nlua_error, nlua_pcall, with_active_stack, with_main_stack};
use crate::ex_getln::{cmdpreview_get_bufnr, cmdpreview_get_ns};
use crate::option::vars::p_verbose;
use crate::path::fix_fname;
use crate::runtime::{find_script_by_name, new_script_item, script_is_lua, with_script_item};
use crate::types::{ExArg, ExArgt, Handle, OptInt, ScriptCtx, ScriptId};
use crate::usercmd::LuaCommand;
use luajit::abi::lua_Integer;
use luajit::stack::At;

/// Point `current` at the Lua source position the running function was
/// defined at, so `:verbose` and an error message name the `.lua` file.
///
/// Only the *innermost Lua* frame counts: C frames and chunks that came from
/// a string rather than a file are skipped. Nothing happens below
/// `'verbose'` 1, because walking the Lua stack is not free.
pub fn nlua_set_sctx(current: &mut ScriptCtx) {
    if !script_is_lua(current.sc_sid) {
        return;
    }
    current.sc_lnum = LineNr::ZERO;
    if p_verbose() <= 0 as OptInt {
        return;
    }
    let found = with_active_stack(|stack| {
        let mut level: c_int = 1;
        loop {
            let frame = stack.frame(level)?;
            if !frame.is_c
                && let Some(path) = frame.source.strip_prefix(b"@")
            {
                return Some((path.to_vec(), frame.current_line));
            }
            level += 1;
        }
    });
    let Some(Some((source, line))) = found else {
        return;
    };

    let source = CString::new(source).expect("a chunk name holds no NUL");
    let source_path = fix_fname(&source);
    let mut sid = find_script_by_name(source_path.as_cstr());
    if sid <= 0 {
        sid = new_script_item(Some(source_path));
        with_script_item(sid, |si| si.sn_lua = true);
    }
    current.sc_sid = sid as ScriptId;
    current.sc_seq = -1;
    current.sc_lnum = LineNr::new(line);
}

/// Call a Lua-implemented user command, or its `preview` half.
///
/// The preview callback takes two extra arguments — the preview namespace
/// and buffer — and answers how much of a preview it produced (0 to 2);
/// anything else is 0. `Err` when the callback raised, which is said.
///
/// `cmd` is what the run needs of the command, copied out of its table:
/// the callback may redefine or delete the command while it runs.
pub(crate) fn nlua_do_ucmd(
    cmd: &LuaCommand,
    excmd: &ExArg,
    preview: bool,
) -> Result<c_int, Failed> {
    with_main_stack(|stack| {
        stack.push_reference(cmd.luaref);

        // The one argument is a table describing the invocation.
        stack.new_table(0, 0);
        push_eap(stack, excmd);

        stack.push_bytes(cmd.name.to_bytes());
        set(stack, c"name");

        // Without a range, the count is the command's default.
        if excmd.addr_count == 0 {
            stack
                .push_integer(lua_Integer::try_from(cmd.default_count).unwrap_or(lua_Integer::MAX));
            set(stack, c"count");
        }

        // At most one argument (`-nargs=1`/`?`): `fargs` is the whole of
        // it, or empty.
        if cmd.argt.has(ExArgt::NOSPC) {
            stack.new_table(1, 0);
            if cmd.argt.has(ExArgt::NEEDARG) || !excmd.line.arg().is_empty() {
                stack.push_bytes(excmd.line.cstr_from(excmd.line.arg).to_bytes());
                stack.raw_set_index(At::from_top(2), 1);
            }
            set(stack, c"fargs");
        }

        // `nargs` as `:command -nargs=` spells it.
        stack.push_bytes(&[nargs_char(cmd.argt)]);
        set(stack, c"nargs");

        if preview {
            stack.push_integer(cmdpreview_get_ns() as lua_Integer);
            let cmdpreview_bufnr: Handle = cmdpreview_get_bufnr();
            if cmdpreview_bufnr != Handle::NONE {
                stack.push_integer(cmdpreview_bufnr.get() as lua_Integer);
            } else {
                stack.push_nil();
            }
        }

        let (nargs_in, nresults) = if preview { (3, 1) } else { (1, 0) };
        if nlua_pcall(stack, nargs_in, nresults).is_err() {
            nlua_error(stack, c"Lua :command callback: %.*s");
            return Err(Failed);
        }

        if !preview {
            return Ok(0);
        }
        // Anything but a number from 0 to 2 is 0, and stays on the stack, as
        // upstream leaves it.
        let answer = stack
            .is_number(At::TOP)
            .then(|| narrow_preview(stack.to_integer(At::TOP)));
        match answer {
            Some(retv) if (0..=2).contains(&retv) => {
                stack.pop(1);
                Ok(retv)
            }
            _ => Ok(0),
        }
    })
}

/// A preview callback's answer as the `int` upstream cast it to.
fn narrow_preview(answer: lua_Integer) -> c_int {
    #[allow(clippy::cast_possible_truncation)]
    let narrowed = answer as c_int;
    narrowed
}

/// The `-nargs=` letter this command's argument flags mean.
fn nargs_char(argt: ExArgt) -> u8 {
    if !argt.has(ExArgt::EXTRA) {
        return b'0';
    }
    let needarg = argt.has(ExArgt::NEEDARG);
    if argt.has(ExArgt::NOSPC) {
        if argt.has(ExArgt::ARGSPACE) {
            b'_'
        } else if needarg {
            b'1'
        } else {
            b'?'
        }
    } else if needarg {
        b'+'
    } else {
        b'*'
    }
}
