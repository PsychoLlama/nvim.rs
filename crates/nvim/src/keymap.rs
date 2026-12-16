//! The 'keymap' option: language mappings read from a keymap file by
//! `:loadkeymap`, and the name shown for them.

#![forbid(unsafe_code)]

use crate::buffer::KEYMAP_INIT;
use crate::charset::skip;
use crate::cstr;
use crate::drawscreen::status_redraw_curbuf;
use crate::eval::eval_to_string;
use crate::ex_docmd::{do_cmdline_cmd, reads_sourced_lines};
use crate::guard::Suppress;
use crate::mapping::{MAPTYPE_MAP, MAPTYPE_UNMAP, do_map};
use crate::option::defs::OptError;
use crate::option::vars::p_enc;
use crate::option::{B_IMODE_LMAP, SavedCpo};
use crate::optionstr::OptStringRef;
use crate::os::libc::int16_t;
use crate::runtime::{RuntimeOpts, source_runtime};
use crate::state::MODE_LANGMAP;
use crate::types::{ExArg, KeymapEntry};
use crate::winlayer::graph::switch_to;
use crate::winlayer::{Buf, Win};
use std::ffi::CString;

const KEYMAP_LOADED: int16_t = 2;
/// Maximum length of `from` plus `to` in one keymap entry.
const KMAP_LLEN: usize = 200;

/// Source the keymap file for the current buffer's 'keymap' (or unload
/// language mappings when it is empty). Answers an error message.
pub fn keymap_init() -> Result<(), OptError> {
    let buf = Buf::current();
    buf.set_b_kmap_state(buf.b_kmap_state() & !KEYMAP_INIT);
    let keymap = buf.read().b_p_keymap.bytes().to_vec();
    if keymap.is_empty() {
        // Stop any active keymap and clear the b:keymap_name variable.
        keymap_unload();
        let _ = do_cmdline_cmd(c"unlet! b:keymap_name");
        return Ok(());
    }
    // Source the keymap file, first for this encoding and then without it.
    // The name is snapshotted above because the script can set 'keymap'.
    let enc = p_enc(|value| value.to_bytes().to_vec());
    if source_keymap_file(&keymap, Some(&enc)) || source_keymap_file(&keymap, None) {
        return Ok(());
    }
    Err((c"E544: Keymap file not found").into())
}

/// Source `keymap/{name}_{enc}.vim` from the runtime path — or
/// `keymap/{name}.vim` without an encoding — and report whether it was found.
fn source_keymap_file(keymap: &[u8], enc: Option<&[u8]>) -> bool {
    let mut name = Vec::with_capacity(keymap.len() + enc.map_or(0, |e| e.len() + 1) + 12);
    name.extend_from_slice(b"keymap/");
    name.extend_from_slice(keymap);
    if let Some(enc) = enc {
        name.push(b'_');
        name.extend_from_slice(enc);
    }
    name.extend_from_slice(b".vim\0");
    source_runtime(cstr::in_bytes(&name), RuntimeOpts::NONE)
}

/// `:loadkeymap` — read language mappings from the file being sourced.
pub fn ex_loadkeymap(excmd: &mut ExArg) {
    if !reads_sourced_lines(excmd) {
        crate::semsg!("E105: Using :loadkeymap not in a sourced file");
        return;
    }
    if excmd.skip {
        // The rest of the script is the keymap: read it and throw it away.
        while excmd.next_source_line(Some(0), 0, true).is_some() {}
        return;
    }
    // Stop any active keymap and load the new entries.
    keymap_unload();
    // `keymap_unload` left the keymap garray cleared.
    let buf = Buf::current();
    buf.set_b_kmap_state(0);
    buf.edit().b_kmap_ga.clear();
    // Set 'cpoptions' to "C" to avoid line continuation.
    let _cpo = SavedCpo::held(c"C");
    read_keymap_entries(excmd, buf);
    apply_keymap_entries(buf);
    buf.set_b_kmap_state(buf.b_kmap_state() | KEYMAP_LOADED);
    status_redraw_curbuf();
}

/// Read `{from} {to}` pairs from the file being sourced into `buffer`'s keymap
/// entries, until the line getter runs out. Blank lines and `"` comments are
/// skipped; an over-long or half-empty entry is dropped, and an empty `to`
/// reports E791.
fn read_keymap_entries(excmd: &mut ExArg, buffer: Buf) {
    while let Some(line) = excmd.next_source_line(Some(0), 0, true) {
        let s = skip::past_white(&line);
        if !s.is_empty() && s[0] != b'"' {
            let (from, rest) = split_at_white(s);
            let (to, _) = split_at_white(skip::past_white(rest));
            if from.len() + to.len() >= KMAP_LLEN || from.is_empty() || to.is_empty() {
                if to.is_empty() {
                    crate::semsg!("E791: Empty keymap entry");
                }
            } else {
                buffer.edit().b_kmap_ga.push(KeymapEntry {
                    from: from.to_vec(),
                    to: to.to_vec(),
                });
            }
        }
    }
}

/// `s` up to its first blank, and the rest.
fn split_at_white(s: &[u8]) -> (&[u8], &[u8]) {
    let blank = s.iter().position(|&b| b == b' ' || b == b'\t');
    s.split_at(blank.unwrap_or(s.len()))
}

/// Make every entry of `buffer`'s keymap a buffer-local language mapping.
fn apply_keymap_entries(buffer: Buf) {
    // The commands are built before any of them runs, so `do_map` cannot be
    // reading the list it is driven by.
    let cmds: Vec<Vec<u8>> = buffer
        .read()
        .b_kmap_ga
        .iter()
        .map(|entry| keymap_map_cmd(&entry.from, Some(&entry.to)))
        .collect();
    for cmd in cmds {
        // A refused entry is skipped, as upstream skips it.
        let _ = do_map(MAPTYPE_MAP, &cmd, MODE_LANGMAP, false);
    }
}

/// The `:lmap`/`:lunmap` argument for one keymap entry: `<buffer> {from}`,
/// plus ` {to}` when mapping.
fn keymap_map_cmd(from: &[u8], to: Option<&[u8]>) -> Vec<u8> {
    let mut cmd = Vec::with_capacity(KMAP_LLEN + 11);
    cmd.extend_from_slice(b"<buffer> ");
    cmd.extend_from_slice(from);
    if let Some(to) = to {
        cmd.push(b' ');
        cmd.extend_from_slice(to);
    }
    cmd
}

/// Stop using 'keymap': remove the language mappings and free the entries.
fn keymap_unload() {
    let buf = Buf::current();
    if buf.b_kmap_state() & KEYMAP_LOADED == 0 {
        return;
    }
    // Set 'cpoptions' to "C" to avoid line continuation.
    let _cpo = SavedCpo::held(c"C");
    // The commands are built before any of them runs, so `do_map` cannot be
    // reading the list it is driven by.
    let cmds: Vec<Vec<u8>> = buf
        .read()
        .b_kmap_ga
        .iter()
        .map(|entry| keymap_map_cmd(&entry.from, None))
        .collect();
    for cmd in cmds {
        // An entry already gone is nothing to report.
        let _ = do_map(MAPTYPE_UNMAP, &cmd, MODE_LANGMAP, false);
    }
    // The entries own their two strings.
    buf.edit().b_kmap_ga = Vec::new();
    buf.set_b_kmap_state(buf.b_kmap_state() & !(KEYMAP_LOADED));
    status_redraw_curbuf();
}

/// The keymap name to show in the status line ('statusline' `%k`/`%K` and
/// the mode message): `b:keymap_name`, the 'keymap' value, or "lang".
/// `None` unless language mappings are active for `window`'s buffer.
pub fn keymap_str(window: Win) -> Option<CString> {
    let buf = window.buffer();
    if buf.b_p_iminsert() != B_IMODE_LMAP {
        return None;
    }
    // Evaluate b:keymap_name in wp's buffer.
    let saved = switch_to(window);
    let skipping = Suppress::emsg_skip();
    let s = eval_to_string(b"b:keymap_name", false, false);
    drop(skipping);
    saved.restore();
    let name = match s {
        Some(s) if !s.is_empty() => s.as_cstr().to_owned(),
        _ if buf.b_kmap_state() & KEYMAP_LOADED != 0 => buf.read().b_p_keymap.cstr().to_owned(),
        _ => CString::new("lang").expect("no interior NUL"),
    };
    Some(name)
}
