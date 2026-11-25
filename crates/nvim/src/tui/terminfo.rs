//! The editor's side of terminal descriptions.
//!
//! The descriptions themselves -- the system's terminfo database, the
//! built-in fallbacks, the capability names and the parameter interpreter --
//! are the `nvim-terminfo` crate. What is left here is what only an editor
//! says about one: the human-readable dump `:verbose` prints, and the BSD
//! console test the TUI's workaround code asks.

#![forbid(unsafe_code)]

use crate::charset::transstr_owned;
use crate::types::ApiString;
use ::terminfo::{Cap, Entry, KeyCap, MAX_FUNCTION_KEY};
use core::ffi::CStr;

/// Is this one of the BSD system consoles, which claim to be a terminal they
/// are not?
///
/// Always false here: the check only ever had a body on the BSDs, where it
/// recognises `vt220`/`vt100` and a FreeBSD console pretending to be an xterm
/// (#8644). The callers' workarounds are kept so a BSD build can switch it
/// back on.
pub(crate) fn terminfo_is_bsd_console(_term: Option<&CStr>) -> bool {
    false
}

/// The terminal description as `:verbose` dumps it, for the "what does nvim
/// think this terminal can do" question. Serves the purpose Vim's `:set
/// termcap` did.
///
/// Two oddities in the output are upstream's and deliberately kept: the
/// `max_colors` line reports the column count, and the key listings start at
/// their second entry, so `key_backspace` and `key_f1` never appear.
///
/// The returned string is allocated for the caller to free.
pub(crate) fn terminfo_info_msg(entry: &Entry, termname: &CStr, from_db: bool) -> ApiString {
    let mut msg = Vec::new();
    msg.extend_from_slice(b"&term: ");
    msg.extend_from_slice(termname.to_bytes());
    msg.extend_from_slice(if from_db {
        b"\nusing terminfo database\n\n".as_slice()
    } else {
        b"\nusing builtin terminfo\n\n".as_slice()
    });

    let yes_no = |val: bool| if val { "true" } else { "false" };
    msg.extend_from_slice(
        format!(
            "Boolean capabilities:\n  \
             back_color_erase: {}\n  \
             truecolor ('Tc' or 'RGB'): {}\n  \
             extended underline ('Su'): {}\n\n\
             Numeric capabilities: (-1 for unknown)\n  \
             lines: {}\n  columns: {}\n  max_colors: {}\n\n\
             String capabilities:\n",
            yes_no(entry.back_color_erase()),
            yes_no(entry.truecolor()),
            yes_no(entry.extended_underline()),
            entry.lines(),
            entry.columns(),
            entry.columns(),
        )
        .as_bytes(),
    );

    // Most of these are escape sequences, so they are shown the way an
    // unprintable option value is shown.
    let escaped = |msg: &mut Vec<u8>, seq: &[u8]| {
        msg.extend_from_slice(transstr_owned(seq, false).as_cstr().to_bytes());
    };

    for &cap in Cap::ALL {
        if let Some(seq) = entry.get(cap) {
            let name = match cap.extension_name() {
                Some(short) => format!("{} ({short})", cap.name()),
                None => cap.name().to_string(),
            };
            msg.extend_from_slice(format!("  {name:<31} = ").as_bytes());
            escaped(&mut msg, seq);
            msg.push(b'\n');
        }
    }
    for &key in KeyCap::ALL.iter().skip(1) {
        if let Some(seq) = entry.key(key) {
            msg.extend_from_slice(format!("  key_{:<27} = ", key.stem()).as_bytes());
            escaped(&mut msg, seq);
            if let Some(shifted) = entry.shifted_key(key) {
                msg.extend_from_slice(format!(", key_s{} = ", key.stem()).as_bytes());
                escaped(&mut msg, shifted);
            }
            msg.push(b'\n');
        }
    }
    for number in 2..=MAX_FUNCTION_KEY {
        if let Some(seq) = entry.function_key(number) {
            let name = format!("f{number}");
            msg.extend_from_slice(format!("  key_{name:<27} = ").as_bytes());
            escaped(&mut msg, seq);
            msg.push(b'\n');
        }
    }

    ApiString::from_bytes(&msg)
}
