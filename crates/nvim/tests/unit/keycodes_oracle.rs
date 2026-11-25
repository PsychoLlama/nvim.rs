//! The pointer-form `<>` notation readers and the `K_SPECIAL` escapers,
//! folded into one number each over a corpus of key names and
//! `support::corpus`, recorded from the forms upstream ported. A rewrite onto
//! slices has to reproduce every digest; see `mbyte_oracle.rs` for the rule.

#![cfg(not(miri))]

use std::ffi::CStr;

use neovim::keycodes::{
    KsBytes, ModMask, ParseFlags, ReplaceFlags, encode_key, escape_char, escape_k_special,
    parse_key, replace_termcodes, replace_termcodes_simplified, translate_key,
    unescape_k_special_in_place,
};
use neovim::mbyte::Codepoint;
use neovim::types::Key;

use crate::support::corpus::{Digest, corpus};
use crate::support::editor_lock;

/// Key names in every shape the parser distinguishes, then the corpus, then
/// each name glued to a corpus string.
fn texts() -> Vec<Vec<u8>> {
    let names: &[&[u8]] = &[
        b"<C-a>",
        b"<C-S-Up>",
        b"<lt>",
        b"<lt",
        b"<SID>f",
        b"<sid>",
        b"<Leader>x",
        b"<LocalLeader>",
        b"<leader",
        b"<Char-65>",
        b"<Char-0x41>",
        b"<char-033>",
        b"<Char->",
        b"<Char-x>",
        b"<C-Char-65>",
        b"<M-\">",
        b"<C-\">",
        b"<M-\\\">",
        b"<t_k1>",
        b"<t_>",
        b"<*C-x>",
        b"<xUp>",
        b"<S-Tab>",
        b"<C-@>",
        b"<BS>",
        b"<Del>",
        b"<kDel>",
        b"<C-H>",
        b"<C-h>",
        b"<C-?>",
        b"<C-\xc3\xa9>",
        b"<M-\xc3\xa9>",
        b"<C-\xcc\x80>",
        b"\x16x",
        b"\x16",
        b"\\<CR>",
        b"\\",
        b"<Esc",
        b"<",
        b"<>",
        b"<C->>",
        b"<C-->",
        b"<A-S-a>",
        b"<S-a>",
        b"<D-x>",
        b"<Nop>",
        b"<Plug>(x)",
        b"<F12>",
        b"<ScrollWheelUp>",
        b"<2-LeftMouse>",
        b"<C-S-M-A-D-T-x>",
        b"<Q-x>",
        b"<C-Space>",
        b"<Bar>",
        b"<Bslash>",
        b"<k0>",
        b"<Nul>",
        b"<C-v>",
        b"\x80\xfe\x58",
        b"\x80\xfd\x04",
        b"\x80",
        b"\x80\x80\x80",
    ];
    let mut out: Vec<Vec<u8>> = names.iter().map(|s| s.to_vec()).collect();
    let rest = corpus();
    for (i, name) in names.iter().enumerate() {
        let mut glued = name.to_vec();
        glued.extend_from_slice(&rest[(i * 7) % rest.len()]);
        out.push(glued);
    }
    out.extend(rest);
    out
}

#[test]
fn reading_one_key_name() {
    let _editor = editor_lock();
    let mut d = Digest::new();
    for text in texts() {
        for at in 0..text.len() {
            for flags in [
                ParseFlags::NONE,
                ParseFlags::KEYCODE,
                ParseFlags::KEYCODE | ParseFlags::SIMPLIFY,
                ParseFlags::IN_STRING | ParseFlags::KEEP_X_KEY,
                ParseFlags::KEYCODE | ParseFlags::IN_STRING | ParseFlags::SIMPLIFY,
            ] {
                for len in [text.len() - at, (text.len() - at).min(3)] {
                    let name = &text[at..at + len];
                    let found = parse_key(name, flags).ok().flatten();
                    let (key, modifiers, used, simplified) = found
                        .map_or((Key::NUL, ModMask::NONE, 0, false), |found| {
                            (found.key, found.modifiers, found.len, found.simplified)
                        });
                    d.add(i64::from(key.raw()));
                    d.add(i64::from(modifiers.bits()));
                    d.add(i64::from(simplified));
                    d.add_len(at + used);

                    for literal in [KsBytes::Verbatim, KsBytes::Escaped] {
                        let found = translate_key(name, flags, literal).ok().flatten();
                        let out = found.as_ref().map_or(&[][..], |(key, _)| key.as_bytes());
                        d.add_len(out.len());
                        d.bytes(out);
                    }
                }
            }
        }
    }
    // Recorded from `find_special_key`/`trans_special`, each call from the
    // start of the name.
    assert_eq!(d.value(), 0x241f680d35c8f649, "one key name");
}

#[test]
fn replacing_key_names() {
    let _editor = editor_lock();
    let mut d = Digest::new();
    for text in texts() {
        // Every combination of the four flags a caller passes.
        let bits = [
            ReplaceFlags::FROM_PART,
            ReplaceFlags::DO_LT,
            ReplaceFlags::NO_SPECIAL,
            ReplaceFlags::NO_SIMPLIFY,
        ];
        for mask in 0..16 {
            let flags = (0..4)
                .filter(|i| mask & (1 << i) != 0)
                .fold(ReplaceFlags::NONE, |flags, i| flags | bits[i]);
            for cpo in [c"aABceFs_" as &CStr, c"aAceFs_"] {
                for sid in [0, 3, -1] {
                    let (out, simplified) =
                        replace_termcodes_simplified(&text, sid, flags, cpo, None)
                            .expect("an unbounded translation always answers");
                    d.bytes(c_prefix(&out));
                    d.add(i64::from(simplified));
                    // The fixed 128-byte buffer a mapping's lhs is read into.
                    let fixed = replace_termcodes(&text, sid, flags, cpo, Some(128));
                    d.add(i64::from(fixed.is_none()));
                    if let Some(fixed) = fixed {
                        d.bytes(c_prefix(&fixed));
                    }
                }
            }
        }
    }
    assert_eq!(d.value(), 0x10197c582cb59225, "replace_termcodes");
}

#[test]
fn escaping_k_special() {
    let _editor = editor_lock();
    let mut d = Digest::new();
    for text in texts() {
        d.bytes(&escape_k_special(&text));
        let mut copy = text.clone();
        let len = unescape_k_special_in_place(&mut copy);
        d.bytes(&copy[..len]);
    }
    for c in (0..0x900).chain([0x10000, 0x10ffff, 0x7fff_ffff, -1, -0x6b80]) {
        d.add_len(escape_char(Codepoint::new(c)).as_bytes().len());
        for modifiers in [ModMask::NONE, ModMask::CTRL | ModMask::SHIFT] {
            for literal in [KsBytes::Verbatim, KsBytes::Escaped] {
                if c >= 0 || literal == KsBytes::Verbatim {
                    let out = encode_key(Key::from_raw(c), modifiers, literal);
                    d.add_len(out.as_bytes().len());
                    d.bytes(out.as_bytes());
                }
            }
        }
    }
    assert_eq!(d.value(), 0x3975bf91f957d849, "K_SPECIAL escapes");
}

/// What a C reader of `bytes` sees: up to the first NUL.
fn c_prefix(bytes: &[u8]) -> &[u8] {
    bytes.split(|&b| b == 0).next().unwrap_or_default()
}
