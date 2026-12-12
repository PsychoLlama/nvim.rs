//! Changing the tree, and the current directory -- `chdir()`, `getcwd()`,
//! `haslocaldir()`, `mkdir()`, `delete()`, `rename()`, `filecopy()` and
//! `tempname()`.
//!
//! Everything here has a side effect the next builtin can see, which is why
//! it is grouped: `f_chdir`/`f_getcwd`/`f_haslocaldir` are the
//! buffer/window/tab/global scope ladder over the current directory, and
//! the rest create, move, copy or remove files and directories.  `f_mkdir`'s
//! `D`/`R` flags register a deferred cleanup with the calling function, so
//! the effect can outlive the call.
//!
//! # The scope ladder
//!
//! `getcwd()` and `haslocaldir()` take the same `[{win} [, {tab} [, {buf}]]]`.
//! [`Scope`] resolves them to a rung of the ladder plus the window, tab page
//! and buffer they name, and reports E474/E5000/E5001/E5002/E5006/E5007
//! itself.  The one difference between the two builtins -- that
//! `haslocaldir()` defaults to window scope when nothing was asked for -- is
//! its `default` argument.
//!
//! Original: `src/nvim/eval/fs.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use super::{str_arg, str_arg_chk, tail_with_sep};
use crate::eval::funcs::builtin::EvalFuncData;
use crate::eval::typval::NumBuf;
use crate::eval::typval::{tv_check_for_string_arg, tv_get_number_chk};
use crate::eval::userfunc::{add_defer, can_add_defer};
use crate::eval::window::find_win_by_nr;
use crate::ex_cmds::check_secure;
use crate::ex_docmd::{change_dir, vim_mkdir_emsg};
use crate::fileio::{delete_recursive, rename_file, temp_name, vim_copyfile};
use crate::memory::ThinCString;
use crate::message::{E_INVARG, emsg};
use crate::message_fmt::{msg_cstr, msg_cstr_opt};
use crate::narrow::number_as_int;
use crate::os::cshim::gettext;
use crate::os::fs::{S_IFLNK, S_IFMT, S_IFREG};
use crate::os::fs::{current_dir, link_info, mkdir_recurse, os_remove, os_rmdir};
use crate::path::MAXPATHL;
use crate::path::{full_name_save, tail_index};
use crate::semsg;
use crate::types::{CdScope, Failed, Handle, TypVal, VAR_NUMBER, VAR_STRING, VarNumber};
use crate::window::find_tabpage;
use crate::window::{DirOwner, has_own_dir, own_dir};
use crate::winlayer::{Buf, TabPage, Win, buffer};
use core::ffi::{CStr, c_int};
use std::ffi::CString;

// ---------------------------------------------------------------------
// The safe layer this family adds
// ---------------------------------------------------------------------

/// Whether the sandbox forbids touching the tree, having reported it.
fn secure() -> bool {
    check_secure()
}

/// Whether a deferred call can be registered, having reported if not.
fn can_defer() -> bool {
    can_add_defer().is_ok()
}

/// Whether argument `i` is a String, having reported if not.
fn is_string_arg(args: &[TypVal], i: usize) -> bool {
    tv_check_for_string_arg(args, i).is_ok()
}

/// Argument `i` as a path, spelled into `buf` when it is not already a
/// string; empty -- and reported -- for a type that has no string form.
///
/// Upstream's `tv_get_string_buf`, which is the *unchecked* form: the three
/// builtins below carry on with the empty string rather than returning.
fn path_arg<'a>(args: &'a [TypVal], i: usize, buf: &'a mut NumBuf) -> &'a CStr {
    str_arg_chk(args, i, buf).unwrap_or(c"")
}

/// The window argument 0 names within `tabpage`, or NULL when there is none.
fn find_win(args: &[TypVal], tabpage: Option<TabPage>) -> Option<Win> {
    find_win_by_nr(&args[0], tabpage)
}

// ---------------------------------------------------------------------
// The messages
// ---------------------------------------------------------------------

/// Report the plain message `msg`, translated.
fn err0(msg: &'static CStr) {
    emsg(gettext(msg));
}

// ---------------------------------------------------------------------
// The scope ladder
// ---------------------------------------------------------------------

/// Which scope the `[{winnr} [, {tabnr} [, {bufnr}]]]` arguments of
/// `getcwd()`/`haslocaldir()` name, and the objects they name it on. In an
/// argument `0` means the current object and `-1` skips the scope (asks for
/// the next broader one). The argument order is not the `CdScope` order.
#[derive(Debug)]
struct Scope {
    /// The narrowest scope asked for; `None` when nothing was.
    scope: Option<CdScope>,
    win: Win,
    tp: TabPage,
    buf: Buf,
}

impl Scope {
    /// The scope the arguments name, `default` when there are none; a
    /// refusal has been said.
    fn read(args: &[TypVal], default: Option<CdScope>) -> Result<Self, Failed> {
        const WIN_ARG: usize = 0;
        const TAB_ARG: usize = 1;
        const BUF_ARG: usize = 2;
        let mut argv: [c_int; 3] = [0, 0, 0];
        let argc = args.len().min(3);
        for (i, arg) in args.iter().take(argc).enumerate() {
            if arg.v_type() != VAR_NUMBER {
                err0(E_INVARG);
                return Err(Failed);
            }
            argv[i] = number_as_int(number_of(arg));
            // It is an error for a scope number to be less than -1.
            if argv[i] < -1 {
                err0(E_INVARG);
                return Err(Failed);
            }
        }

        // An argument may only be -1 if all the ones before it are -1:
        // `(2, 3, -1)` is an error.
        let mut explicit_scope = false;
        for &n in &argv[..argc] {
            explicit_scope = explicit_scope || n >= 0;
            if explicit_scope && n < 0 {
                err0(c"E5001: Argument cannot be -1 if preceding argument is >= 0.");
                return Err(Failed);
            }
        }

        // The narrowest scope asked for. With X >= 0:
        let scope = match argc {
            0 => default,
            // (X), (-1)
            1 if argv[WIN_ARG] >= 0 => Some(CdScope::Window),
            1 => Some(CdScope::Tabpage),
            // (X, ...), (-1, X), (-1, -1)
            2 if argv[WIN_ARG] >= 0 => Some(CdScope::Window),
            2 if argv[TAB_ARG] >= 0 => Some(CdScope::Tabpage),
            2 => Some(CdScope::Global),
            // (-1, -1, X), (-1, -1, -1)
            _ if argv[BUF_ARG] >= 0 => Some(CdScope::Buffer),
            _ => Some(CdScope::Global),
        };

        let mut buf = Buf::current();
        if scope == Some(CdScope::Buffer) {
            if argv[WIN_ARG] >= 0 || argv[TAB_ARG] >= 0 {
                err0(c"E5006: Window and tab scope must be -1 when using buffer scope");
                return Err(Failed);
            }
            if argv[BUF_ARG] > 0 {
                let Some(found) = buffer(Handle::new(argv[BUF_ARG])) else {
                    err0(c"E5007: Cannot find buffer number.");
                    return Err(Failed);
                };
                buf = found;
            }
        }

        // Find the tab page by number.
        let mut tp = TabPage::current();
        if argv[TAB_ARG] > 0 {
            let Some(found) = find_tabpage(argv[TAB_ARG]) else {
                err0(c"E5000: Cannot find tab number.");
                return Err(Failed);
            };
            tp = found;
        }

        // And the window in it by number.
        let mut win = Win::current();
        if argv[WIN_ARG] > 0 {
            let Some(found) = find_win(args, Some(tp)) else {
                err0(c"E5002: Cannot find window number.");
                return Err(Failed);
            };
            win = found;
        }
        Ok(Self {
            scope,
            win,
            tp,
            buf,
        })
    }
}

/// The Number argument `tv` holds.
fn number_of(tv: &TypVal) -> VarNumber {
    tv.number_or_zero()
}

// ---------------------------------------------------------------------
// The builtins
// ---------------------------------------------------------------------

/// `chdir({dir} [, {scope}])`: change directory in the given scope, or in
/// the narrowest one that is already local, answering the directory that
/// was current before.
pub fn f_chdir(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut numbuf = NumBuf::new();
    result.write_string(None);
    if secure() {
        return;
    }
    if args[0].v_type() != VAR_STRING {
        // Returning an empty string means it failed.  No error message, for
        // historic reasons.
        return;
    }

    // The answer is the directory that is current now.  It is taken before
    // the scope is parsed, so a bad scope reports *and* answers it.
    if let Some(cwd) = current_dir() {
        result.write_string(Some(ThinCString::from(cwd)));
    }

    let scope = if args.len() > 1 {
        let s = str_arg(args, 1, &mut numbuf);
        let named = [
            CdScope::Global,
            CdScope::Tabpage,
            CdScope::Window,
            CdScope::Buffer,
        ]
        .into_iter()
        .find(|scope| scope.name() == s);
        let Some(scope) = named else {
            let (arg0, value) = ("scope", msg_cstr(s));
            semsg!("E475: Invalid value for argument {arg0}: {value}");
            return;
        };
        scope
    } else if has_own_dir(DirOwner::Buffer(Buf::current())) {
        CdScope::Buffer
    } else if has_own_dir(DirOwner::Window(Win::current())) {
        CdScope::Window
    } else if has_own_dir(DirOwner::TabPage(TabPage::current())) {
        CdScope::Tabpage
    } else {
        CdScope::Global
    };

    // A copy: the DirChangedPre autocommand runs while the name is read.
    let dir = args[0].string_ref().map(|dir| CString::from(dir.as_cstr()));
    if !dir.is_some_and(|dir| change_dir(&dir, scope).is_ok()) {
        // Directory change failed: answer the empty string after all.
        drop(result.take_string());
    }
}

/// `delete({fname} [, {flags}])`: remove a file, an empty directory (`d`) or
/// a whole tree (`rf`).
pub fn f_delete(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut numbuf = NumBuf::new();
    result.write_number(-1 as VarNumber);
    if secure() {
        return;
    }
    let name = str_arg(args, 0, &mut numbuf);
    if name.to_bytes().is_empty() {
        err0(E_INVARG);
        return;
    }

    let mut nbuf = NumBuf::new();
    let flags = if args.len() > 1 {
        path_arg(args, 1, &mut nbuf)
    } else {
        c""
    };
    let done = |ret: c_int| -> VarNumber { if ret == 0 { 0 } else { -1 } };
    result.write_number(match flags.to_bytes() {
        b"" => done(os_remove(name)),
        b"d" => done(os_rmdir(name)),
        b"rf" => delete_recursive(name).map_or(-1, |()| 0),
        _ => {
            let text = msg_cstr(flags);
            semsg!("E15: Invalid expression: \"{text}\"");
            return;
        }
    });
}

/// `filecopy({from}, {to})`: copy a regular file or a symlink, answering
/// whether it worked.
pub fn f_filecopy(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut numbuf = NumBuf::new();
    let mut numbuf2 = NumBuf::new();
    result.write_number(0);
    if secure() || !is_string_arg(args, 0) || !is_string_arg(args, 1) {
        return;
    }

    let from = str_arg(args, 0, &mut numbuf);
    // `S_ISREG` and `S_ISLNK`: only a plain file or a symlink is copied.
    let copyable = link_info(from).is_some_and(|info| {
        let kind = info.stat.st_mode & S_IFMT;
        kind == S_IFREG || kind == S_IFLNK
    });
    if copyable {
        let to = str_arg(args, 1, &mut numbuf2);
        result.write_number(VarNumber::from(vim_copyfile(from, to).is_ok()));
    }
}

/// `getcwd([{win} [, {tab} [, {buf}]]])`: the working directory of the
/// scope the arguments name, always as a string. Without arguments, the
/// effective one: the process's.
pub fn f_getcwd(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_string(None);
    let Ok(s) = Scope::read(args, None) else {
        return;
    };

    // The local directory of the scope asked for, falling one rung at a
    // time when it has none: the window's, then its tab page's, then the
    // global one, and finally the OS's own. A buffer belongs to no
    // particular window or tab page, so its rung falls straight to the
    // global one.
    let mut dir = None;
    if s.scope == Some(CdScope::Window) {
        dir = own_dir(DirOwner::Window(s.win));
    }
    if dir.is_none() && matches!(s.scope, Some(CdScope::Window | CdScope::Tabpage)) {
        dir = own_dir(DirOwner::TabPage(s.tp));
    }
    if dir.is_none() && s.scope == Some(CdScope::Buffer) {
        dir = own_dir(DirOwner::Buffer(s.buf));
    }
    if dir.is_none() && s.scope.is_some() {
        // `globaldir` is not always set.
        dir = own_dir(DirOwner::Global);
    }
    // The empty string when the OS will not say either.
    let dir = dir.or_else(current_dir);
    let mut cwd = dir.map_or_else(Vec::new, |dir| dir.as_cstr().to_bytes().to_vec());
    // Upstream copies it into a `MAXPATHL` buffer, terminator included.
    cwd.truncate(MAXPATHL as usize - 1);
    result.write_string(Some(ThinCString::from_vec(cwd)));
}

/// `haslocaldir([{win} [, {tab} [, {buf}]]])`: whether the scope the
/// arguments name has a directory of its own. Without arguments, the
/// current window's.
pub fn f_haslocaldir(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_number(0 as VarNumber);
    let Ok(s) = Scope::read(args, Some(CdScope::Window)) else {
        return;
    };

    result.write_number(match s.scope {
        Some(CdScope::Window) => VarNumber::from(has_own_dir(DirOwner::Window(s.win))),
        Some(CdScope::Buffer) => VarNumber::from(has_own_dir(DirOwner::Buffer(s.buf))),
        Some(CdScope::Tabpage) => VarNumber::from(has_own_dir(DirOwner::TabPage(s.tp))),
        // The global scope never has a local directory.
        Some(CdScope::Global) => 0 as VarNumber,
        // We should never get here: the read above defaulted it.
        None => std::process::abort(),
    });
}

/// `mkdir({name} [, {flags} [, {prot}]])`: create a directory, with `p`
/// creating the parents too and `D`/`R` registering its removal for when the
/// calling function returns.
pub fn f_mkdir(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut numbuf = NumBuf::new();
    // Upstream's default, which is *not* the 0777 the shell's `mkdir` uses.
    let mut prot: c_int = 0o755;
    // Whether the directory is there now: the answer, 1 or 0, written back
    // at each exit.
    let mut made = false;
    result.write_number(VarNumber::from(made));
    if secure() {
        return;
    }

    let mut buf = NumBuf::new();
    // A copy: upstream cuts the trailing separators off in whatever storage
    // the argument gave it.
    let dir = strip_trailing_seps(str_arg(args, 0, &mut buf).to_bytes());
    if dir.as_bytes().is_empty() {
        return;
    }

    let mut defer = false;
    let mut defer_recurse = false;
    let mut created = None;
    if args.len() > 1 {
        if args.len() > 2 {
            // With no error flag the failure answer is -1 rather than 0, and
            // -1 is exactly what the test below looks for.
            prot = number_as_int(tv_get_number_chk(&args[2]).unwrap_or(-1));
            if prot == -1 {
                return;
            }
        }
        // The flags are ASCII, so a plain byte search is `vim_strchr`.
        let arg2 = str_arg(args, 1, &mut numbuf).to_bytes();
        defer = arg2.contains(&b'D');
        defer_recurse = arg2.contains(&b'R');
        if (defer || defer_recurse) && !can_defer() {
            return;
        }
        if arg2.contains(&b'p') {
            match mkdir_recurse(&dir, prot) {
                Ok(first) => {
                    // Only the deferred delete wants the first directory made.
                    if defer || defer_recurse {
                        created = first.map(ThinCString::from);
                    }
                }
                Err(failure) => {
                    let (dir, why) = (msg_cstr_opt(failure.dir.as_deref()), msg_cstr(failure.why));
                    semsg!("E739: Cannot create directory {dir}: {why}");
                    result.write_number(VarNumber::from(false));
                    return;
                }
            }
            made = true;
        }
    }
    if !made {
        // The callee reports its own error.
        made = vim_mkdir_emsg(&dir, prot).is_ok();
    }
    result.write_number(VarNumber::from(made));

    // The "D" and "R" flags: deferred deletion of the created directory.
    if made && created.is_none() && (defer || defer_recurse) {
        created = Some(ThinCString::from(full_name_save(&dir, false)));
    }
    if let Some(created) = created {
        defer_delete(created, defer_recurse);
    }
}

/// `dir` with the trailing separators cut off when its last component is
/// empty.
fn strip_trailing_seps(dir: &[u8]) -> CString {
    let end = if tail_index(dir) == dir.len() {
        tail_with_sep(dir)
    } else {
        dir.len()
    };
    CString::new(&dir[..end]).expect("a C string's bytes hold no NUL")
}

/// Register `delete({created}, "d"|"rf")` to run when the calling function
/// returns -- `mkdir()`'s `D` and `R` flags.
fn defer_delete(created: ThinCString, recurse: bool) {
    let how = if recurse { c"rf" } else { c"d" };
    let mut tv = [
        TypVal::string(Some(created)),
        TypVal::string(Some(ThinCString::from_cstr(how))),
    ];
    // The callee takes the two arguments' contents over.
    add_defer(c"delete", &mut tv);
}

/// `rename({from}, {to})`: move a file, 0 on success.
pub fn f_rename(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut numbuf = NumBuf::new();
    if secure() {
        result.write_number(-1 as VarNumber);
        return;
    }
    let mut buf = NumBuf::new();
    let from = str_arg(args, 0, &mut numbuf);
    let to = path_arg(args, 1, &mut buf);
    result.write_number(rename_file(from, to).map_or(-1, |()| 0));
}

/// `tempname()`: a fresh name in the session's own temporary directory.
pub fn f_tempname(_args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_string(temp_name().map(ThinCString::from));
}
