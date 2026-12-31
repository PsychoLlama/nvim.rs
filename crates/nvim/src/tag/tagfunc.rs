//! `'tagfunc'`, the user-supplied tag lookup.
//!
//! [`find_tagfunc_tags`] calls the option's callback instead of reading any
//! tags file, validates what comes back — a list of dictionaries with at
//! least `name`, `filename` and `cmd` — and writes each one out in the
//! same shape a tags file line would have had.

#![forbid(unsafe_code)]

use super::*;
use crate::eval::typval::{CallFrame, TV_INITIAL_VALUE};
use crate::option::vars::P_TFU;
use crate::regexp::skip_regexp_at;
use crate::types::CopyId;
use crate::types::TypVal;
use crate::types::{SPECIAL_VAR_NULL, VAR_DICT, VAR_LIST, VarLock};
use crate::winlayer::{Buf, Win};
use core::ffi::{CStr, c_int};

/// Whether a `'tagfunc'` call is in progress.
///
/// It must not start another, and it must not be allowed to rewrite the
/// tag stack it is being asked to fill.
pub(crate) static TAGFUNC_RUNNING: GlobalCell<bool> = GlobalCell::new(false);

/// The error every malformed `'tagfunc'` answer is reported with.
const E_INVALID_RETURN: &CStr = c"E987: Invalid return value from tagfunc";

/// Mark the global `'tagfunc'` callback so the collector keeps it.
pub fn set_ref_in_tagfunc(copy_id: CopyId) -> bool {
    P_TFU.with(|cb| set_ref_in_callback(cb, copy_id, None, None))
}

/// What `'tagfunc'` said.
#[derive(Debug)]
pub(crate) enum TagfuncAnswer {
    /// It answered `v:null`: read the tags files after all.
    Declined,
    /// There is no usable function, or the call failed.
    Unusable,
    /// The tags it found, up to the first malformed one.
    Tags(Vec<Found>),
}

/// Ask `'tagfunc'` for the tags matching `pat`, instead of reading a file.
///
/// Every answer is kept: filtering is the function's own job. `buf_ffname`
/// is the caller's copy of the buffer name the function is told about.
pub(crate) fn find_tagfunc_tags(
    pat: &CStr,
    flags: TagFlags,
    buf_ffname: Option<&CStr>,
) -> TagfuncAnswer {
    if !Buf::current().read().b_p_tfu.is_set() {
        return TagfuncAnswer::Unusable;
    }

    // Which of "c" (the tag is at the cursor), "i" (insert-mode
    // completion) and "r" (the pattern is a regexp) apply.
    let mut flag_string = Vec::with_capacity(3);
    for (wanted, flag) in [
        (G_TAG_AT_CURSOR.get(), b'c'),
        (flags.has(TagFlags::INS_COMP), b'i'),
        (flags.has(TagFlags::REGEXP), b'r'),
    ] {
        if wanted {
            flag_string.push(flag);
        }
    }

    let info = tv_dict_alloc_lock(VarLock::Fixed);
    if !flags.has(TagFlags::INS_COMP) {
        // The tag stack entry the jump came from, whose `user_data` the
        // function may want. One past the top means nothing was popped,
        // so the newest entry is the interesting one.
        let win = Win::current();
        let at = match win.w_tagstackidx() {
            at if at == win.w_tagstacklen() => at - 1,
            at => at,
        };
        let held = win.read();
        let user_data = (win.w_tagstacklen() > 0)
            .then(|| usize::try_from(at).ok())
            .flatten()
            .and_then(|at| held.w_tagstack.get(at))
            .and_then(|from| from.user_data.as_ref());
        if let Some(user_data) = user_data {
            let _ = info.edit().add_str(b"user_data", Some(user_data.as_cstr()));
        }
    }
    if let Some(buf_ffname) = buf_ffname {
        let _ = info.edit().add_str(b"buf_ffname", Some(buf_ffname));
    }
    // Copies of the pattern and the flags and a reference to the
    // dictionary, all of which the frame releases.
    let mut args = CallFrame::<3>::new();
    args.push_owned(TypVal::string_from(pat.to_bytes()));
    args.push_owned(TypVal::string_from(&flag_string));
    args.push_owned(TypVal::dict(Some(info.clone())));

    let mut rettv = TV_INITIAL_VALUE;
    let save_pos = Win::current().w_cursor();
    // A copy: the function may set 'tagfunc' again.
    let mut callback = Buf::current().read().b_p_tfu.duplicate();
    let called = callback_call(&callback, args.args(), &mut rettv) == Ok(true);
    callback_free(&mut callback);
    // The function may have moved the cursor, or left it somewhere
    // that no longer exists.
    Win::current().set_w_cursor(save_pos);
    check_cursor(Win::current());
    drop(args);
    drop(info);

    if !called {
        return TagfuncAnswer::Unusable;
    }
    if rettv.as_special() == Some(SPECIAL_VAR_NULL) {
        // "Read the tags files after all."
        tv_clear(&mut rettv);
        return TagfuncAnswer::Declined;
    }
    let Some(list) = rettv.list_handle().filter(|_| rettv.v_type() == VAR_LIST) else {
        tv_clear(&mut rettv);
        tag_emsg(E_INVALID_RETURN);
        return TagfuncAnswer::Unusable;
    };

    let mut tags = Vec::new();
    for li in list.read().items() {
        let parsed = (li.li_tv.v_type() == VAR_DICT)
            .then(|| li.li_tv.dict_handle())
            .flatten()
            .and_then(|d| tag_of(&d.read(), flags));
        let Some(found) = parsed else {
            tag_emsg(E_INVALID_RETURN);
            break;
        };
        // Every match is kept, and none is offered to the duplicate
        // set: `'tagfunc'` does its own filtering.
        tags.push(found);
    }

    drop(list);
    tv_clear(&mut rettv);
    TagfuncAnswer::Tags(tags)
}

/// Write one result dictionary out as a match.
///
/// The shape is the one a tags file line would have had, with the tags
/// file name empty: `name<TAB>file<TAB>cmd`, and then `;"` and the
/// remaining fields when there are any. A `'tagfunc'` match is always a
/// global match in another file.
///
/// Answers `None` when the dictionary is missing `name`, `filename` or
/// `cmd`, or its `cmd` cannot be stored in a tag line.
fn tag_of(d: &Dict, flags: TagFlags) -> Option<Found> {
    let fields = string_fields(d);
    let mut name = None;
    let mut fname = None;
    let mut cmd = None;
    let mut kind = None;
    let mut has_extra = false;

    for field in &fields {
        match field.key {
            b"name" => name = Some(field.value),
            b"filename" => fname = Some(field.value),
            b"cmd" => cmd = Some(field.value),
            b"kind" => {
                has_extra = true;
                kind = Some(field.value);
            }
            _ => has_extra = true,
        }
    }
    let (Some(name), Some(fname), Some(cmd)) = (name, fname, cmd) else {
        return None;
    };
    let cmdkind = tagfunc_cmd_kind(cmd)?;

    if flags.has(TagFlags::NAMES) {
        // Only the name is wanted.
        return Some(Found::new(name.to_bytes().to_vec(), MT_GL_OTH));
    }

    // An empty tags file name, and the line.
    let mut out = vec![0];
    out.extend_from_slice(name.to_bytes());
    out.push(b'\t');
    out.extend_from_slice(fname.to_bytes());
    out.push(b'\t');
    out.extend_from_slice(cmd.to_bytes());
    if cmdkind == TagCmd::Generic {
        out.push(b'|'); // terminate the command
    }
    if cmdkind == TagCmd::Generic || has_extra {
        out.extend_from_slice(b";\"");
        if let Some(kind) = kind {
            out.push(b'\t');
            out.extend_from_slice(kind.to_bytes());
        }
        for field in &fields {
            if matches!(field.key, b"name" | b"filename" | b"cmd" | b"kind") {
                continue;
            }
            out.push(b'\t');
            out.extend_from_slice(field.key);
            out.push(b':');
            out.extend_from_slice(field.value.to_bytes());
        }
    }
    Some(Found::new(out, MT_GL_OTH))
}

/// What a `'tagfunc'` result's `cmd` is, as a tags file line would hold it.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum TagCmd {
    /// A line number or a `/pat/`/`?pat?`: stored as it is.
    Address,
    /// Any other Ex command: stored with a `|` to terminate it, so the
    /// fields after it are not taken for part of it.
    Generic,
}

/// Classify `cmd` like a tags file address; `None` for a value that cannot
/// be stored in a tag line at all.
fn tagfunc_cmd_kind(cmd: &CStr) -> Option<TagCmd> {
    let text = cmd.to_bytes_with_nul();
    match text[0] {
        b'0'..=b'9' => {
            let digits = text.iter().take_while(|b| b.is_ascii_digit()).count();
            (text[digits] == 0).then_some(TagCmd::Address)
        }
        delim @ (b'/' | b'?') => {
            // A Tab inside the pattern is fine (Universal Ctags emits one
            // for a tab-indented line); only trailing content after the
            // closing delimiter, which would break the tag line fields, is
            // rejected.
            let end = 1 + skip_regexp_at(&text[1..], c_int::from(delim), 0);
            (text[end] == delim && text[end + 1] == 0).then_some(TagCmd::Address)
        }
        _ if text.iter().any(|b| matches!(b, b'\t' | b'\r' | b'\n')) => None,
        _ => Some(TagCmd::Generic),
    }
}

/// One string-valued entry of a `'tagfunc'` result dictionary, borrowed
/// from the item.
#[derive(Debug)]
struct Field<'a> {
    key: &'a [u8],
    value: &'a CStr,
}

/// The string-valued entries of a dictionary, in hash order.
///
/// Collected once because the match is written in two walks over the
/// same table — the three fields every match has, then the rest — and both
/// skip anything that is not a string.
fn string_fields(d: &Dict) -> Vec<Field<'_>> {
    d.items()
        .filter_map(|item| {
            item.di_tv.string_cstr().map(|value| Field {
                key: item.di_key.bytes(),
                value,
            })
        })
        .collect()
}
