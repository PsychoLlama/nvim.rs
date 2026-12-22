//! The editor as the value model's host: the function table, Lua's
//! registry and the interrupt flag.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};

use crate::eval::callback_call;
use crate::eval::typval::Function;
use crate::eval::typval::NUMBUFLEN;
use crate::eval::typval::ValueHost;
use crate::eval::userfunc::{
    func_ptr_unref, func_ref_name, func_unref_name, is_funccal_local_dict,
};
use crate::eval::vars::{
    flush_message_rows, is_globvar_dict, valid_varname_named, var_check_fixed_named,
    var_check_ro_named, var_wrong_func_name_named,
};
use crate::input::state::GOT_INT;
use crate::lua::executor::{api_new_luaref, release_luaref};
use crate::message::emsg;
use crate::message_fmt::report_emsg;
use crate::os::input::{fast_breakcheck, line_breakcheck};
use crate::strings::format_float_g;
use crate::types::{Callback, Dict, Failed, Float, LuaRef, TypVal, UserFunc};
use std::rc::Rc;

/// The editor, as the value model sees it.
#[derive(Debug)]
pub(crate) struct EditorValues;

/// Make the editor the host every value lives in: before the first value
/// (`eval_init`), and in a lib test's editor lock.
pub(crate) fn install() {
    ::typval::install(&EditorValues);
}

impl ValueHost for EditorValues {
    fn func_ref(&self, name: &CStr) {
        func_ref_name(name);
    }

    fn func_unref(&self, name: &CStr) {
        func_unref_name(name);
    }

    fn lua_release(&self, reference: LuaRef) {
        release_luaref(reference);
    }

    fn lua_duplicate(&self, reference: LuaRef) -> LuaRef {
        api_new_luaref(reference)
    }

    fn interrupted(&self) -> bool {
        GOT_INT.get()
    }

    fn breakcheck(&self, fast: bool) {
        if fast {
            fast_breakcheck();
        } else {
            line_breakcheck();
        }
    }

    fn function_scope(&self, dict: &Dict) -> bool {
        is_globvar_dict(dict) || is_funccal_local_dict(dict)
    }

    fn wrong_func_name(&self, key: &[u8]) -> bool {
        var_wrong_func_name_named(key, true)
    }

    fn check_varname(&self, key: &[u8]) -> Result<(), Failed> {
        valid_varname_named(key)
    }

    fn check_read_only(&self, flags: c_int, name: &[u8]) -> bool {
        var_check_ro_named(flags, name)
    }

    fn check_fixed(&self, flags: c_int, name: &[u8]) -> bool {
        var_check_fixed_named(flags, name)
    }

    fn call_callback(&self, callback: &Callback, args: &[TypVal], result: &mut TypVal) {
        let _ = callback_call(callback, args, result);
    }

    fn format_float(&self, value: Float, buffer: &mut [u8; NUMBUFLEN]) -> usize {
        format_float_g(value, buffer)
    }

    fn reads_released(&self) {
        flush_message_rows();
    }

    fn emsg(&self, text: &CStr) -> bool {
        emsg(text)
    }

    fn emsg_with(&self, message: &dyn Fn() -> String) -> bool {
        report_emsg(message)
    }
}

/// A user function, as a partial holds it.
impl Function for UserFunc {
    fn name(&self) -> &CStr {
        UserFunc::name(self).as_cstr()
    }

    fn unref(&self) {
        func_ptr_unref(self);
    }
}

/// A partial's function as the editor's [`UserFunc`].
pub(crate) trait HeldFunc {
    /// The function, shared.
    fn user_func(&self) -> Option<Rc<UserFunc>>;
}

impl HeldFunc for crate::types::Partial {
    fn user_func(&self) -> Option<Rc<UserFunc>> {
        self.pt_func.as_ref().map(|func| {
            func.rc::<UserFunc>()
                .expect("a partial's function is a user function")
        })
    }
}
