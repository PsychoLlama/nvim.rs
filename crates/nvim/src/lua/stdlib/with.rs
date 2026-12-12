//! `vim._with()`: run a function with the editor state temporarily swapped.
//!
//! One function, because unwinding it is one linear sequence: the option
//! table at slot 1 is read into a set of `:command` modifier flags plus at
//! most one of a buffer or a window (and whether to keep every working
//! directory, `keepcwd`), those are applied, the callback at slot
//! 2 is called through `lua_pcall`, and everything is put back in reverse —
//! through the same `try_enter`/`try_leave` bracket the API uses.

#![forbid(unsafe_code)]

use crate::api::private::helpers::TryState;
use crate::types::Handle;
use core::ffi::{CStr, c_int};

use crate::api::private::helpers::{try_enter, try_leave};
use crate::context::{CtxSwitch, CtxSwitchFlags};
use crate::ex_docmd::CmdModScope;
use crate::log::G_MIN_LOG_LEVEL;
use crate::narrow::number_as_int;
use crate::types::{CmdMod, CmdModFlags, Error};
use crate::window::win_find_tabpage;
use crate::winlayer::{self, Buf, Win};
use luajit::ffi::LUA_MULTRET;
use luajit::stack::{At, Kind, Raise, Stack};

/// The context keys that are plain `:command` modifiers: a truthy value ors
/// the flag in, anything else is ignored.
const FLAG_KEYS: [(&CStr, CmdModFlags); 11] = [
    (c"sandbox", CmdModFlags::SANDBOX),
    (c"silent", CmdModFlags::SILENT),
    (c"emsg_silent", CmdModFlags::ERRSILENT),
    (c"unsilent", CmdModFlags::UNSILENT),
    (c"noautocmd", CmdModFlags::NOAUTOCMD),
    (c"hide", CmdModFlags::HIDE),
    (c"keepalt", CmdModFlags::KEEPALT),
    (c"keepmarks", CmdModFlags::KEEPMARKS),
    (c"keepjumps", CmdModFlags::KEEPJUMPS),
    (c"lockmarks", CmdModFlags::LOCKMARKS),
    (c"keeppatterns", CmdModFlags::KEEPPATTERNS),
];

/// `luaL_checkinteger` of the value on top, narrowed as the C cast does.
fn int_value(stack: &Stack) -> Result<c_int, Raise> {
    let n = stack.check_integer(At::TOP)?;
    Ok(number_as_int(i64::try_from(n).unwrap_or_default()))
}

/// `vim._with_c(context, fn)`: the context table at slot 1, the callback at
/// slot 2.
pub(crate) fn with(stack: &mut Stack) -> Result<c_int, Raise> {
    let mut flags = CmdModFlags::NONE;
    let mut buf: Option<Buf> = None;
    let mut win: Option<Win> = None;
    let mut keepcwd = false;
    let mut log_level: c_int = -1;

    if stack.kind(At::arg(1)) != Kind::Table {
        return Err(Raise::argument(1, "table expected"));
    }
    stack.push_nil(); // [dict, ..., nil]
    while stack.next(At::arg(1)) {
        // [dict, ..., key, value]
        if stack.kind(At::from_top(2)) == Kind::String {
            let key: &CStr = stack.c_string(At::from_top(2)).unwrap_or_default();
            if key == c"buf" {
                buf = winlayer::buffer(Handle::new(int_value(stack)?));
            } else if key == c"win" {
                win = winlayer::window(Handle::new(int_value(stack)?));
            } else if key == c"keepcwd" {
                keepcwd = stack.to_boolean(At::TOP);
            } else if key == c"log_level" {
                log_level = int_value(stack)?;
            } else if stack.to_boolean(At::TOP) {
                for (name, flag) in FLAG_KEYS {
                    if key == name {
                        flags |= flag;
                    }
                }
            }
        }
        // Pop the value; the walk pops the key.
        stack.pop(1); // [dict, ..., key]
    }
    let mut failed = false;
    let mut rets: c_int = 0;

    if flags.has(CmdModFlags::ERRSILENT) {
        // CmdModFlags::ERRSILENT must imply CmdModFlags::SILENT, or
        // apply_cmdmod() and undo_cmdmod() won't work properly.
        flags |= CmdModFlags::SILENT;
    }

    let save_min_log_level = G_MIN_LOG_LEVEL.get();
    if log_level >= 0 {
        G_MIN_LOG_LEVEL.set(log_level);
    }
    let mods = CmdModScope::enter(CmdMod {
        cmod_flags: flags,
        ..CmdMod::default()
    });

    let mut err = Error::none();
    let mut tstate = TryState::INIT;
    try_enter(&mut tstate);
    {
        // `win` implies its buffer: `vim._with` checked that it is `buf`.
        if win.is_some() {
            buf = None;
        }
        // A window that cannot be entered leaves everything below
        // untouched: no call, no results. `keepcwd` undoes every directory
        // change, explicit ones included; without it only the incidental
        // ones are.
        let dirs = if keepcwd {
            CtxSwitchFlags::KEEP_DIRS
        } else {
            CtxSwitchFlags::KEEP_CWD
        };
        let flags = CtxSwitchFlags::NO_DISPLAY | dirs;
        let (switch, entered) = if let Some(win) = win {
            let tab = win_find_tabpage(win.id());
            let flags = flags | CtxSwitchFlags::VALIDATE;
            let (switch, entered) = CtxSwitch::to_win(win, tab, flags);
            (Some(switch), entered)
        } else if let Some(buf) = buf {
            (Some(CtxSwitch::to_buf(buf, flags)), true)
        } else if keepcwd {
            (Some(CtxSwitch::dirs_only(flags)), true)
        } else {
            (None, true)
        };

        if entered {
            let s = stack.top().index();
            stack.push_value(At::arg(2));
            failed = stack.pcall(0, LUA_MULTRET, None).is_err();
            rets = stack.top().index() - s;
        }
        drop(switch);
    }
    err.absorb(try_leave(&tstate));

    drop(mods);
    if log_level >= 0 {
        G_MIN_LOG_LEVEL.set(save_min_log_level);
    }

    if failed {
        return Err(Raise::top_value());
    } else if err.is_set() {
        return Err(Raise::message(err.message_or_empty().to_bytes()));
    }
    Ok(rets)
}
