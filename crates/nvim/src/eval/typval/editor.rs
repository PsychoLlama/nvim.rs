//! The value model's helpers that need the editor: a value read as a line
//! number (`"$"`, `"."`), `join()`'s string form of each item, and a
//! callback read out of a dictionary, and a dictionary as a child's
//! environment.
//!
//! They sit beside the model, not in it, because what they reach (the
//! cursor, the echo encoder, the callback builder) is the editor's.

#![forbid(unsafe_code)]

use super::*;
use crate::eval::encode::tv2echo_bytes;
use crate::eval::userfunc::set_selfdict;
use crate::eval::{callback_from_typval, var2fpos};
use crate::memory::XString;
use crate::message::state::DID_EMSG;
use crate::message_fmt::emsg_text;
use crate::narrow::number_as_lnum;
use crate::types::{Failed, LineNr};
use crate::winlayer::{Buf, Win};
use core::ffi::CStr;
use streams::argv::CStrVec;

/// `tv` as a line number, resolving a non-Number such as `"$"` or `"."`
/// through `var2fpos`.
pub fn tv_get_lnum(tv: &TypVal) -> LineNr {
    let did_emsg_before = DID_EMSG.get();
    let mut lnum = number_as_lnum(tv_get_bool(tv));
    if lnum <= LineNr::ZERO && did_emsg_before == DID_EMSG.get() && tv.v_type() != VAR_NUMBER {
        // No valid number, try using same function as line() does.
        let mut fnum = 0;
        let fp = var2fpos(tv, true, &mut fnum, false, Win::current());
        if let Some(fp) = fp.as_ref() {
            lnum = fp.lnum;
        }
    }
    lnum
}

/// [`tv_get_lnum`] against a given buffer: `"$"` is that buffer's last line.
pub fn tv_get_lnum_buf(tv: &TypVal, buffer: Option<Buf>) -> LineNr {
    if let Some(buffer) = buffer
        && tv.string_bytes() == b"$"
    {
        return buffer.line_count();
    }
    number_as_lnum(tv_get_bool(tv))
}

/// `join()`: append `l`'s items to `out`, separated by `sep`.
///
/// Two passes: stringify every item, then concatenate them, so the output is
/// grown once. An interrupt stops either pass where it is.
pub fn list_join(out: &mut XString, l: Option<&List>, sep: &CStr) -> Result<(), Failed> {
    if list_len(l) == 0 {
        return Ok(());
    }
    let mut joined: Vec<Vec<u8>> = Vec::with_capacity(list_len(l).cast_unsigned() as usize);
    for item in list_iter(l) {
        if host().interrupted() {
            break;
        }
        joined.push(tv2echo_bytes(&item.li_tv));
        host().breakcheck(false);
    }

    let sep = sep.to_bytes();
    let total: usize =
        joined.iter().map(Vec::len).sum::<usize>() + sep.len() * joined.len().saturating_sub(1);
    let mut text = Vec::with_capacity(total);
    for (i, s) in joined.iter().enumerate() {
        if host().interrupted() {
            break;
        }
        if i > 0 {
            text.extend_from_slice(sep);
        }
        text.extend_from_slice(s);
        host().breakcheck(true);
    }
    out.push_bytes(&text);
    Ok(())
}

/// Why [`dict_get_callback`] could not read a callback.
#[derive(Debug, thiserror::Error)]
pub enum CallbackRefused {
    /// The value is neither a function nor a function name.
    #[error("{}", i18n::tr!("E6000: Argument is not a function or function name"))]
    NotAFunction,
    /// A function name `callback_from_typval` would not take (one that
    /// starts with a digit, a Lua table it could not register): upstream
    /// refuses it without a word, and so does [`Self::report`].
    #[error("unusable callback")]
    Unusable,
}

impl CallbackRefused {
    /// Say the refusal, where there is one to say.
    pub fn report(self) {
        if let CallbackRefused::NotAFunction = self {
            emsg_text(self.to_string());
        }
    }
}

/// `d[key]` as a callback, bound to `d` as its `self` dictionary.
///
/// A missing key — or a NULL dictionary — answers `Ok` with `result` left as
/// `kCallbackNone`.  `result` must hold no callback yet -- it is overwritten,
/// not freed -- and on `Ok` the caller owns whatever it now holds.
pub fn dict_get_callback(
    d: Option<&DictRef>,
    key: &[u8],
    result: &mut Callback,
) -> Result<(), CallbackRefused> {
    *result = Callback::None;
    // A NULL dictionary has no such key, which is the missing-key answer.
    let Some(d) = d else { return Ok(()) };
    let mut tv = TV_INITIAL_VALUE;
    match d.read().find(key) {
        None => return Ok(()),
        Some(di) if !di.di_tv.is_func() && di.di_tv.v_type() != VAR_STRING => {
            return Err(CallbackRefused::NotAFunction);
        }
        Some(di) => tv_copy(&di.di_tv, &mut tv),
    }

    // The borrow of the item is over, so the dictionary can be named again:
    // the partial the value becomes takes a *reference* to it, and that is
    // the only thing `set_selfdict` does to it.
    set_selfdict(&mut tv, d);
    let res = callback_from_typval(result, &tv);
    tv_clear(&mut tv);
    if res.is_ok() {
        Ok(())
    } else {
        Err(CallbackRefused::Unusable)
    }
}

/// `denv` as an `environ`: one `KEY=VALUE` string per item. Every value of
/// `denv` must have a string form.
pub(crate) fn dict_to_env(denv: &Dict) -> CStrVec {
    let mut numbuf = NumBuf::new();
    let vars = denv
        .items()
        .map(|var| {
            let value = numbuf.string(&var.di_tv);
            std::ffi::CString::new([var.key(), b"=", value.to_bytes()].concat())
                .expect("a key and a string value hold no NUL")
        })
        .collect();
    CStrVec::new(vars)
}
