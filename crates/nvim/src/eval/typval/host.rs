//! What the value model asks of the editor around it.
//!
//! A value owns memory and nothing else, with a few exceptions, each of
//! which this trait names: a funcref counts a use of the function it names
//! (and the function table is the editor's), a list or a dictionary a Lua
//! table mirrors holds a reference in Lua's registry, and a long walk stops
//! when the user interrupts it. Nothing else in the value model reaches
//! outside it, so a value operation runs user code only where this trait
//! says it may.

#![forbid(unsafe_code)]

use core::ffi::CStr;
use core::fmt::Debug;

use crate::types::{LuaRef, UserFunc};
use luajit::ffi::LUA_NOREF;

/// The editor around the value model.
pub trait ValueHost: Debug {
    /// Count a use of the function `name` names. Only a name
    /// [`counted_by_name`] accepts gets here.
    fn func_ref(&self, name: &CStr);
    /// Give back a use of the function `name` names, clearing it when that
    /// was the last. Only a name [`counted_by_name`] accepts gets here.
    fn func_unref(&self, name: &CStr);
    /// Give back a use of `func`, held by pointer.
    fn func_release(&self, func: &UserFunc);
    /// Release a reference in Lua's registry.
    fn lua_release(&self, reference: LuaRef);
    /// Whether the user interrupted (CTRL-C).
    fn interrupted(&self) -> bool;
    /// Look for an interrupt now and then during a long walk: every call
    /// when `fast` is false, less often when it is true.
    fn breakcheck(&self, fast: bool);
    /// Report an error message, already translated.
    fn emsg(&self, text: &CStr) -> bool;
    /// Report an error message formatted on demand: `message` is not called
    /// when errors are not being shown.
    fn emsg_with(&self, message: &dyn Fn() -> String) -> bool;
    /// Report an error message formatted elsewhere.
    fn emsg_text(&self, text: String) -> bool {
        self.emsg_with(&|| text.clone())
    }
}

/// `semsg()` for the value model: format and report an error through the
/// host. The template is translated as the editor's `semsg!` translates it.
#[macro_export]
macro_rules! value_emsg {
    ($($arg:tt)*) => {
        ::i18n::__message!(
            |message| $crate::eval::typval::host().emsg_with(&message),
            $($arg)*
        )
    };
}

/// The host this editor runs the value model under.
#[inline(always)]
pub(crate) fn host() -> &'static dyn ValueHost {
    &crate::eval::value_host::EditorValues
}

/// Whether a funcref to `name` counts a use of the function: only numbered
/// functions and lambdas are counted by name.
#[inline]
pub(crate) fn counted_by_name(name: &[u8]) -> bool {
    name.first().is_some_and(u8::is_ascii_digit) || name.starts_with(b"<l")
}

/// Count the use a funcref to `name` holds.
#[inline]
pub(crate) fn func_ref_name(name: &CStr) {
    if counted_by_name(name.to_bytes()) {
        host().func_ref(name);
    }
}

/// Give back the use a funcref to `name` held.
#[inline]
pub(crate) fn func_unref_name(name: &CStr) {
    if counted_by_name(name.to_bytes()) {
        host().func_unref(name);
    }
}

/// Release the Lua table a container's `lua_table_ref` names, if any.
#[inline]
pub(crate) fn lua_release(reference: LuaRef) {
    if reference != LUA_NOREF {
        host().lua_release(reference);
    }
}

/// Whether the user interrupted.
#[inline]
pub(crate) fn interrupted() -> bool {
    host().interrupted()
}
