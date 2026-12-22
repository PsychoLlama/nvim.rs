//! The editor as the value model's host: the function table, Lua's
//! registry and the interrupt flag.

#![forbid(unsafe_code)]

use core::ffi::CStr;

use crate::eval::typval::Function;
use crate::eval::typval::ValueHost;
use crate::eval::userfunc::{func_ptr_unref, func_ref_name, func_unref_name};
use crate::input::state::GOT_INT;
use crate::lua::executor::release_luaref;
use crate::message::emsg;
use crate::message_fmt::report_emsg;
use crate::os::input::{fast_breakcheck, line_breakcheck};
use crate::types::{LuaRef, UserFunc};
use std::rc::Rc;

/// The editor, as the value model sees it.
#[derive(Debug)]
pub(crate) struct EditorValues;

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
