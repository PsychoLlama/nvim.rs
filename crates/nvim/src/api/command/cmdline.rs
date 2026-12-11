//! Rebuilding a command *string* from the parsed pieces.
//!
//! [`build_cmdline_str`] writes the range, the command name and each argument
//! of `nvim_cmd`'s Dict as a line the Ex parser reads, so the address type,
//! the range and the default range come out as they do for a typed command.

#![forbid(unsafe_code)]

use super::*;
use crate::ascii::ascii_iswhite;
use crate::types::{CmdLine, ExArgt};
use core::ffi::c_int;

/// Nothing but spaces and tabs.
///
/// Upstream also breaks out of the scan on a NUL, which cannot happen:
/// `ascii_iswhite` has already answered false for one and returned.
pub(crate) fn string_iswhite(str: &ApiString) -> bool {
    str.as_bytes()
        .iter()
        .all(|&byte| ascii_iswhite(c_int::from(byte)))
}

/// Render the Dict's range, command name and arguments as a command line
/// for [`parse_cmdline`](crate::ex_docmd::parse_cmdline) to read: the
/// modifiers, bang and register `nvim_cmd` applies itself.
///
/// Every argument is preceded by one space, which is what lets the offsets
/// of the argument vector be recovered from the lengths alone.
pub(crate) fn build_cmdline_str(excmd: &ExArg, args: &[Object]) -> CmdLine {
    // Upstream's `kv_resize(cmdline, 32)`: a size hint, nothing more.
    let mut cmdline: Vec<u8> = Vec::with_capacity(32);
    if excmd.argt.has(ExArgt::RANGE) {
        let (first, last) = excmd.range_numbers();
        if excmd.addr_count == 1 {
            cmdline.extend_from_slice(format!("{last}").as_bytes());
        } else if excmd.addr_count > 1 {
            cmdline.extend_from_slice(format!("{first},{last}").as_bytes());
        }
    }
    cmdline.extend_from_slice(excmd.line.rest_of(excmd.line.cmd));
    for item in args {
        let s = item
            .as_string()
            .expect("collect_args puts only Strings in the array");
        cmdline.push(b' ');
        cmdline.extend_from_slice(s.as_bytes());
    }
    cmdline.push(0);
    CmdLine::from_vec(cmdline)
}
