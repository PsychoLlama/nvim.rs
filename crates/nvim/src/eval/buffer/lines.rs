//! Reading and writing buffer text: `getbufline()`, `setbufline()`,
//! `appendbufline()`, `deletebufline()` and their current-buffer forms.

#![forbid(unsafe_code)]

use super::*;
use crate::eval::funcs::builtin::EvalFuncData;
use crate::eval::typval::{ListRef, list_len};
use crate::memline::{Lines, ml_append_text, ml_get_len, ml_replace_buf_text};
use crate::memory::{ThinCString, XString};
use crate::narrow::len_as_int;
use crate::os::libc::ptrdiff_t;
use crate::types::{ColNr, LineNr, TypVal};
use crate::types::{VAR_LIST, VAR_STRING};

/// Set or append lines in buffer `buffer`, from `lines` — any type, converted to
/// a string, or a List of them.
///
/// `result` ends 0 when every line went in and 1 otherwise, which is what all
/// four builtins answer.
pub(crate) fn set_buffer_lines(
    buffer: Option<Buf>,
    lnum_arg: LineNr,
    append: bool,
    lines: &TypVal,
    result: &mut TypVal,
) {
    // Appending below the last representable line is past any buffer's end:
    // it fails like any line past the end.
    let lnum = lnum_arg.checked_add(i32::from(append));
    let is_curbuf: bool = buffer == Buf::current_or_none();
    let unloaded = |b: Buf| !is_curbuf && b.ml().ml_mfp.is_none();
    let Some(target) = buffer.filter(|&b| !unloaded(b)) else {
        result.write_number(1);
        return;
    };
    let Some(lnum) = lnum.filter(|&lnum| lnum >= LineNr::ONE) else {
        result.write_number(1);
        return;
    };
    let cob = (!is_curbuf).then(|| SavedBufferState::prepare(target));
    let append_lnum: LineNr = if append {
        lnum - 1
    } else {
        Buf::current().line_count()
    };
    // A List argument is walked through a handle of its own: the body below
    // runs autocommands, which may edit -- or drop -- the very list.
    let list = if lines.v_type() == VAR_LIST {
        lines.list_handle()
    } else {
        None
    };
    // An empty List sets nothing; any other argument is converted to a
    // String up front, a List's items one at a time.
    let is_list = lines.v_type() == VAR_LIST;
    if !is_list || list_len(list.as_ref().map(ListRef::read).as_deref()) != 0 {
        let line = (!is_list).then(|| typval_tostring(Some(lines), false));
        let into = LinesInto {
            buffer,
            is_curbuf,
            append,
            append_lnum,
        };
        into.put(lnum, line, list.as_ref(), result);
    }
    if let Some(cob) = cob {
        cob.restore();
    }
}

/// Where [`set_buffer_lines`] puts its lines, the target being current.
#[derive(Debug)]
struct LinesInto {
    buffer: Option<Buf>,
    is_curbuf: bool,
    append: bool,
    /// The line the appended lines go below, for the marks and cursors.
    append_lnum: LineNr,
}

impl LinesInto {
    /// Set or append `line` (a String argument) or each item of `list` from
    /// `lnum` on, then fix up the marks and cursors the appended lines move.
    fn put(
        &self,
        mut lnum: LineNr,
        mut line: Option<XString>,
        list: Option<&ListRef>,
        result: &mut TypVal,
    ) {
        let LinesInto {
            buffer,
            is_curbuf,
            append,
            append_lnum,
        } = *self;
        let mut added: c_int = 0;
        let mut at: usize = 0;
        loop {
            if let Some(list) = list {
                // Re-read the items every time, as upstream does.
                let read = list.read();
                let Some(item) = read.items().get(at) else {
                    break;
                };
                line = Some(typval_tostring(Some(&item.li_tv), false));
                drop(read);
                at += 1;
            }
            result.write_number(1);
            let Some(text) = line.as_ref() else { break };
            if lnum > Buf::current().line_count() + 1 {
                break;
            }
            let text = text.as_cstr().to_bytes();
            if U_SYNC_ONCE.get() == 2 {
                U_SYNC_ONCE.set(1);
                u_sync(true);
            }
            if !append && lnum <= Buf::current().line_count() {
                let old_len = ml_get_len(lnum);
                if u_savesub(lnum).is_ok()
                    && ml_replace_buf_text(Buf::current(), lnum, text).is_ok()
                {
                    inserted_bytes(lnum, ColNr::ZERO, old_len.get(), len_as_int(text.len()));
                    if is_curbuf && lnum == Win::current().cursor().lnum() {
                        check_cursor_col(Win::current());
                    }
                    result.write_number(0);
                }
            } else if added > 0 || u_save(lnum - 1, lnum).is_ok() {
                added += 1;
                if ml_append_text(lnum - 1, text).is_ok() {
                    result.write_number(0);
                }
            }
            if list.is_none() {
                break;
            }
            lnum += 1;
        }
        if added > 0 {
            appended_lines_mark(append_lnum, added);
            // Only the current window of the current buffer follows the
            // insertion; the others keep looking at the line they were on.
            for wp in tab_windows() {
                if Some(wp.w_buffer()) == buffer
                    && (!wp.w_buffer().is_current() || wp.is_current())
                    && wp.cursor().lnum() > append_lnum
                {
                    wp.cursor().set_lnum(wp.cursor().lnum() + added);
                }
            }
            check_cursor_col(Win::current());
            update_topline(Win::current());
        }
    }
}

/// `setbufline()` and `appendbufline()`, which differ only in `append`.
fn buf_set_append_line(args: &[TypVal], result: &mut TypVal, append: bool) {
    let did_emsg_before = DID_EMSG.get();
    let Some(buf) = arg_buf(args, 0, 0) else {
        result.write_number(1);
        return;
    };
    // The line number is resolved against the named buffer, and a bad one
    // reports; only then is anything written.
    let lnum = arg_lnum_buf(args, 1, Some(buf));
    if DID_EMSG.get() == did_emsg_before {
        set_buffer_lines(Some(buf), lnum, append, &args[2], result);
    } else {
        result.write_number(1); // FAIL
    }
}

/// Lines `start..=end` of `buffer`, as a List or as one String.
fn get_buffer_lines(
    buffer: Option<Buf>,
    mut start: LineNr,
    mut end: LineNr,
    retlist: bool,
    result: &mut TypVal,
) {
    result.write_empty(if retlist { VAR_LIST } else { VAR_STRING });
    result.write_string(None);
    let Some(buffer) = buffer.filter(|b| b.ml().ml_mfp.is_some()) else {
        if retlist {
            tv_list_alloc_ret(result, 0);
        }
        return;
    };
    if start < LineNr::ZERO || end < start {
        if retlist {
            tv_list_alloc_ret(result, 0);
        }
        return;
    }
    let mut text = Lines::in_buffer(buffer);
    if !retlist {
        let line = (start >= LineNr::ONE && start <= buffer.line_count())
            .then(|| ThinCString::from_bytes(&text.line(start)));
        result.write_string(line);
        return;
    }
    start = start.max(LineNr::ONE);
    end = end.min(buffer.line_count());
    let mut list = tv_list_alloc_ret(result, (end - start + 1) as ptrdiff_t);
    for lnum in start.through(end) {
        list.push_bytes(Some(&text.line(lnum)));
    }
}

/// `getbufline()` when `retlist`, `getbufoneline()` otherwise.
fn getbufline(args: &[TypVal], result: &mut TypVal, retlist: bool) {
    let did_emsg_before = DID_EMSG.get();
    let buf = arg_buf_chk(args, 0);
    // No buffer: the line arguments are not evaluated, so they cannot fail.
    let (mut lnum, mut end) = (LineNr::ONE, LineNr::ONE);
    if buf.is_some() {
        lnum = arg_lnum_buf(args, 1, buf);
        if DID_EMSG.get() > did_emsg_before {
            return;
        }
        end = if args.len() > 2 {
            arg_lnum_buf(args, 2, buf)
        } else {
            lnum
        };
    }
    get_buffer_lines(buf, lnum, end, retlist, result);
}

/// `append({lnum}, {string/list})`.
pub fn f_append(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let did_emsg_before = DID_EMSG.get();
    let lnum = arg_lnum(args, 0);
    if DID_EMSG.get() == did_emsg_before {
        set_buffer_lines(Buf::current_or_none(), lnum, true, &args[1], result);
    } else {
        result.write_number(1); // FAIL
    }
}

/// `appendbufline({buf}, {lnum}, {string/list})`.
pub fn f_appendbufline(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    buf_set_append_line(args, result, true);
}

/// `setbufline({buf}, {lnum}, {string/list})`.
pub fn f_setbufline(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    buf_set_append_line(args, result, false);
}

/// `setline({lnum}, {string/list})`.
pub fn f_setline(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let did_emsg_before = DID_EMSG.get();
    let lnum = arg_lnum(args, 0);
    if DID_EMSG.get() == did_emsg_before {
        set_buffer_lines(Buf::current_or_none(), lnum, false, &args[1], result);
    } else {
        result.write_number(1); // FAIL
    }
}

/// `getline({lnum} [, {end}])` — one String, or a List for a range.
pub fn f_getline(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let lnum = arg_lnum(args, 0);
    // One argument answers a string, a range answers a list.
    let (end, retlist) = if args.len() > 1 {
        (arg_lnum(args, 1), true)
    } else {
        (lnum, false)
    };
    get_buffer_lines(Buf::current_or_none(), lnum, end, retlist, result);
}

/// `getbufline({buf}, {lnum} [, {end}])`.
pub fn f_getbufline(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    getbufline(args, result, true);
}

/// `getbufoneline({buf}, {lnum})`.
pub fn f_getbufoneline(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    getbufline(args, result, false);
}

/// `deletebufline({buf}, {first} [, {last}])` — 0 when the lines went.
pub fn f_deletebufline(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_number(1);
    let did_emsg_before = DID_EMSG.get();
    let Some(buf) = arg_buf(args, 0, 0) else {
        return;
    };
    let first = arg_lnum_buf(args, 1, Some(buf));
    if DID_EMSG.get() > did_emsg_before {
        return;
    }
    let mut last = if args.len() > 2 {
        arg_lnum_buf(args, 2, Some(buf))
    } else {
        first
    };
    let loaded = buf.ml().is_open();
    let count = buf.line_count();
    if !loaded || first < LineNr::ONE || first > count || last < first {
        return;
    }
    let is_curbuf = Some(buf) == Buf::current_or_none();
    let cob = (!is_curbuf).then(|| SavedBufferState::prepare(buf));
    last = last.min(Buf::current().line_count());
    let count = last - first + 1;
    if U_SYNC_ONCE.get() == 2 {
        U_SYNC_ONCE.set(1);
        u_sync(true);
    }
    if u_save(first - 1, last + 1).is_ok() {
        // Every delete takes the same line number: the lines below move
        // up.
        for _ in first.through(last) {
            let _ = ml_delete_flags(first, ML_DEL_MESSAGE);
        }
        // Pull every cursor that was inside or after the deleted range
        // back onto a line that still exists.
        for wp in tab_windows().filter(|wp| wp.w_buffer() == buf) {
            if wp.cursor().lnum() > last {
                wp.cursor().set_lnum(wp.cursor().lnum() - count);
            } else if wp.cursor().lnum() > first {
                wp.cursor().set_lnum(first);
            }
            let line_count = wp.buffer().line_count();
            if wp.cursor().lnum() > line_count {
                wp.cursor().set_lnum(line_count);
            }
        }
        check_cursor_col(Win::current());
        deleted_lines_mark(first, count);
        result.write_number(0);
    }
    if let Some(cob) = cob {
        cob.restore();
    }
}
