//! `push_typval()`: a Vimscript value as a Lua one.
//!
//! One [`Sink`] over a [`Stack`].  Every hook pushes exactly one
//! Lua value, and the containers are assembled on the Lua stack itself rather
//! than in a buffer of the sink's own: a list holds its table *and* the index
//! it is about to write, a dictionary its table *and* the pending key, so each
//! open container occupies **two** Lua slots.  That is what
//! [`LuaSink::backref`]'s `* 2` counts.
//!
//! Because the stack is Lua's, this is the one sink that can fail for want of
//! room: `lua_checkstack` is asked before every value and `E5102` is the
//! refusal.
//!
//! It reads `{_TYPE, _VAL}` special dictionaries (`READ_SPECIAL`), so a value
//! that came from msgpack keeps its identity through Vimscript and back.

#![forbid(unsafe_code)]

use crate::narrow::len_as_int;
use crate::semsg;
use core::ffi::{CStr, c_int};

use super::create_typed_table;
use crate::eval::userfunc::FuncFlags;
use crate::eval::userfunc::find_func;
use crate::lua::refs::StackRefs;
use crate::message::internal_error;
use crate::types::{Failed, Float, OBJECT_TYPE_DICT, TypVal};
use codec::{Container, Flow, Frames, Refused, Sink, walk};
use luajit::abi::lua_Number;
use luajit::stack::{At, Stack};

/// The most Lua slots one value pushes before the next value's check: a
/// container's table and the key or index it is about to set, or a typed
/// table's table, key and value ([`create_typed_table`]).
const VALUE_SLOTS: c_int = 3;

/// The `push_typval()` sink.
#[derive(Debug)]
struct LuaSink<'a> {
    stack: &'a mut Stack,
    /// Push `nil` and a typed table for Vimscript's `null` and empty
    /// dictionary, rather than the `vim.NIL` and `vim.empty_dict()`
    /// singletons Lua code normally sees.
    special: bool,
}

/// The few compound steps the hooks below are made of; everything else is
/// one [`Stack`] call.
impl LuaSink<'_> {
    /// Store the value on top of the stack under the key below it, in the
    /// table below that.
    fn rawset(&mut self) {
        self.stack.raw_set(At::from_top(3));
    }

    /// Push whatever stands for "no value": upstream's `TYPVAL_ENCODE_CONV_NIL`.
    fn push_nil(&mut self) {
        if self.special {
            self.stack.push_nil();
        } else {
            self.stack.push_vim_nil();
        }
    }

    /// Where on the Lua stack the container being re-entered is already being
    /// built, as an index from the top.
    ///
    /// Every enclosing container occupies two slots, so the frame `n` levels
    /// down from the top sits `2n` below it.
    ///
    /// `None` — no frame matched — is a list met as a `List` that a `Pairs`
    /// frame holds, and upstream pushes nothing at all in that case, leaving
    /// the value it promised missing.
    fn backref(path: &Frames<'_>, container: Container<'_>) -> Option<At> {
        let depth = path.len();
        let found = path.iter().position(|frame| frame.walks(container))?;
        Some(At::from_top(len_as_int((depth - found) * 2)))
    }
}

/// `E5102`: the Lua stack would not grow to this many slots.
#[derive(Debug)]
struct StackFull(c_int);

impl Sink for LuaSink<'_> {
    type Refusal = StackFull;
    const READ_SPECIAL: bool = true;

    /// Make room for the next value.
    fn before_value(&mut self) -> Result<(), StackFull> {
        if self.stack.reserve(VALUE_SLOTS) {
            return Ok(());
        }
        Err(StackFull(self.stack.top().index() + VALUE_SLOTS))
    }

    fn nil(&mut self) {
        self.push_nil();
    }

    fn bool(&mut self, num: bool) {
        self.stack.push_boolean(num);
    }

    fn number(&mut self, num: i64) {
        self.stack.push_number(num as lua_Number);
    }

    fn unsigned(&mut self, num: u64) {
        self.stack.push_number(num as lua_Number);
    }

    fn float(&mut self, flt: Float) -> Flow<StackFull> {
        self.stack.push_number(flt);
        Flow::Go
    }

    /// A Lua string is bytes, so this is the whole of it — NULs included.  It
    /// copies, which is why the walk's buffer-owning hooks need no override.
    fn string(&mut self, bytes: &[u8]) -> Flow<StackFull> {
        self.stack.push_bytes(bytes);
        Flow::Go
    }

    /// msgpack `ext` has no Lua image, so it comes out as nil.
    fn ext(&mut self, _bytes: &[u8], _ext_type: i8) -> Flow<StackFull> {
        self.push_nil();
        Flow::Go
    }

    /// A blob is bytes, and so is a Lua string.
    fn blob(&mut self, bytes: &[u8]) {
        self.stack.push_bytes(bytes);
    }

    /// A Lua function that reached Vimscript as a funcref goes back as the
    /// same function; anything else is nil.  Either way the walk stops here,
    /// so a partial's arguments and self dictionary are never visited — which
    /// is why no `Partial` frame ever reaches [`LuaSink::backref`].
    fn func_start(
        &mut self,
        name: Option<&CStr>,
        _prefix: &'static CStr,
        _path: &Frames<'_>,
    ) -> Flow<StackFull> {
        let luaref = name
            .and_then(|name| find_func(name.to_bytes()))
            .filter(|func| func.has_flag(FuncFlags::LUAREF))
            .map(|func| func.luaref.get());
        match luaref {
            Some(reference) => self.stack.push_reference(reference),
            None => self.push_nil(),
        }
        Flow::Stop
    }

    fn empty_list(&mut self) {
        self.stack.new_table(0, 0);
    }

    /// An empty table is ambiguous in Lua, so an empty dictionary carries a
    /// marker: the `vim.empty_dict()` metatable, or the `_TYPE` key when the
    /// caller asked for the special form.
    fn empty_dict(&mut self) {
        if self.special {
            create_typed_table(self.stack, 0, 0, OBJECT_TYPE_DICT);
        } else {
            self.stack.new_table(0, 0);
            self.stack.push_empty_dict_metatable();
            self.stack.set_metatable(At::from_top(2));
        }
    }

    /// The table, then the index its first item will be stored under.
    ///
    fn list_start(&mut self, len: usize) -> Flow<StackFull> {
        self.stack.new_table(len, 0);
        self.stack.push_number(1.0);
        Flow::Go
    }

    /// Store the item just converted and push the next index.
    ///
    fn list_next(&mut self) {
        let idx = self.stack.to_number(At::from_top(2));
        self.rawset();
        self.stack.push_number(idx + 1.0);
    }

    fn list_end(&mut self) {
        self.rawset();
    }

    fn dict_start(&mut self, len: usize) -> Flow<StackFull> {
        self.stack.new_table(0, len);
        Flow::Go
    }

    /// The key is already on the stack and the value has just landed on top of
    /// it, so one `rawset` closes the pair.
    fn dict_next(&mut self) {
        self.rawset();
    }

    fn dict_end(&mut self) {
        self.rawset();
    }

    /// Lua tables are references, so a container that references itself is not
    /// a problem here: push the half-built table again and the cycle rebuilds
    /// itself.
    fn recurse(&mut self, container: Container<'_>, path: &Frames<'_>) -> Flow<StackFull> {
        if let Some(at) = Self::backref(path, container) {
            self.stack.push_value(at);
        }
        Flow::Go
    }
}

/// Convert a Vimscript value and push it onto the Lua stack.
///
/// With `special`, Vimscript's `null` and an empty dictionary go as `nil` and
/// a `{_TYPE = dictionary}` table; otherwise as `vim.NIL` and
/// `vim.empty_dict()`. `Err` when the stack could not grow or a value
/// would not go, with the reason already reported: the half-built value is
/// dropped and `nil` pushed in its place, so one value is pushed either way.
pub fn push_typval(stack: &mut Stack, tv: &TypVal, special: bool) -> Result<(), Failed> {
    let initial = stack.top();
    let mut sink = LuaSink {
        stack: &mut *stack,
        special,
    };
    if let Err(refused) = walk(&mut sink, tv) {
        stack.set_top(initial);
        stack.push_nil();
        match refused {
            Refused::Unset => internal_error(c"_typval_encode_lua_convert_one_value()"),
            Refused::Sink(StackFull(wanted)) => {
                semsg!("E5102: Lua failed to grow stack to {}", wanted);
            }
        }
        return Err(Failed);
    }
    debug_assert!(stack.top().index() == initial.index() + 1);
    Ok(())
}
