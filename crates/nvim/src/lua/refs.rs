//! The main state's registry references, counted.
//!
//! The `luajit` crate's [`Stack`] makes a registry reference without knowing
//! who keeps the books. The editor does: every reference it holds is counted
//! in [`MAIN_REFS`] (what the leak checks read), and `vim.NIL` and
//! `vim.empty_dict()`'s metatable are two references it made at startup.
//! [`StackRefs`] is that bookkeeping as methods of a `Stack`.

#![forbid(unsafe_code)]

use crate::lua::executor::release_luaref;
use crate::lua::state::MAIN_REFS;
use crate::types::LuaRef;
use luajit::stack::{At, Stack};
use std::sync::atomic::Ordering;

/// A reference into the main state's registry that this value owns, made by
/// [`StackRefs::take_reference`]. Dropping it gives the reference back, so
/// every way out of the frame that took it releases it exactly once.
#[derive(Debug)]
pub(crate) struct OwnedLuaRef(LuaRef);

impl OwnedLuaRef {
    /// The reference, for a callee that copies what it keeps.
    pub(crate) fn get(&self) -> LuaRef {
        self.0
    }
}

impl Drop for OwnedLuaRef {
    fn drop(&mut self) {
        release_luaref(self.0);
    }
}

/// The editor's counted registry references, on a [`Stack`].
pub(crate) trait StackRefs {
    /// A new reference to the value at `at`, counted in the editor's
    /// reference bookkeeping. The caller owns it and gives it back with
    /// [`StackRefs::unreference`] (or by dropping the value that holds it).
    ///
    /// Only a *positive* reference counts: `LUA_REFNIL` and `LUA_NOREF` are
    /// sentinels, not registry entries.
    fn reference(&mut self, at: At) -> LuaRef;

    /// Give `reference` back. A sentinel is a no-op.
    fn unreference(&mut self, reference: LuaRef);

    /// Pop the value on top as a reference the result owns: dropping it
    /// gives the reference back.
    fn take_reference(&mut self) -> OwnedLuaRef;

    /// Push `vim.NIL`, the userdata Lua code sees for a Vimscript or API nil.
    fn push_vim_nil(&mut self);

    /// Push the metatable `vim.empty_dict()` marks an empty dictionary with.
    fn push_empty_dict_metatable(&mut self);
}

impl StackRefs for Stack {
    fn reference(&mut self, at: At) -> LuaRef {
        self.push_value(at);
        let reference = self.reference_in(At::REGISTRY);
        if reference > 0 {
            MAIN_REFS.ref_count.fetch_add(1, Ordering::Relaxed);
        }
        reference
    }

    fn unreference(&mut self, reference: LuaRef) {
        if reference > 0 {
            MAIN_REFS.ref_count.fetch_sub(1, Ordering::Relaxed);
            self.unreference_in(At::REGISTRY, reference);
        }
    }

    fn take_reference(&mut self) -> OwnedLuaRef {
        let reference = self.reference(At::TOP);
        self.pop(1);
        OwnedLuaRef(reference)
    }

    fn push_vim_nil(&mut self) {
        let reference = MAIN_REFS.nil_ref.load(Ordering::Relaxed);
        self.push_reference(reference);
    }

    fn push_empty_dict_metatable(&mut self) {
        let reference = MAIN_REFS.empty_dict_ref.load(Ordering::Relaxed);
        self.push_reference(reference);
    }
}
