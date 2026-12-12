//! `getmarklist()`, in both its shapes.
//!
//! This is a second, independent surface over the same slots `:marks` prints
//! and `getpos()` reads, and the three do not agree by construction: the
//! column here is 1-based (`getpos()`'s convention), `:marks` prints the
//! internal 0-based one, and a mark that is not set is simply absent rather
//! than reported at line 0.

#![forbid(unsafe_code)]

use crate::buffer::buflist_nr2name;
use crate::eval::typval::{tv_dict_alloc, tv_list_alloc};
use crate::os::libc::ptrdiff_t;
use crate::types::{ColNr, Handle, List, VarNumber};
use crate::winlayer::{Buf, Win};
use core::ffi::CStr;

use super::store::{global_mark, global_mark_names, nth_name, slot};
use super::*;
use crate::types::Failed;
use crate::types::LIST_LEN_MAY_KNOW;

/// Add information about mark `mname` to list `l`.
fn add_mark(
    l: &mut List,
    mname: &CStr,
    pos: Pos,
    bufnr: Option<Handle>,
    fname: Option<&CStr>,
) -> Result<(), Failed> {
    // An unset mark is omitted rather than reported at line 0: the list is
    // "the marks that exist", which is what makes it usable without a filter.
    if pos.lnum <= LineNr::ZERO {
        return Ok(());
    }
    let d_held = tv_dict_alloc();
    l.push_dict(Some(d_held.clone()));
    let lpos = tv_list_alloc(LIST_LEN_MAY_KNOW as ptrdiff_t);
    lpos.edit()
        .push_number(VarNumber::from(Handle::number_of(bufnr)));
    lpos.edit().push_number(VarNumber::from(pos.lnum));
    // 1-BASED, unlike `:marks` and unlike the store. `MAXCOL` — which is
    // what a linewise `'>` carries — is passed through rather than
    // incremented, so it stays recognisable.
    lpos.edit()
        .push_number(VarNumber::from(if pos.col < ColNr::MAX {
            pos.col + 1
        } else {
            ColNr::MAX
        }));
    lpos.edit().push_number(VarNumber::from(pos.coladd));
    let mut d = d_held.edit();
    if d.add_str(b"mark", Some(mname)).is_err()
        || d.add_list(b"pos", Some(lpos)).is_err()
        || fname.is_some_and(|fname| d.add_str(b"file", Some(fname)).is_err())
    {
        return Err(Failed);
    }
    drop(d);
    Ok(())
}

/// Get information about marks local to a buffer.
///
/// `buffer` — Buffer to get the marks from
/// `l` — List to store marks
pub fn get_buf_local_marks(buffer: Buf, l: &mut List) {
    let (buf, win, cur) = (buffer, Win::current(), Buf::current());
    let handle = Some(buf.handle());
    let mut mname: [u8; 3] = *b"' \0";
    for i in 0..NMARKS {
        mname[1] = nth_name(b'a', i);
        let name = CStr::from_bytes_with_nul(&mname).expect("a two-byte mark name");
        let _ = add_mark(l, name, buf.read().b_namedm[slot(i)].mark, handle, None);
    }
    // The context mark is the WINDOW's and is reported against the CURRENT
    // buffer, which is why it is the one row here that does not use `handle`.
    let _ = add_mark(l, c"''", win.w_pcmark(), Some(cur.handle()), None);
    let ticks: [(&CStr, Pos); 5] = [
        (c"'\"", buf.read().b_last_cursor.mark),
        (c"'[", buf.b_op_start()),
        (c"']", buf.b_op_end()),
        (c"'^", buf.read().b_last_insert.mark),
        (c"'.", buf.read().b_last_change.mark),
    ];
    // A prompt buffer's `':` (where the prompt's input starts) sits
    // between the change marks and the Visual ones.
    let prompt = buf_is_prompt(Some(buf)).then(|| (c"':", buf.read().b_prompt_start.mark));
    let visual: [(&CStr, Pos); 2] = [
        (c"'<", buf.b_visual().vi_start),
        (c"'>", buf.b_visual().vi_end),
    ];
    for (name, pos) in ticks.into_iter().chain(prompt).chain(visual) {
        let _ = add_mark(l, name, pos, handle, None);
    }
}

/// Get information about global marks ('A' to 'Z' and '0' to '9')
///
/// `l` — List to store global marks
pub fn get_global_marks(l: &mut List) {
    let mut mname: [u8; 3] = *b"' \0";
    for (i, name) in global_mark_names() {
        let mark = global_mark(i);
        let fnum = mark.fmark.fnum();
        let file = if fnum.is_some() {
            buflist_nr2name(fnum, 1, 1)
        } else {
            mark.file_name().map(XString::from_cstr)
        };
        let Some(file) = file else {
            continue;
        };
        mname[1] = name;
        let mark_text = CStr::from_bytes_with_nul(&mname).expect("a two-byte mark name");
        let _ = add_mark(l, mark_text, mark.fmark.mark, fnum, Some(file.as_cstr()));
    }
}
