//! Per-context match generators for the contexts with no module of their own.
//!
//! [`expand_other`] is the table of `(context, generator)` pairs that
//! [`super::fromcontext::expand_from_context`] dispatches through, plus the
//! generators small enough to live next to it — `:breakadd`, `:scriptnames`,
//! `:retab`, `:messages`, `:mapclear`, `:filetype`, `:checkhealth` and the
//! LSP list.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use super::*;
use crate::arglist::get_arglist_name;
use crate::autocmd::{expand_get_augroup_name, expand_get_event_name};
use crate::cmdexpand::defs::{BackslashEscape, Candidate, CompleteListItemGetter, ExpandContext};
use crate::cmdhist::get_history_arg;
use crate::eval::funcs::{get_expr_name, get_function_name};
use crate::eval::userfunc::get_user_func_name;
use crate::eval::vars::get_user_var_name;
use crate::ex_docmd::{expand_findfunc_matches, get_command_name};
use crate::ex_getln::get_cmdline_last_prompt_id;
use crate::highlight_group::get_highlight_name;
use crate::lua::executor::LuaRetMode;
use crate::lua::executor::nlua_exec_cstr;
use crate::menu::{get_menu_name, get_menu_names};
use crate::os::env::get_env_name;
use crate::os::lang::{get_lang_arg, get_locales};
use crate::os::users::get_users;
use crate::path::{ExpandFlags, expand_wildcards_eval};
use crate::profile::get_profile_name;
use crate::regexp::RegMatch;
use crate::runtime::{script_display_name, script_id_valid};
use crate::sign::get_sign_name;
use crate::syntax::{EXPAND_BUF_LEN, get_syntax_name, get_syntime_arg};
use crate::types::{ApiString, Array, ArrayBuf, Object};
use crate::usercmd::{
    get_user_cmd_addr_type, get_user_cmd_complete, get_user_cmd_flags, get_user_cmd_nargs,
    get_user_commands,
};
use core::ffi::{CStr, c_int, c_uint};
use std::ffi::CString;

/// A context that wants directories and not plain files.
const fn dirs_only(flags: ExpandFlags) -> ExpandFlags {
    flags.without(ExpandFlags::FILE).or(ExpandFlags::DIR)
}

/// Expand a file or directory pattern.
///
/// For `":set path="` and `":set tags="` the escaped spaces have to be
/// un-escaped first, which is what [`Expand::backslash`] records — on a
/// copy, because the caller still owns `pat`.
pub(crate) fn expand_files_and_dirs(
    expand: &mut Expand,
    pat: &CStr,
    flags: ExpandFlags,
    options: WildOpts,
) -> Option<Vec<XString>> {
    let mut flags = flags;
    let unescaped;
    let pat = if expand.backslash == BackslashEscape::NONE {
        pat
    } else {
        // Halve the backslashes of an escaped space (or comma).
        let mut text = pat.to_bytes().to_vec();
        let mut p = 0;
        while p < text.len() {
            if text[p] == b'\\' {
                let after = |n: usize| text.get(p + n).copied().unwrap_or(0);
                // How many bytes of escaping to drop, if any.  Each arm
                // is a distinct `backslash` mode; upstream's
                // BACKSLASH_IN_FILENAME arm of the comma case is not
                // compiled on any platform this port builds for.
                let drop = if expand.backslash.has(BackslashEscape::THREE)
                    && after(1) == b'\\'
                    && after(2) == b'\\'
                    && after(3) == b' '
                {
                    3
                } else if expand.backslash.has(BackslashEscape::ONE) && after(1) == b' ' {
                    1
                } else if expand.backslash.has(BackslashEscape::COMMA)
                    && after(1) == b'\\'
                    && after(2) == b','
                {
                    2
                } else {
                    0
                };
                text.drain(p..p + drop);
            }
            p += 1;
        }
        unescaped = CString::new(text).expect("a pattern holds no NUL");
        unescaped.as_c_str()
    };

    if expand.context == ExpandContext::Findfunc {
        return expand_findfunc_matches(pat).map(|list| expand.keep_extras(list));
    }
    flags = match expand.context {
        ExpandContext::Files => flags | ExpandFlags::FILE,
        ExpandContext::FilesInPath => flags | ExpandFlags::FILE | ExpandFlags::PATH,
        ExpandContext::DirsInCdpath => dirs_only(flags) | ExpandFlags::CDPATH,
        _ => dirs_only(flags),
    };
    if options.has(WildOpts::ICASE) {
        flags |= ExpandFlags::ICASE;
    }
    // Expand wildcards, supporting %:h and the like.
    expand_wildcards_eval(pat, flags).ok()
}

/// Answer `list[idx]`, or `None` when `idx` is out of range.
///
/// Every generator below is called with rising indices until it answers
/// `None`, so "past the end" is how the loop terminates.
fn nth_option(list: &[&'static CStr], idx: usize) -> Option<Candidate> {
    list.get(idx).map(|&text| Candidate::Borrowed(text))
}

/// The possible arguments of the `":filetype {plugin,indent}"` command.
///
/// Which of them apply depends on how much of the command has been typed,
/// which `set_context_in_filetype_cmd` recorded in `FILETYPE_EXPAND_WHAT`.
pub(crate) fn get_filetypecmd_arg(_expand: &Expand, idx: usize) -> Option<Candidate> {
    nth_option(
        match FILETYPE_EXPAND_WHAT.get() {
            FiletypeWhat::All => &[c"detect", c"indent", c"plugin", c"on", c"off"],
            FiletypeWhat::Plugin => &[c"plugin", c"on", c"off"],
            FiletypeWhat::Indent => &[c"indent", c"on", c"off"],
            FiletypeWhat::OnOff => &[c"on", c"off"],
        },
        idx,
    )
}

/// The possible arguments of `":breakadd"`, `":breakdel"` and `":profdel"`.
///
/// The three share the tail of one list: `:breakadd` takes all four,
/// `:breakdel` everything but "expr", and `:profdel` only the two that name
/// something already being profiled.
pub(crate) fn get_breakadd_arg(_expand: &Expand, idx: usize) -> Option<Candidate> {
    const OPTS: [&CStr; 4] = [c"expr", c"file", c"func", c"here"];
    nth_option(
        match BREAKPT_EXPAND_WHAT.get() {
            BreakptWhat::Add => &OPTS,
            BreakptWhat::Del => &OPTS[1..4],
            BreakptWhat::ProfDel => &OPTS[1..3],
        },
        idx,
    )
}

/// The sourced scripts, for `":scriptnames"`, with the home directory as
/// `~`. Upstream answers the shared `NameBuff`.
pub(crate) fn get_scriptnames_arg(_expand: &Expand, idx: usize) -> Option<Candidate> {
    let sid = c_int::try_from(idx).ok()? + 1;
    if !script_id_valid(sid) {
        return None;
    }
    let name = script_display_name(sid, EXPAND_BUF_LEN as usize).unwrap_or_default();
    Some(Candidate::Owned(name.as_cstr().to_owned()))
}

/// The possible arguments of the `":retab {-indentonly}"` option.
pub(crate) fn get_retab_arg(_expand: &Expand, idx: usize) -> Option<Candidate> {
    nth_option(&[c"-indentonly"], idx)
}

/// The possible arguments of the `":messages {clear}"` command.
pub(crate) fn get_messages_arg(_expand: &Expand, idx: usize) -> Option<Candidate> {
    nth_option(&[c"clear"], idx)
}

/// The possible arguments of the `":mapclear"` command.
pub(crate) fn get_mapclear_arg(_expand: &Expand, idx: usize) -> Option<Candidate> {
    nth_option(&[c"<buffer>"], idx)
}

/// The `idx`th entry of a cached Lua answer, when it is a string.
///
/// Both Lua-backed generators cache one [`Object`] across the whole
/// completion and index into it per call; this is the indexing half. An
/// entry that is not a string ends the list, as upstream's NULL did.
fn nth_lua_string(names: &GlobalCell<Object>, idx: usize) -> Option<Candidate> {
    names.with(|names| {
        let name = names.as_array()?.get(idx)?.as_string()?;
        Some(Candidate::Owned(name.as_cstr().to_owned()))
    })
}

/// Replace the cached answer with a fresh one, dropping the old.
fn cache_lua_answer(names: &GlobalCell<Object>, script: &'static CStr, args: Array) {
    // A failed lookup caches nil, as it did when the error was dropped.
    let res = nlua_exec_cstr(script, args, LuaRetMode::Object).unwrap_or(Object::Nil);
    // The swap happens inside the borrow and the old answer is released
    // outside it: it must not be reachable through the cell while it is
    // being freed.
    drop(names.with_mut(|slot| core::mem::replace(slot, res)));
}

/// Completion for `:checkhealth`: the available healthcheck names.
///
/// Asked of Lua once per command line — `get_cmdline_last_prompt_id` changes
/// when a new one is opened — and cached for the rest of it.
pub(crate) fn get_healthcheck_names(_expand: &Expand, idx: usize) -> Option<Candidate> {
    static NAMES: GlobalCell<Object> = GlobalCell::new(Object::Nil);
    static LAST_GEN: GlobalCell<c_uint> = GlobalCell::new(0);
    if LAST_GEN.get() != get_cmdline_last_prompt_id() || LAST_GEN.get() == 0 {
        cache_lua_answer(&NAMES, c"return vim.health._complete()", Array::new());
        LAST_GEN.set(get_cmdline_last_prompt_id());
    }
    nth_lua_string(&NAMES, idx)
}

/// Completion of a command's argument by Lua: `script` called with the
/// text being completed and the whole command line, answering a list of
/// names. Upstream's `get_arg1_from_lua`.
///
/// The answer depends on the whole command line, so it is cached for as
/// long as the line and the prompt stay the same; one cache serves every
/// command, as the line names the command.
fn get_arg1_from_lua(script: &'static CStr, expand: &Expand, idx: usize) -> Option<Candidate> {
    static NAMES: GlobalCell<Object> = GlobalCell::new(Object::Nil);
    static LAST_XP_LINE: GlobalCell<Option<XString>> = GlobalCell::new(None);
    static LAST_GEN: GlobalCell<c_uint> = GlobalCell::new(0);
    let line = expand.line_cstr();
    if LAST_XP_LINE.with(|last| last.as_ref().is_none_or(|last| last.as_cstr() != line))
        || LAST_GEN.get() != get_cmdline_last_prompt_id()
    {
        LAST_XP_LINE.set(Some(XString::from_cstr(line)));
        let mut args = ArrayBuf::<2>::new();
        args.push(Object::string(ApiString::from_bytes(expand.pattern_text())));
        args.push(Object::string(ApiString::from_bytes(line.to_bytes())));
        cache_lua_answer(&NAMES, script, args.array());
        LAST_GEN.set(get_cmdline_last_prompt_id());
    }
    nth_lua_string(&NAMES, idx)
}

/// Completion for `:marks`.
pub(crate) fn get_marks_arg(expand: &Expand, idx: usize) -> Option<Candidate> {
    get_arg1_from_lua(
        c"return require'vim._core.marks'.complete_marks(...)",
        expand,
        idx,
    )
}

/// Completion for `:log`.
pub(crate) fn get_log_arg(expand: &Expand, idx: usize) -> Option<Candidate> {
    get_arg1_from_lua(
        c"return require'vim._core.ex_cmd'.complete_log(...)",
        expand,
        idx,
    )
}

/// Completion for `:lsp`.
pub(crate) fn get_lsp_arg(expand: &Expand, idx: usize) -> Option<Candidate> {
    get_arg1_from_lua(
        c"return require'vim._core.ex_cmd'.complete_lsp(...)",
        expand,
        idx,
    )
}

/// Completion for `:packdel`.
pub(crate) fn get_packdel_arg(expand: &Expand, idx: usize) -> Option<Candidate> {
    get_arg1_from_lua(
        c"return require'vim._core.ex_cmd'.complete_packdel(...)",
        expand,
        idx,
    )
}

/// Completion for `:connect`.
pub(crate) fn get_connect_arg(expand: &Expand, idx: usize) -> Option<Candidate> {
    get_arg1_from_lua(
        c"return require'vim._core.server'.complete_connect(...)",
        expand,
        idx,
    )
}

/// Completion for `:packupdate`.
pub(crate) fn get_packupdate_arg(expand: &Expand, idx: usize) -> Option<Candidate> {
    get_arg1_from_lua(
        c"return require'vim._core.ex_cmd'.complete_packupdate(...)",
        expand,
        idx,
    )
}

/// `(context, generator, match case-insensitively, escape the matches)`.
///
/// The contexts whose matches come from walking a list one item at a time.
/// Everything else has a generator of its own in
/// [`super::fromcontext::expand_from_context`].
const GENERATORS: [(ExpandContext, CompleteListItemGetter, bool, bool); 38] = [
    (ExpandContext::Commands, get_command_name, false, true),
    (ExpandContext::FiletypeCmd, get_filetypecmd_arg, true, true),
    (ExpandContext::Mapclear, get_mapclear_arg, true, true),
    (ExpandContext::Messages, get_messages_arg, true, true),
    (ExpandContext::History, get_history_arg, true, true),
    (ExpandContext::UserCommands, get_user_commands, false, true),
    (
        ExpandContext::UserAddrType,
        get_user_cmd_addr_type,
        false,
        true,
    ),
    (ExpandContext::UserCmdFlags, get_user_cmd_flags, false, true),
    (ExpandContext::UserNargs, get_user_cmd_nargs, false, true),
    (
        ExpandContext::UserComplete,
        get_user_cmd_complete,
        false,
        true,
    ),
    (ExpandContext::UserVars, get_user_var_name, false, true),
    (ExpandContext::Functions, get_function_name, false, true),
    (ExpandContext::UserFunc, get_user_func_name, false, true),
    (ExpandContext::Expression, get_expr_name, false, true),
    (ExpandContext::Menus, get_menu_name, false, true),
    (ExpandContext::Menunames, get_menu_names, false, true),
    (ExpandContext::Syntax, get_syntax_name, true, true),
    (ExpandContext::Syntime, get_syntime_arg, true, true),
    (ExpandContext::Highlight, get_highlight_name, true, false),
    (ExpandContext::Events, expand_get_event_name, true, false),
    (ExpandContext::Augroup, expand_get_augroup_name, true, false),
    (ExpandContext::Sign, get_sign_name, true, true),
    (ExpandContext::Profile, get_profile_name, true, true),
    (ExpandContext::Language, get_lang_arg, true, false),
    (ExpandContext::Locales, get_locales, true, false),
    (ExpandContext::EnvVars, get_env_name, true, true),
    (ExpandContext::User, get_users, true, false),
    (ExpandContext::Arglist, get_arglist_name, true, false),
    (ExpandContext::Breakpoint, get_breakadd_arg, true, true),
    (ExpandContext::Scriptnames, get_scriptnames_arg, true, false),
    (ExpandContext::Retab, get_retab_arg, true, true),
    (
        ExpandContext::Checkhealth,
        get_healthcheck_names,
        true,
        false,
    ),
    (ExpandContext::Marks, get_marks_arg, true, false),
    (ExpandContext::Log, get_log_arg, true, false),
    (ExpandContext::Lsp, get_lsp_arg, true, false),
    (ExpandContext::Packdel, get_packdel_arg, true, false),
    (ExpandContext::Packupdate, get_packupdate_arg, true, false),
    (ExpandContext::Connect, get_connect_arg, true, false),
];

/// Do the expansion based on `expand.context` and `rmp`.
///
/// Answers `Err` for a context that is not in the table, which is how
/// [`super::fromcontext::expand_from_context`] reports "nothing to complete".
pub(crate) fn expand_other(
    pat: &CStr,
    expand: &Expand,
    rmp: &mut RegMatch,
) -> Option<Vec<XString>> {
    // Find the context in the table and call expand_generic() with the
    // right function to do the expansion.
    let &(_, func, ic, escaped) = GENERATORS
        .iter()
        .find(|&&(context, ..)| context == expand.context)?;
    if ic {
        rmp.rm_ic = true;
    }
    Some(expand_generic(pat, expand, rmp, func, escaped))
}
