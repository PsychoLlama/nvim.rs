//! `:syntax` itself: the subcommand table, and the ones that set a mode.
//!
//! [`ex_syntax`] dispatches on the subcommand name; the commands here are the
//! per-block modes (`case`, `conceal`, `foldlevel`, `spell`, `iskeyword`) and
//! the on/off family, which just sources a runtime file. Everything that adds
//! or removes items lives in the sibling modules.

#![forbid(unsafe_code)]

use crate::cstr;
use crate::guard::Suppress;
use crate::message::E_INVARG;
use crate::message_fmt::msg_bytes;
use crate::semsg;
use crate::winlayer::{Buf, Win};
use core::ffi::{CStr, c_int};

use crate::autocmd::apply_autocmds_exarg;
use crate::autocmd::defs::AutoEvent;
use crate::charset::Chartab;
use crate::charset::check_isopt;
use crate::charset::parse_isopt;
use crate::drawscreen::UPD_NOT_VALID;
use crate::drawscreen::redraw_later;
use crate::eval::vars::do_unlet;
use crate::eval::vars::set_internal_string_var;
use crate::eval::vars::var_string_value;
use crate::ex_docmd::do_cmdline_cmd;
use crate::highlight_group::init_highlight;
use crate::memory::XString;
use crate::message::emsg;
use crate::message::msg;
use crate::message::msg_display;
use crate::message::msg_str;
use crate::optionstr::OptString;
use crate::syntax::DID_SYNTAX_ONOFF;
use crate::syntax::SYNFLD_MINIMUM;
use crate::syntax::SYNFLD_START;
use crate::syntax::SYNSPL_DEFAULT;
use crate::syntax::SYNSPL_NOTOP;
use crate::syntax::SYNSPL_TOP;
use crate::syntax::cur_syn_block;
use crate::syntax::syn_cmd_clear;
use crate::syntax::syn_cmd_cluster;
use crate::syntax::syn_cmd_include;
use crate::syntax::syn_cmd_keyword;
use crate::syntax::syn_cmd_list;
use crate::syntax::syn_cmd_match;
use crate::syntax::syn_cmd_region;
use crate::syntax::syn_cmd_sync;
use crate::syntax::word_at;
use crate::types::CmdLine;
use crate::types::ExArg;
use crate::types::SynBlock;
use i18n::gettext;

/// Which of `names` the argument word is, ignoring case.
///
/// A failed test falls through to the next candidate rather than claiming
/// the argument, which is what makes an unknown word E390 rather than a
/// half-applied setting.
fn word_index(word: &[u8], names: &[&CStr]) -> Option<usize> {
    names
        .iter()
        .position(|name| word.eq_ignore_ascii_case(name.to_bytes()))
}

/// Common prologue: record the next command, and answer whether to go on.
fn mode_cmd_start(args: &mut ExArg) -> bool {
    args.line.next = args.line.find_next(args.line.arg);
    !args.skip
}

/// `:syntax conceal [on|off]`.
pub(crate) fn syn_cmd_conceal(args: &mut ExArg, _syncing: c_int) {
    if !mode_cmd_start(args) {
        return;
    }
    let (word, _) = word_at(args.line.arg());
    if word.is_empty() {
        let state = if cur_syn_block().read().syntax.b_syn_conceal != 0 {
            c"syntax conceal on"
        } else {
            c"syntax conceal off"
        };
        msg(state, 0);
    } else if let Some(i) = word_index(word, &[c"on", c"off"]) {
        cur_syn_block().edit().syntax.b_syn_conceal = if i == 0 { 1 } else { 0 };
    } else {
        let arg = msg_bytes(args.line.arg());
        semsg!("E390: Illegal argument: {arg}");
    }
}

/// `:syntax case [match|ignore]`.
pub(crate) fn syn_cmd_case(args: &mut ExArg, _syncing: c_int) {
    if !mode_cmd_start(args) {
        return;
    }
    let (word, _) = word_at(args.line.arg());
    if word.is_empty() {
        let state = if cur_syn_block().read().syntax.b_syn_ic != 0 {
            c"syntax case ignore"
        } else {
            c"syntax case match"
        };
        msg(state, 0);
    } else if let Some(i) = word_index(word, &[c"match", c"ignore"]) {
        cur_syn_block().edit().syntax.b_syn_ic = if i == 0 { 0 } else { 1 };
    } else {
        let arg = msg_bytes(args.line.arg());
        semsg!("E390: Illegal argument: {arg}");
    }
}

/// `:syntax foldlevel [start|minimum]`.
pub(crate) fn syn_cmd_foldlevel(args: &mut ExArg, _syncing: c_int) {
    if !mode_cmd_start(args) {
        return;
    }
    let (word, arg_end) = word_at(args.line.arg());
    if word.is_empty() {
        // A block whose foldlevel is neither of the two reports nothing.
        if cur_syn_block().read().syntax.b_syn_foldlevel == SYNFLD_START {
            msg(c"syntax foldlevel start", 0);
        } else if cur_syn_block().read().syntax.b_syn_foldlevel == SYNFLD_MINIMUM {
            msg(c"syntax foldlevel minimum", 0);
        }
        return;
    }

    match word_index(word, &[c"start", c"minimum"]) {
        Some(0) => cur_syn_block().edit().syntax.b_syn_foldlevel = SYNFLD_START,
        Some(_) => cur_syn_block().edit().syntax.b_syn_foldlevel = SYNFLD_MINIMUM,
        None => {
            let arg = msg_bytes(args.line.arg());
            semsg!("E390: Illegal argument: {arg}");
            return;
        }
    }

    // Unlike the other mode commands, this one diagnoses trailing text.
    let at = args.line.skip_white(args.line.arg + arg_end);
    if args.line.byte_at(at) != 0 {
        let arg = msg_bytes(args.line.rest_of(at));
        semsg!("E390: Illegal argument: {arg}");
    }
}

/// `:syntax spell [toplevel|notoplevel|default]`.
pub(crate) fn syn_cmd_spell(args: &mut ExArg, _syncing: c_int) {
    if !mode_cmd_start(args) {
        return;
    }
    let (word, _) = word_at(args.line.arg());
    if word.is_empty() {
        let state = match cur_syn_block().read().syntax.b_syn_spell {
            SYNSPL_TOP => c"syntax spell toplevel",
            SYNSPL_NOTOP => c"syntax spell notoplevel",
            _ => c"syntax spell default",
        };
        msg(state, 0);
    } else if let Some(i) = word_index(word, &[c"toplevel", c"notoplevel", c"default"]) {
        cur_syn_block().edit().syntax.b_syn_spell = match i {
            0 => SYNSPL_TOP,
            1 => SYNSPL_NOTOP,
            _ => SYNSPL_DEFAULT,
        };
    } else {
        let arg = msg_bytes(args.line.arg());
        semsg!("E390: Illegal argument: {arg}");
        return;
    }

    // Assume spell checking changed, force a redraw.
    redraw_later(Win::current(), UPD_NOT_VALID);
}

/// `:syntax iskeyword [clear|{isk-value}]`.
///
/// The value is parsed into the syntax block's own character table, which
/// takes the buffer's place while the syntax is matched.
pub(crate) fn syn_cmd_iskeyword(args: &mut ExArg, _syncing: c_int) {
    if args.skip {
        return;
    }
    let at = args.line.skip_white(args.line.arg);
    if args.line.byte_at(at) == 0 {
        msg_str(c"\n");
        if !cur_syn_block().read().b_syn_isk.is_unset() {
            msg_str(c"syntax iskeyword ");
            let value = cur_syn_block().read().b_syn_isk.clone().unwrap_or_default();
            msg_display(value.as_cstr(), 0, false);
        } else {
            msg_display(gettext(c"syntax iskeyword not set"), 0, false);
        }
    } else if args.line.slice_at(at, 5).eq_ignore_ascii_case(b"clear") {
        cur_syn_block().edit().b_syn_chartab = Buf::current().b_chartab();
        cur_syn_block().edit().b_syn_isk = None;
    } else {
        let value = args.line.cstr_from(at).to_bytes().to_vec();
        if check_isopt(&value).is_err() {
            emsg(gettext(E_INVARG));
            return;
        }
        let mut chartab: Chartab = [0; 4];
        let _ = parse_isopt(&value, Some(&mut chartab));
        let mut block = cur_syn_block().edit();
        block.b_syn_isk = Some(XString::from_bytes(&value));
        block.b_syn_chartab = chartab;
        drop(block);
    }
    redraw_later(Win::current(), UPD_NOT_VALID);
}

/// `:syntax on` / `:syntax enable`.
pub(crate) fn syn_cmd_on(args: &mut ExArg, _syncing: c_int) {
    syn_cmd_onoff(args, c"syntax")
}

/// `:syntax reset`. It actually resets highlighting, not syntax.
pub(crate) fn syn_cmd_reset(args: &mut ExArg, _syncing: c_int) {
    args.line.next = args.line.check_next(args.line.arg);
    if !args.skip {
        init_highlight(true, true);
    }
}

/// `:syntax manual`.
pub(crate) fn syn_cmd_manual(args: &mut ExArg, _syncing: c_int) {
    syn_cmd_onoff(args, c"manual")
}

/// `:syntax off`.
pub(crate) fn syn_cmd_off(args: &mut ExArg, _syncing: c_int) {
    syn_cmd_onoff(args, c"nosyntax")
}

/// Source `$VIMRUNTIME/syntax/{name}.vim`, which is what all four of the
/// on/off commands amount to.
fn syn_cmd_onoff(args: &mut ExArg, name: &CStr) {
    args.line.next = args.line.check_next(args.line.arg);
    if args.skip {
        return;
    }
    DID_SYNTAX_ONOFF.set(true);
    // `so $VIMRUNTIME/syntax/{name}.vim`, cut to the 100-byte buffer
    // upstream formats it into.
    let mut cmd = b"so ".to_vec();
    cmd.extend_from_slice(b"$VIMRUNTIME/syntax/");
    cmd.extend_from_slice(name.to_bytes());
    cmd.extend_from_slice(b".vim");
    cmd.truncate(SYNTAX_CMD_MAX);
    let _ = do_cmdline_cmd(&cstr::owned(&cmd));
}

/// The longest `:source` command [`syn_cmd_onoff`] builds, which is what fit
/// upstream's buffer with its NUL.
const SYNTAX_CMD_MAX: usize = 99;

/// Turn syntax highlighting on unless `:syntax` has already been used one way
/// or the other.
pub(crate) fn syn_maybe_enable() {
    if !DID_SYNTAX_ONOFF.get() {
        let mut ea = ExArg {
            line: CmdLine::from_bytes(b""),
            skip: false,
            ..Default::default()
        };
        syn_cmd_on(&mut ea, 0);
    }
}

/// One `:syntax` subcommand.
#[derive(Debug)]
pub(crate) struct SubCommand {
    pub(crate) name: &'static CStr,
    func: fn(&mut ExArg, c_int),
}

/// A `const fn` constructor keeps each entry on one line under rustfmt.
const fn sub(name: &'static CStr, func: fn(&mut ExArg, c_int)) -> SubCommand {
    SubCommand { name, func }
}

/// Every `:syntax` subcommand. The empty name is the fallthrough — a bare
/// `:syntax` lists the items — and it is also what completion offers last.
pub(crate) static SUBCOMMANDS: [SubCommand; 19] = [
    sub(c"case", syn_cmd_case),
    sub(c"clear", syn_cmd_clear),
    sub(c"cluster", syn_cmd_cluster),
    sub(c"conceal", syn_cmd_conceal),
    sub(c"enable", syn_cmd_on),
    sub(c"foldlevel", syn_cmd_foldlevel),
    sub(c"include", syn_cmd_include),
    sub(c"iskeyword", syn_cmd_iskeyword),
    sub(c"keyword", syn_cmd_keyword),
    sub(c"list", syn_cmd_list),
    sub(c"manual", syn_cmd_manual),
    sub(c"match", syn_cmd_match),
    sub(c"on", syn_cmd_on),
    sub(c"off", syn_cmd_off),
    sub(c"region", syn_cmd_region),
    sub(c"reset", syn_cmd_reset),
    sub(c"spell", syn_cmd_spell),
    sub(c"sync", syn_cmd_sync),
    sub(c"", syn_cmd_list),
];

/// `:syntax`. Finds the subcommand name in [`SUBCOMMANDS`] and calls it.
pub(crate) fn ex_syntax(excmd: &mut ExArg) {
    // Isolate the subcommand name.
    let arg = excmd.line.arg();
    let len = arg
        .iter()
        .position(|byte| !byte.is_ascii_alphabetic())
        .unwrap_or(arg.len());

    // Skip the error messages of every subcommand too.
    let _skipping = (excmd.skip).then(Suppress::emsg_skip);
    match SUBCOMMANDS
        .iter()
        .position(|sub| sub.name.to_bytes() == &arg[..len])
    {
        Some(sub) => {
            excmd.line.arg = excmd.line.skip_white(excmd.line.arg + len);
            (SUBCOMMANDS[sub].func)(excmd, 0);
        }
        None => {
            let subcmd_name = msg_bytes(&arg[..len]);
            semsg!("E410: Invalid :syntax subcommand: {subcmd_name}");
        }
    }
}

/// `:ownsyntax {name}` — give this window its own syntax block.
///
/// Upstream marks this `@deprecated`.
pub(crate) fn ex_ownsyntax(excmd: &mut ExArg) {
    if Win::current().w_s() == Win::current().buffer().syntax_block() {
        // The window owns the block; `w_s` names it, as it names a buffer's.
        let window = Win::current();
        let block: *mut SynBlock =
            &mut **window.edit().w_own_syntax.insert(Box::new(SynBlock::new()));
        window.set_w_s(block);
        // TODO(vim): Keep the spell checking as it was.
        Win::current().set_wo_spell(false); // No spell checking
        // Upstream replaces the block's five NULL option values with the
        // shared empty string here; a fresh block's are already `None`,
        // which *is* that value.
    }

    // Save the value of b:current_syntax; the autocommand below can change
    // it, so the bytes have to be copied out rather than borrowed.
    let old_value = var_string_value(b"b:current_syntax");

    // Apply the Syntax autocommand, which finds and loads the syntax file.
    let buffer = Buf::current();
    let arg = buffer.read().name.shown().map(XString::from_cstr);
    let _ = apply_autocmds_exarg(
        AutoEvent::Syntax,
        Some(XString::from_bytes(cstr::until_nul(excmd.line.arg()))),
        arg,
        true,
        Some(buffer),
        None,
    );

    // Move the value of b:current_syntax to w:current_syntax.
    if let Some(new_value) = var_string_value(b"b:current_syntax") {
        set_internal_string_var(b"w:current_syntax", Some(&new_value));
    }

    // Restore the value of b:current_syntax.
    match &old_value {
        None => {
            let _ = do_unlet(b"b:current_syntax", true);
        }
        Some(value) => set_internal_string_var(b"b:current_syntax", Some(value)),
    }
}
