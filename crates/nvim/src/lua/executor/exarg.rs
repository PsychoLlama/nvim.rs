//! Ex commands implemented in Lua: the command's [`ExArg`] (and the
//! modifiers it runs under) as the Lua table a handler receives.
//!
//! [`push_eap`] builds the table -- `name`, `args`, `fargs`, `bang`,
//! `line1`/`line2`, `range`, `count`, `reg`, `mods` and the parsed `smods`
//! -- shaped as `vim.api.keyset.create_user_command.command_args`, so a
//! builtin command handed to Lua and a Lua `:command` see the same thing.
//! [`nlua_call_excmd`] calls `require(module)[func]` with it for a builtin
//! command; `nlua_do_ucmd` starts from it for a user command.
//! [`nlua_call_typval`] is the plain call of a module function with
//! Vimscript values, for the Lua halves that take no command.

#![forbid(unsafe_code)]

use crate::cstr::until_nul;
use crate::window::SplitFlags;
use core::ffi::{CStr, c_int};
use std::ffi::CString;

use super::{nlua_error, nlua_pcall, nlua_typval_exec, with_main_stack};
use crate::ex_docmd::builtin_command_cstr;
use crate::ex_docmd::state::CMDMOD;
use crate::lua::converter::push_typval;
use crate::message::emsg;
use crate::types::{CmdIdx, CmdMod, CmdModFlags, ExArg, Failed, TypVal};
use crate::usercmd::{uc_mods, uc_split_args_iter};
use luajit::abi::lua_Integer;
use luajit::stack::{At, Stack};

/// The `smods` flags that are just a bit and a name, in upstream's order.
const MOD_FLAGS: [(CmdModFlags, &CStr); 14] = [
    (CmdModFlags::SILENT, c"silent"),
    (CmdModFlags::ERRSILENT, c"emsg_silent"),
    (CmdModFlags::UNSILENT, c"unsilent"),
    (CmdModFlags::SANDBOX, c"sandbox"),
    (CmdModFlags::NOAUTOCMD, c"noautocmd"),
    (CmdModFlags::BROWSE, c"browse"),
    (CmdModFlags::CONFIRM, c"confirm"),
    (CmdModFlags::HIDE, c"hide"),
    (CmdModFlags::KEEPALT, c"keepalt"),
    (CmdModFlags::KEEPJUMPS, c"keepjumps"),
    (CmdModFlags::KEEPMARKS, c"keepmarks"),
    (CmdModFlags::KEEPPATTERNS, c"keeppatterns"),
    (CmdModFlags::LOCKMARKS, c"lockmarks"),
    (CmdModFlags::NOSWAPFILE, c"noswapfile"),
];

/// `n` as a Lua integer, which is pointer-sized: wider than `int` on every
/// target the editor builds for.
fn lua_int(n: c_int) -> lua_Integer {
    lua_Integer::try_from(n).expect("a Lua integer holds an int")
}

/// Store the value on top under `name` in the table below it.
pub(super) fn set(stack: &mut Stack, name: &CStr) {
    stack.set_field(At::from_top(2), name);
}

/// Push `cmod` as a table: the Lua type `vim.api.keyset.cmd_mods_ret`
/// (`nvim_parse_cmd().mods`), upstream's `nlua_push_cmdmod`.
fn push_cmdmod(stack: &mut Stack, cmod: &CmdMod) {
    stack.new_table(0, 0);
    stack.push_integer(lua_int(cmod.cmod_tab - 1));
    set(stack, c"tab");
    stack.push_integer(lua_int(cmod.cmod_verbose - 1));
    set(stack, c"verbose");

    let split = cmod.cmod_split;
    let has = |flag: SplitFlags| split.has(flag);
    let split_name: &[u8] = if has(SplitFlags::ABOVE) {
        b"aboveleft"
    } else if has(SplitFlags::BELOW) {
        b"belowright"
    } else if has(SplitFlags::TOP) {
        b"topleft"
    } else if has(SplitFlags::BOT) {
        b"botright"
    } else {
        b""
    };
    stack.push_bytes(split_name);
    set(stack, c"split");
    stack.push_boolean(has(SplitFlags::VERT));
    set(stack, c"vertical");
    stack.push_boolean(has(SplitFlags::HOR));
    set(stack, c"horizontal");
    for (flag, name) in MOD_FLAGS {
        stack.push_boolean(cmod.cmod_flags.has(flag));
        set(stack, name);
    }

    // `:filter[!] /pattern/`, shaped like `nvim_parse_cmd().mods.filter`.
    stack.new_table(0, 0);
    let pattern = cmod
        .cmod_filter
        .as_ref()
        .map(|filter| filter.pat.to_bytes());
    stack.push_bytes(pattern.unwrap_or_default());
    set(stack, c"pattern");
    stack.push_boolean(cmod.cmod_filter_force);
    set(stack, c"force");
    set(stack, c"filter");
}

/// Fill the table on top of the stack with the fields every Lua-implemented
/// command receives, from `excmd` and the modifiers it runs under:
/// upstream's `nlua_push_eap`.
///
/// `name` is the canonical name of a builtin command; a user command's
/// caller sets its own. `fargs` is the pre-split argument list when the
/// parser made one (`nvim_cmd`), else the argument split on unescaped white
/// space; a user command taking at most one argument overrides it.
pub(super) fn push_eap(stack: &mut Stack, excmd: &ExArg) {
    if excmd.cmdidx != CmdIdx::USER
        && excmd.cmdidx != CmdIdx::USER_BUF
        && excmd.cmdidx.code() < CmdIdx::SIZE.code()
    {
        stack.push_bytes(builtin_command_cstr(excmd.cmdidx).to_bytes());
        set(stack, c"name");
    }

    // The modifiers as text (`:vert silent`), as `nvim_parse_cmd().mods`
    // spells them: for forwarding the command verbatim. Read out of the
    // global before anything runs.
    let mods = CMDMOD.with(|cmod| uc_mods(cmod, false));
    stack.push_bytes(&mods);
    set(stack, c"mods");
    // The same modifiers, parsed.
    CMDMOD.with(|cmod| push_cmdmod(stack, cmod));
    set(stack, c"smods");

    let arg = excmd.line.cstr_from(excmd.line.arg).to_bytes();
    stack.push_bytes(arg);
    set(stack, c"args");
    stack.push_boolean(excmd.forceit);
    set(stack, c"bang");
    let (first, last) = excmd.range_numbers();
    stack.push_integer(lua_int(first));
    set(stack, c"line1");
    stack.push_integer(lua_int(last));
    set(stack, c"line2");
    stack.push_integer(lua_int(excmd.addr_count));
    set(stack, c"range");
    stack.push_integer(lua_int(last));
    set(stack, c"count");

    // The register as a one-letter string; none is the empty string.
    let reg = [excmd.regname.byte()];
    stack.push_bytes(until_nul(&reg));
    set(stack, c"reg");

    stack.new_table(0, 0);
    if excmd.line.args.is_empty() {
        // Not pre-split (`:command` rather than `nvim_cmd`): split here,
        // honouring backslash escapes.
        let mut end = 0;
        let mut i: c_int = 1;
        let mut word = Vec::with_capacity(arg.len());
        let mut done = arg.is_empty();
        while !done {
            done = uc_split_args_iter(arg, &mut end, &mut word);
            if !word.is_empty() {
                stack.push_bytes(&word);
                stack.raw_set_index(At::from_top(2), i);
                i += 1;
            }
        }
    } else {
        for (i, &(at, len)) in (1..).zip(excmd.line.args.iter()) {
            stack.push_bytes(&excmd.line.tail(at)[..len]);
            stack.raw_set_index(At::from_top(2), i);
        }
    }
    set(stack, c"fargs");
}

/// Run a builtin Ex command implemented in Lua: `require(module)[func]`
/// called with `excmd` as [`push_eap`]'s table and `extra`, when given, as
/// a second argument. Upstream's `nlua_call_excmd`.
///
/// `Err` once the failure has been reported: a module that does not load
/// is a Lua error (`E5108`), an error the handler raises is the command's
/// own, reported as it reads.
pub(crate) fn nlua_call_excmd(
    module: &CStr,
    func: &CStr,
    excmd: &ExArg,
    extra: Option<&TypVal>,
) -> Result<(), Failed> {
    with_main_stack(|stack| {
        stack.get_global(c"require");
        stack.push_bytes(module.to_bytes());
        if stack.pcall(1, 1, None).is_err() {
            nlua_error(stack, c"E5108: %.*s");
            return Err(Failed);
        }
        stack.get_field(At::TOP, func);
        stack.remove(At::from_top(2));

        stack.new_table(0, 0);
        push_eap(stack, excmd);

        let mut nargs = 1;
        if let Some(extra) = extra {
            // As upstream, a value Lua has no image for is pushed as nil.
            if push_typval(stack, extra, false).is_err() {
                stack.push_nil();
            }
            nargs = 2;
        }

        if nlua_pcall(stack, nargs, 0).is_err() {
            // Not E5108: this is the command failing, not Lua.
            let text = stack
                .to_bytes(At::TOP)
                .map(|text| until_nul(text).to_vec())
                .unwrap_or_default();
            stack.pop(1);
            let text = CString::new(text).expect("cut at the first NUL");
            emsg(&text);
            return Err(Failed);
        }
        Ok(())
    })
}

/// Call `require(module)[func]` with `args`, its first answer converted
/// into `rettv` when one is wanted: upstream's `nlua_call_typval`. A
/// failure is reported as a Lua error (`E5108`).
pub(crate) fn nlua_call_typval(
    module: &str,
    func: &str,
    args: &[TypVal],
    rettv: Option<&mut TypVal>,
) {
    let chunk = format!("return require('{module}').{func}(...)");
    let name = CString::new(module).expect("a module name holds no NUL");
    nlua_typval_exec(chunk.as_bytes(), &name, args, false, rettv);
}
