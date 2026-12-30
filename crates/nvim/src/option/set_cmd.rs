//! The `:set` family: parsing one argument into an option, a prefix, an
//! operator and a new value.
//!
//! An argument is `[no|inv]name[?|!|&|<|[+^-]=value]`, and the parse is
//! left to right: the prefix, the name, an optional operator, then the
//! character after it decides everything else. [`do_one_set_option`] is
//! that decision tree; [`get_option_newval`] turns what is left into a
//! value of the option's own type.
//!
//! Error reporting is deferred: a rejected argument is reported by
//! [`do_set`], with the text of the argument appended, which is why the
//! parse hands messages back through an out-parameter rather than
//! reporting them where they are found.
//!
//! The command line is a slice, walked by offset; its end reads as the
//! terminator the C walked to.

#![forbid(unsafe_code)]

use crate::charset::Str2NrBases;
use crate::charset::skip;
use crate::charset::{str2nr_in, trans_characters_in};
use crate::cstr;
use crate::cstr::byte_at;
use crate::cursor_shape::{SHAPE_CURSOR, parse_shape_opt};
use crate::keycodes::ParseFlags;
use crate::keycodes::{SpecialKey, parse_key};
use crate::memory::{ThinCString, XString};
use crate::option::defs::{OPT_VAL_TYPE_BOOLEAN, OPT_VAL_TYPE_NUMBER};
use crate::optionstr::OptString;
use crate::types::CmdIdx;
use crate::window::{update_last_status, win_new_screen_rows};
use crate::winfloat::win_float_update_statusline;
use crate::winlayer::{Buf, Win};
use core::ffi::{CStr, c_int};

use super::{OptSlot, SetOp, option_last_set, ui_refresh_options};
use crate::ascii::{ascii_isdigit, ascii_iswhite};
use crate::drawscreen::{UPD_CLEAR, redraw_all_later};
use crate::eval::last_set_msg;
use crate::ex_getln::gotocmdline;
use crate::guard::{SANDBOX, Suppress};
use crate::message::IOSIZE;
use crate::message::state::INFO_MESSAGE;
use crate::message::{E_INVARG, E_SANDBOX, E_TRAILING};
use crate::message::{emsg, msg_ext_set_kind};
use crate::option::defs::{OptError, OptIndex, OptVal, OptionSetFlags};
use crate::option::vars::{p_mle, p_verbose};
use crate::options::{OPT_FOLDMETHOD, OPT_INVALID, OPT_WILDCHAR, OPT_WILDCHARM, OPT_WRAP};
use crate::os::libc::uint32_t;
use crate::startup::SILENT_MODE;
use crate::types::{ExArg, Failed, OptInt, ScriptId};

use super::{
    OP_ADDING, OP_NONE, OP_PREPENDING, OP_REMOVING, OPT_FLAG_MLE, OPT_FLAG_SECURE, OPT_SCOPE_BUF,
    OPT_SCOPE_WIN, didset_options, didset_options2, get_option, get_option_default,
    get_option_value, get_varp, get_varp_scope, is_tty_option, option_has_scope, option_has_type,
    option_is_global_local, option_is_window_local, option_scope_idx, option_var, set_option,
    set_options_default, showoneopt, showoptions, slot_value, stropt_get_newval,
    unset_option_local_value,
};
use crate::ascii::CTRL_V;
use crate::message::msg_put_ascii;

/// The messages the parse reports. They go back to [`do_set`] rather than
/// being emitted here, so that the offending argument can be appended.
const E_UNKNOWN_OPTION: &CStr = c"E518: Unknown option";
const E_NOT_ALLOWED_IN_MODELINE: &CStr = c"E520: Not allowed in a modeline";
const E_MODELINE_NEEDS_MODELINEEXPR: &CStr =
    c"E992: Not allowed in a modeline when 'modelineexpr' is off";
const E_NUMBER_REQUIRED_AFTER_EQUAL: &CStr = c"E521: Number required after =";

/// The room upstream's `errbuf` gave a message a `set_option` rejection
/// came back with, terminator included: the report carries no more of it.
const ERRBUF_LEN: usize = 256;

/// What `no` or `inv` in front of a boolean option's name asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Prefix {
    None,
    No,
    Inv,
}

/// Whether the byte at `i` is a space or a tab.
fn white_at(arg: &[u8], i: usize) -> bool {
    ascii_iswhite(c_int::from(byte_at(arg, i)))
}

/// `:set`, `:setlocal` and `:setglobal`.
pub(crate) fn ex_set(excmd: &mut ExArg) {
    let mut flags = match excmd.cmdidx {
        CmdIdx::setlocal => OptionSetFlags::LOCAL,
        CmdIdx::setglobal => OptionSetFlags::GLOBAL,
        _ => OptionSetFlags::NONE,
    };
    // `:set!` lists one option per line.
    if excmd.forceit {
        flags |= OptionSetFlags::ONECOLUMN;
    }
    let _ = do_set(excmd.line.arg(), flags);
}

/// The operator at `arg[p..]`, if the two characters there are one.
fn get_op(arg: &[u8], p: usize) -> SetOp {
    if byte_at(arg, p) == b'\0' || byte_at(arg, p + 1) != b'=' {
        return OP_NONE;
    }
    match byte_at(arg, p) {
        b'+' => OP_ADDING,
        b'^' => OP_PREPENDING,
        b'-' => OP_REMOVING,
        _ => OP_NONE,
    }
}

/// The prefix at `arg[*p..]`, advancing past it.
fn get_option_prefix(arg: &[u8], p: &mut usize) -> Prefix {
    for (spelling, prefix) in [(&b"no"[..], Prefix::No), (b"inv", Prefix::Inv)] {
        if arg[*p..].starts_with(spelling) {
            *p += spelling.len();
            return prefix;
        }
    }
    Prefix::None
}

/// Why [`Win::validate_option`] will not set an option.
#[derive(Debug)]
enum Refusal {
    /// Refused, with the message the `:set` reports beside its argument.
    Error(OptError),
    /// Not this `:set`'s to touch, and nothing to say about it: a sweep
    /// over windows or buffers met the other kind, or a modeline would
    /// undo what `:diffthis` set up.
    Skipped,
}

impl Win {
    /// Whether this option may be set at all, here and now: some are refused in
    /// a modeline or in the sandbox, and `:setlocal`/`:setglobal` on a modeline
    /// only reach the scopes the caller asked for.
    fn validate_option(
        self,
        opt_idx: OptIndex,
        opt_flags: OptionSetFlags,
        flags: uint32_t,
        prefix: Prefix,
    ) -> Result<(), Refusal> {
        let refuse = |message: &'static CStr| Err(Refusal::Error(message.into()));
        if prefix != Prefix::None && !option_has_type(opt_idx, OPT_VAL_TYPE_BOOLEAN) {
            return refuse(E_INVARG);
        }
        // A `:set` sweeping over windows or buffers only wants its own kind.
        if opt_flags.has(OptionSetFlags::WINONLY) && !option_is_window_local(opt_idx) {
            return Err(Refusal::Skipped);
        }
        if opt_flags.has(OptionSetFlags::NOWIN) && option_is_window_local(opt_idx) {
            return Err(Refusal::Skipped);
        }
        if opt_flags.has(OptionSetFlags::MODELINE) {
            if flags & OPT_FLAG_SECURE as uint32_t != 0 {
                return refuse(E_NOT_ALLOWED_IN_MODELINE);
            }
            if flags & OPT_FLAG_MLE as uint32_t != 0 && !p_mle() {
                return refuse(E_MODELINE_NEEDS_MODELINEEXPR);
            }
            // A modeline must not undo what `:diffthis` set up.
            if self.wo_diff() != 0 && (opt_idx == OPT_FOLDMETHOD || opt_idx == OPT_WRAP) {
                return Err(Refusal::Skipped);
            }
        }
        if SANDBOX.get() != 0 && flags & OPT_FLAG_SECURE as uint32_t != 0 {
            return refuse(E_SANDBOX);
        }
        Ok(())
    }
}

/// How long the terminal option's name at the start of `text` is, or `None`
/// when `text` does not start with one. `term` and `ttytype` are spelled
/// out and must be all of `text`; the rest are `t_xx`, optionally wrapped in
/// `<>`.
///
/// The end of the slice reads as the terminator, as it did when this walked
/// a C string.
pub(crate) fn tty_option_end(text: &[u8]) -> Option<usize> {
    if text == b"term" || text == b"ttytype" {
        return Some(text.len());
    }
    let at = |i: usize| byte_at(text, i);
    let delimit = at(0) == b'<';
    let mut p = usize::from(delimit);
    if at(p) == b't' && at(p + 1) == b'_' && at(p + 2) != b'\0' && at(p + 3) != b'\0' {
        p += 4;
    } else if delimit {
        while at(p) != b'\0' && at(p) != b'>' {
            p += 1;
        }
    }
    if delimit {
        if at(p) != b'>' {
            return None;
        }
        p += 1;
    }
    (p != 0).then_some(p)
}

/// How long the option name at the start of `text` is, and the option it
/// names. A terminal option ends where it ends but resolves to
/// `OPT_INVALID`; anything that does not start with a letter is not a name
/// at all, and answers `None` with `OPT_INVALID`.
pub(crate) fn option_end(text: &[u8]) -> (OptIndex, Option<usize>) {
    if let Some(end) = tty_option_end(text) {
        return (OPT_INVALID, Some(end));
    }
    let len = text.iter().take_while(|b| b.is_ascii_alphabetic()).count();
    if len == 0 {
        return (OPT_INVALID, None);
    }
    (super::find_option_len(&text[..len]), Some(len))
}

/// The value the character at `arg[*p]` -- `nextchar` -- and what follows
/// it ask for, in the option's own type, with `*p` past the value of a
/// string option.
///
/// `:set opt&` and `:set opt<` short-circuit; everything else is a value of
/// the option's declared type, with the operator applied to the old one —
/// `oldval` when given (the API merges onto another window's or buffer's
/// value, and onto its own running result), else what the option holds.
#[allow(clippy::too_many_arguments)]
fn get_option_newval(
    opt_idx: OptIndex,
    opt_flags: OptionSetFlags,
    prefix: Prefix,
    arg: &[u8],
    p: &mut usize,
    nextchar: u8,
    op: SetOp,
    flags: uint32_t,
    varp: OptSlot,
    oldval: Option<&OptVal>,
    errmsg: &mut Option<OptError>,
) -> OptVal {
    debug_assert!(!varp.is_none());

    // Setting the local value of a global-local option amends whatever
    // it is currently reading through, which may be the global value.
    let oldval_is_global = option_is_global_local(opt_idx) && opt_flags.has(OptionSetFlags::LOCAL);
    let from = if oldval_is_global {
        get_varp(opt_idx)
    } else {
        varp
    };

    // `:set opt&`. Deliberately `OptionSetFlags::GLOBAL` rather than
    // `opt_flags`, so that a `:setlocal opt&` on a global-local option gets
    // the real default rather than the unset marker.
    if nextchar == b'&' {
        return get_option_default(opt_idx, OptionSetFlags::GLOBAL);
    }
    // `:set opt<` resets to the global value; `:setlocal opt<` copies it
    // into the local one.
    if nextchar == b'<' {
        if option_is_global_local(opt_idx) && !opt_flags.has(OptionSetFlags::LOCAL) {
            let _ = unset_option_local_value(opt_idx);
        }
        return get_option_value(opt_idx, OptionSetFlags::GLOBAL);
    }

    if option_has_type(opt_idx, OPT_VAL_TYPE_BOOLEAN) {
        let boolean = if nextchar == b'!' {
            // `:set opt!` inverts, leaving an unset global-local value
            // unset.
            slot_value(opt_idx, from).as_boolean().map(|b| !b)
        } else if prefix == Prefix::Inv {
            Some(varp.boolean_var().get() == 0)
        } else {
            Some(prefix != Prefix::No)
        };
        OptVal::Boolean(boolean)
    } else if option_has_type(opt_idx, OPT_VAL_TYPE_NUMBER) {
        let oldval_num = match oldval {
            Some(OptVal::Number(n)) => *n,
            _ => from.number_var().get(),
        };
        let Some(newval_num) = take_number(opt_idx, &arg[(*p + 1).min(arg.len())..], errmsg) else {
            return OptVal::Nil;
        };
        let number = match op {
            OP_ADDING => oldval_num + newval_num,
            // `^=` on a number multiplies; there is nothing to prepend to.
            OP_PREPENDING => oldval_num * newval_num,
            OP_REMOVING => oldval_num - newval_num,
            _ => newval_num,
        };
        OptVal::Number(number)
    } else {
        // A copy: assembling the value expands the environment, which may
        // read other options.
        let origval = match oldval {
            Some(OptVal::String(text)) => XString::from_bytes(text.as_bytes()),
            // A callback option holding a Lua function: `+=`/`-=` have
            // nothing to amend, so the new value goes in on its own.
            Some(OptVal::Lua(_)) => XString::new(),
            _ if matches!(from, OptSlot::Callback(_)) => match slot_value(opt_idx, from) {
                OptVal::String(text) => text.into_xstring(),
                _ => XString::new(),
            },
            _ => from.string_var().get(),
        };
        let mut op = op;
        let value_at = (*p + 1).min(arg.len());
        let (newval, taken) =
            stropt_get_newval(opt_idx, &arg[value_at..], varp, &origval, &mut op, flags);
        *p = value_at + taken;
        OptVal::from_xstring(newval)
    }
}

/// The number at the start of `arg`, or `None` with `errmsg` set.
///
/// 'wildchar' and 'wildcharm' hold a key rather than a count, so for those
/// two a `<xx>` name, a `^x` control spelling or any single non-digit is a
/// key; everything else is `[-]0-9` in any of the bases `vim_str2nr` reads.
fn take_number(opt_idx: OptIndex, arg: &[u8], errmsg: &mut Option<OptError>) -> Option<OptInt> {
    let is_key_option = matches!(opt_idx, OPT_WILDCHAR | OPT_WILDCHARM);
    let first = c_int::from(byte_at(arg, 0));
    let looks_like_key = first == c_int::from(b'<')
        || first == c_int::from(b'^')
        || (first != 0 && (byte_at(arg, 1) == 0 || white_at(arg, 1)) && !ascii_isdigit(first));
    if is_key_option && looks_like_key {
        let key = OptInt::from(string_to_key(arg));
        if key == 0 {
            *errmsg = Some(E_INVARG.into());
            return None;
        }
        return Some(key);
    }

    if first != c_int::from(b'-') && !ascii_isdigit(first) {
        *errmsg = Some(E_NUMBER_REQUIRED_AFTER_EQUAL.into());
        return None;
    }
    let parsed = str2nr_in(arg, Str2NrBases::ALL, true);
    let len = parsed.len;
    if len == 0 || (byte_at(arg, len) != 0 && !white_at(arg, len)) {
        *errmsg = Some(E_NUMBER_REQUIRED_AFTER_EQUAL.into());
        return None;
    }
    Some(parsed.value)
}

/// Parse and apply one `:set` argument, moving `*p` past what it took.
fn do_one_set_option(
    opt_flags: OptionSetFlags,
    arg: &[u8],
    p: &mut usize,
    did_show: &mut bool,
    errmsg: &mut Option<OptError>,
) {
    let prefix = get_option_prefix(arg, p);
    let start = *p;

    let text = &arg[start..];
    let (opt_idx, name_len) = option_end(text);
    if opt_idx == OPT_INVALID {
        // A terminal option is accepted and discarded.
        if !is_tty_option(text) {
            *errmsg = Some(E_UNKNOWN_OPTION.into());
        }
        return;
    }
    // A known option always has a name.
    let option_end = start + name_len.unwrap_or(0);

    // What ends the name decides whether a trailing character is an
    // error; `:set ai  ?` is allowed, `:set ai?x` is not.
    let after_white = white_at(arg, option_end);
    let mut q = option_end;
    while white_at(arg, q) {
        q += 1;
    }
    let op = get_op(arg, q);
    if op != OP_NONE {
        q += 1;
    }
    let nextchar = byte_at(arg, q);

    let flags = get_option(opt_idx).flags;
    let varp = get_varp_scope(opt_idx, opt_flags);

    match Win::current().validate_option(opt_idx, opt_flags, flags, prefix) {
        Ok(()) => {}
        Err(Refusal::Error(refused)) => {
            *errmsg = Some(refused);
            return;
        }
        Err(Refusal::Skipped) => return,
    }

    let one_of = |set: &[u8]| nextchar != 0 && set.contains(&nextchar);
    if one_of(b"?=:!&<") {
        *p = q;
        // `:set opt&vi` and `:set opt&vim` both mean `:set opt&` here;
        // nvim has no separate Vi default.
        if nextchar == b'&' && byte_at(arg, *p + 1) == b'v' && byte_at(arg, *p + 2) == b'i' {
            *p += if byte_at(arg, *p + 3) == b'm' { 3 } else { 2 };
        }
        // Nothing may follow the ones that take no value.
        if one_of(b"?!&<") && byte_at(arg, *p + 1) != 0 && !white_at(arg, *p + 1) {
            *errmsg = Some(E_TRAILING.into());
            return;
        }
    }

    // `:set opt?`, and a bare `:set opt` for anything but a boolean,
    // shows the value rather than setting it.
    let showing = nextchar == b'?'
        || (prefix == Prefix::None
            && !one_of(b"=:&<")
            && !option_has_type(opt_idx, OPT_VAL_TYPE_BOOLEAN));
    if showing {
        show_one(opt_idx, opt_flags, varp, did_show);
        if nextchar != b'?' && nextchar != 0 && !after_white {
            *errmsg = Some(E_TRAILING.into());
        }
        return;
    }

    if option_has_type(opt_idx, OPT_VAL_TYPE_BOOLEAN) {
        // A boolean takes no value, and nothing may follow it.
        if one_of(b"=:") {
            *errmsg = Some(E_INVARG.into());
            return;
        }
        if !one_of(b"!&<") && nextchar != 0 && !after_white {
            *errmsg = Some(E_TRAILING.into());
            return;
        }
    } else if !one_of(b"=:&<") {
        *errmsg = Some(E_INVARG.into());
        return;
    }

    let newval = get_option_newval(
        opt_idx, opt_flags, prefix, arg, p, nextchar, op, flags, varp, None, errmsg,
    );
    if newval.is_nil() || errmsg.is_some() {
        return;
    }
    // `+=`/`^=`/`-=` amend the value; only a plain assignment replaces it,
    // which is what clears the insecure mark.
    let replaced = op == OP_NONE;
    if let Err(err) = set_option(opt_idx, newval, opt_flags, 0 as ScriptId, false, replaced) {
        // The report carries what upstream's `errbuf` held: the message cut
        // to the room it had.
        let message = err.to_cstring();
        let message = message.to_bytes();
        let kept = &message[..message.len().min(ERRBUF_LEN - 1)];
        *errmsg = Some(OptError::Owned(ThinCString::from_bytes(kept)));
    }
}

/// Show one option's value, on its own line, opening the message area the
/// first time. `varp` is the variable the value is read from, which says
/// which script context 'verbose' reports.
fn show_one(opt_idx: OptIndex, opt_flags: OptionSetFlags, varp: OptSlot, did_show: &mut bool) {
    if *did_show {
        msg_put_ascii(b'\n');
    } else {
        msg_ext_set_kind(c"list_cmd");
        gotocmdline(true);
        *did_show = true;
    }
    showoneopt(opt_idx, opt_flags);

    // With 'verbose' set, say where the value came from — from the
    // script context of the scope the value is being read from.
    if p_verbose() <= 0 {
        return;
    }
    if varp == option_var(opt_idx) {
        last_set_msg(option_last_set(opt_idx));
    } else if option_has_scope(opt_idx, OPT_SCOPE_WIN) {
        let at = option_scope_idx(opt_idx, OPT_SCOPE_WIN).cast_unsigned();
        let ctx = Win::current().read().w_onebuf_opt.wo_script_ctx[at];
        last_set_msg(ctx);
    } else if option_has_scope(opt_idx, OPT_SCOPE_BUF) {
        let at = option_scope_idx(opt_idx, OPT_SCOPE_BUF).cast_unsigned();
        let arg = Buf::current().read().b_p_script_ctx[at];
        last_set_msg(arg);
    }
}

/// Repair the UI state `:set all&` leaves stale: the defaults go in
/// without their `did_set` callbacks (replaying those is order-dependent
/// and assumes an old value to move from), so the cursor shape, the
/// statusline and the screen rows they derive are patched here.
fn didset_options_all() {
    parse_shape_opt(SHAPE_CURSOR).expect("the default 'guicursor' parses");
    update_last_status(false);
    win_float_update_statusline();
    win_new_screen_rows();
}

/// The whole of a `:set` command line: a list of arguments, `all`, `all&`,
/// or nothing at all.
///
/// Answers `Err` on the first argument that is rejected, having reported
/// it; the rest of the line is not looked at.
pub(crate) fn do_set(arg: &[u8], opt_flags: OptionSetFlags) -> Result<(), Failed> {
    let mut did_show = false;
    let mut p = 0;

    if byte_at(arg, 0) == 0 {
        showoptions(false, opt_flags);
        did_show = true;
    }
    while byte_at(arg, p) != 0 {
        // "all" is only the keyword when it is a whole word, and never
        // in a modeline.
        let is_all = arg[p..].starts_with(b"all")
            && !byte_at(arg, p + 3).is_ascii_alphabetic()
            && !opt_flags.has(OptionSetFlags::MODELINE);
        if is_all {
            p += 3;
            if byte_at(arg, p) == b'&' {
                p += 1;
                set_options_default(opt_flags);
                didset_options_all();
                didset_options();
                didset_options2();
                ui_refresh_options();
                redraw_all_later(UPD_CLEAR);
            } else {
                showoptions(true, opt_flags);
                did_show = true;
            }
        } else {
            let startarg = p;
            let mut errmsg = None;
            do_one_set_option(opt_flags, arg, &mut p, &mut did_show, &mut errmsg);
            // Step over the value, and over an `=` that starts another
            // one — twice at most, which is what `:set opt=a=b` needs.
            for _ in 0..2 {
                p = skip_to_white_escaped(arg, p);
                p = skip::white_from(arg, p);
                if byte_at(arg, p) != b'=' {
                    break;
                }
            }
            if let Some(errmsg) = errmsg {
                emsg_rejected_argument(&errmsg, &arg[startarg..p.min(arg.len())]);
                return Err(Failed);
            }
        }
        p = skip::white_from(arg, p);
    }

    // `-s` suppresses messages, but a `:set` that was asked to show
    // something still ends its listing with a newline.
    if SILENT_MODE.get() && did_show {
        SILENT_MODE.set(false);
        INFO_MESSAGE.set(true);
        msg_put_ascii(b'\n');
        SILENT_MODE.set(true);
        INFO_MESSAGE.set(false);
    }
    Ok(())
}

/// To the next space or tab at `arg[p..]`, or its end; a backslash or
/// CTRL-V hides the byte after it -- upstream's `skiptowhite_esc`.
fn skip_to_white_escaped(arg: &[u8], mut p: usize) -> usize {
    loop {
        let byte = byte_at(arg, p);
        if byte == 0 || ascii_iswhite(c_int::from(byte)) {
            return p;
        }
        let escapes = (byte == b'\\' || byte == CTRL_V) && byte_at(arg, p + 1) != 0;
        p += 1 + usize::from(escapes);
    }
}

/// Report a rejected argument as "message: argument".
///
/// The argument is appended only when both fit in the report buffer; a
/// message that long stands on its own.
fn emsg_rejected_argument(errmsg: &OptError, arg: &[u8]) {
    // Upstream builds the report in `IObuff`, and translates its unprintable
    // characters in place within that room: the buffer is the room.
    let room = IOSIZE as usize;
    let mut report = vec![0u8; room];
    let msg = errmsg.to_cstring();
    let msg = msg.to_bytes();
    let kept = msg.len().min(room - 1);
    report[..kept].copy_from_slice(&msg[..kept]);
    // Two past the message, leaving room for the ": " written back over
    // its terminator -- measured on the whole message, as the formatter's
    // answer was.
    let at = msg.len() + 2;
    if at + arg.len() < room {
        report[at - 2..at].copy_from_slice(b": ");
        report[at..at + arg.len()].copy_from_slice(arg);
        report[at + arg.len()] = b'\0';
    }
    trans_characters_in(&mut report);
    // The message is the whole report; do not make the user acknowledge
    // the half of it that has already scrolled past.
    let _no_prompt = Suppress::wait_return();
    emsg(cstr::in_bytes(&report));
}

/// The key `arg` names, given that it is `len` bytes long and, with
/// `has_lt`, arrived inside `<>` -- in which case `len` counts the `<` too,
/// as the C's `strlen` from it did, and `text` is everything from that `<`
/// to the end of the line, terminator included, which is what the key name
/// is read out of. Zero for anything that is not a key.
fn find_key_len(arg: &[u8], len: usize, text: &[u8], has_lt: bool) -> c_int {
    if len >= 4 && byte_at(arg, 0) == b't' && byte_at(arg, 1) == b'_' {
        // A `t_xx` termcap name, which is two bytes packed into one
        // negative key code.
        if !has_lt || byte_at(arg, 4) == b'>' {
            return -(c_int::from(byte_at(arg, 2)) + (c_int::from(byte_at(arg, 3)) << 8));
        }
        return 0;
    }
    if !has_lt {
        return 0;
    }
    let how = ParseFlags::KEYCODE | ParseFlags::KEEP_X_KEY | ParseFlags::SIMPLIFY;
    match parse_key(text, how) {
        // A key with a modifier left over does not fit in one option value.
        Ok(Some(found)) if found.modifiers.is_empty() => found.key.raw(),
        _ => 0,
    }
}

/// The key a 'wildchar'-like option's value names: `<xx>`, `^x`, or the
/// first byte taken literally.
pub(crate) fn string_to_key(arg: &[u8]) -> c_int {
    if byte_at(arg, 0) == b'<' && byte_at(arg, 1) != 0 {
        // From the `<` on, terminator and all: the C measured the rest of
        // the line from the `<` and read one byte past it.
        let mut text = arg.to_vec();
        text.push(0);
        return find_key_len(&arg[1..], arg.len(), &text, true);
    }
    if byte_at(arg, 0) == b'^' && byte_at(arg, 1) != 0 {
        // CTRL-x, where NUL would be ambiguous with "no key".
        let key = c_int::from(byte_at(arg, 1).to_ascii_uppercase()) ^ 0x40;
        return if key == 0 {
            SpecialKey::Zero.code()
        } else {
            key
        };
    }
    c_int::from(byte_at(arg, 0))
}

/// The value `arg` — `=` and a value, as the command line spells it —
/// asks for when applied with `op` to `oldval`, the value it amends. What
/// `nvim_set_option_value` merges a value with, for a number or string
/// option.
pub(crate) fn merge_option_value(
    opt_idx: OptIndex,
    opt_flags: OptionSetFlags,
    arg: &[u8],
    op: SetOp,
    varp: OptSlot,
    oldval: &OptVal,
) -> Result<OptVal, OptError> {
    let flags = get_option(opt_idx).flags;
    let mut errmsg = None;
    let mut p = 0;
    let newval = get_option_newval(
        opt_idx,
        opt_flags,
        Prefix::None,
        arg,
        &mut p,
        0,
        op,
        flags,
        varp,
        Some(oldval),
        &mut errmsg,
    );
    match errmsg {
        Some(errmsg) => Err(errmsg),
        None => Ok(newval),
    }
}
