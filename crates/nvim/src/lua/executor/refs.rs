//! `LuaRef`s: the registry entries every callback is held in.
//!
//! A `LuaRef` is an index into the main state's registry, taken by
//! [`Stack::reference`] and given back by [`Stack::unreference`] (or by
//! dropping the [`OwnedLuaRef`](crate::lua::refs::OwnedLuaRef) that holds
//! it); [`MAIN_REFS`] counts them. This is the api's side of that: copying a
//! reference, giving one back, and asking what it refers to.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use super::with_main_stack;
use crate::lua::refs::StackRefs;
use crate::lua::state::MAIN_REFS;
use crate::types::LuaRef;
use luajit::ffi::LUA_NOREF;
use luajit::stack::{At, Kind};
use std::sync::atomic::Ordering;

/// How many references the main state is holding — what the functional tests
/// assert against to catch a leak.
pub(crate) fn nlua_get_global_ref_count() -> c_int {
    MAIN_REFS.ref_count.load(Ordering::Relaxed)
}

/// The editor as the owner of the references API values hold: an `Object`
/// that carries one copies, drops and packs it through these.
static OBJECT_REFS: apivalue::LuaRefs = apivalue::LuaRefs {
    retain: api_new_luaref,
    release: release_luaref,
    describe: |reference| {
        super::funcref_description(reference, true).map(|text| text.as_bytes().to_vec())
    },
};

/// Route the references API values hold to the main state's registry.
/// Called as the state is set up: no reference exists before one does.
pub(crate) fn own_object_refs() {
    apivalue::luaref::install(&OBJECT_REFS);
}

/// Give up a reference the caller owns, against the main state. A sentinel
/// is a no-op.
pub(crate) fn release_luaref(reference: LuaRef) {
    if reference > 0 {
        with_main_stack(|stack| stack.unreference(reference));
    }
}

/// A second, independently owned reference to the same value.
pub fn api_new_luaref(original_ref: LuaRef) -> LuaRef {
    if original_ref == LUA_NOREF {
        return LUA_NOREF;
    }
    with_main_stack(|stack| {
        stack.push_reference(original_ref);
        let new_ref = stack.reference(At::TOP);
        stack.pop(1);
        new_ref
    })
}

/// Whether `reference` refers to something callable — the check an api
/// argument that may be either a callback or a value needs.
pub fn nlua_ref_is_function(reference: LuaRef) -> bool {
    with_main_stack(|stack| {
        stack.push_reference(reference);
        let is_function = stack.kind(At::TOP) == Kind::Function;
        stack.pop(1);
        is_function
    })
}
