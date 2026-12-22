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

use std::any::Any;
use std::rc::Rc;

use crate::LuaRef;
use apivalue::luaref::NOREF as LUA_NOREF;

/// The editor around the value model.
pub trait ValueHost: Debug + Sync {
    /// Count a use of the function `name` names. Only a name
    /// [`counted_by_name`] accepts gets here.
    fn func_ref(&self, name: &CStr);
    /// Give back a use of the function `name` names, clearing it when that
    /// was the last. Only a name [`counted_by_name`] accepts gets here.
    fn func_unref(&self, name: &CStr);
    /// Release a reference in Lua's registry.
    fn lua_release(&self, reference: LuaRef);
    /// A second registry reference to the Lua value `reference` names
    /// (`LUA_NOREF` for `LUA_NOREF`).
    fn lua_duplicate(&self, reference: LuaRef) -> LuaRef;
    /// Whether the user interrupted (CTRL-C).
    fn interrupted(&self) -> bool;
    /// Look for an interrupt now and then during a long walk: every call
    /// when `fast` is false, less often when it is true.
    fn breakcheck(&self, fast: bool);
    /// Whether `dict` is `g:` or the running function's `l:`, where a
    /// Funcref must not shadow a function.
    fn function_scope(&self, dict: &crate::Dict) -> bool;
    /// Whether `key` may not name a Funcref variable (it would shadow a
    /// function), reporting why when it may not.
    fn wrong_func_name(&self, key: &[u8]) -> bool;
    /// Whether `key` is a valid variable name, reporting why when it is not.
    fn check_varname(&self, key: &[u8]) -> Result<(), crate::Failed>;
    /// Whether a variable with item flags `flags` is read-only here,
    /// reporting it under `name` when it is.
    fn check_read_only(&self, flags: core::ffi::c_int, name: &[u8]) -> bool;
    /// Whether a variable with item flags `flags` is fixed (cannot be
    /// deleted), reporting it under `name` when it is.
    fn check_fixed(&self, flags: core::ffi::c_int, name: &[u8]) -> bool;
    /// Call `callback` with `args` (a dictionary watcher firing); whatever it
    /// answers goes into `result`, which the caller releases.
    fn call_callback(
        &self,
        callback: &crate::Callback,
        args: &[crate::TypVal],
        result: &mut crate::TypVal,
    );
    /// `value` as C's `%g` formats it, written into `buffer`; answers the
    /// length, the terminator excluded.
    fn format_float(&self, value: crate::Float, buffer: &mut [u8; super::NUMBUFLEN]) -> usize;
    /// A scope of shared borrows ended: a write the editor held back while
    /// a borrow held its target (`v:errmsg` and the other message rows) may
    /// go in now.
    fn reads_released(&self);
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

/// A function a partial holds by pointer: the editor's user function, which
/// the value model knows only by name and by the use the partial counts.
pub trait Function: Any + Debug {
    /// The name the function table holds it under.
    fn name(&self) -> &CStr;
    /// Give back the use a partial held, clearing the function when that was
    /// the last.
    fn unref(&self);
}

/// A partial's function, held by pointer.
#[derive(Clone, Debug)]
pub struct FuncPtr(Rc<dyn Function>);

impl FuncPtr {
    /// Hold `func`. The caller has counted the use this holds.
    pub fn new<F: Function>(func: Rc<F>) -> FuncPtr {
        FuncPtr(func)
    }

    /// The function's name.
    #[inline]
    pub fn name(&self) -> &CStr {
        self.0.name()
    }

    /// The function, as the editor's type `F`.
    #[inline]
    pub fn get<F: Function>(&self) -> Option<&F> {
        (&*self.0 as &dyn Any).downcast_ref::<F>()
    }

    /// The function, as a shared `F`.
    #[inline]
    pub fn rc<F: Function>(&self) -> Option<Rc<F>> {
        (Rc::clone(&self.0) as Rc<dyn Any>).downcast::<F>().ok()
    }

    /// Give back the use this held.
    pub(crate) fn unref(&self) {
        self.0.unref();
    }
}

/// `semsg()` for the value model: format and report an error through the
/// host. The template is translated as the editor's `semsg!` translates it.
#[macro_export]
macro_rules! value_emsg {
    ($($arg:tt)*) => {
        ::i18n::__message!(
            |message| $crate::host().emsg_with(&message),
            $($arg)*
        )
    };
}

/// Whether the host has something to do when a scope of reads ends
/// ([`ValueHost::reads_released`]): the scope asks it only then, so the
/// common drop costs a load rather than an indirect call.
static WANTS_READS_RELEASED: globalcell::GlobalCell<bool> = globalcell::GlobalCell::new(false);

/// Ask for [`ValueHost::reads_released`] at the end of every scope of reads
/// (`true`), or stop asking (`false`).
pub fn want_reads_released(wanted: bool) {
    WANTS_READS_RELEASED.set(wanted);
}

/// A scope of reads ended: tell the host, if it asked.
#[inline]
pub(crate) fn reads_released() {
    if WANTS_READS_RELEASED.get() {
        host().reads_released();
    }
}

static HOST: std::sync::OnceLock<&'static dyn ValueHost> = std::sync::OnceLock::new();

/// Make `host` the program every value lives in. The first call decides; a
/// later one changes nothing.
pub fn install(host: &'static dyn ValueHost) {
    HOST.get_or_init(|| host);
}

/// The host, or the quiet stand-in before one is installed.
#[doc(hidden)]
#[inline(always)]
pub fn host() -> &'static dyn ValueHost {
    match HOST.get() {
        Some(host) => *host,
        None => &Quiet,
    }
}

/// The host before one is installed: nothing is reported or interrupted,
/// every name is a valid variable, and no function or Lua value is counted.
#[derive(Debug)]
struct Quiet;

impl ValueHost for Quiet {
    fn func_ref(&self, _: &CStr) {}
    fn func_unref(&self, _: &CStr) {}
    fn lua_release(&self, _: LuaRef) {}
    fn lua_duplicate(&self, reference: LuaRef) -> LuaRef {
        reference
    }
    fn interrupted(&self) -> bool {
        false
    }
    fn breakcheck(&self, _: bool) {}
    fn function_scope(&self, _: &crate::Dict) -> bool {
        false
    }
    fn wrong_func_name(&self, _: &[u8]) -> bool {
        false
    }
    fn check_varname(&self, _: &[u8]) -> Result<(), crate::Failed> {
        Ok(())
    }
    fn check_read_only(&self, _: core::ffi::c_int, _: &[u8]) -> bool {
        false
    }
    fn check_fixed(&self, _: core::ffi::c_int, _: &[u8]) -> bool {
        false
    }
    fn call_callback(&self, _: &crate::Callback, _: &[crate::TypVal], _: &mut crate::TypVal) {}
    fn format_float(&self, value: crate::Float, buffer: &mut [u8; crate::NUMBUFLEN]) -> usize {
        let text = format!("{value}");
        let len = text.len().min(buffer.len() - 1);
        buffer[..len].copy_from_slice(&text.as_bytes()[..len]);
        len
    }
    fn reads_released(&self) {}
    fn emsg(&self, _: &CStr) -> bool {
        true
    }
    fn emsg_with(&self, _: &dyn Fn() -> String) -> bool {
        true
    }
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
