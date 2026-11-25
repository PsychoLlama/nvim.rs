//! The backtracking engine, transpiled from upstream's regexp_bt.c.
//!
//! Henry Spencer's matcher as Vim reshaped it: a pattern compiles to a
//! program of nodes and the matcher walks it, backtracking on failure.
//!
//! The program emitter and the parser above it are [`compile`], [`piece`]
//! and [`atom`]; the walk that runs a program is [`matcher`] over
//! [`single`], with [`resume`] unwinding the decisions it saved on
//! [`state`]'s stack.

// Upstream's notice, from regexp_bt.c:
//
// NOTICE:
//
// This is NOT the original regular expression code as written by Henry
// Spencer.  This code has been modified specifically for use with the VIM
// editor, and should not be used separately from Vim.  If you want a good
// regular expression library, get the original code.  The copyright notice
// that follows is from the original.
//
// END NOTICE
//
//      Copyright (c) 1986 by University of Toronto.
//      Written by Henry Spencer.  Not derived from licensed software.
//
//      Permission is granted to anyone to use this software for any
//      purpose on any computer system, and to redistribute it freely,
//      subject to the following restrictions:
//
//      1. The author is not responsible for the consequences of use of
//              this software, no matter how awful, even if they arise
//              from defects in it.
//
//      2. The origin of this software must not be misrepresented, either
//              by explicit claim or by omission.
//
//      3. Altered versions must be plainly marked as such, and must not
//              be misrepresented as being the original software.
//
// Changes have been made by Tony Andrews, Olaf 'Rhialto' Seibert, Robert
// Webb, Ciaran McCreesh and Bram Moolenaar.
// Named character class support added by Walter Briscoe (1998 Jul 01)
//
// This file and its submodules are a further altered version: a port of
// that code to Rust.

#![forbid(unsafe_code)]

mod atom;
mod collection;
mod compile;
mod equi_class;
mod escape;
mod exec;
mod literal;
mod matcher;
mod op;
mod piece;
mod repeat;
mod resume;
mod single;
mod state;

pub(crate) use self::compile::*;
pub use self::exec::bt_regexec;
pub use self::piece::bt_regcomp;
pub(crate) use self::piece::*;
pub(crate) use self::state::*;
