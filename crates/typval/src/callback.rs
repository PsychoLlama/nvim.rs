//! A [`Callback`]'s lifetime as a value: release, a second owner,
//! comparison and its Vimscript form. Building one from what the user wrote
//! and calling it are the editor's ([`EditorCallback`](crate::eval::EditorCallback)).

#![forbid(unsafe_code)]

use super::host::{func_ref_name, func_unref_name, host, lua_release};
use crate::types::{Callback, SPECIAL_VAR_NULL, TypVal};
use core::mem::ManuallyDrop;

impl Callback {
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
                lua_release(reference);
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
            Callback::Lua(reference) => Callback::Lua(host().lua_duplicate(*reference)),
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
