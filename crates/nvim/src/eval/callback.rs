//! The `Callback` value: building one from a typval, its lifetime (copy,
//! release, comparison, rendering) and calling it.
//!

#![forbid(unsafe_code)]

use crate::eval::typval::{PartialRef, partial_name};
use crate::guard::Depth;
use crate::lua::executor::LuaRetMode;
use crate::memory::ThinCString;
use crate::types::CopyId;
use crate::types::{Array, Failed, Object};
use core::ffi::{CStr, c_int};
use core::mem::ManuallyDrop;
use luajit::ffi::LUA_NOREF;

use crate::ascii::ascii_isdigit;
use crate::charset::skip;
use crate::eval::collect::{DictStack, ListStack, set_ref_in_item_partial};
use crate::eval::expr::eval0_simple_funccal;
use crate::eval::userfunc::{
    CallWith, call_func_with, func_ref_name, func_unref_name, scriptlocal_funcname,
};
use crate::eval::vars::{emsg_static, lua_partial};
use crate::eval::{CALLBACK_DEPTH, check_luafunc_name};
use crate::lua::executor::{
    api_new_luaref, funcref_description, nlua_call_ref_reporting, nlua_is_table_from_lua,
    register_table_as_callable, release_luaref,
};
use crate::message::E_COMMAND_TOO_RECURSIVE;
use crate::message_fmt::msg_cstr;
use crate::option::vars::p_mfd;
use crate::semsg_multiline;
use crate::types::{
    Callback, OptInt, SPECIAL_VAR_NULL, TypVal, VAR_FUNC, VAR_NUMBER, VAR_SPECIAL, VAR_STRING,
};
use crate::winlayer::Win;

/// Build a `Callback` out of whatever the user handed a builtin, into
/// `callback`, which is overwritten without being released.
///
/// A String or a Funcref names a function; a partial is taken as it is; a
/// Lua table with a `__call` is registered as one. `v:null` and the Number
/// 0 mean "no callback", which is not an error. A String that *starts with
/// a digit* is refused, because that is a channel id rather than a name.
/// A refusal has been said: E921.
pub fn callback_from_typval(callback: &mut Callback, arg: &TypVal) -> Result<(), Failed> {
    let tv = arg;
    let mut failed = false;
    let cb = if let TypVal::Partial(partial) = tv
        && let Some(partial) = &**partial
    {
        Callback::Partial(ManuallyDrop::new(partial.clone()))
    } else if tv
        .string_ref()
        .is_some_and(|text| ascii_isdigit(c_int::from(text.first())))
    {
        failed = true;
        Callback::None
    } else if tv.v_type() == VAR_FUNC || tv.v_type() == VAR_STRING {
        match tv.text_or_name() {
            None => {
                failed = true;
                Callback::None
            }
            Some(name) if name.is_empty() => Callback::None,
            Some(name) => {
                // A plain String may name a script-local function, which
                // has to be resolved against the current script now.
                let scriptlocal = if tv.v_type() == VAR_STRING {
                    // Refused (E81 said), the name is used as written.
                    scriptlocal_funcname(name.as_bytes()).ok().flatten()
                } else {
                    None
                };
                let funcref = scriptlocal.map_or_else(|| name.clone(), ThinCString::from);
                func_ref_name(funcref.as_cstr());
                Callback::Funcref(ManuallyDrop::new(funcref))
            }
        }
    } else if nlua_is_table_from_lua(arg) {
        match register_table_as_callable(arg) {
            None => {
                failed = true;
                Callback::None
            }
            Some(name) => Callback::Funcref(ManuallyDrop::new(name)),
        }
    } else if tv.v_type() == VAR_SPECIAL || (tv.v_type() == VAR_NUMBER && tv.number_or_zero() == 0)
    {
        Callback::None
    } else {
        failed = true;
        Callback::None
    };
    *callback = cb;

    if failed {
        emsg_static(c"E921: Invalid callback argument");
        return Err(Failed);
    }
    Ok(())
}

impl Callback {
    /// The callback `arg` describes — [`Callback::None`] for `v:null` and
    /// the Number 0 — or E921, said, when it describes none.
    pub fn from_typval(arg: &TypVal) -> Result<Callback, Failed> {
        let mut cb = Callback::None;
        callback_from_typval(&mut cb, arg).map(|()| cb)
    }

    /// Call this callback with `args`; see [`callback_call`].
    pub fn call(&self, args: &[TypVal], result: &mut TypVal) -> Result<bool, Failed> {
        callback_call(self, args, result)
    }

    /// Mark what this callback keeps alive for the collector, answering
    /// whether the walk should be given up.
    pub fn mark(&self, copy_id: CopyId) -> bool {
        // No stacks, as for a root.
        set_ref_in_callback(self, copy_id, None, None)
    }

    /// Release what this holds and leave it [`Callback::None`].
    pub fn clear(&mut self) {
        match ::core::mem::replace(self, Callback::None) {
            Callback::Funcref(name) => {
                let name = ManuallyDrop::into_inner(name);
                func_unref_name(name.as_cstr());
                drop(name);
            }
            Callback::Partial(partial) => drop(ManuallyDrop::into_inner(partial)),
            Callback::Expr(expr) => drop(ManuallyDrop::into_inner(expr)),
            // NLUA_CLEAR_REF
            Callback::Lua(reference) => {
                if reference != LUA_NOREF {
                    release_luaref(reference);
                }
            }
            Callback::None => {}
        }
    }

    /// A second owner of what this holds.
    pub fn duplicate(&self) -> Callback {
        match self {
            Callback::Partial(partial) => Callback::Partial(ManuallyDrop::new((**partial).clone())),
            Callback::Funcref(name) => {
                func_ref_name(name.as_cstr());
                Callback::Funcref(ManuallyDrop::new((**name).clone()))
            }
            Callback::Lua(reference) => Callback::Lua(api_new_luaref(*reference)),
            Callback::Expr(expr) => Callback::Expr(ManuallyDrop::new((**expr).clone())),
            Callback::None => Callback::None,
        }
    }

    /// Whether this and `other` name the same function: upstream's
    /// `tv_callback_equal`.
    pub fn same_as(&self, other: &Callback) -> bool {
        match (self, other) {
            (Callback::None, Callback::None) => true,
            (Callback::Funcref(a), Callback::Funcref(b)) => a.as_bytes() == b.as_bytes(),
            (Callback::Partial(a), Callback::Partial(b)) => a.ptr_eq(b),
            (Callback::Lua(a), Callback::Lua(b)) => a == b,
            (Callback::Expr(a), Callback::Expr(b)) => a.as_bytes() == b.as_bytes(),
            _ => false,
        }
    }

    /// Store this callback in `tv` as a Vimscript value, taking a reference
    /// of the value's own. `tv` is overwritten without being released.
    ///
    /// A Lua callback, an expression and no callback at all have no
    /// Vimscript form and come out as `v:null`.
    pub fn put(&self, tv: &mut TypVal) {
        match self {
            Callback::Partial(partial) => tv.write_partial(Some((**partial).clone())),
            Callback::Funcref(name) => {
                tv.write_func_name(Some((**name).clone()));
                func_ref_name(name.as_cstr());
            }
            Callback::Lua(_) | Callback::Expr(_) | Callback::None => {
                tv.write_special(SPECIAL_VAR_NULL);
            }
        }
    }
}

/// Drop whatever `callback` holds and leave it `kCallbackNone`.
pub fn callback_free(callback: &mut Callback) {
    callback.clear();
}

/// Store `cb` in `tv` as a Vimscript value; see [`Callback::put`].
pub fn callback_put(cb: &Callback, tv: &mut TypVal) {
    cb.put(tv);
}

/// Copy `src` into `dest`, taking a reference to whatever it holds. `dest`
/// is overwritten without being released.
pub fn callback_copy(dest: &mut Callback, src: &Callback) {
    *dest = src.duplicate();
}

/// A description of `callback`, as `string()` prints it.
///
/// The text is upstream's `snprintf` into a hundred bytes, and is cut where
/// that cut it.
pub fn callback_to_string(callback: &Callback) -> ThinCString {
    const MSGLEN: usize = 100;
    let mut text: Vec<u8> = match callback {
        Callback::Lua(reference) => {
            return funcref_description(*reference, true).unwrap_or_else(ThinCString::empty);
        }
        Callback::Funcref(name) => [b"<vim function: ", name.as_bytes(), b">"].concat(),
        Callback::Partial(partial) => {
            // A partial with no name of its own prints as `%s` did NULL.
            let name = partial
                .pt_name
                .as_ref()
                .map_or(&b"(null)"[..], |n| n.as_bytes());
            [b"<vim partial: ", name, b">"].concat()
        }
        // Anything else is an empty string.
        Callback::Expr(_) | Callback::None => Vec::new(),
    };
    text.truncate(MSGLEN - 1);
    ThinCString::from_vec(text)
}

/// How deep the callback nesting currently is.
pub(crate) fn get_callback_depth() -> c_int {
    CALLBACK_DEPTH.get()
}

/// The prefix that makes a funcref name a Lua one.
const VLUA: &CStr = c"v:lua.";

/// Call `callback` with `args`, its answer in `result`, and say whether it
/// ran: `false` for no callback or a `v:lua.` name that is not one, both
/// silent. A failed call has been said: E169 past 'maxfuncdepth', E5108 for
/// a Lua error, or the call's or the expression's own.
///
/// An expression (an "expr" option's value) is evaluated, not called, and
/// takes no arguments: what it reads is the `v:` variables its caller set.
pub fn callback_call(
    callback: &Callback,
    args: &[TypVal],
    result: &mut TypVal,
) -> Result<bool, Failed> {
    if OptInt::from(CALLBACK_DEPTH.get()) > p_mfd() {
        emsg_static(E_COMMAND_TOO_RECURSIVE);
        return Err(Failed);
    }

    let lua;
    let (name, partial): (&CStr, Option<&PartialRef>) = match callback {
        Callback::Funcref(funcref) => {
            let full = funcref.as_cstr();
            match full.to_bytes_with_nul().strip_prefix(VLUA.to_bytes()) {
                Some(rest) => {
                    let name = CStr::from_bytes_until_nul(rest).expect("a terminated name");
                    if check_luafunc_name(name.to_bytes(), false) == 0 {
                        return Ok(false);
                    }
                    lua = lua_partial();
                    (name, lua.as_ref())
                }
                None => (full, None),
            }
        }
        Callback::Partial(held) => (partial_name(held), Some(&**held)),
        Callback::Lua(luaref) => {
            let luaargs: Vec<Object> = args.iter().map(Object::from).collect();
            let depth = Depth::of(&CALLBACK_DEPTH);
            let called =
                nlua_call_ref_reporting(*luaref, None, Array::from(luaargs), LuaRetMode::Object);
            drop(depth);
            return match called {
                Ok(answer) => {
                    *result = TypVal::from(answer);
                    Ok(true)
                }
                Err(mut err) => {
                    semsg_multiline!(c"emsg", "E5108: {}", msg_cstr(err.message_or_empty()));
                    err.clear();
                    Err(Failed)
                }
            };
        }
        Callback::Expr(expr) => {
            // `eval0_simple_funccal`: an expression that is only
            // `FuncName()` calls the function directly.
            let depth = Depth::of(&CALLBACK_DEPTH);
            let text = expr.as_bytes();
            let evaluated = eval0_simple_funccal(&text[skip::white(text)..], result);
            drop(depth);
            return evaluated.map(|()| true);
        }
        Callback::None => return Ok(false),
    };

    let mut with = CallWith::new(true);
    with.firstline = Win::current().cursor().lnum();
    with.lastline = Win::current().cursor().lnum();
    with.partial = partial;
    // The un-bump is the guard's, so that an early exit cannot skip it.
    let depth = Depth::of(&CALLBACK_DEPTH);
    let ret = call_func_with(name, None, result, args, with);
    drop(depth);
    ret.map(|_| true)
}

/// Mark what a callback keeps alive for the collector; the stacks as
/// [`set_ref_in_item`](crate::eval::collect::set_ref_in_item)'s.
pub fn set_ref_in_callback(
    callback: &Callback,
    copy_id: CopyId,
    ht_stack: Option<&mut DictStack>,
    list_stack: Option<&mut ListStack>,
) -> bool {
    match callback {
        Callback::Partial(partial) => {
            set_ref_in_item_partial(partial, copy_id, ht_stack, list_stack)
        }
        // A Lua reference is owned by the Lua registry, not traced by this
        // collector: nothing to mark. A funcref, an expression and no
        // callback at all hold nothing collectable either.
        Callback::Lua(_) | Callback::Funcref(_) | Callback::Expr(_) | Callback::None => false,
    }
}
