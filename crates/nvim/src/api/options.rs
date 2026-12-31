//! `nvim_*_option_*`: reading and writing options through the API.
//!
//! Every entry point here takes the same `opts` dictionary -- `scope`, `buf`,
//! `win`, `tab`, `filetype`, `operation`, `dry_run` -- and the first thing
//! each does is turn it into the three things the option layer actually
//! wants: which option, at what scope, and on which buffer, window or tab
//! page. That is [`OptionRequest`], and [`option_target`] is the one place
//! the dictionary's rules are enforced.
//!
//! Values cross in both directions in structured form: a list option takes
//! and gives an array of its items, a key-value or flag option a dict
//! ([`optval_from_obj`], [`nvim__option_to_object`]). The option layer only
//! ever sees the string `:set` would.

#![forbid(unsafe_code)]

use crate::api::private::helpers::{
    api_set_sctx, api_try, api_typename, find_buffer_by_handle, find_tab_by_handle,
    find_window_by_handle,
};
use crate::autocmd::defs::AutoEvent;
use crate::autocmd::{block_autocmds, do_filetype_autocmd, has_event, unblock_autocmds};
use crate::buffer::BLN_DUMMY;
use crate::buffer::{BufFlags, BufRef, buflist_new, wipe_buffer};
use crate::context::{CtxSwitch, CtxSwitchFlags};
use crate::option::defs::{OPT_VAL_TYPE_BOOLEAN, OPT_VAL_TYPE_NUMBER, OPT_VAL_TYPE_STRING, OptSet};
use crate::option::{
    OP_ADDING, OP_NONE, OP_PREPENDING, OP_REMOVING, OPT_FLAG_COLON, OPT_FLAG_COMMA,
    OPT_FLAG_FLAG_LIST, OPT_FLAG_NO_DUP, OPT_SCOPE_BUF, OPT_SCOPE_GLOBAL, OPT_SCOPE_TAB,
    OPT_SCOPE_WIN, SetOp, escape_option_str_cmdline, get_option, get_varp_from, merge_option_value,
    option_has_type, option_is_global_local, slot_value, split_option_part,
    validate_and_prepare_option_value,
};
use crate::options::{
    OPT_BUFHIDDEN, OPT_BUFTYPE, OPT_CMDHEIGHT, OPT_INVALID, OPT_WILDCHAR, OPT_WILDCHARM,
};
use crate::runtime::SID_NONE;
use crate::winlayer::{Buf, TabPage, Win};
use core::ffi::CStr;

use crate::api::keysets::KeyDict_option;
use crate::api::private::validate::{err_conflict, err_expected};
use crate::api_error;
use crate::memline::ml_open;
use crate::memory::XString;
use crate::message_fmt::msg_cstr;
use crate::option::defs::{LuaFn, OptIndex, OptScope, OptVal, OptionSetFlags};
use crate::option::is_callback_option;
use crate::option::{
    OptionTarget, find_option, get_all_vimoptions, get_option_value_for, get_vimoption,
    option_has_scope, set_option_direct, set_option_value_for,
};
use crate::os::libc::uint64_t;
use crate::types::{ApiDict, ApiString, DictBuilder, ERROR_TYPE_VALIDATION, Error, LineNr, Object};
use crate::window::close_windows;

/// What an `opts` dictionary resolved to: the option itself, the scope to
/// read or write it at, and the buffer, window or tab page that scope names.
#[derive(Debug)]
struct OptionRequest<'a> {
    opt_idx: OptIndex,
    opt_flags: OptionSetFlags,
    scope: OptScope,
    /// The window or buffer the scope names, `None` for the global scope.
    /// Looked up from the caller's handle and used within the same call.
    win: Option<Win>,
    buf: Option<Buf>,
    /// The tab page of a tab-scoped request ('cmdheight' alone).
    tab: Option<TabPage>,
    /// `filetype`, when the caller asked for the option as a buffer of that
    /// type would see it. Borrowed from the caller's keyset.
    filetype: Option<&'a CStr>,
    /// `operation`: how a set combines the value with the old one.
    operation: SetOp,
    /// `dry_run`: vet the value, set nothing.
    dry_run: bool,
}

/// Which keys a caller may give: `tab` is for the two value functions
/// only, and `filetype`, `operation` and `dry_run` are each read by one
/// function and ignored by the rest.
struct Accepts {
    tab: bool,
    filetype: bool,
    set: bool,
}

/// Resolve `opts` against the option named `name`, or report why it cannot
/// be: an unknown option, a scope the option does not have, or a combination
/// of keys that contradict each other.
fn option_target<'a>(
    opts: &'a KeyDict_option,
    name: &CStr,
    accepts: Accepts,
) -> Result<OptionRequest<'a>, Error> {
    let has_tab = opts.tab.is_some();
    // Contradicting keys are refused before anything is looked up.
    if opts.filetype.is_some()
        && (opts.scope.is_some() || opts.buf.is_some() || opts.win.is_some() || has_tab)
    {
        return Err(err_conflict(c"filetype", c"'scope', 'buf', 'win' or 'tab'"));
    }
    if has_tab && !accepts.tab {
        return Err(err_conflict(c"tab", c"this function"));
    }
    if has_tab
        && (opts.win.is_some()
            || opts.buf.is_some()
            || opts.filetype.is_some()
            || opts.scope.is_some())
    {
        return Err(err_conflict(c"tab", c"'win', 'buf', 'filetype' or 'scope'"));
    }
    if opts.win.is_some() && opts.buf.is_some() {
        return Err(err_conflict(c"buf", c"win"));
    }

    let mut opt_flags = OptionSetFlags::NONE;
    if let Some(given) = opts.scope.as_ref() {
        opt_flags = match given.as_cstr().to_bytes() {
            b"local" => OptionSetFlags::LOCAL,
            b"global" => OptionSetFlags::GLOBAL,
            _ => return Err(err_expected(c"scope", c"'local' or 'global'", None)),
        };
    }

    let mut scope = OPT_SCOPE_GLOBAL;
    let (mut win, mut buf, mut tab) = (None, None, None);
    if let Some(handle) = opts.win {
        scope = OPT_SCOPE_WIN;
        win = find_window_by_handle(handle)?;
    }
    if let Some(handle) = opts.buf {
        if opts.scope.is_some() && opt_flags == OptionSetFlags::GLOBAL {
            return Err(err_conflict(c"buf", c"global scope"));
        }
        opt_flags = OptionSetFlags::LOCAL;
        scope = OPT_SCOPE_BUF;
        buf = find_buffer_by_handle(handle)?;
    }
    if let Some(handle) = opts.tab {
        scope = OPT_SCOPE_TAB;
        tab = find_tab_by_handle(handle)?;
    }

    let opt_idx = find_option(name);
    if opt_idx == OPT_INVALID {
        let name = msg_cstr(name);
        return Err(api_error!(ERROR_TYPE_VALIDATION, "Unknown option '{name}'"));
    }

    let mut operation = OP_NONE;
    if let (true, Some(given)) = (accepts.set, opts.operation.as_ref()) {
        operation = match given.as_bytes() {
            b"set" => OP_NONE,
            b"append" => OP_ADDING,
            b"prepend" => OP_PREPENDING,
            b"remove" => OP_REMOVING,
            _ => {
                let expected = c"'set', 'append', 'prepend', or 'remove'";
                return Err(err_expected(c"operation", expected, None));
            }
        };
        // Only a string or a number has something to amend.
        if operation != OP_NONE
            && !option_has_type(opt_idx, OPT_VAL_TYPE_STRING)
            && !option_has_type(opt_idx, OPT_VAL_TYPE_NUMBER)
        {
            return Err(err_conflict(given.as_cstr(), c"boolean options"));
        }
    }
    let dry_run = accepts.set && opts.dry_run == Some(true);

    if has_tab && !option_has_scope(opt_idx, OPT_SCOPE_TAB) {
        return Err(err_conflict(c"tab", name));
    }
    if (scope == OPT_SCOPE_BUF || scope == OPT_SCOPE_WIN) && !option_has_scope(opt_idx, scope) {
        let tgt = if scope == OPT_SCOPE_BUF {
            c"buf"
        } else {
            c"win"
        };
        let global = if option_has_scope(opt_idx, OPT_SCOPE_GLOBAL) {
            c"global "
        } else {
            c""
        };
        let req = if option_has_scope(opt_idx, OPT_SCOPE_BUF) {
            c"buffer-local "
        } else if option_has_scope(opt_idx, OPT_SCOPE_WIN) {
            c"window-local "
        } else {
            c""
        };
        let (tgt, global, req) = (msg_cstr(tgt), msg_cstr(global), msg_cstr(req));
        let name = msg_cstr(name);
        return Err(api_error!(
            ERROR_TYPE_VALIDATION,
            "'{tgt}' cannot be passed for {global}{req}option '{name}'"
        ));
    }

    // The key borrows `opts`' own bytes.
    let filetype = opts
        .filetype
        .as_ref()
        .filter(|ft| accepts.filetype && !ft.is_null())
        .map(ApiString::as_cstr);
    Ok(OptionRequest {
        opt_idx,
        opt_flags,
        scope,
        win,
        buf,
        tab,
        filetype,
        operation,
        dry_run,
    })
}

impl OptionRequest<'_> {
    /// The window or buffer the scope names, `None` for the global scope.
    fn target(&self) -> Option<OptionTarget> {
        match (self.win, self.buf) {
            (_, Some(buf)) => Some(OptionTarget::Buf(buf)),
            (Some(win), None) => Some(OptionTarget::Win(win)),
            (None, None) => None,
        }
    }
}

/// A scratch buffer of type `filetype`, with its `FileType` autocommands
/// already run, so that an option can be read as such a buffer would see it.
///
/// The caller gets the buffer back even when this fails part way, because it
/// still has to be wiped; `switch` is set once the buffer was made current,
/// and dropping it switches back.
fn do_ft_buf(
    filetype: Option<&CStr>,
    switch: &mut Option<CtxSwitch>,
) -> (Option<Buf>, Result<(), Error>) {
    let Some(filetype) = filetype else {
        return (None, Ok(()));
    };
    // A dummy buffer of no name, which owns everything it holds.
    let made = buflist_new(None, None, LineNr::ONE, BLN_DUMMY);
    let Some(ftbuf) = made else {
        let why = Error::exception(c"Could not create internal buffer");
        return (None, Err(why));
    };
    if ml_open(ftbuf).is_err() {
        let why = Error::exception(c"Could not load internal buffer");
        return (Some(ftbuf), Err(why));
    }
    let bufref = BufRef::of(ftbuf);
    *switch = Some(CtxSwitch::to_buf(ftbuf, CtxSwitchFlags::NONE));
    // 'bufhidden' and 'buftype' keep the scratch buffer out of everything the
    // user can see; both are set without autocommands, as `:setlocal` would.
    set_option_direct(
        OPT_BUFHIDDEN,
        static_option(c"hide"),
        OptionSetFlags::LOCAL,
        SID_NONE,
    );
    set_option_direct(
        OPT_BUFTYPE,
        static_option(c"nofile"),
        OptionSetFlags::LOCAL,
        SID_NONE,
    );
    debug_assert!(ftbuf.swap_file_closed(), "the swap file is closed");
    ftbuf.set_b_p_swf(false);
    ftbuf.set_b_p_ml(false);
    ftbuf.edit().b_p_ft = Some(XString::from_cstr(filetype));
    // SAFETY: the autocommand tables are the editor's own.
    if !has_event(AutoEvent::FileType) {
        return (Some(ftbuf), Ok(()));
    }
    // The autocommands may delete `ftbuf`, which the `bufref` re-checks.
    let ran = api_try(|| do_filetype_autocmd(ftbuf, true));
    let thrown = ran.as_ref().err().is_some();
    if !bufref.valid() {
        let why = match ran {
            Err(e) => e,
            Ok(_) => Error::exception(c"Internal buffer was deleted"),
        };
        return (None, Err(why));
    }
    let why = match ran {
        Err(e) => Err(e),
        Ok(false) if !thrown => Err(Error::exception(c"Could not execute FileType autocommands")),
        Ok(_) => Ok(()),
    };
    (Some(ftbuf), why)
}

/// An `OptVal` borrowing the static string `text`, for the two option writes
/// `do_ft_buf` makes: `set_option_direct` copies what it is given.
fn static_option(text: &'static CStr) -> OptVal {
    OptVal::string(ApiString::from_cstr(text))
}

/// Take the scratch buffer `do_ft_buf` made back out of existence.
fn wipe_ft_buf(buffer: Buf) {
    block_autocmds();
    let bufref = BufRef::of(buffer);
    close_windows(buffer, false);
    if bufref.valid() && buffer != Buf::current() && buffer.b_nwindows() == 0 {
        wipe_buffer(buffer, false);
    }
    if bufref.valid() {
        buffer.edit().b_flags -= BufFlags::DUMMY;
    }
    unblock_autocmds();
}

/// The value of option `name`, at whatever scope `opts` names.
pub fn nvim_get_option_value(name: ApiString, opts: &mut KeyDict_option) -> Result<Object, Error> {
    let accepts = Accepts {
        tab: true,
        filetype: true,
        set: false,
    };
    let target = option_target(opts, name.as_cstr(), accepts)?;

    // Another tab page's 'cmdheight' is the one it keeps while it is not
    // current, which is what it reads once it is.
    if let Some(tab) = target.tab.filter(|tab| !tab.is_current()) {
        debug_assert!(target.opt_idx == OPT_CMDHEIGHT);
        return Ok(Object::integer(tab.tp_ch_used()));
    }

    let mut switch: Option<CtxSwitch> = None;
    // The buffer comes back even when the call refused, because it still
    // has to be wiped.
    let (ftbuf, made) = do_ft_buf(target.filetype, &mut switch);
    let mut leave_ft_buf = |ftbuf: Option<Buf>| {
        // Switch back before the buffer is wiped.
        drop(switch.take());
        if let Some(ftbuf) = ftbuf {
            wipe_ft_buf(ftbuf);
        }
    };
    if let Err(e) = made {
        leave_ft_buf(ftbuf);
        return Err(e);
    }

    // A filetype cannot be combined with `buf` or `win`, so the request
    // names nothing wherever the scratch buffer exists.
    let from = match ftbuf {
        None => target.target(),
        Some(ftbuf) => {
            debug_assert!(target.target().is_none(), "!from");
            Some(OptionTarget::Buf(ftbuf))
        }
    };
    let read = get_option_value_for(target.opt_idx, target.opt_flags, from);
    if ftbuf.is_some() {
        leave_ft_buf(ftbuf);
    }
    Ok(read?.into_object())
}

/// The value an option's API caller gave, as the option's own value: a
/// list option takes an array of its items, a key-value or flag option a
/// dict; both are joined into the string `:set` would take. `Err` for a
/// value of a type the option cannot be given.
///
/// For `operation = "remove"` on a key-value option, a bare key matches
/// the item it names whatever its value (`:set-=` matches `key:`).
fn optval_from_obj(opt_idx: OptIndex, o: &Object, op: SetOp) -> Result<OptVal, ()> {
    let flags = get_option(opt_idx).flags;
    let is_list = flags & (OPT_FLAG_COMMA | OPT_FLAG_FLAG_LIST) != 0;
    // A dict option takes a dict even where it is not a key:value list.
    let is_map = flags & OPT_FLAG_COLON != 0 || !get_option(opt_idx).schema.is_empty();
    let is_flaglist = flags & OPT_FLAG_FLAG_LIST != 0;
    let is_comma = flags & OPT_FLAG_COMMA != 0;
    let allow_dup = flags & OPT_FLAG_NO_DUP == 0;
    // A bare flag list ('shortmess') runs its flags together.
    let separator: &[u8] = if is_flaglist && !is_comma { b"" } else { b"," };

    let type_ok = match o {
        Object::Nil => return Ok(OptVal::Nil),
        Object::Boolean(_) => option_has_type(opt_idx, OPT_VAL_TYPE_BOOLEAN),
        Object::Integer(_) => option_has_type(opt_idx, OPT_VAL_TYPE_NUMBER),
        // 'wildchar' and 'wildcharm' take a key by its name.
        Object::String(_) => {
            option_has_type(opt_idx, OPT_VAL_TYPE_STRING)
                || opt_idx == OPT_WILDCHAR
                || opt_idx == OPT_WILDCHARM
        }
        Object::Array(_) => is_list,
        Object::Dict(_) => is_map || is_flaglist,
        // A Lua function is a callback option's value, and no other's.
        Object::LuaRef(_) => is_callback_option(opt_idx),
        _ => false,
    };
    if !type_ok {
        return Err(());
    }
    if let Object::LuaRef(reference) = o {
        // A reference of its own, stored as the option's `Callback`.
        return Ok(OptVal::Lua(LuaFn::new_ref(*reference)));
    }

    let mut text: Vec<u8> = match o {
        Object::Boolean(b) => return Ok(OptVal::Boolean(Some(*b))),
        Object::Integer(n) => return Ok(OptVal::Number(*n)),
        Object::String(s) => s.as_bytes().to_vec(),
        Object::Array(items) => {
            let mut parts: Vec<&[u8]> = Vec::with_capacity(items.len());
            for item in items.iter() {
                let Some(item) = item.as_string() else {
                    return Err(());
                };
                let item = item.as_bytes();
                if allow_dup || !parts.contains(&item) {
                    parts.push(item);
                }
            }
            parts.join(separator)
        }
        Object::Dict(dict) => {
            let mut parts: Vec<Vec<u8>> = Vec::with_capacity(dict.len());
            for pair in dict.iter() {
                let key = pair.key.bytes();
                match &pair.value {
                    // A flag set names the keys whose value is truthy.
                    value if is_flaglist => {
                        if !matches!(value, Object::Nil | Object::Boolean(false)) {
                            parts.push(key.to_vec());
                        }
                    }
                    Object::String(value) => parts.push([key, b":", value.as_bytes()].concat()),
                    Object::Integer(n) => parts.push([key, format!(":{n}").as_bytes()].concat()),
                    // A bare flag of a key-value option: present or not.
                    Object::Boolean(true) => parts.push(key.to_vec()),
                    Object::Boolean(false) | Object::Nil => {}
                    _ => return Err(()),
                }
            }
            // A dict has no order, so the result is sorted to be the same
            // every time; a bare flag list keeps the caller's order.
            if is_map || is_comma {
                parts.sort();
            }
            parts.join(separator)
        }
        _ => unreachable!("refused above"),
    };

    if op == OP_REMOVING && is_map && !text.contains(&b':') {
        text.push(b':');
    }
    Ok(OptVal::from_bytes(&text))
}

/// An option value in the shape the API answers with: a list option as an
/// array of its items, a key-value, dict or flag option as a dict (a key's
/// value stays a string; a bare flag is `true`), anything else as itself.
///
/// The structure is read off the value as given: a list splits on every
/// comma, so an item holding an escaped one (`,,` in 'isfname') comes back
/// in pieces.
// `nvim__option_to_object` is an API method's own name, bound into `vim.api`.
#[allow(non_snake_case)]
pub fn nvim__option_to_object(name: ApiString, value: Object) -> Result<Object, Error> {
    let opt_idx = find_option(name.as_cstr());
    if opt_idx == OPT_INVALID {
        let name = msg_cstr(name.as_cstr());
        return Err(api_error!(ERROR_TYPE_VALIDATION, "Unknown option '{name}'"));
    }
    let Object::String(text) = &value else {
        return Ok(value);
    };
    Ok(option_text_to_object(opt_idx, text.as_bytes()))
}

/// [`nvim__option_to_object`] for a string value.
fn option_text_to_object(opt_idx: OptIndex, text: &[u8]) -> Object {
    let opt = get_option(opt_idx);
    let flags = opt.flags;
    let text = text.split(|&b| b == 0).next().unwrap_or_default();
    if flags & (OPT_FLAG_COMMA | OPT_FLAG_FLAG_LIST) == 0 {
        return Object::string(ApiString::from(text));
    }
    if flags & OPT_FLAG_FLAG_LIST != 0 && flags & OPT_FLAG_COMMA == 0 {
        // Each character a flag.
        let mut dict = DictBuilder::with_capacity(text.len());
        for flag in text.chunks(1) {
            dict.insert(flag, Object::boolean(true));
        }
        return Object::dict(dict);
    }
    let as_map =
        flags & OPT_FLAG_COLON != 0 || flags & OPT_FLAG_FLAG_LIST != 0 || !opt.schema.is_empty();
    let mut items = Vec::new();
    let mut dict = DictBuilder::with_capacity(0);
    let mut rest = text;
    while !rest.is_empty() {
        let (item, after) = split_option_part(rest, text.len() + 1, b",");
        rest = after;
        if item.is_empty() {
            continue;
        }
        if !as_map {
            items.push(Object::string(ApiString::from(&item[..])));
            continue;
        }
        let (key, value) = match item.iter().position(|&b| b == b':') {
            Some(colon) => (&item[..colon], Some(&item[colon + 1..])),
            None => (&item[..], None),
        };
        let value = match value {
            // A comma flag list ('whichwrap'): each item a flag.
            _ if flags & OPT_FLAG_FLAG_LIST != 0 => Object::boolean(true),
            None => Object::boolean(true),
            // Sub-values are not typed: what is exposed is the structure.
            Some(value) => Object::string(ApiString::from(value)),
        };
        dict.insert(key, value);
    }
    if as_map {
        Object::dict(dict)
    } else {
        Object::array(items)
    }
}

/// Set option `name` to `value`, at whatever scope `opts` names, answering
/// the value set in its structured form. `operation` amends the old value
/// as `:set+=`, `:set^=` and `:set-=` do; `dry_run` only vets the value.
pub fn nvim_set_option_value(
    channel_id: uint64_t,
    name: ApiString,
    value: Object,
    opts: &mut KeyDict_option,
) -> Result<Object, Error> {
    let accepts = Accepts {
        tab: true,
        filetype: false,
        set: true,
    };
    let target = option_target(opts, name.as_cstr(), accepts)?;
    let (opt_idx, operation) = (target.opt_idx, target.operation);
    // Setting a window-local option without saying local or global writes the
    // local value, where *reading* one falls back to the global.
    let mut opt_flags = target.opt_flags;
    if target.scope == OPT_SCOPE_WIN
        && opt_flags.is_empty()
        && option_has_scope(opt_idx, OPT_SCOPE_GLOBAL)
    {
        opt_flags = OptionSetFlags::LOCAL;
    }

    // The value is merged with what the named buffer or window holds, not
    // the current one's.
    let buf = target.buf.unwrap_or_else(Buf::current);
    let win = target.win.unwrap_or_else(Win::current);
    let varp = get_varp_from(opt_idx, buf, win);

    // `:set-=` removes a run of items; the API removes each given item
    // wherever it is, one at a time, each from the previous result.
    let items: Vec<Object> = match (&value, operation) {
        (Object::Array(items), OP_REMOVING) if !items.is_empty() => items
            .iter()
            .map(|item| Object::array([item.clone()]))
            .collect(),
        (Object::Dict(dict), OP_REMOVING) if !dict.is_empty() => dict
            .iter()
            .map(|pair| Object::dict(ApiDict::from(vec![pair.clone()])))
            .collect(),
        _ => vec![value.clone()],
    };

    let mut merged = OptVal::Nil;
    for (i, item) in items.iter().enumerate() {
        let Ok(right) = optval_from_obj(opt_idx, item, operation) else {
            return Err(err_expected(
                name.as_cstr(),
                c"a valid type",
                Some(api_typename(value.kind())),
            ));
        };
        // A string or number is merged as the command line would: the
        // first item onto the option's value, each later one onto the
        // running result.
        let arg = match right {
            OptVal::Nil => continue,
            // A callback option set to a Lua function: nothing to merge,
            // as with a boolean.
            OptVal::Boolean(_) | OptVal::Lua(_) => {
                merged = right;
                continue;
            }
            OptVal::String(text) => {
                let escaped = escape_option_str_cmdline(text.as_cstr());
                [b"=", &escaped[..]].concat()
            }
            OptVal::Number(n) => format!("={n}").into_bytes(),
        };
        let oldval = if i == 0 {
            slot_value(opt_idx, varp)
        } else {
            core::mem::replace(&mut merged, OptVal::Nil)
        };
        merged = merge_option_value(opt_idx, opt_flags, &arg, operation, varp, &oldval)
            .map_err(|errmsg| Error::validation(&errmsg.to_cstring()))?;
    }

    if target.dry_run {
        // nil on a global-local option would unset its local value, which
        // upstream carries as its `Unset` object and answers as nil; the
        // validation here turns it into the per-type sentinel.
        let unsets_local = merged.is_nil() && option_is_global_local(opt_idx);
        let mut args = OptSet::new(opt_idx, opt_flags, merged);
        (args.os_buf, args.os_win) = (buf, win);
        let vetted = validate_and_prepare_option_value(&mut args);
        merged = args.os_newval;
        vetted.map_err(|errmsg| Error::exception(&errmsg.to_cstring()))?;
        if unsets_local {
            merged = OptVal::Nil;
        }
    } else if let Some(tab) = target.tab.filter(|tab| !tab.is_current()) {
        // Another tab page keeps its 'cmdheight' until it is entered, and
        // entering it is what applies it.
        debug_assert!(opt_idx == OPT_CMDHEIGHT);
        let OptVal::Number(height) = merged else {
            return Err(Error::validation(c"'cmdheight' requires a Number"));
        };
        tab.set_tp_ch_used(height);
    } else {
        // Whoever made this API call owns the write, so that `:verbose set`
        // names them rather than whatever ran last.
        let _sctx = api_set_sctx(channel_id);
        let replaced = operation == OP_NONE;
        let value = merged.clone();
        set_option_value_for(
            name.as_bytes(),
            opt_idx,
            value,
            opt_flags,
            target.target(),
            replaced,
        )?;
    }

    // The value in its structured (list/map/set) form.
    match merged {
        OptVal::String(text) => Ok(option_text_to_object(opt_idx, text.as_bytes())),
        merged => Ok(merged.into_object()),
    }
}

/// Every option's metadata, keyed by name.
pub fn nvim_get_all_options_info() -> ApiDict {
    get_all_vimoptions()
}

/// Option `name`'s metadata, as seen at whatever scope `opts` names.
pub fn nvim_get_option_info2(name: ApiString, opts: &mut KeyDict_option) -> Result<ApiDict, Error> {
    let accepts = Accepts {
        tab: false,
        filetype: false,
        set: false,
    };
    let target = option_target(opts, name.as_cstr(), accepts)?;
    // The metadata is read off a buffer and a window whatever the scope, so
    // the two the caller did not name default to the current ones.
    let buf = target.buf.unwrap_or_else(Buf::current);
    let win = target.win.unwrap_or_else(Win::current);
    get_vimoption(name, target.opt_flags, buf, win)
}
