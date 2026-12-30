//! The four per-container walks behind `filter()`/`map()`/`mapnew()`/
//! `foreach()`.
//!
//! A Dict walks its hashtab with the table locked so a callback cannot
//! rehash it; a List asks each item for its successor *after* the callback
//! has run, because the callback may have removed the item; a Blob walks
//! bytes and rewrites them in place, closing the gap when `filter()` drops
//! one; a String walks characters and rebuilds the result in a `GArray`.
//! Each is entered from [`super::filter_map`] and calls back into
//! [`super::filter_map_one`].
//!
//! Every pointer these four touch arrives already wrapped by the safe layer
//! in [`crate::eval::list`], which is what lets the file forbid
//! `unsafe` outright: the walks themselves are index arithmetic and a lock
//! discipline, and that is the part worth reading.
//!
//! Original: `src/nvim/eval/list.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::eval::typval::tv_clear;
use crate::eval::vars::clear_vimvar;
use crate::mbyte::cluster_len;
use core::ffi::CStr;

use super::{FilterMap, filter_map_one};
use crate::eval::list::{
    BlobArg, DictArg, ListArg, UNKNOWN_TV, check_fixed, check_lock, check_ro, err, list_alloc_ret,
    number_arm, set_key_nr, set_key_string, set_key_type, set_val,
};
use crate::eval::typval::DictKey;
use crate::message::state::DID_EMSG;
use crate::message::{E_INVALBLOB, E_STRING_REQUIRED};
use crate::types::{TypVal, VAR_BOOL, VAR_NUMBER, VAR_STRING, VarLock, VarNumber, Vv};

/// `filter()`/`map()`/`mapnew()`/`foreach()` over a Dict.
///
/// The dict is locked and its hashtab pinned for the walk, so a callback
/// that tries to add a key gets `E741` instead of rehashing the array being
/// stepped over.  `filter()`'s own removal only leaves a tombstone in a slot
/// the cursor has already passed.
pub(crate) fn filter_map_dict(
    d: DictArg,
    filtermap: FilterMap,
    arg_errmsg: &'static CStr,
    expr: &TypVal,
    result: &mut TypVal,
) {
    if filtermap == FilterMap::MapNew {
        result.write_dict(None);
    }
    if d.is_null() || (filtermap == FilterMap::Filter && check_lock(d.lock(), arg_errmsg)) {
        return;
    }

    let d_ret = (filtermap == FilterMap::MapNew).then(|| DictArg::alloc_ret(result));

    // Disallow changing the Dict while `expr` is evaluated: it could free
    // the current item. Fixed, so that `:unlockvar` can't undo it.
    let prev_lock = d.lock();
    d.set_lock(VarLock::Fixed);
    d.hash_lock();
    for di in d.items() {
        if filtermap == FilterMap::Map
            && (check_lock(di.lock(), arg_errmsg) || check_ro(di.flags(), arg_errmsg))
        {
            break;
        }
        // Copied out first: the dict may be `v:` itself.
        let key_bytes = di.key().to_vec();
        set_key_string(&key_bytes);
        let key = DictKey::new(&key_bytes);
        let mut newtv = UNKNOWN_TV;
        let mut rem = false;
        di.set_val();
        let ok = filter_map_one(expr, filtermap, &mut newtv, &mut rem);
        clear_vimvar(Vv::Key);
        if !ok || DID_EMSG.get() != 0 {
            tv_clear(&mut newtv);
            break;
        }
        if filtermap != FilterMap::MapNew && !di.still_holds(key.bytes()) {
            // The callback unlocked the dict and removed the entry: there
            // is nothing left to replace or remove.
            tv_clear(&mut newtv);
            continue;
        }
        match filtermap {
            // map(): replace the dict item value.
            FilterMap::Map => di.set_tv(newtv),
            // mapnew(): add the item value to the new dict.
            FilterMap::MapNew => {
                let added = d_ret
                    .expect("mapnew allocated one")
                    .add_tv(key.bytes(), &newtv);
                tv_clear(&mut newtv);
                if !added {
                    break;
                }
            }
            // filter(false): remove the item from the dict.
            FilterMap::Filter if rem => {
                if check_fixed(di.flags(), arg_errmsg) || check_ro(di.flags(), arg_errmsg) {
                    break;
                }
                d.remove_item(di);
            }
            FilterMap::Filter | FilterMap::Foreach => {}
        }
    }
    d.hash_unlock();
    d.set_lock(prev_lock);
}

/// `filter()`/`map()`/`mapnew()`/`foreach()` over a Blob.
///
/// Bytes are rewritten in place -- into the copy, for `mapnew()` -- and
/// `filter()`'s removal closes the gap and steps the cursor back, so the
/// byte that moved down is the next one visited.  `v:key` keeps counting up
/// regardless, which is why there are two counters.
pub(crate) fn filter_map_blob(
    blob_arg: BlobArg,
    filtermap: FilterMap,
    arg_errmsg: &'static CStr,
    expr: &TypVal,
    result: &mut TypVal,
) {
    if filtermap == FilterMap::MapNew {
        result.write_blob(None);
    }
    let b = blob_arg;
    if b.is_null() || (filtermap == FilterMap::Filter && check_lock(b.lock(), arg_errmsg)) {
        return;
    }

    let b_ret = if filtermap == FilterMap::MapNew {
        b.copy_to(result)
    } else {
        b
    };

    // set_vim_var_nr() doesn't set the type.
    set_key_type(VAR_NUMBER);

    let prev_lock = b.lock();
    if prev_lock == VarLock::Unlocked {
        b.set_lock(VarLock::Locked);
    }

    let mut i = 0;
    let mut idx = 0;
    while i < b.len() {
        let val = VarNumber::from(b.byte(i));
        let mut tv = TypVal::Number(val);
        set_key_nr(idx);
        let mut newtv = UNKNOWN_TV;
        let mut rem = false;
        set_val(&mut tv);
        if !filter_map_one(expr, filtermap, &mut newtv, &mut rem) || DID_EMSG.get() != 0 {
            break;
        }
        if filtermap != FilterMap::Foreach {
            if i >= b_ret.len() {
                // The callback unlocked the blob and cut it short: this
                // byte is gone, and so is the rest of the walk (upstream
                // re-reads the length, but wrote past it first).
                tv_clear(&mut newtv);
                break;
            }
            if newtv.v_type() != VAR_NUMBER && newtv.v_type() != VAR_BOOL {
                tv_clear(&mut newtv);
                err(E_INVALBLOB);
                break;
            }
            if filtermap != FilterMap::Filter {
                let byte = number_arm(&newtv);
                if byte != val {
                    // A blob element takes the number's low byte, as
                    // upstream's `(uint8_t)` cast does.
                    b_ret.set_byte(i, byte.cast_unsigned().to_le_bytes()[0]);
                }
            } else if rem {
                // The next byte moves down into `i`: walk on from here.
                b.remove_byte(i);
                idx += 1;
                continue;
            }
        }
        idx += 1;
        i += 1;
    }

    b.set_lock(prev_lock);
}

/// `filter()`/`map()`/`mapnew()`/`foreach()` over a String.
///
/// A String is not a container that can be changed in place, so all four
/// forms build a fresh one: `map()`/`mapnew()` concatenate what the callback
/// answered -- which has to be a String -- and `filter()`/`foreach()`
/// concatenate the character itself, unless `filter()` dropped it.
pub(crate) fn filter_map_string(
    s: &[u8],
    filtermap: FilterMap,
    expr: &TypVal,
    result: &mut TypVal,
) {
    result.write_string(None);

    // set_vim_var_nr() doesn't set the type.
    set_key_type(VAR_NUMBER);

    let mut out = Vec::<u8>::new();
    let mut idx = 0;
    let mut at = 0;
    while at < s.len() {
        // `utfc_ptr2len` stops at the terminator, so the character always
        // fits; the clamp is what makes that a fact rather than a promise.
        let len = cluster_len(&s[at..]).min(s.len() - at);
        let ch = &s[at..at + len];
        let mut tv = TypVal::string_from(ch);

        set_key_nr(idx);
        let mut newtv = UNKNOWN_TV;
        let mut rem = false;
        set_val(&mut tv);
        if !filter_map_one(expr, filtermap, &mut newtv, &mut rem) || DID_EMSG.get() != 0 {
            tv_clear(&mut newtv);
            tv_clear(&mut tv);
            break;
        }
        if matches!(filtermap, FilterMap::Map | FilterMap::MapNew) {
            if newtv.v_type() != VAR_STRING {
                tv_clear(&mut newtv);
                tv_clear(&mut tv);
                err(E_STRING_REQUIRED);
                break;
            }
            out.extend_from_slice(newtv.string_bytes());
        } else if filtermap == FilterMap::Foreach || !rem {
            out.extend_from_slice(ch);
        }

        tv_clear(&mut newtv);
        tv_clear(&mut tv);

        idx += 1;
        at += len;
    }
    result.write_string(Some(out.into()));
}

/// `filter()`/`map()`/`mapnew()`/`foreach()` over a List.
///
/// The list is locked for the walk, so the only thing that can shorten it is
/// `filter()` itself -- and it does so through `tv_list_item_remove`, which
/// hands back the item that followed and fixes up any watcher parked on the
/// one it freed.  Every other step asks the *current* item for its
/// successor, after the callback has returned; a successor remembered from
/// before the call would be a freed pointer.
pub(crate) fn filter_map_list(
    l: ListArg,
    filtermap: FilterMap,
    arg_errmsg: &'static CStr,
    expr: &TypVal,
    result: &mut TypVal,
) {
    if filtermap == FilterMap::MapNew {
        result.write_list(None);
    }
    if l.is_null() || (filtermap == FilterMap::Filter && check_lock(l.locked(), arg_errmsg)) {
        return;
    }

    let l_ret = (filtermap == FilterMap::MapNew).then(|| list_alloc_ret(result));

    // set_vim_var_nr() doesn't set the type.
    set_key_type(VAR_NUMBER);

    // Disallow changing the List while `expr` is evaluated: it could free
    // the current item. Fixed, so that `:unlockvar` can't undo it.
    let prev_lock = l.locked();
    l.set_lock(VarLock::Fixed);

    let mark = l.mark();
    let mut idx = 0;
    let mut cur = l.first();
    while let Some(li) = cur {
        if filtermap == FilterMap::Map && check_lock(li.lock(), arg_errmsg) {
            break;
        }
        set_key_nr(idx);
        let mut newtv = UNKNOWN_TV;
        let mut rem = false;
        li.set_val();
        let mark = mark.as_ref().expect("a list with an item is live");
        mark.park(li);
        if !filter_map_one(expr, filtermap, &mut newtv, &mut rem) {
            break;
        }
        if DID_EMSG.get() != 0 {
            tv_clear(&mut newtv);
            break;
        }
        // The callback may have unlocked the list and moved or removed the
        // item.
        let li = match mark.settle() {
            Ok(li) => li,
            Err(follower) => {
                if filtermap == FilterMap::MapNew {
                    l_ret.expect("mapnew allocated one").append_owned(newtv);
                } else {
                    tv_clear(&mut newtv);
                }
                cur = follower;
                idx += 1;
                continue;
            }
        };
        match filtermap {
            // map(): replace the list item value.
            FilterMap::Map => li.set_tv(newtv),
            // mapnew(): append the list item value.
            FilterMap::MapNew => l_ret.expect("mapnew allocated one").append_owned(newtv),
            FilterMap::Filter | FilterMap::Foreach => {}
        }
        cur = if filtermap == FilterMap::Filter && rem {
            l.remove_item(li)
        } else {
            li.next()
        };
        idx += 1;
    }

    l.set_lock(prev_lock);
}
