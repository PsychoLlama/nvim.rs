//! `nvim_cmd()`: executing a command given as a Dict.
//!
//! The inverse of [`super::parse`]: every field is validated against the
//! command's `argt` flags (which arguments it accepts, whether it takes a
//! range, a count, a register or a bang), the `mods` sub-keyset is unpacked
//! into a `CmdMod`, and the result is handed to `execute_cmd` -- with
//! the output captured when `opts.output` is set.
//!
//! The Dict is consumed in stages, in the order the command line itself
//! would be: resolve the name, collect the arguments, apply the address
//! (range, count, register, bang), unpack `magic` and `mods`, render the
//! whole thing back into a command line for `++opt` parsing, and only then
//! execute. Each stage answers "may we keep going?" -- `false`/`None` means
//! either `err` is set or the Dict asked for nothing executable, both of
//! which end the call without running anything.
//!
//! # What the references here promise
//!
//! Two contracts hold for every function below, and stating them once is what
//! lets the stages be ordinary safe code rather than a chain of `unsafe fn`s:
//!
//! - **A `&KeyDict_cmd` (or a sub-keyset reference) is the dispatcher's own
//!   decoded Dict.** Every `String` field in it is NUL-terminated and every
//!   `Array` is valid for its `size`, because `api_dict_to_keydict` is the
//!   only thing that ever fills one. Reading a field is therefore safe; only
//!   *dereferencing* the `data` pointer needs a block, and the note there
//!   names which key the byte belongs to.
//! - **This runs on the main thread inside the API dispatcher**, so the
//!   editor globals the `ex_docmd` entry points consult (`CURBUF`, the
//!   command table, the register table) are live for the whole call.
//!

#![forbid(unsafe_code)]

use super::*;
use crate::api::private::validate::{err_bad_value, err_expected, err_required};
use crate::api_error;
use crate::ex_docmd::is_user_cmd;
use crate::guard::Suppress;
use crate::memory::XString;
use crate::message_fmt::{msg_bytes, msg_cstr};
use crate::narrow::{len_as_int, number_as_int};
use crate::register::RegName;
use crate::types::CmdIdx;
use crate::types::Object;
use crate::types::{CmdFilter, CmdLine, ExArgt};
use crate::usercmd::user_command_name;
use core::ffi::{CStr, c_char, c_int};

/// C's `strtol(text, &end, 10)` where the number has to be the whole of
/// `text`: leading white space and a sign allowed, nothing after the
/// digits, and saturating at the `long` range as glibc's does.
fn whole_number(text: &[u8]) -> Option<int64_t> {
    let blanks = text
        .iter()
        .take_while(|b| b" \t\n\x0b\x0c\r".contains(b))
        .count();
    let rest = &text[blanks..];
    let (negative, digits) = match rest.first() {
        Some(b'-') => (true, &rest[1..]),
        Some(b'+') => (false, &rest[1..]),
        _ => (false, rest),
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    // Accumulated on the side of the sign, so that `i64::MIN` is reachable.
    let number = digits.iter().fold(0i64, |n, &d| {
        let d = i64::from(d - b'0');
        let n = n.saturating_mul(10);
        if negative {
            n.saturating_sub(d)
        } else {
            n.saturating_add(d)
        }
    });
    Some(number)
}

/// Decode one of `cmd`'s sub-keyset Dicts (`magic`, `mods`, `mods.filter`)
/// into a fresh `K`.
fn sub_keyset<K: crate::api::private::keyset::KeySet + Default>(
    dict: &ApiDict,
) -> Result<K, Error> {
    // Every key unset, which is what the decoder expects to start from.
    let mut out = K::default();
    // The keyset takes its fields over, and the caller's dictionary is a
    // borrow of the outer keyset's -- so the copy is the sub-keyset's.
    api_dict_to_keydict(&mut out, dict.clone())?;
    Ok(out)
}

pub fn nvim_cmd(
    channel_id: uint64_t,
    cmd: &mut KeyDict_cmd,
    opts: &mut KeyDict_cmd_opts,
) -> Result<ApiString, Error> {
    let (cmd, opts) = (&*cmd, &*opts);
    let output = opts.output.unwrap_or(false);

    let mut excmd = ExArg::default();
    // SAFETY: a plain C aggregate whose all-zero state is the valid
    // "nothing parsed yet" one, as the C original's CLEAR_FIELD relies on.
    let mut cmdinfo: CmdParseInfo = crate::ex_getln::CMD_PARSE_INFO_INIT;

    prepare_cmd(cmd, &mut excmd, &mut cmdinfo).and_then(|prepared| match prepared {
        // SAFETY: `prepare_cmd` answering true means `excmd`/`cmdinfo`
        // describe a resolved, validated command.
        true => run_cmd(channel_id, &mut excmd, &mut cmdinfo, output),
        false => Ok(ApiString::NULL),
    })
}

/// Turn the Dict into a resolved, validated `ExArg` plus its rendered
/// command line.
///
/// `Ok(false)` means stop with nothing executed: the Dict carried modifiers
/// and nothing else, which upstream treats as a silent no-op.
///
fn prepare_cmd(
    cmd: &KeyDict_cmd,
    excmd: &mut ExArg,
    cmdinfo: &mut CmdParseInfo,
) -> Result<bool, Error> {
    let Some(range_only) = resolve_command(cmd, excmd)? else {
        return Ok(false);
    };

    let mut args = Vec::new();
    let mut count_from_first_arg = false;
    if let Some(given) = cmd.args.as_ref() {
        count_from_first_arg = collect_args(given, excmd, &mut args)?;
    }
    apply_range(cmd, excmd)?;

    // The Ex parser reads the range, name and arguments back: the address
    // type, the range and the default range come out as for a typed
    // command. The modifiers, register and count come from the Dict.
    let line = build_cmdline_str(excmd, &args);
    if let Err(refused) = parse_cmdline(line, excmd, cmdinfo, true) {
        return Err(match refused {
            CmdError::Quiet => Error::exception(c"Parsing command-line"),
            CmdError::Message(msg) => {
                let msg = msg_cstr(&msg);
                api_error!(ERROR_TYPE_EXCEPTION, "{msg}")
            }
        });
    }
    if range_only {
        excmd.argt = ExArgt::RANGE | ExArgt::SBOXOK;
    }
    if cmd.range.is_some() && invalid_range(excmd).is_err() {
        return Err(err_bad_value(c"range", c""));
    }
    if excmd.addr_count == 0 && !excmd.argt.has(ExArgt::DFLALL) && excmd.addr_type == CmdAddr::Other
    {
        // An "other" command's missing count is one, not the cursor.
        let (first, _) = excmd.range_numbers();
        excmd.set_range_numbers(first, 1);
    }

    // The parser saw one string: the arguments' bounds come from their
    // lengths, each after one space.
    let mut at = excmd.line.arg;
    excmd.line.args = args
        .iter()
        .map(|arg| {
            let len = arg
                .as_string()
                .expect("`collect_args` puts only Strings in the array")
                .len();
            let span = (at, len);
            at += len + 1;
            span
        })
        .collect();

    apply_count(cmd, excmd, count_from_first_arg)?;
    apply_register(cmd, excmd)?;
    apply_bang(cmd, excmd)?;
    apply_magic(cmd, excmd, cmdinfo)?;
    apply_mods(cmd, excmd, cmdinfo)?;

    // `:make`/`:grep` rewrite their own argument, and the rewrite has no
    // relation to the argument vector.
    if replace_makeprg(excmd) {
        excmd.line.args.clear();
    }
    apply_argopt(excmd)?;
    if excmd.argt.has(ExArgt::CMDARG) && !excmd.usefilter {
        excmd.do_ecmd_cmd = getargcmd(excmd);
    }
    Ok(true)
}

/// Look `cmd.cmd` up in the command table, filling `excmd.cmdidx`/`excmd.argt`.
///
/// `Ok(Some(range_only))` on success -- a "range only" command such as `:1`
/// has no name at all. `Ok(None)` means stop with nothing executed, per
/// [`prepare_cmd`].
fn resolve_command(cmd: &KeyDict_cmd, excmd: &mut ExArg) -> Result<Option<bool>, Error> {
    let Some(name) = cmd.cmd.as_ref() else {
        return Err(err_required(c"cmd"));
    };

    let named = name.as_bytes().first().is_some_and(|&b| b != 0);
    let has_range = cmd.range.as_ref().is_some_and(|range| !range.is_empty());
    let has_mods = cmd.mods.is_some();

    if !named && !has_range && !has_mods {
        return Err(err_expected(c"cmd", c"non-empty String", None));
    }

    // `find_ex_command` reads the command word, so the name is the whole of
    // the line until `build_cmdline_str` renders the real one.
    excmd.line = CmdLine::from_bytes(name.as_bytes());
    // The name as the messages below spell it: up to a NUL, as upstream's
    // `char *` reads it. A copy, since the lookups take the line.
    let cmdname = excmd.line.rest_of(0).to_vec();
    let mut found = excmd.find_command(None);

    // An unknown capitalised name plus a CmdUndefined autocommand is a lazily
    // defined user command: fire the event, then look again.
    if found.is_some()
        && excmd.cmdidx == CmdIdx::SIZE
        && excmd.line.byte_at(excmd.line.cmd).is_ascii_uppercase()
        && has_event(AutoEvent::CmdUndefined)
    {
        let event = XString::from_cstr(name.as_cstr());
        let ret = apply_autocmds(
            AutoEvent::CmdUndefined,
            Some(event.clone()),
            Some(event),
            true,
            None,
        );
        found = if c_int::from(ret) != 0 && !aborting() {
            excmd.find_command(None)
        } else {
            Some(excmd.line.cmd)
        };
    }

    let unnamed_unknown = excmd.cmdidx == CmdIdx::SIZE && !named;
    let range_only = unnamed_unknown && has_range;

    // Modifiers and nothing else: upstream falls straight through to the
    // cleanup, with no error and nothing executed.
    if unnamed_unknown && !has_range && has_mods {
        return Ok(None);
    }

    if !(found.is_some() && excmd.cmdidx != CmdIdx::SIZE) && !range_only {
        let name = msg_bytes(&cmdname);
        return Err(api_error!(
            ERROR_TYPE_VALIDATION,
            "Command not found: {name}"
        ));
    }

    // SAFETY: `excmd.cmdidx` came out of `find_ex_command`.
    if !range_only && is_cmd_ni(excmd.cmdidx) {
        let name = msg_bytes(&cmdname);
        return Err(api_error!(
            ERROR_TYPE_VALIDATION,
            "Command not implemented: {name}"
        ));
    }

    if !range_only {
        // The Dict may abbreviate the name; it still has to be a prefix.
        let matched = if is_user_cmd(excmd.cmdidx) {
            user_command_name(excmd.useridx, excmd.cmdidx)
                .is_some_and(|full| full.as_bytes().starts_with(&cmdname))
        } else {
            builtin_command_cstr(excmd.cmdidx)
                .to_bytes()
                .starts_with(&cmdname)
        };
        if !matched {
            let name = msg_bytes(&cmdname);
            return Err(api_error!(
                ERROR_TYPE_VALIDATION,
                "Invalid command: \"{name}\""
            ));
        }
    }

    if range_only {
        excmd.argt = ExArgt::RANGE | ExArgt::SBOXOK;
    } else if !is_user_cmd(excmd.cmdidx) {
        // A user command's flags already came out of `find_ex_command`.
        excmd.argt = excmd_get_argt(excmd.cmdidx);
    }

    Ok(Some(range_only))
}

/// Convert `cmd.args` into the `String`-only array the command line is built
/// from, and check the count against `argt`.
///
/// `Ok(true)` means the one argument was consumed as the command's count.
fn collect_args(given: &Array, excmd: &mut ExArg, args: &mut Vec<Object>) -> Result<bool, Error> {
    // For a command that takes a count but no regular arguments, a lone
    // numeric argument *is* the count.
    if given.len() == 1 && excmd.argt.has(ExArgt::COUNT) && !excmd.argt.has(ExArgt::EXTRA) {
        let count = match &given[0] {
            Object::Integer(n) => Some(*n as int64_t),
            // The whole string has to be the number, as far as a C string
            // reaches.
            Object::String(str) if !str.is_empty() => whole_number(str.as_cstr().to_bytes()),
            _ => None,
        };
        if let Some(count) = count
            && count >= 0
        {
            excmd.addr_count = 1;
            let count = number_as_int(count);
            excmd.set_range_numbers(count, count);
            *args = Vec::new();
            return Ok(true);
        }
    }

    *args = Vec::with_capacity(given.len());
    for elem in given {
        match elem {
            // A boolean argument is spelled to the command as "0" or "1".
            Object::Boolean(b) => {
                let digit = if *b { c"1" } else { c"0" };
                args.push(Object::string(ApiString::from_cstr(digit)));
            }
            // A handle is its id, like any integer.
            Object::Buffer(n) | Object::Window(n) | Object::Tabpage(n) | Object::Integer(n) => {
                args.push(Object::string(ApiString::from(format!("{n}").as_str())));
            }
            Object::String(s) => {
                // An all-whitespace argument would vanish into the separators.
                if string_iswhite(s) {
                    return Err(err_expected(c"command arg", c"non-whitespace", None));
                }
                args.push(Object::string(ApiString::clone(s)));
            }
            _ => {
                let got = api_typename(elem.kind());
                return Err(err_expected(c"command arg", c"valid type", Some(got)));
            }
        }
    }

    let arity = ExArgt::EXTRA | ExArgt::NOSPC | ExArgt::NEEDARG;
    let argc_valid = match excmd.argt.masked(arity) {
        v if v == arity => args.len() == 1,
        v if v == ExArgt::EXTRA | ExArgt::NOSPC => args.len() <= 1,
        v if v == ExArgt::EXTRA | ExArgt::NEEDARG => !args.is_empty(),
        v if v == ExArgt::EXTRA => true,
        _ => args.is_empty(),
    };
    if !argc_valid {
        return Err(Error::validation(c"Wrong number of arguments"));
    }

    Ok(false)
}

/// Check `cmd.range` and take its bounds; [`invalid_range`] waits for the
/// parse, which knows the address type.
fn apply_range(cmd: &KeyDict_cmd, excmd: &mut ExArg) -> Result<(), Error> {
    if let Some(range) = cmd.range.as_ref() {
        if !excmd.argt.has(ExArgt::RANGE) {
            return Err(err_cannot_accept(c"range", cmd));
        }
        if range.len() > 2 {
            return Err(err_expected(c"range", c"<=2 elements", None));
        }

        excmd.addr_count = len_as_int(range.len());
        for i in 0..range.len() {
            let bound = &range[i];
            if bound.as_integer().is_none_or(|n| n < 0) {
                return Err(err_expected(
                    c"range element",
                    c"non-negative Integer",
                    None,
                ));
            }
        }
        // One element gives both bounds.
        if !range.is_empty() {
            let last_idx = range.len() - 1;
            let (first, last) = (&range[0], &range[last_idx]);
            // Every item is an Integer, checked above.
            let expect = "the loop above rejected everything but Integers";
            let (first, last) = (
                first.as_integer().expect(expect),
                last.as_integer().expect(expect),
            );
            excmd.set_range_numbers(number_as_int(first), number_as_int(last));
        }
    }
    Ok(())
}

/// Apply `cmd.count`.
fn apply_count(
    cmd: &KeyDict_cmd,
    excmd: &mut ExArg,
    count_from_first_arg: bool,
) -> Result<(), Error> {
    let Some(count) = cmd.count else {
        return Ok(());
    };
    if count_from_first_arg {
        let why = c"Cannot specify both 'count' and numeric argument";
        return Err(Error::validation(why));
    }
    if !excmd.argt.has(ExArgt::COUNT) {
        return Err(err_cannot_accept(c"count", cmd));
    }
    if count < 0 as Integer {
        return Err(err_expected(c"count", c"non-negative Integer", None));
    }
    set_cmd_count(excmd, number_as_int(count), true);
    Ok(())
}

/// Apply `cmd.reg`.
fn apply_register(cmd: &KeyDict_cmd, excmd: &mut ExArg) -> Result<(), Error> {
    let Some(reg) = cmd.reg.as_ref() else {
        return Ok(());
    };
    if !excmd.argt.has(ExArgt::REGSTR) {
        return Err(err_cannot_accept(c"register", cmd));
    }
    if reg.len() != 1 {
        return Err(err_expected(
            c"reg",
            c"single character",
            Some(reg.as_cstr()),
        ));
    }

    // As C read it: a `char`, so a byte past ASCII is negative.
    let regname = c_char::from_ne_bytes([reg.as_bytes()[0]]);
    if c_int::from(regname) == '=' as c_int {
        return Err(Error::validation(c"Cannot use register \"="));
    }
    // `:put`/`:iput` read the register, everything else writes it.
    let writing =
        !is_user_cmd(excmd.cmdidx) && excmd.cmdidx != CmdIdx::put && excmd.cmdidx != CmdIdx::iput;
    if RegName::valid(regname.cast_unsigned(), writing).is_none() {
        // `%c` wrote the one byte, whatever it was.
        let byte = regname.cast_unsigned();
        let reg = msg_bytes(core::slice::from_ref(&byte));
        return Err(api_error!(
            ERROR_TYPE_VALIDATION,
            "Invalid register: \"{reg}"
        ));
    }
    excmd.regname = RegName::from_byte(regname.cast_unsigned());
    Ok(())
}

/// Apply `cmd.bang`.
fn apply_bang(cmd: &KeyDict_cmd, excmd: &mut ExArg) -> Result<(), Error> {
    excmd.forceit = cmd.bang.unwrap_or(false);
    if excmd.forceit && !excmd.argt.has(ExArgt::BANG) {
        return Err(err_cannot_accept(c"bang", cmd));
    }
    Ok(())
}

/// "Command cannot accept `what`: `name`" -- the shape four of the stages
/// above raise when a field contradicts the command's `argt`.
fn err_cannot_accept(what: &CStr, cmd: &KeyDict_cmd) -> Error {
    let what = msg_cstr(what);
    let name = cmd
        .cmd
        .as_ref()
        .map_or(c"", |cmd| cmd.as_cstr())
        .to_string_lossy();
    api_error!(
        ERROR_TYPE_VALIDATION,
        "Command cannot accept {what}: {name}"
    )
}

/// Unpack the `magic` sub-keyset, defaulting each half to what `argt` says.
fn apply_magic(
    cmd: &KeyDict_cmd,
    excmd: &mut ExArg,
    cmdinfo: &mut CmdParseInfo,
) -> Result<(), Error> {
    let argt_file = excmd.argt.has(ExArgt::XFILE);
    let argt_bar = excmd.argt.has(ExArgt::TRLBAR);

    let Some(given) = cmd.magic.as_ref() else {
        cmdinfo.magic.file = argt_file;
        cmdinfo.magic.bar = argt_bar;
        return Ok(());
    };

    let magic = sub_keyset::<KeyDict_cmd_magic>(given)?;

    cmdinfo.magic.file = magic.file.unwrap_or(argt_file);
    cmdinfo.magic.bar = magic.bar.unwrap_or(argt_bar);

    // `magic.file` overrides `XFILE` for the expansion `execute_cmd` does.
    if cmdinfo.magic.file {
        excmd.argt |= ExArgt::XFILE;
    } else {
        excmd.argt -= ExArgt::XFILE;
    }
    Ok(())
}

/// Unpack the `mods` sub-keyset into `cmdinfo.cmdmod`.
fn apply_mods(cmd: &KeyDict_cmd, excmd: &ExArg, cmdinfo: &mut CmdParseInfo) -> Result<(), Error> {
    let Some(given) = cmd.mods.as_ref() else {
        return Ok(());
    };

    let mods = sub_keyset::<KeyDict_cmd_mods>(given)?;
    let mods = &mods;

    if mods.filter.is_some() {
        apply_filter_mod(mods, cmdinfo)?;
    }

    // Saturating: both are caller Integers, so INT_MAX would otherwise end
    // the process here. C wraps.
    if let Some(tab) = mods.tab.filter(|&tab| tab >= 0) {
        cmdinfo.cmdmod.cmod_tab = number_as_int(tab).saturating_add(1);
    }
    if let Some(verbose) = mods.verbose.filter(|&verbose| verbose >= 0) {
        cmdinfo.cmdmod.cmod_verbose = number_as_int(verbose).saturating_add(1);
    }

    if mods.vertical.unwrap_or(false) {
        cmdinfo.cmdmod.cmod_split |= SplitFlags::VERT;
    }
    if mods.horizontal.unwrap_or(false) {
        cmdinfo.cmdmod.cmod_split |= SplitFlags::HOR;
    }
    if let Some(named) = mods.split.as_ref() {
        let split = named.as_cstr();
        match split_direction(split) {
            Some(Some(bit)) => cmdinfo.cmdmod.cmod_split |= bit,
            // The empty string is "no direction", not a bad one.
            Some(None) => {}
            None => return Err(err_bad_value(c"mods.split", c"")),
        }
    }

    for (set, bit) in [
        (mods.silent, CmdModFlags::SILENT),
        (mods.emsg_silent, CmdModFlags::ERRSILENT),
        (mods.unsilent, CmdModFlags::UNSILENT),
        (mods.sandbox, CmdModFlags::SANDBOX),
        (mods.noautocmd, CmdModFlags::NOAUTOCMD),
        (mods.browse, CmdModFlags::BROWSE),
        (mods.confirm, CmdModFlags::CONFIRM),
        (mods.hide, CmdModFlags::HIDE),
        (mods.keepalt, CmdModFlags::KEEPALT),
        (mods.keepjumps, CmdModFlags::KEEPJUMPS),
        (mods.keepmarks, CmdModFlags::KEEPMARKS),
        (mods.keeppatterns, CmdModFlags::KEEPPATTERNS),
        (mods.lockmarks, CmdModFlags::LOCKMARKS),
        (mods.noswapfile, CmdModFlags::NOSWAPFILE),
    ] {
        if set.unwrap_or(false) {
            cmdinfo.cmdmod.cmod_flags |= bit;
        }
    }
    if cmdinfo.cmdmod.cmod_flags.has(CmdModFlags::ERRSILENT) {
        cmdinfo.cmdmod.cmod_flags |= CmdModFlags::SILENT;
    }

    if cmdinfo.cmdmod.cmod_flags.has(CmdModFlags::SANDBOX) && !excmd.argt.has(ExArgt::SBOXOK) {
        return Err(Error::validation(c"Command cannot be run in sandbox"));
    }

    Ok(())
}

/// `Some(Some(bit))` for a known split direction, `Some(None)` for the empty
/// string, `None` for a name that is neither.
fn split_direction(name: &CStr) -> Option<Option<SplitFlags>> {
    if name.is_empty() {
        return Some(None);
    }
    let bit = match name.to_bytes() {
        b"aboveleft" | b"leftabove" => SplitFlags::ABOVE,
        b"belowright" | b"rightbelow" => SplitFlags::BELOW,
        b"topleft" => SplitFlags::TOP,
        b"botright" => SplitFlags::BOT,
        _ => return None,
    };
    Some(Some(bit))
}

/// Unpack `mods.filter` and compile its pattern.
fn apply_filter_mod(mods: &KeyDict_cmd_mods, cmdinfo: &mut CmdParseInfo) -> Result<(), Error> {
    let filter =
        sub_keyset::<KeyDict_cmd_mods_filter>(mods.filter.as_ref().unwrap_or(&ApiDict::new()))?;
    let Some(pattern) = filter.pattern.as_ref() else {
        return Ok(());
    };

    cmdinfo.cmdmod.cmod_filter_force = filter.force.unwrap_or(false);
    // A bare `filter!` with an empty pattern still inverts the match.
    let pattern = pattern.as_cstr();
    if !pattern.is_empty() || cmdinfo.cmdmod.cmod_filter_force {
        let filter = CmdFilter::new(pattern.to_owned(), RE_MAGIC);
        cmdinfo.cmdmod.cmod_filter = Some(std::rc::Rc::new(filter));
    }
    Ok(())
}

/// Consume any leading `++opt` arguments off the rendered command line.
fn apply_argopt(excmd: &mut ExArg) -> Result<(), Error> {
    if !excmd.argt.has(ExArgt::ARGOPT) {
        return Ok(());
    }
    loop {
        let opt = excmd.line.byte_at(excmd.line.arg) == b'+'
            && excmd.line.byte_at(excmd.line.arg + 1) == b'+';
        if !opt {
            return Ok(());
        }
        let orig_arg = excmd.line.arg;
        if getargopt(excmd).is_err() && !is_cmd_ni(excmd.cmdidx) {
            return Err(err_bad_value(c"argument ", excmd.line.cstr_from(orig_arg)));
        }
    }
}

/// Run the prepared command, capturing its messages when asked.
fn run_cmd(
    channel_id: uint64_t,
    excmd: &mut ExArg,
    cmdinfo: &mut CmdParseInfo,
    capture: bool,
) -> Result<ApiString, Error> {
    let save_redir_off = REDIR_OFF.get();
    let save_msg_col = MSG_COL.get();
    let outer_capture = capture.then(capture_start);

    let mut tstate = TryState::default();
    try_enter(&mut tstate);
    // Captured output must not also reach the message grid.
    let silenced = capture.then(Suppress::messages_saved);
    if capture {
        REDIR_OFF.set(false);
        MSG_COL.set(0);
    }

    let sctx = api_set_sctx(channel_id);
    execute_cmd(excmd, cmdinfo, false);
    drop(sctx);

    drop(silenced);
    let captured = outer_capture.map(capture_finish);
    if capture {
        REDIR_OFF.set(save_redir_off);
        MSG_COL.set(save_msg_col);
    }
    let caught = try_leave(&tstate);

    let mut retv = ApiString::NULL;
    if let Some(captured) = captured.filter(|captured| captured.len() > 1)
        && caught.is_ok()
    {
        // Messages open with a newline the caller did not ask for.
        let skip = usize::from(captured[0] == b'\n');
        retv = ApiString::from_bytes(&captured[skip..]);
    }
    caught.map(|()| retv)
}
