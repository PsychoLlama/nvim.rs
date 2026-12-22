//! The builtins that turn one kind of container into another: `items()`,
//! `keys()`, `values()`, `has_key()`, `join()`, `list2str()`,
//! `blob2list()` and `list2blob()`.
#![forbid(unsafe_code)]

use crate::eval::funcs::builtin::EvalFuncData;
use crate::eval::typval::*;
use crate::mbyte::{Codepoint, cluster_len, encode_char};
use crate::memory::{ThinCString, XString};
use crate::message::{E_INVARG, E_LISTREQ, emsg};
use crate::narrow::number_as_int;
use crate::os::libc::ptrdiff_t;
use crate::semsg;
use crate::types::*;
use i18n::gettext;

/// `items()`: index/value pairs of a string, list, blob or dictionary.
pub fn f_items(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    match args[0].v_type() {
        VAR_STRING => tv_string2items(args, result),
        VAR_LIST => tv_list2items(args, result),
        VAR_BLOB => tv_blob2items(args, result),
        VAR_DICT => tv_dict2items(args, result),
        _ => {
            semsg!(
                "E1225: List, Dictionary, Blob or String required for argument {}",
                1 as ::core::ffi::c_int
            );
        }
    }
}

/// `keys()`: the keys of a dictionary.
pub fn f_keys(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    tv_dict2list(args, result, DICT2_LIST_KEYS);
}

/// `values()`: the values of a dictionary.
pub fn f_values(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    tv_dict2list(args, result, DICT2_LIST_VALUES);
}

/// `has_key()`: whether a dictionary has a key.
pub fn f_has_key(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut numbuf = NumBuf::new();
    if tv_check_for_dict_arg(args, 0).is_err() {
        return;
    }
    // The key first: its conversion may put out a message, which writes
    // `v:errmsg` -- and the dictionary may be `v:`.
    let key = numbuf.bytes(&args[1]);
    let found = dict_has_key(args[0].dict_ref().as_deref(), key);
    result.write_number(VarNumber::from(found));
}

/// `blob2list()`: the blob's bytes as a list of numbers.
pub fn f_blob2list(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut list = tv_list_alloc_ret(result, LIST_LEN_MAY_KNOW as ptrdiff_t);
    if tv_check_for_blob_arg(args, 0).is_err() {
        return;
    }
    for &byte in args[0].blob_bytes().iter() {
        list.push_number(VarNumber::from(byte));
    }
}

/// `list2blob()`: a list of byte numbers as a blob.
///
/// A value outside `0..=255` raises `E1239` and answers the empty blob.
pub fn f_list2blob(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut blob = tv_blob_alloc_ret(result);
    if tv_check_for_list_arg(args, 0).is_err() {
        return;
    }
    for li in list_iter(args[0].list_ref().as_deref()) {
        let read = tv_get_number_chk(&li.li_tv);
        let n = read.unwrap_or(0);
        if read.is_err() || !(0..=255).contains(&n) {
            if read.is_ok() {
                // As in `eval/lval.rs`: upstream's text has no conversion in
                // it, so `n` has never reached the message.
                semsg!("E1239: Invalid value for blob: 0xlX");
            }
            blob.clear();
            return;
        }
        blob.push(u8::try_from(n).expect("a byte, just checked"));
    }
}

/// `join()` the builtin.
pub fn f_join(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut numbuf = NumBuf::new();
    if args[0].v_type() != VAR_LIST {
        emsg(gettext(E_LISTREQ));
        return;
    }
    let sep = if args.len() <= 1 {
        Some(c" ")
    } else {
        numbuf.string_chk(&args[1]).ok()
    };

    result.write_empty(VAR_STRING);
    let Some(sep) = sep else {
        result.write_string(None);
        return;
    };

    let mut text = XString::new();
    let _ = list_join(&mut text, args[0].list_ref().as_deref(), sep);
    result.write_string(Some(text.into()));
}

/// `list2str()`: a list of codepoints as a string.
pub fn f_list2str(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_string(None);
    let arg = &args[0];
    if arg.v_type() != VAR_LIST {
        emsg(gettext(E_INVARG));
        return;
    }
    let Some(list) = arg.list_ref() else {
        return;
    };

    let mut text = XString::new();
    let mut buf = [0u8; 22];
    for li in list.items() {
        let n = tv_get_number(&li.li_tv);
        let buflen = encode_char(Codepoint::new(number_as_int(n)), &mut buf);
        // A NUL ends the string there, as it did in the C buffer.
        text.push_bytes(&buf[..buflen]);
    }
    result.write_string(Some(text.into()));
}

/// `items()` over a blob: a list of `[index, byte]` pairs.
fn tv_blob2items(args: &[TypVal], result: &mut TypVal) {
    let bytes = args[0].blob_bytes();
    tv_list_alloc_ret(result, ptrdiff_t::try_from(bytes.len()).unwrap_or(-1));
    let Some(mut list) = result.list_mut() else {
        return;
    };
    for (at, &byte) in bytes.iter().enumerate() {
        let pair = tv_list_alloc(2);
        pair.edit()
            .push_number(VarNumber::try_from(at).expect("a short blob"));
        pair.edit().push_number(VarNumber::from(byte));
        list.push_list(Some(pair));
    }
}

/// `items()` over a dictionary: a list of `[key, value]` pairs.
fn tv_dict2items(args: &[TypVal], result: &mut TypVal) {
    tv_dict2list(args, result, DICT2_LIST_ITEMS);
}

/// `items()` over a list: a list of `[index, value]` pairs.
fn tv_list2items(args: &[TypVal], result: &mut TypVal) {
    let source = args[0].list_ref();
    tv_list_alloc_ret(
        result,
        ptrdiff_t::try_from(list_len(source.as_deref())).unwrap_or(ptrdiff_t::MAX),
    );
    if source.is_none() {
        return;
    }
    let Some(mut list) = result.list_mut() else {
        return;
    };
    for (idx, item) in list_iter(source.as_deref()).enumerate() {
        let pair = tv_list_alloc(2);
        pair.edit()
            .push_number(VarNumber::try_from(idx).expect("a short list"));
        pair.edit().push_copy(&item.li_tv);
        list.push_list(Some(pair));
    }
}

/// `items()` over a string: a list of `[index, character]` pairs.
fn tv_string2items(args: &[TypVal], result: &mut TypVal) {
    tv_list_alloc_ret(result, LIST_LEN_MAY_KNOW as ptrdiff_t);
    let Some(mut list) = result.list_mut() else {
        return;
    };
    // A null string behaves like an empty one.
    let text = args[0].string_bytes();

    let mut idx: VarNumber = 0;
    let mut offset = 0;
    while offset < text.len() {
        let len = cluster_len(&text[offset..]);
        let pair = tv_list_alloc(2);
        pair.edit().push_number(idx);
        pair.edit()
            .push(TypVal::string_from(&text[offset..offset + len]));
        list.push_list(Some(pair));
        offset += len;
        idx += 1;
    }
}

/// The shared body of `keys()`, `values()` and `items()` over a dictionary.
fn tv_dict2list(args: &[TypVal], result: &mut TypVal, what: DictListType) {
    if tv_check_for_dict_arg(args, 0).is_err() {
        tv_list_alloc_ret(result, 0);
        return;
    }

    // NULL dict behaves like an empty dict
    let Some(d) = args[0].dict_ref() else {
        tv_list_alloc_ret(result, 0);
        return;
    };
    tv_list_alloc_ret(
        result,
        ptrdiff_t::try_from(dict_len(Some(&*d))).unwrap_or(ptrdiff_t::MAX),
    );
    let Some(mut list) = result.list_mut() else {
        return;
    };

    for di in d.items() {
        let mut tv_item = TV_INITIAL_VALUE;

        match what {
            DICT2_LIST_KEYS => {
                tv_item.write_string(Some(ThinCString::from_bytes(di.di_key.bytes())));
            }
            DICT2_LIST_VALUES => {
                tv_copy(&di.di_tv, &mut tv_item);
            }
            DICT2_LIST_ITEMS => {
                // items()
                let pair = tv_list_alloc(2);
                pair.edit()
                    .push(TypVal::string(Some(ThinCString::from_bytes(di.key()))));
                pair.edit().push_copy(&di.di_tv);
                tv_item.write_list(Some(pair));
            }
            _ => {}
        }

        list.push(tv_item);
    }
    drop(d);
}
