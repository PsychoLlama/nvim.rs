//! [`OptVal`]: reading it out of an option variable and writing it back,
//! comparing it, and converting it to and from an API [`Object`], a typval
//! and the text a message shows.
//!
//! It is an enum, so the payload cannot be read under the wrong kind at all.
//! What is left is the *pairing* between a value and the option row it
//! belongs to, which the type system cannot see: [`write_slot`] asserts it,
//! and [`slot_value`] relies on the table having pinned it for every row.
//!
//! A value owns its string (see [`OptVal`]): a read answers a copy, a write
//! moves the value into the variable, and nothing here frees anything by
//! hand. The two reads that only *compare* ([`slot_holds`],
//! [`optval_is_default`]) borrow instead, so listing every option copies
//! none of them.

#![forbid(unsafe_code)]

use crate::option::defs::OPT_VAL_TYPE_BOOLEAN;
use crate::option::defs::OPT_VAL_TYPE_NIL;
use crate::option::defs::OPT_VAL_TYPE_NUMBER;
use crate::option::defs::OPT_VAL_TYPE_STRING;
use core::ffi::{CStr, c_int};

use crate::memory::{ThinCString, XString};
use crate::message_fmt::msg_bytes;
use crate::option::defs::{OptIndex, OptStr, OptVal, OptValType};
use crate::types::{
    ApiString, OBJECT_TYPE_BOOLEAN, OBJECT_TYPE_INTEGER, OBJECT_TYPE_NIL, OBJECT_TYPE_STRING,
    Object,
};
use crate::types::{BoolVarValue, SPECIAL_VAR_NULL, TypVal, VarNumber};
use crate::undo::curbuf_is_changed;

use super::{
    OPT_FLAG_EXPR, OptSlot, callback_from_option, get_option, is_option_hidden, option_takes_type,
    with_option_default,
};
use crate::eval::encode::encode_tv2string;
use crate::eval::typval::tv_clear;
use crate::eval::userfunc::scriptlocal_funcname;
use crate::lua::executor::funcref_description;
use crate::option::defs::{LuaFn, OPT_VAL_TYPE_LUA};
use crate::types::{Callback, OBJECT_TYPE_LUA_REF};

/// The `Option<bool>` an option variable's tri-state word stands for: a
/// negative word is "not set in this scope", and anything above 1 is true.
pub(crate) const fn tristate(word: c_int) -> Option<bool> {
    match word {
        ..0 => None,
        0 => Some(false),
        1.. => Some(true),
    }
}

/// What `:set` and `nvim_get_option_info` call each value type.
pub(crate) fn optval_type_name(type_0: OptValType) -> &'static CStr {
    match type_0 {
        OPT_VAL_TYPE_NIL => c"nil",
        OPT_VAL_TYPE_BOOLEAN => c"boolean",
        OPT_VAL_TYPE_NUMBER => c"number",
        OPT_VAL_TYPE_STRING => c"string",
        OPT_VAL_TYPE_LUA => c"function",
        _ => unreachable!("option value type {type_0}"),
    }
}

/// The value as `:set` reports it in a message: a string quoted, a boolean
/// spelled out, nil as nothing.
impl ::core::fmt::Display for OptVal {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        match self {
            OptVal::Nil => Ok(()),
            OptVal::Boolean(boolean) => f.write_str(if *boolean == Some(true) {
                "true"
            } else {
                "false"
            }),
            OptVal::Number(n) => write!(f, "{n}"),
            OptVal::String(text) => write!(f, "\"{}\"", msg_bytes(text.as_bytes())),
            OptVal::Lua(func) => f.write_str(&lua_description(func, false)),
        }
    }
}

impl OptVal {
    /// A string value copying an API string, up to its first NUL.
    pub(crate) fn string(string: ApiString) -> Self {
        OptVal::from_bytes(string.as_bytes())
    }

    /// `self` and `new` joined, when both are strings: the `.=` of a string
    /// option. `None` leaves `new` as it is.
    pub(crate) fn concat(&self, new: &OptVal) -> Option<OptVal> {
        let (OptVal::String(cur), OptVal::String(new)) = (self, new) else {
            return None;
        };
        let mut joined = Vec::with_capacity(cur.len() + new.len());
        joined.extend_from_slice(cur.as_bytes());
        joined.extend_from_slice(new.as_bytes());
        Some(OptVal::from_xstring(XString::from_vec(joined)))
    }

    /// An option's value as a typval.  `numbool` renders a Boolean option as a
    /// Number, which is what the old spelling of the accessors answered. A
    /// string moves into the answer.
    pub(crate) fn into_tv(self, numbool: bool) -> TypVal {
        let mut rettv = TypVal::Special(SPECIAL_VAR_NULL);
        match self {
            OptVal::Boolean(boolean) => {
                if numbool {
                    let word = self.tristate().expect("the arm is Boolean");
                    rettv.write_number(VarNumber::from(word));
                } else if let Some(boolean) = boolean {
                    // An unset global-local boolean has no Vimscript
                    // spelling and stays the `v:null` this started as.
                    rettv.write_boolean(BoolVarValue::from(boolean));
                }
            }
            OptVal::Number(number) => {
                rettv.write_number(number as VarNumber);
            }
            OptVal::String(text) => {
                rettv.write_string(Some(ThinCString::from(text.into_xstring())));
            }
            // A Lua callback has no Vimscript spelling: Vimscript is shown
            // what `:map` shows for one.
            OptVal::Lua(func) => {
                let text = lua_description(&func, true);
                rettv.write_string(Some(ThinCString::from_bytes(text.as_bytes())));
            }
            OptVal::Nil => {}
        }
        rettv
    }

    /// The value as the API reports it. A tri-state boolean that is neither true
    /// nor false comes back as nil; a string moves into the answer.
    pub(crate) fn into_object(self) -> Object {
        match self {
            OptVal::Nil => Object::Nil,
            // A global-local option with no local value has no API spelling but
            // nil, which is what `as_boolean` answers `None` for.
            OptVal::Boolean(boolean) => match boolean {
                Some(boolean) => Object::Boolean(boolean),
                None => Object::Nil,
            },
            OptVal::Number(n) => Object::Integer(n),
            OptVal::String(text) => Object::string(ApiString::from_xstring(text.into_xstring())),
            OptVal::Lua(func) => Object::LuaRef(func.into_raw()),
        }
    }

    /// The value as the `OptionSet` autocommand and the UI are told it: a
    /// Lua function becomes its `<Lua N: file:line>` description, which
    /// neither can hold a reference to -- upstream's `optval_snapshot`.
    pub(crate) fn snapshot(&self) -> OptVal {
        match self {
            OptVal::Lua(func) => OptVal::from_bytes(lua_description(func, true).as_bytes()),
            other => other.clone(),
        }
    }
}

/// How a Lua function value reads in a message: `<Lua N: file:line>`, or
/// without the reference number when `show_ref` is false (a reference is new
/// on every read, so `:set opt?` leaves it out).
pub(crate) fn lua_description(func: &LuaFn, show_ref: bool) -> String {
    match funcref_description(func.get(), show_ref) {
        Some(text) => String::from_utf8_lossy(text.as_bytes()).into_owned(),
        None if show_ref => format!("<Lua {}>", func.get()),
        None => "<Lua>".to_string(),
    }
}

/// A callback option's value as the callback it holds reads back --
/// upstream's `opt_from_callback`: a Lua function itself, a function's name,
/// a partial as the `function('F', [args])` that makes it again, an
/// expression as its text, and no callback as the empty string.
pub(crate) fn opt_from_callback(cb: &Callback) -> OptVal {
    match cb {
        Callback::Lua(reference) => OptVal::Lua(LuaFn::new_ref(*reference)),
        Callback::Expr(expr) => OptVal::from_bytes(expr.as_bytes()),
        Callback::Funcref(name) => OptVal::from_bytes(name.as_bytes()),
        Callback::Partial(_) => {
            // With its bound arguments, so that the value round-trips.
            let mut tv = TypVal::Unknown;
            cb.put(&mut tv);
            let text = encode_tv2string(&tv);
            tv_clear(&mut tv);
            OptVal::from_bytes(text.as_bytes())
        }
        Callback::None => OptVal::static_string(c""),
    }
}

/// The callback a callback option's value names -- upstream's
/// `opt_to_callback`: a Lua function, a "func" option's function name or
/// lambda (evaluated: user code), an "expr" option's expression with a
/// `s:`/`<SID>` prefix resolved for the script setting it, and nothing for
/// an empty value.
///
/// A value that names no function gives no callback; the set path parsed
/// it before storing, so only a value already vetted reaches here.
pub(crate) fn opt_to_callback(value: OptVal, is_expr: bool) -> Callback {
    match value {
        OptVal::Lua(func) => Callback::Lua(func.into_raw()),
        OptVal::String(text) if !is_expr => callback_from_option(text.as_cstr())
            .ok()
            .flatten()
            .unwrap_or(Callback::None),
        OptVal::String(text) if !text.is_empty() => {
            let expr = match scriptlocal_funcname(text.as_bytes()) {
                Ok(Some(local)) => ThinCString::from(local),
                _ => ThinCString::from_bytes(text.as_bytes()),
            };
            Callback::Expr(::core::mem::ManuallyDrop::new(expr))
        }
        _ => Callback::None,
    }
}

/// The type the table declares for an option.
pub(crate) fn option_get_type(opt_idx: OptIndex) -> OptValType {
    get_option(opt_idx).type_0
}

/// A copy of what the option variable `slot` names holds, as a value of
/// `opt_idx`'s type.
pub(crate) fn slot_value(opt_idx: OptIndex, slot: OptSlot) -> OptVal {
    // 'modified' has no variable of its own worth reading: `b_changed` alone
    // misses a buffer whose undo state says it is unchanged after all.
    if slot.is_current_modified() {
        return OptVal::Boolean(Some(curbuf_is_changed()));
    }
    let value = match slot {
        OptSlot::None => OptVal::Nil,
        // The variable's word is the option's own tri-state, so anything
        // above 1 reads as true and a negative one is "not set here".
        OptSlot::Boolean(var) => OptVal::Boolean(tristate(var.get())),
        OptSlot::Number(var) => OptVal::Number(var.get()),
        // A variable's bytes hold no NUL, so they are copied whole: no
        // scan for one.
        OptSlot::String(var) => {
            var.with_bytes(|bytes| OptVal::from_xstring(XString::from_bytes(bytes)))
        }
        // A second owner, rendered once the holder is let go of.
        OptSlot::Callback(var) => {
            let mut cb = var.get();
            let value = opt_from_callback(&cb);
            cb.clear();
            value
        }
    };
    // The C read the row's declared type and stamped it on the payload; the
    // slot answers the same thing, so this is where the two are tied.
    debug_assert!(value.is_nil() || option_takes_type(opt_idx, value.kind()));
    value
}

/// Whether the variable `slot` names holds `value` -- [`slot_value`]'s
/// answer compared, without the copy.
pub(crate) fn slot_holds(opt_idx: OptIndex, slot: OptSlot, value: &OptVal) -> bool {
    match (slot, value) {
        (OptSlot::String(var), OptVal::String(text)) => {
            var.with_bytes(|bytes| bytes == text.as_bytes())
        }
        (OptSlot::String(_), _) => false,
        _ => slot_value(opt_idx, slot) == *value,
    }
}

/// What a variable held before [`replace_slot`] wrote it, which
/// [`restore_slot`] puts back exactly: a string variable that owned no
/// string of its own goes back to owning none.
#[derive(Debug)]
pub(crate) struct Replaced {
    /// The value as the setter's callbacks see it.
    pub(crate) value: OptVal,
    /// For a string variable, whether it owned no string of its own.
    pub(crate) unset: bool,
}

/// Write `value` into the option variable `slot` names, and answer what was
/// there -- the setter's own, so that whatever runs before it is put back
/// or dropped cannot free it.
pub(crate) fn replace_slot(opt_idx: OptIndex, slot: OptSlot, value: OptVal) -> Replaced {
    debug_assert!(option_takes_type(opt_idx, value.kind()));
    if let OptSlot::String(var) = slot {
        let OptVal::String(text) = value else {
            unreachable!("an option's slot is not the type its value is")
        };
        return match var.put(text) {
            Some(old) => Replaced {
                value: OptVal::String(old),
                unset: false,
            },
            None => Replaced {
                value: OptVal::static_string(c""),
                unset: true,
            },
        };
    }
    let old = slot_value(opt_idx, slot);
    write_slot(opt_idx, slot, value);
    Replaced {
        value: old,
        unset: false,
    }
}

/// Put back what [`replace_slot`] answered.
pub(crate) fn restore_slot(opt_idx: OptIndex, slot: OptSlot, old: Replaced) {
    match (slot, old.value) {
        (OptSlot::String(var), OptVal::String(text)) => {
            var.restore((!old.unset).then_some(text));
        }
        (_, value) => write_slot(opt_idx, slot, value),
    }
}

/// Write `value` into the option variable `slot` names, dropping what it
/// held.
pub(crate) fn write_slot(opt_idx: OptIndex, slot: OptSlot, value: OptVal) {
    debug_assert!(option_takes_type(opt_idx, value.kind()));
    match (slot, value) {
        // The callback is made first -- a lambda is evaluated, which is user
        // code -- and only then stored, the old one released after.
        (OptSlot::Callback(var), value) => {
            let is_expr = get_option(opt_idx).flags & OPT_FLAG_EXPR != 0;
            var.set(opt_to_callback(value, is_expr));
        }
        (OptSlot::Boolean(var), OptVal::Boolean(boolean)) => {
            var.set(boolean.map_or(-1, c_int::from));
        }
        (OptSlot::Number(var), OptVal::Number(n)) => var.set(n),
        (OptSlot::String(var), OptVal::String(text)) => drop(var.put(text)),
        _ => unreachable!("an option's slot is not the type its value is"),
    }
}

/// The API value as an option value, or `None` for an `Object` no option can
/// hold.
pub(crate) fn object_as_optval(o: Object) -> Option<OptVal> {
    Some(match o.kind() {
        OBJECT_TYPE_NIL => OptVal::Nil,
        OBJECT_TYPE_BOOLEAN => OptVal::Boolean(o.as_boolean()),
        OBJECT_TYPE_INTEGER => OptVal::Number(o.as_integer().expect("the tag says Integer")),
        OBJECT_TYPE_STRING => OptVal::string(o.into_string().expect("the tag says String")),
        OBJECT_TYPE_LUA_REF => match o {
            Object::LuaRef(reference) => OptVal::Lua(LuaFn::adopt(reference)),
            _ => unreachable!("the tag says LuaRef"),
        },
        _ => return None,
    })
}

/// Whether the option still holds the default the table gives it. A hidden
/// option counts as default whatever its variable says.
pub(crate) fn optval_is_default(opt_idx: OptIndex, slot: OptSlot) -> bool {
    if is_option_hidden(opt_idx) {
        return true;
    }
    match slot {
        // Two borrows of two different cells: the variable's holder and the
        // option state.
        OptSlot::String(var) => var.with_bytes(|bytes| {
            with_option_default(opt_idx, |default| {
                default.as_string().map(OptStr::as_bytes) == Some(bytes)
            })
        }),
        _ => {
            let value = slot_value(opt_idx, slot);
            with_option_default(opt_idx, |default| value == *default)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the "Invalid value for option" message quotes the value as.
    #[test]
    fn a_value_displays_as_set_reports_it() {
        assert_eq!(OptVal::Nil.to_string(), "");
        assert_eq!(OptVal::Boolean(Some(true)).to_string(), "true");
        assert_eq!(OptVal::Boolean(Some(false)).to_string(), "false");
        assert_eq!(OptVal::Boolean(None).to_string(), "false");
        assert_eq!(OptVal::Number(-42).to_string(), "-42");
        assert_eq!(OptVal::from_bytes(b"a b").to_string(), "\"a b\"");
    }
}
