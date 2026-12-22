//! `:syntax cluster` — named groups of syntax groups.
//!
//! A cluster is an id above `SYNID_CLUSTER` that stands for a list of other
//! ids, so `contains=@Foo` can be written once and edited in one place.
//! [`syn_combine_list`] is the `contains=`/`add=`/`remove=` set arithmetic, and
//! [`syn_check_cluster`] resolves a name to an id, creating it if needed.

#![forbid(unsafe_code)]

use crate::ascii::ascii_iswhite;
use crate::cstr;
use crate::drawscreen::UPD_SOME_VALID;
use crate::drawscreen::redraw_curbuf_later;
use crate::ex_docmd::ends_excmd;
use crate::message::emsg;
use crate::message_fmt::msg_bytes;
use crate::narrow::as_index;
use crate::narrow::len_as_int;
use crate::os::libc::int16_t;
use crate::semsg;
use crate::syntax::CLUSTER_ADD;
use crate::syntax::CLUSTER_REPLACE;
use crate::syntax::CLUSTER_SUBTRACT;
use crate::syntax::IdList;
use crate::syntax::MAX_CLUSTER_ID;
use crate::syntax::SYNID_CLUSTER;
use crate::syntax::SynCluster;
use crate::syntax::SyntaxError;
use crate::syntax::cur_syn_block;
use crate::syntax::name_in;
use crate::syntax::read_id_list;
use crate::syntax::split_group_name;
use crate::syntax::syn_stack_free_all;
use crate::types::ExArg;
use crate::types::Failed;
use core::ffi::{CStr, c_int};
use i18n::gettext;
use std::ffi::CString;

/// Combine two cluster lists in place: `*clstr1 <op>= clstr2`.
///
/// `list_op` is `CLUSTER_REPLACE`, `CLUSTER_ADD` (union) or
/// `CLUSTER_SUBTRACT` (difference); `clstr2` is consumed either way.
pub(crate) fn syn_combine_list(clstr1: &mut IdList, clstr2: IdList, list_op: c_int) {
    // Degenerate cases: nothing to combine with, or nothing to combine.
    if clstr2.is_none() {
        return;
    }
    if clstr1.is_none() || list_op == CLUSTER_REPLACE {
        if list_op == CLUSTER_REPLACE || list_op == CLUSTER_ADD {
            *clstr1 = clstr2;
        }
        return;
    }

    // Sorting both lets the merge below be linear. `sort_unstable` is
    // sound where a general qsort replacement is not: two equal `int16_t`s
    // are indistinguishable, so every permutation of them is the same
    // array.
    let mut a: Vec<int16_t> = clstr1.ids().into();
    let mut b: Vec<int16_t> = clstr2.ids().into();
    a.sort_unstable();
    b.sort_unstable();

    *clstr1 = IdList::from_ids_or_none(&merge_id_lists(&a, &b, list_op));
}

/// Merge two sorted id lists, taking everything from `a` and — only when
/// adding — everything from `b`.
///
/// Subtracting drops an id of `a` that `b` also has by advancing past both.
fn merge_id_lists(a: &[int16_t], b: &[int16_t], list_op: c_int) -> Vec<int16_t> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] < b[j] {
            out.push(a[i]);
            i += 1;
            continue;
        }
        if list_op == CLUSTER_ADD {
            out.push(b[j]);
        }
        if a[i] == b[j] {
            i += 1;
        }
        j += 1;
    }
    out.extend_from_slice(&a[i..]);
    if list_op == CLUSTER_ADD {
        out.extend_from_slice(&b[j..]);
    }
    out
}

/// The name upper-cased, which is the form a cluster lookup compares:
/// `stricmp` is slow on some systems, so each cluster stores both.
fn upper(name: &CStr) -> CString {
    let mut bytes = name.to_bytes().to_vec();
    bytes.make_ascii_uppercase();
    cstr::owned(&bytes)
}

/// Look a cluster name up, answering its id or 0.
fn scl_name2id(name: &CStr) -> c_int {
    let name_u = upper(name);
    let block = cur_syn_block();
    match block
        .read()
        .syntax
        .clusters()
        .iter()
        .rposition(|c| c.scl_name_u == name_u)
    {
        Some(i) => len_as_int(i) + SYNID_CLUSTER,
        None => 0,
    }
}

/// Look up the cluster `name` names, answering 0 when there is no such
/// cluster.
pub(crate) fn syn_scl_namen2id(name: &[u8]) -> c_int {
    scl_name2id(&cstr::owned(name))
}

/// Like [`syn_scl_namen2id`], but create the cluster when it does not exist.
///
/// The cluster table is the boundary of its one refusal: when there is no
/// room for another cluster it says so and answers `Failed`.
pub(crate) fn syn_check_cluster(name: &[u8]) -> Result<c_int, Failed> {
    let name = name_in(name);
    match scl_name2id(&name) {
        0 => syn_add_cluster(name).map_err(|why| {
            why.report();
            Failed
        }),
        id => Ok(id),
    }
}

/// Add a cluster with no members, answering its id.
fn syn_add_cluster(name: CString) -> Result<c_int, SyntaxError> {
    let block = cur_syn_block();
    let len = len_as_int(block.read().syntax.clusters().len());
    if len >= MAX_CLUSTER_ID {
        return Err(SyntaxError::TooManyClusters);
    }

    // The two clusters the spell checker asks about by id.
    if name.to_bytes().eq_ignore_ascii_case(b"Spell") {
        block.edit().syntax.b_spell_cluster_id = len + SYNID_CLUSTER;
    }
    if name.to_bytes().eq_ignore_ascii_case(b"NoSpell") {
        block.edit().syntax.b_nospell_cluster_id = len + SYNID_CLUSTER;
    }

    let scl_name_u = upper(&name);
    block.edit().syntax.clusters_mut().push(SynCluster {
        scl_name: name,
        scl_name_u,
        scl_list: IdList::NONE,
    });
    Ok(len + SYNID_CLUSTER)
}

/// The three list operations `:syntax cluster` accepts, longest name first in
/// no particular order: no two are prefixes of each other.
const CLUSTER_OPS: [(&CStr, c_int); 3] = [
    (c"add", CLUSTER_ADD),
    (c"remove", CLUSTER_SUBTRACT),
    (c"contains", CLUSTER_REPLACE),
];

/// Which operation `rest` names, and how many bytes its keyword took.
///
/// A keyword must be followed by white space or `=`, and a failed test falls
/// through to the next candidate rather than claiming the argument.
fn cluster_op(rest: &[u8]) -> Option<(usize, c_int)> {
    for (name, op) in CLUSTER_OPS {
        let name = name.to_bytes();
        if !rest
            .get(..name.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(name))
        {
            continue;
        }
        let after = cstr::byte_at(rest, name.len());
        if ascii_iswhite(after) || after == b'=' {
            return Some((name.len(), op));
        }
    }
    None
}

/// `:syntax cluster {name} [contains=..] [add=..] [remove=..]`.
pub(crate) fn syn_cmd_cluster(args: &mut ExArg, _syncing: c_int) {
    let mut got_clstr = false;

    args.line.next = args.line.find_next(args.line.arg);
    if args.skip {
        return;
    }

    let line = args.line.arg().to_vec();
    let mut end: Option<usize> = None;
    if let Some(name) = split_group_name(&line) {
        let Ok(scl_id) = syn_check_cluster(&line[..name.len]) else {
            return;
        };
        // Always a valid index: `syn_check_cluster` answers an id at or
        // above `SYNID_CLUSTER`. Upstream tests `scl_id >= 0` here and frees
        // the list on the other branch; that branch is unreachable.
        let scl_id = scl_id - SYNID_CLUSTER;
        let mut cursor = name.rest;

        while let Some((keylen, list_op)) = cluster_op(&line[cursor..]) {
            let mut clstr_list = IdList::NONE;
            match read_id_list(&line, cursor, keylen, &mut clstr_list, args.skip) {
                Ok(next) => cursor = next,
                Err(refused) => {
                    refused.why.report();
                    let shown = msg_bytes(&line[refused.at..]);
                    semsg!("E475: Invalid argument: {shown}");
                    cursor = refused.at;
                    break;
                }
            }
            let block = cur_syn_block();
            let mut held = block.edit();
            let list = &mut held.syntax.clusters_mut()[as_index(scl_id)].scl_list;
            syn_combine_list(list, clstr_list, list_op);
            drop(held);
            got_clstr = true;
        }

        if got_clstr {
            redraw_curbuf_later(UPD_SOME_VALID);
            syn_stack_free_all(cur_syn_block()); // Need to recompute all.
        }
        end = Some(cursor);
    }

    if !got_clstr {
        emsg(gettext(c"E400: No cluster specified"));
    }
    if !end.is_some_and(|at| ends_excmd(cstr::byte_at(&line, at))) {
        let shown = msg_bytes(&line);
        semsg!("E475: Invalid argument: {shown}");
    }
}
