//! Everything an option *does*: `:set` and its relatives, the validation a
//! new value has to pass, the `did_set_*` callbacks that react to one, and
//! the per-scope plumbing that decides which copy of a value a window or
//! buffer is looking at.
//!
//! Everything an option *is* — its name, type, scopes, flags, variable and
//! default — lives in the generated [`crate::options`] table.
//! The string options' own callbacks live in
//! [`crate::optionstr`].
//!
//! The module is one file per kind of work; the parent holds no code, only
//! the vocabulary more than one child needs and the constants the
//! transpiled headers left behind.
//!
//! | child | what |
//! | --- | --- |
//! | [`value`] | `OptVal`: read out of a variable, written back, compared, converted |
//! | [`scope`] | which variable a scope reaches |
//! | [`query`] | the accessors the rest of the editor reads through |
//! | [`validate`] | vetting a value before anything sees it |
//! | [`set`] | `set_option`, and the ordering it depends on |
//! | [`context`] | doing that for another window or buffer |
//! | [`cpo`] | 'cpoptions' held at a value for one operation |
//! | [`set_cmd`] | the `:set` argument parser |
//! | [`stropt`] | the `+=`/`^=`/`-=` value assembly |
//! | [`didset`] | the boolean and numeric `did_set_*` callbacks |
//! | [`paste`] | 'paste', and everything it switches off |
//! | [`check`] | the sweeps that re-vet an option nothing set |
//! | [`defaults`] | where a default comes from, and the startup passes |
//! | [`copy`] | handing a new window or buffer its own values |
//! | [`show`] | `:set` listing, `:mkvimrc`, the UI broadcast |
//! | [`expand`] | command-line completion |
//! | [`info`] | `nvim_get_option_info` |
//! | [`vars`] | the global values themselves, one cell per option |

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::option::defs::OptScope;
use crate::optionstr::CharsOption;

use core::ffi::{c_int, c_uint};

mod check;
mod context;
mod copy;
mod cpo;
mod defaults;
pub mod defs;
mod didset;
mod expand;
mod info;
mod paste;
mod query;
mod scope;
mod set;
mod set_cmd;
mod show;
mod slot;
mod state;
mod stropt;
#[cfg(test)]
mod tests;
mod validate;
mod value;
pub mod vars;
mod winopt;

pub(crate) use self::check::*;
pub(crate) use self::context::*;
pub(crate) use self::copy::*;
pub(crate) use self::cpo::*;
pub(crate) use self::defaults::*;
pub(crate) use self::didset::*;
pub(crate) use self::expand::*;
pub(crate) use self::info::*;
pub(crate) use self::paste::*;
pub(crate) use self::query::*;
pub(crate) use self::scope::*;
pub(crate) use self::set::*;
pub(crate) use self::set_cmd::*;
pub(crate) use self::show::*;
pub(crate) use self::slot::*;
pub(crate) use self::state::*;
pub(crate) use self::stropt::*;
pub(crate) use self::validate::*;
pub(crate) use self::value::*;
pub use self::winopt::WinOpt;
/// What the generated table's `flags` column can say about an option.
pub(crate) type OptFlags = c_uint;
/// A callback option holding a Vimscript expression ('foldexpr').
pub(crate) const OPT_FLAG_EXPR: OptFlags = 67108864;
pub(crate) const OPT_FLAG_COLON: OptFlags = 33554432;
pub(crate) const OPT_FLAG_FUNC: OptFlags = 16777216;
pub(crate) const OPT_FLAG_MLE: OptFlags = 8388608;
pub(crate) const OPT_FLAG_HL_ONLY: OptFlags = 4194304;
pub(crate) const OPT_FLAG_N_DNAME: OptFlags = 2097152;
pub(crate) const OPT_FLAG_CURSWANT: OptFlags = 1048576;
pub(crate) const OPT_FLAG_PRI_MKRC: OptFlags = 524288;
pub(crate) const OPT_FLAG_INSECURE: OptFlags = 262144;
pub(crate) const OPT_FLAG_N_FNAME: OptFlags = 131072;
pub(crate) const OPT_FLAG_NO_GLOB: OptFlags = 65536;
pub(crate) const OPT_FLAG_GETTEXT: OptFlags = 32768;
pub(crate) const OPT_FLAG_SECURE: OptFlags = 16384;
pub(crate) const OPT_FLAG_FLAG_LIST: OptFlags = 8192;
pub(crate) const OPT_FLAG_NO_DUP: OptFlags = 4096;
pub(crate) const OPT_FLAG_ONE_COMMA: OptFlags = 3072;
pub(crate) const OPT_FLAG_COMMA: OptFlags = 1024;
pub(crate) const OPT_FLAG_REDR_ALL: OptFlags = 768;
pub(crate) const OPT_FLAG_REDR_BUF: OptFlags = 512;
pub(crate) const OPT_FLAG_REDR_WIN: OptFlags = 256;
pub(crate) const OPT_FLAG_REDR_STAT: OptFlags = 128;
pub(crate) const OPT_FLAG_REDR_TABL: OptFlags = 64;
pub(crate) const OPT_FLAG_UI_OPTION: OptFlags = 32;
pub(crate) const OPT_FLAG_NO_MKRC: OptFlags = 16;
pub(crate) const OPT_FLAG_WAS_SET: OptFlags = 8;
pub(crate) const OPT_FLAG_NO_DEFAULT: OptFlags = 4;
pub(crate) const OPT_FLAG_NO_DEF_EXP: OptFlags = 2;
pub(crate) const OPT_FLAG_EXPAND: OptFlags = 1;
/// A tabpage-local value ('cmdheight'). Independent of the others: it does
/// not make an option global-local.
pub(crate) const OPT_SCOPE_TAB: OptScope = 3;
pub(crate) const OPT_SCOPE_BUF: OptScope = 2;
pub(crate) const OPT_SCOPE_WIN: OptScope = 1;
pub(crate) const OPT_SCOPE_GLOBAL: OptScope = 0;
/// Which of `=`, `+=`, `^=` and `-=` a `:set` argument used.
pub(crate) type SetOp = c_uint;
pub(crate) const OP_REMOVING: SetOp = 3;
pub(crate) const OP_PREPENDING: SetOp = 2;
pub(crate) const OP_ADDING: SetOp = 1;
pub(crate) const OP_NONE: SetOp = 0;
/// The narrowest screen the editor will lay windows out on.
pub(crate) const MIN_COLUMNS: c_int = 12;
pub(crate) const LISTCHARS: CharsOption = 1;
pub(crate) const FILLCHARS: CharsOption = 0;
/// The superuser's id.
pub(crate) const ROOT_UID: ::libc::uid_t = 0;
/// 'imsearch' at -1 follows 'iminsert' rather than answering for itself.
pub(crate) const B_IMODE_USE_INSERT: crate::types::OptInt = -1;
pub(crate) const B_IMODE_NONE: crate::types::OptInt = 0;
pub(crate) const B_IMODE_LMAP: crate::types::OptInt = 1;
/// The largest 'iminsert'/'imsearch' value: the language-mapping mode.
pub(crate) const B_IMODE_LAST: crate::types::OptInt = 1;
pub(crate) const CTRL_F_STR: &::core::ffi::CStr = c"\x06";
pub(crate) const HIGHLIGHT_INIT: &::core::ffi::CStr = c"8:SpecialKey,~:EndOfBuffer,z:TermCursor,@:NonText,d:Directory,e:ErrorMsg,i:IncSearch,l:Search,y:CurSearch,m:MoreMsg,M:ModeMsg,n:LineNr,a:LineNrAbove,b:LineNrBelow,N:CursorLineNr,G:CursorLineSign,O:CursorLineFold,r:Question,s:StatusLine,S:StatusLineNC,c:VertSplit,t:Title,v:Visual,V:VisualNOS,w:WarningMsg,W:WildMenu,f:Folded,F:FoldColumn,A:DiffAdd,C:DiffChange,D:DiffDelete,T:DiffText,E:DiffTextAdd,>:SignColumn,-:Conceal,B:SpellBad,P:SpellCap,R:SpellRare,L:SpellLocal,+:Pmenu,=:PmenuSel,k:PmenuMatch,<:PmenuMatchSel,[:PmenuKind,]:PmenuKindSel,{:PmenuExtra,}:PmenuExtraSel,x:PmenuSbar,X:PmenuThumb,*:TabLine,#:TabLineSel,_:TabLineFill,!:CursorColumn,.:CursorLine,o:ColorColumn,q:QuickFixLine,z:StatusLineTerm,Z:StatusLineTermNC,g:MsgArea,h:ComplMatchIns,0:Whitespace,I:PreInsert";
pub(crate) const DFLT_EFM: &::core::ffi::CStr = c"%*[^\"]\"%f\"%*\\D%l: %m,\"%f\"%*\\D%l: %m,%-Gg%\\?make[%*\\d]: *** [%f:%l:%m,%-Gg%\\?make: *** [%f:%l:%m,%-G%f:%l: (Each undeclared identifier is reported only once,%-G%f:%l: for each function it appears in.),%-GIn file included from %f:%l:%c:,%-GIn file included from %f:%l:%c\\,,%-GIn file included from %f:%l:%c,%-GIn file included from %f:%l,%-G%*[ ]from %f:%l:%c,%-G%*[ ]from %f:%l:,%-G%*[ ]from %f:%l\\,,%-G%*[ ]from %f:%l,%f:%l:%c:%m,%f(%l):%m,%f:%l:%m,\"%f\"\\, line %l%*\\D%c%*[^ ] %m,%D%*\\a[%*\\d]: Entering directory %*[`']%f',%X%*\\a[%*\\d]: Leaving directory %*[`']%f',%D%*\\a: Entering directory %*[`']%f',%X%*\\a: Leaving directory %*[`']%f',%DMaking %*\\a in %f,%f|%l| %m";
pub(crate) const DFLT_GFN: &::core::ffi::CStr =
    c"Source Code Pro,DejaVu Sans Mono,Courier New,monospace";
pub(crate) const DFLT_GREPFORMAT: &::core::ffi::CStr = c"%f:%l:%m,%f:%l%m,%f  %l%m";
pub(crate) const ENC_DFLT: &::core::ffi::CStr = c"utf-8";
pub(crate) const DFLT_FO_VIM: &::core::ffi::CStr = c"tcqj";
pub(crate) const CPO_VIM: &::core::ffi::CStr = c"aABceFs_";
pub(crate) const LISPWORD_VALUE: &::core::ffi::CStr = c"defun,define,defmacro,set!,lambda,if,case,let,flet,let*,letrec,do,do*,define-syntax,let-syntax,letrec-syntax,destructuring-bind,defpackage,defparameter,defstruct,deftype,defvar,do-all-symbols,do-external-symbols,do-symbols,dolist,dotimes,ecase,etypecase,eval-when,labels,macrolet,multiple-value-bind,multiple-value-call,multiple-value-prog1,multiple-value-setq,prog1,progv,typecase,unless,unwind-protect,when,with-input-from-string,with-open-file,with-open-stream,with-output-to-string,with-package-iterator,define-condition,handler-bind,handler-case,restart-bind,restart-case,with-simple-restart,store-value,use-value,muffle-warning,abort,continue,with-slots,with-slots*,with-accessors,with-accessors*,defclass,defmethod,print-unreadable-object";
/// The largest `'scrollback'` that means anything; the option's negative
/// "unlimited" spelling becomes this.
pub(crate) const SB_MAX: c_int = 1000000 as c_int;
pub(crate) const MAX_NUMBERWIDTH: c_int = 20 as c_int;
/// The largest width a single stop may name, and the bound on every other
/// number that sizes white space by itself: 'shiftwidth', 'softtabstop',
/// each 'cinoptions' amount and the width `:left`/`:center`/`:right` take.
/// A larger one only ever built an indent of megabytes, line by line.
pub(crate) const TABSTOP_MAX: c_int = 9999 as c_int;
pub(crate) const DFLT_ERRORFILE: &::core::ffi::CStr = c"errors.err";
pub(crate) const DFLT_HELPFILE: &::core::ffi::CStr = c"$VIMRUNTIME/doc/help.txt";
/// The size to fall back to when neither the terminal, the environment nor
/// terminfo says anything useful.
pub(crate) const DFLT_COLS: c_int = 80 as c_int;
pub(crate) const DFLT_ROWS: c_int = 24 as c_int;
pub(crate) const PROJECT_NAME: &::core::ffi::CStr = c"nvim";
