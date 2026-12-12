//! Building the `vim` table itself.
//!
//! [`VIM_FUNCTIONS`] is the half of `vim.*` the executor implements;
//! [`add_common`] is the part every state gets -- `vim.is_thread` and the
//! `vim.NIL` and `vim.empty_dict()` sentinels -- and [`init_packages`] runs
//! `vim._init_packages` over the embedded Lua modules. [`ui_attach`] and
//! [`ui_detach`] are `vim.ui_attach()`, whose callbacks the compositor calls
//! back into, and [`thread_api`] the one api function a luv thread gets.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};
use std::io::Write;
use std::sync::atomic::Ordering;

use super::{
    BUILTIN_MODULES, call, check_interrupt, core_ui_flush, in_fast_event, loop_poll, nlua_error,
    nlua_pcall, rpcnotify, rpcrequest, schedule, until_nul, with_main_stack,
};

use crate::api::extmark::ns_initialized;
use crate::ex_docmd::{DebugPos, DoCmdOpts, ReadLines, SourceKind, do_cmdline};
use crate::guard::Suppress;
use crate::lua::converter::{pop_array, push_array};
use crate::lua::refs::StackRefs;
use crate::lua::state::{MAIN_REFS, NLUA_DISABLE_PRELOAD};
use crate::memory::XString;
use crate::message::state::{MSG_SCROLL, NEED_WAIT_RETURN};
use crate::path::path_with_url;
use crate::runtime::SourceCookie;
use crate::runtime::runtime_get_named_thread;
use crate::types::{Failed, FuncCall, LuaRef};
use crate::ui::state::UI_LINEGRID;
use crate::ui::state::{UI_EXT_NAMES, UI_REFRESH_CMDHEIGHT};
use crate::ui::{ui_add_cb, ui_remove_cb};
use luajit::lua_functions;
use luajit::stack::{At, Function, Kind, Raise, Stack};

lua_functions! {
    /// The `vim.*` functions the executor implements, in the order they are
    /// set on the main state's `vim` table.
    pub(crate) enum VimFunctions in VIM_FUNCTIONS {
        0 => c"schedule": schedule,
        1 => c"in_fast_event": in_fast_event,
        2 => c"call": call,
        3 => c"rpcrequest": rpcrequest,
        4 => c"rpcnotify": rpcnotify,
        5 => c"ui_attach": ui_attach,
        6 => c"ui_detach": ui_detach,
    }
}

lua_functions! {
    /// The main state's `vim._core.*` bindings: the event loop under the
    /// Lua `vim.wait`, and the internals runtime Lua calls back into.
    pub(crate) enum CoreFunctions in CORE_FUNCTIONS {
        0 => c"loop_poll": loop_poll,
        1 => c"ui_flush": core_ui_flush,
        2 => c"check_interrupt": check_interrupt,
        3 => c"ex_docmd": ex_docmd,
        4 => c"keyparse": keyparse,
    }
}

lua_functions! {
    /// What every state's `vim` table and sentinels carry.
    enum Common in COMMON_FUNCTIONS {
        0 => c"is_thread": is_thread,
        1 => c"__tostring": nil_tostring,
        2 => c"__index": nil_index,
        3 => c"__tostring": empty_dict_tostring,
        4 => c"preload": module_preloader,
        5 => c"path_is_url": path_is_url,
    }
}

lua_functions! {
    /// A luv thread's `vim.api`.
    enum ThreadApi in THREAD_API {
        0 => c"nvim__get_runtime": thread_get_runtime,
    }
}

/// A luv thread's `vim.api` functions: on the thread-state list
/// (`nlua_init_state`), so none may touch a `GlobalCell`.
pub(crate) fn thread_api() -> &'static [Function] {
    THREAD_API
}

/// The name the module whose preload the `--luamod-dev` flag stops at.
const FIRST_DEV_MODULE: &CStr = c"vim.inspect";

/// `vim.is_thread()`.
fn is_thread(stack: &mut Stack) -> Result<c_int, Raise> {
    stack.get_field(At::REGISTRY, c"nvim.thread");
    Ok(1)
}

/// `vim.NIL`'s `__tostring`.
fn nil_tostring(stack: &mut Stack) -> Result<c_int, Raise> {
    stack.push_bytes(b"vim.NIL");
    Ok(1)
}

/// `vim.NIL`'s `__index` and `__newindex`: indexing a JSON `null` names
/// what was indexed, rather than Lua's "attempt to index a userdata value".
fn nil_index(_: &mut Stack) -> Result<c_int, Raise> {
    Err(Raise::message("attempt to index vim.NIL"))
}

/// `vim.empty_dict()`'s `__tostring`.
fn empty_dict_tostring(stack: &mut Stack) -> Result<c_int, Raise> {
    stack.push_bytes(b"vim.empty_dict()");
    Ok(1)
}

/// The half of the `vim` table that a thread state gets as well as the main
/// one: `vim.is_thread` and the two identity sentinels. On the main state
/// the sentinels are references, which is how the converter pushes them.
///
/// On the thread-state list (`nlua_init_state`): nothing it registers may
/// touch a `GlobalCell`.
///
/// Expects the `vim` table on top; leaves it there.
pub(crate) fn add_common(stack: &mut Stack, is_thread: bool) {
    let [
        is_thread_function,
        nil_tostring,
        nil_index,
        empty_dict_tostring,
        _,
        path_is_url,
    ]: &[Function; 6] = COMMON_FUNCTIONS.try_into().expect("six functions");

    stack.push_boolean(is_thread);
    stack.set_field(At::REGISTRY, c"nvim.thread");
    stack.push_function(is_thread_function.entry());
    stack.set_field(At::from_top(2), c"is_thread");

    // vim._core: internals for runtime Lua. Every state can tell a URL
    // from a path; the main state adds the rest (`add_core`).
    stack.new_table(0, 0);
    stack.push_function(path_is_url.entry());
    stack.set_field(At::from_top(2), c"path_is_url");
    stack.set_field(At::from_top(2), c"_core");

    // vim.NIL: a zero-length userdatum, so it is unique and compares by
    // identity, with a metatable that renders it.
    stack.new_empty_userdata();
    stack.new_table(0, 0);
    stack.push_function(nil_tostring.entry());
    stack.set_field(At::from_top(2), c"__tostring");
    stack.push_function(nil_index.entry());
    stack.set_field(At::from_top(2), c"__index");
    stack.push_function(nil_index.entry());
    stack.set_field(At::from_top(2), c"__newindex");
    stack.set_metatable(At::from_top(2));
    if !is_thread {
        let nil_ref = stack.reference(At::TOP);
        MAIN_REFS.nil_ref.store(nil_ref, Ordering::Relaxed);
    }
    stack.push_value(At::TOP);
    stack.set_field(At::REGISTRY, c"mpack.NIL");
    stack.set_field(At::from_top(2), c"NIL");

    // vim.empty_dict(): the *metatable* is the marker, so an empty table
    // carrying it converts as a dictionary rather than a list.
    stack.new_table(0, 0);
    stack.push_function(empty_dict_tostring.entry());
    stack.set_field(At::from_top(2), c"__tostring");
    if !is_thread {
        let empty_dict_ref = stack.reference(At::TOP);
        MAIN_REFS
            .empty_dict_ref
            .store(empty_dict_ref, Ordering::Relaxed);
    }
    stack.push_value(At::TOP);
    stack.set_field(At::REGISTRY, c"mpack.empty_dict");
    stack.set_field(At::from_top(2), c"_empty_dict_mt");
}

/// The main state's half of `vim._core` ([`CORE_FUNCTIONS`]), on the table
/// [`add_common`] made.
///
/// Expects the `vim` table on top; leaves it there.
pub(crate) fn add_core(stack: &mut Stack) {
    stack.get_field(At::TOP, c"_core");
    stack.register_functions(CORE_FUNCTIONS);
    stack.pop(1);
}

/// `vim._core.path_is_url(name)`: whether `name` is a URL rather than a
/// file path ([`path_with_url`]).
fn path_is_url(stack: &mut Stack) -> Result<c_int, Raise> {
    let name = crate::cstr::owned(until_nul(stack.check_bytes(At::arg(1))?));
    let is_url = path_with_url(&name);
    stack.push_boolean(is_url);
    Ok(1)
}

/// The lines `vim._core.ex_docmd` runs: each one the Lua `getline` answers.
#[derive(Debug)]
struct LuaLines {
    /// The getter, a registry reference into the main state.
    getline: LuaRef,
    /// Whether any line was read.
    got_line: bool,
}

impl LuaLines {
    /// Call the getter: its line, `None` at the end of the input (it
    /// answered anything but a string), or `Err` once its error is reported.
    fn call_getline(&self, stack: &mut Stack) -> Result<Option<XString>, Failed> {
        stack.push_reference(self.getline);
        if nlua_pcall(stack, 0, 1).is_err() {
            nlua_error(stack, c"Error executing Ex-mode line getter: %.*s");
            return Err(Failed);
        }
        let line = if stack.kind(At::TOP) == Kind::String {
            stack
                .to_bytes(At::TOP)
                .map(|b| XString::from_bytes(until_nul(b)))
        } else {
            None
        };
        stack.pop(1);
        Ok(line)
    }
}

impl ReadLines for LuaLines {
    fn next_line(&mut self, _: Option<u8>, _: c_int, _: bool) -> Option<XString> {
        // A getter that failed ends the input, as its end does.
        let line = with_main_stack(|stack| self.call_getline(stack))
            .ok()
            .flatten();
        self.got_line |= line.is_some();
        line
    }

    fn kind(&self) -> SourceKind {
        SourceKind::Lua
    }

    fn is_loop(&self) -> bool {
        false
    }

    fn function(&self) -> Option<&FuncCall> {
        None
    }

    fn script(&self) -> Option<&SourceCookie> {
        None
    }

    fn script_mut(&mut self) -> Option<&mut SourceCookie> {
        None
    }

    fn debug(&mut self) -> Option<DebugPos<'_>> {
        None
    }
}

/// `vim._core.ex_docmd(getline)`: run one command line read from the Lua
/// function `getline`, which is also asked for any continuation lines
/// (`:append` text, a `:function` body, a heredoc). Unlike `nvim_exec2()`,
/// errors are emitted, not thrown, so Ex mode goes on with the next
/// command. Answers whether a line was read.
fn ex_docmd(stack: &mut Stack) -> Result<c_int, Raise> {
    if stack.kind(At::arg(1)) != Kind::Function {
        return Err(Raise::argument(1, "function expected"));
    }
    let mut lines = LuaLines {
        getline: stack.reference(At::arg(1)),
        got_line: false,
    };
    MSG_SCROLL.set(1);
    NEED_WAIT_RETURN.set(false);
    {
        // No hit-enter prompt, e.g. after `-V1` messages.
        let _no_prompt = Suppress::wait_return();
        let _ = do_cmdline(None, Some(&mut lines), DoCmdOpts::NONE);
    }
    stack.unreference(lines.getline);
    stack.push_boolean(lines.got_line);
    Ok(1)
}

/// `vim._core.keyparse(keys)`: the key chords of an internal key string (as
/// `nvim_replace_termcodes` leaves it), as `vim.keycode(keys, true)` answers
/// them: a list of `{ mod = {...}, key = ..., keys = ..., key_alt = ... }`,
/// where `keys` is the chord as `keytrans()` writes it.
fn keyparse(stack: &mut Stack) -> Result<c_int, Raise> {
    if !stack.is_string(At::arg(1)) {
        return Err(Raise::argument(1, "string expected"));
    }
    let text = stack.check_bytes(At::arg(1))?.to_vec();
    let chords = crate::message::key_chords(&text);
    stack.new_table(chords.len(), 0);
    for (n, (keys, chord)) in (1..).zip(&chords) {
        stack.new_table(0, 4);

        let names: Vec<u8> = chord.mod_names().collect();
        stack.new_table(names.len(), 0);
        for (m, name) in (1..).zip(&names) {
            stack.push_bytes(core::slice::from_ref(name));
            stack.raw_set_index(At::from_top(2), m);
        }
        stack.set_field(At::from_top(2), c"mod");

        stack.push_bytes(chord.key.as_bytes());
        stack.set_field(At::from_top(2), c"key");

        stack.push_bytes(until_nul(keys));
        stack.set_field(At::from_top(2), c"keys");

        if let Some(alt) = chord
            .key_alt
            .as_ref()
            .filter(|alt| !alt.as_bytes().is_empty())
        {
            stack.push_bytes(alt.as_bytes());
            stack.set_field(At::from_top(2), c"key_alt");
        }

        stack.raw_set_index(At::from_top(2), n);
    }
    Ok(1)
}

/// The `package.preload` entry for one embedded module: load its bytecode and
/// run it. Its upvalue is the module's index in [`BUILTIN_MODULES`].
fn module_preloader(stack: &mut Stack) -> Result<c_int, Raise> {
    let index = usize::try_from(stack.to_integer(At::upvalue(1))).unwrap_or(usize::MAX);
    let chunk = BUILTIN_MODULES[index].chunk();
    if stack.load(chunk, None).is_err() {
        return Err(Raise::top_value());
    }
    Err(Raise::tail_call(0, 1))
}

/// Register every embedded module in `package.preload`, then `require`
/// `vim._init_packages`, which is what wires up the rest of the runtime.
///
/// `NLUA_DISABLE_PRELOAD` (`--luamod-dev`) stops the registration at
/// `vim.inspect`, so everything after it is loaded from the runtime
/// directory instead.
pub(crate) fn init_packages(stack: &mut Stack, is_standalone: bool) -> bool {
    let preloader = COMMON_FUNCTIONS[4].entry();
    stack.get_global(c"package");
    stack.get_field(At::TOP, c"preload");
    for (index, def) in (0..).zip(BUILTIN_MODULES) {
        stack.push_integer(index);
        stack.push_closure(preloader, 1);
        stack.set_field(At::from_top(2), def.name);
        if NLUA_DISABLE_PRELOAD.load(Ordering::Relaxed)
            && !is_standalone
            && def.name == FIRST_DEV_MODULE
        {
            break;
        }
    }
    stack.pop(2);

    stack.get_global(c"require");
    stack.push_bytes(b"vim._init_packages");
    if nlua_pcall(stack, 1, 0).is_err() {
        // `fprintf(stderr, "%s\n", lua_tostring(L, -1))`.
        let error = stack.to_bytes(At::TOP).map_or(&b"(null)"[..], until_nul);
        let _ = std::io::stderr().write_all(&[error, b"\n"].concat());
        return false;
    }
    true
}

/// `vim.ui_attach(ns_id, opts, callback)`.
///
/// `opts` names the UI extensions the callback wants; at least one must be
/// true, or the attach is refused.
fn ui_attach(stack: &mut Stack) -> Result<c_int, Raise> {
    let ns_id = ns_argument(stack)?;
    if stack.kind(At::arg(2)) != Kind::Table {
        return Err(Raise::message("opts must be a table"));
    }
    if stack.kind(At::arg(3)) != Kind::Function {
        return Err(Raise::message("callback must be a Lua function"));
    }

    let mut ext_widgets = [false; UI_LINEGRID as usize];
    let mut tbl_has_true_val = false;
    stack.push_value(At::arg(2));
    stack.push_nil();
    while stack.next(At::from_top(2)) {
        let value = stack.to_boolean(At::TOP);
        // `lua_tolstring` of the key: a number key is turned into its
        // string in place, as upstream does, and the name is a C string.
        let key = stack.to_bytes(At::from_top(2)).map(until_nul);
        if key == Some(b"set_cmdheight".as_slice()) {
            UI_REFRESH_CMDHEIGHT.set(value);
        } else {
            let found = key.and_then(|key| {
                UI_EXT_NAMES[..UI_LINEGRID as usize]
                    .iter()
                    .position(|name| name.to_bytes() == key)
            });
            match found {
                Some(i) => {
                    if value {
                        tbl_has_true_val = true;
                    }
                    ext_widgets[i] = value;
                }
                None => {
                    let key = key
                        .map(<[u8]>::to_vec)
                        .unwrap_or_else(|| b"(null)".to_vec());
                    return Err(Raise::message(
                        [b"Unexpected key: ".as_slice(), &key].concat(),
                    ));
                }
            }
        }
        stack.pop(1);
    }
    if !tbl_has_true_val {
        return Err(Raise::message(
            "opts table must contain at least one 'true' ext_widget",
        ));
    }

    let ui_event_cb = stack.reference(At::arg(3));
    ui_add_cb(ns_id, ui_event_cb, ext_widgets);
    UI_REFRESH_CMDHEIGHT.set(true);
    Ok(0)
}

/// `vim.ui_detach(ns_id)`.
fn ui_detach(stack: &mut Stack) -> Result<c_int, Raise> {
    let ns_id = ns_argument(stack)?;
    ui_remove_cb(ns_id, false);
    Ok(0)
}

/// The namespace at slot 1, as `(uint32_t)luaL_checkinteger(L, 1)` reads it,
/// refused unless it has been created.
fn ns_argument(stack: &mut Stack) -> Result<u32, Raise> {
    // The C cast keeps the low 32 bits.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let ns_id = stack.check_integer(At::arg(1))? as u32;
    if !ns_initialized(ns_id) {
        return Err(Raise::message("invalid ns_id"));
    }
    Ok(ns_id)
}

/// `nvim__get_runtime()` as a thread state sees it: the one api function a
/// luv thread is allowed, because it reads only the runtime path.
fn thread_get_runtime(stack: &mut Stack) -> Result<c_int, Raise> {
    if stack.top().index() != 3 {
        return Err(Raise::message("Expected 3 arguments"));
    }

    stack.check_kind(At::TOP, Kind::Table)?;
    stack.get_field(At::TOP, c"is_lua");
    if stack.kind(At::TOP) != Kind::Boolean {
        return Err(Raise::message("is_lua is not a boolean"));
    }
    let is_lua = stack.to_boolean(At::TOP);
    stack.pop(2);

    stack.check_kind(At::TOP, Kind::Boolean)?;
    let all = stack.to_boolean(At::TOP);
    stack.pop(1);

    let pat = match pop_array(stack) {
        Ok(pat) => pat,
        Err(e) => return Err(Raise::message(e.message_or_empty().to_bytes())),
    };

    let ret = runtime_get_named_thread(is_lua, &pat, all);
    push_array(stack, &ret, true);
    Ok(1)
}
