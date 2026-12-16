//! What the client says about a terminal description, and what the user
//! says over it.
//!
//! The descriptions themselves -- the system's terminfo database, the
//! built-in fallbacks, the capability names and the parameter interpreter --
//! are the `nvim-terminfo` crate. What is left here is the human-readable dump `:verbose` prints and the user's overrides
//! from `$NVIM_TERMDEFS`.

#![forbid(unsafe_code)]

use crate::client;
use crate::host::host;
use apivalue::{ApiString, ArrayBuf, DictBuf, Object};
use core::ffi::CStr;
use terminfo::{Cap, Entry, FieldValue, KeyCap, MAX_FUNCTION_KEY};

/// The terminal description as `:verbose` dumps it, for the "what does nvim
/// think this terminal can do" question. Serves the purpose Vim's `:set
/// termcap` did.
pub(crate) fn terminal_info(entry: &Entry, termname: &CStr, from_db: bool) -> ApiString {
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
             truecolor ('Tc'): {}\n  \
             RGB: {}\n  \
             extended underline ('Su'): {}\n\n\
             Numeric capabilities: (-1 for unknown)\n  \
             lines: {}\n  columns: {}\n  max_colors: {}\n\n\
             String capabilities:\n",
            yes_no(entry.back_color_erase()),
            yes_no(entry.tc()),
            yes_no(entry.rgb()),
            yes_no(entry.extended_underline()),
            entry.lines(),
            entry.columns(),
            entry.max_colors(),
        )
        .as_bytes(),
    );

    // Most of these are escape sequences, so they are shown the way an
    // unprintable option value is shown.
    let escaped = |msg: &mut Vec<u8>, seq: &[u8]| {
        msg.extend_from_slice(&(host().printable)(seq));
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
    for &key in KeyCap::ALL {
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
    for number in 1..=MAX_FUNCTION_KEY {
        if let Some(seq) = entry.function_key(number) {
            let name = format!("f{number}");
            msg.extend_from_slice(format!("  key_{name:<27} = ").as_bytes());
            escaped(&mut msg, seq);
            msg.push(b'\n');
        }
    }

    ApiString::from_bytes(&msg)
}

/// Is `$NVIM_TERMDEFS` set at all? Even empty: then the user is told it is
/// not a table, and the terminfo database is still skipped.
pub(crate) fn has_termdefs() -> bool {
    std::env::var_os("NVIM_TERMDEFS").is_some()
}

/// Apply the user's overrides from `$NVIM_TERMDEFS` (JSON, decoded by
/// `vim.tty`) to `entry`, field by field; each field that cannot be applied
/// is reported to the editor as an error message.
///
/// Windows has no working terminfo database, and descriptions go out of
/// date: this is how a user corrects one.
pub(crate) fn apply_termdefs(entry: &mut Entry) {
    if !has_termdefs() {
        return;
    }
    // A decode error is the program's to report; anything but a table
    // changes nothing.
    let Some(answer) = (host().termdefs)() else {
        return;
    };
    let Some(defs) = answer.as_dict() else {
        return;
    };

    let mut errors = Vec::new();
    for pair in defs.iter() {
        let value = match &pair.value {
            &Object::Boolean(yes) => FieldValue::Boolean(yes),
            &Object::Integer(n) => FieldValue::Integer(n),
            Object::String(text) => FieldValue::String(text.as_bytes()),
            Object::Array(items) => FieldValue::Array(
                items
                    .iter()
                    .map(|item| item.as_string().map(ApiString::as_bytes))
                    .collect(),
            ),
            _ => FieldValue::Other,
        };
        entry.override_field(pair.key.bytes(), &value, |err| errors.push(err));
    }
    drop(answer);
    if errors.is_empty() {
        return;
    }

    let chunks: Vec<Object> = errors
        .iter()
        .map(|err| {
            let mut chunk = ArrayBuf::<2>::new();
            chunk.push(Object::string(ApiString::from(format!("{err}\n").as_str())));
            chunk.push(Object::literal("ErrorMsg"));
            chunk.object()
        })
        .collect();
    let mut opts = DictBuf::<1>::new();
    opts.insert(c"err", Object::boolean(true));
    let mut args = ArrayBuf::<3>::new();
    args.push(Object::array(chunks));
    args.push(Object::boolean(true));
    args.push(opts.object());
    client::notify(c"nvim_echo", args.array());
}
