//! `:undolist` and the `undofile()`/`undotree()` builtins.
//!
//! The read-only view of the undo tree: three ways of asking what is in it
//! and one of asking where it would be stored.

#![forbid(unsafe_code)]

use crate::eval::funcs::builtin::EvalFuncData;
use crate::eval::typval::ListRef;
use crate::os::libc::ptrdiff_t;
use crate::types::{ExArg, LineNr, TypVal, VarNumber};
use std::ffi::CString;

use super::file::u_get_undo_file_name;
use super::*;
use crate::eval::typval::NumBuf;
use crate::highlight_group::HLF_T;
use crate::memory::ThinCString;
use crate::message::msg_put_ascii;
use crate::types::{LIST_LEN_MAY_KNOW, VAR_STRING};
use crate::undo::node::UndoTree;
use crate::winlayer::Buf;

/// One `:undolist` row: the change's number, how many changes deep
/// in the tree it sits, when it was made, and — if it was ever written out —
/// which file write it belongs to.
fn undolist_row(change: &UndoChange, changes: c_int) -> CString {
    let mut row = format!("{:>6} {:>7}  ", change.number(), changes).into_bytes();
    // What a 64-byte scratch buffer held.
    row.extend_from_slice(&undo_time_text(change.time, 64));
    if change.save > 0 {
        // The "saved" column starts at 33, however long the time took.
        row.resize(row.len().max(33), b' ');
        row.extend_from_slice(format!("  {:>3}", change.save).as_bytes());
    }
    CString::new(row).expect("a row is digits, spaces and a time with no NUL")
}

/// `:undolist` — every leaf of the undo tree, oldest first.
pub fn ex_undolist(_excmd: &mut ExArg) {
    let buf = Buf::current();
    // A leaf is a change that nothing was made after.
    let is_leaf = |change: &UndoChange| change.links().newer.is_none();
    let mut rows: Vec<CString> = buf
        .undo()
        .iter()
        .filter(|visit| is_leaf(visit.change))
        .map(|visit| undolist_row(visit.change, visit.depth))
        .collect();

    msg_ext_set_kind(c"list_cmd");
    if rows.is_empty() {
        msg(gettext(c"Nothing to undo"), 0);
        return;
    }
    // The walk reaches the branches in tree order, not in sequence order.
    rows.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    msg_start();
    let heading = gettext(c"number changes  when               saved");
    msg_str_hl(heading, HLF_T, false);
    for row in &rows {
        if GOT_INT.get() {
            break;
        }
        msg_put_ascii(b'\n');
        if GOT_INT.get() {
            break;
        }
        msg_str(row);
    }
    msg_end();
}

/// One branch of the tree as `undotree()` reports it: a list of dictionaries,
/// newest change first, each carrying its own alternate branch under `alt`.
///
/// Every dictionary gets its keys in one fixed order — `seq`, `time`, then
/// `newhead`/`curhead`/`save`/`alt` where they apply — which is the order
/// upstream adds them in.
fn eval_tree(undo: &UndoTree, first: Link) -> ListRef {
    let list = tv_list_alloc(LIST_LEN_MAY_KNOW as ptrdiff_t);
    let mut link = first;
    while let Some(change) = undo.change(link) {
        let dict = tv_dict_alloc();
        let number = VarNumber::from(change.number());
        let _ = dict.edit().add_number(b"seq", number);
        let _ = dict.edit().add_number(b"time", change.time);
        if link == undo.newest() {
            let _ = dict.edit().add_number(b"newhead", 1);
        }
        if link == undo.current() {
            let _ = dict.edit().add_number(b"curhead", 1);
        }
        if change.save > 0 {
            let save = VarNumber::from(change.save);
            let _ = dict.edit().add_number(b"save", save);
        }
        let links = change.links();
        if links.next_branch.is_some() {
            let alt = eval_tree(undo, links.next_branch);
            let _ = dict.edit().add_list(b"alt", Some(alt));
        }
        list.edit().push_dict(Some(dict));
        link = links.newer;
    }
    list
}

/// `undofile({name})` — where the undo file for `{name}` would be written.
pub fn f_undofile(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut numbuf = NumBuf::new();
    result.write_empty(VAR_STRING);
    let fname = numbuf.string(&args[0]);
    if fname.is_empty() {
        result.write_string(None);
        return;
    }
    let ffname = full_name_save(fname, true);
    let undo_file = u_get_undo_file_name(Some(ffname.as_cstr()), false);
    result.write_string(undo_file.map(|name| ThinCString::from_bytes(&name)));
}

/// `undotree([{buf}])` — the whole tree, plus where in it the buffer sits.
pub fn f_undotree(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    tv_dict_alloc_ret(result);
    let buf = match args.first() {
        Some(tv) => get_buf_arg(tv),
        None => Buf::current_or_none(),
    };
    let Some(buf) = buf else { return };
    let undo = buf.undo();
    let entries = eval_tree(&undo, undo.oldest());
    let Some(mut dict) = result.dict_mut() else {
        return;
    };
    let _ = dict.add_number(b"synced", VarNumber::from(undo.is_closed()));
    let _ = dict.add_number(b"seq_last", VarNumber::from(undo.last_number()));
    let _ = dict.add_number(b"save_last", VarNumber::from(undo.last_save()));
    let _ = dict.add_number(b"seq_cur", VarNumber::from(undo.number()));
    let _ = dict.add_number(b"time_cur", undo.time());
    let _ = dict.add_number(b"save_cur", VarNumber::from(undo.save()));
    drop(undo);
    let _ = dict.add_list(b"entries", Some(entries));
}

/// The change that goes with what happens to `buffer` now, making one if the
/// buffer has none yet. `None` when undo is off for the buffer.
///
/// `extmark` hangs its undo records off the answer, looked up through the
/// buffer as it needs it.
pub fn u_force_change(buffer: Buf) -> Option<Link> {
    let nearest = |b: Buf| {
        let undo = b.undo();
        undo.change(undo.nearest()).map(UndoChange::link)
    };
    if let Some(link) = nearest(buffer) {
        return Some(link);
    }
    // Nothing to hang it on: force a change, even if it has no lines.
    let _ = u_savecommon(buffer, LineNr::ZERO, LineNr::ONE, LineNr::ONE, true);
    let link = nearest(buffer);
    assert!(
        link.is_some() || get_undolevel(buffer) <= 0,
        "u_savecommon made no change while undo was enabled"
    );
    link
}
