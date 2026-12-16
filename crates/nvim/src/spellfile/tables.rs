//! The tables a `.aff` file contributes to the language being built.
//!
//! These are the keywords whose payload is data rather than a setting: the
//! `REP` and `REPSAL` replacement pairs, the `SAL` sound-folding rules,
//! the `MAP` groups of near-equivalent characters, the
//! `CHECKCOMPOUNDPATTERN` pairs, and the free text `:spellinfo` shows.
//!
//! Several of them are only taken from the *first* `.aff` file of a run
//! that has them — a second file's `REP` table would otherwise be appended
//! to the first's rather than replacing it. `AffState` carries those
//! decisions as its `do_*` fields.

#![forbid(unsafe_code)]

use super::msg_path;
use crate::cstr;
use crate::mbyte::Codepoint;
use crate::message_fmt::msg_cstr;
use crate::spell::host::say_warning;
use crate::strings::find_char;
use core::ffi::{CStr, c_int};
use std::ffi::CString;
use std::path::Path;

use crate::mbyte::{char_at, char_len, cluster_len};
use crate::spell::Chars;
use crate::spell::RepItem;

use super::aff::{AffState, first_byte};
use super::{MAXWLEN, SpellBuilder};

/// Append `KEYWORD value` to the text `:spellinfo` shows.
pub(super) fn append_info(spin: &mut SpellBuilder<'_>, items: &[&CStr]) {
    let old = spin.si_info.as_ref().map_or(0, Vec::len);
    // Upstream's room: the old text, a newline, both items and a space,
    // plus the terminator.
    let len = old + items[0].to_bytes().len() + items[1].to_bytes().len() + 3;
    spin.si_arena.charge(len, false);
    let mut info = Vec::with_capacity(len);
    if let Some(old) = &spin.si_info {
        info.extend_from_slice(old);
        info.push(b'\n');
    }
    info.extend_from_slice(items[0].to_bytes());
    info.push(b' ');
    info.extend_from_slice(items[1].to_bytes());
    spin.si_info = Some(info);
}

/// `CHECKCOMPOUNDPATTERN`: a pair of strings that may not meet at a
/// compound join, recorded once.
pub(super) fn add_comppat(spin: &mut SpellBuilder<'_>, items: &[&CStr]) {
    let (a, b) = (items[1].to_bytes(), items[2].to_bytes());
    let pats = &mut spin.si_comppat;
    let known = pats
        .as_chunks::<2>()
        .0
        .iter()
        .any(|pair| &*pair[0] == a && &*pair[1] == b);
    if !known {
        pats.push(a.into());
        pats.push(b.into());
    }
}

/// A `REP`/`REPSAL` pair. `_` stands for a space in both halves.
pub(super) fn add_rep_entry(
    spin: &mut SpellBuilder<'_>,
    st: &AffState,
    items: &[&CStr],
    fname: &Path,
    lnum: c_int,
) {
    if items.len() > 3 && !items[3].to_bytes().starts_with(b"#") {
        let (file, item) = (msg_path(fname), msg_cstr(items[3]));
        say_warning!(spin.host, "Trailing text in {file} line {lnum}: {item}");
    }
    // "REPSAL" has an S where "REP" has its terminator.
    let is_sal = items[0].to_bytes().get(3) == Some(&b'S');
    if !(if is_sal { st.do_repsal } else { st.do_rep }) {
        return;
    }
    // Both halves take a space wherever they spell one as `_`. Upstream
    // rewrites the item in place, stepping character by character so that a
    // `_` inside a multibyte character would be left alone -- which no byte
    // of one can be, since a continuation byte is never ASCII, so this is
    // the same substitution over a copy of the item.
    let unescaped = |item: &CStr| -> CString {
        let mut bytes = item.to_bytes().to_vec();
        for byte in &mut bytes {
            if *byte == b'_' {
                *byte = b' ';
            }
        }
        CString::new(bytes).expect("an item holds no NUL")
    };
    let (from, to) = (unescaped(items[1]), unescaped(items[2]));
    let out = if is_sal {
        &mut spin.si_repsal
    } else {
        &mut spin.si_rep
    };
    let chars = Chars {
        table: &spin.table,
        words: &spin.si_chars,
    };
    add_fromto(out, chars, &from, &to);
}

/// `MAP`: a group of characters that count as near-equivalent.
pub(super) fn handle_map(
    spin: &mut SpellBuilder<'_>,
    st: &mut AffState,
    items: &[&CStr],
    fname: &Path,
    lnum: c_int,
) {
    if !st.found_map {
        // The first MAP line is the number of groups.
        st.found_map = true;
        if !first_byte(items[1]).is_ascii_digit() {
            let fname = msg_path(fname);
            say_warning!(spin.host, "Expected MAP count in {fname} line {}", lnum);
        }
        return;
    }
    if !st.do_mapline {
        return;
    }

    // A character may only appear in one group, and only once in it.
    let group = items[1].to_bytes();
    let mut at = 0;
    while at < group.len() {
        let c = char_at(&group[at..]);
        at += cluster_len(&group[at..]);
        if chars_of(&spin.si_map).any(|seen| seen == c) || find_char(&group[at..], c).is_some() {
            let fname = msg_path(fname);
            say_warning!(
                spin.host,
                "Duplicate character in MAP in {fname} line {}",
                lnum
            );
        }
    }
    spin.si_map.extend_from_slice(group);
    spin.si_map.push(b'/');
}

/// The characters `bytes` spells, in order.
fn chars_of(bytes: &[u8]) -> impl Iterator<Item = Codepoint> + '_ {
    let mut at = 0;
    core::iter::from_fn(move || {
        let rest = bytes.get(at..).filter(|r| !r.is_empty())?;
        at += char_len(rest);
        Some(char_at(rest))
    })
}

/// `SAL`: either a sound-folding setting or one folding rule.
pub(super) fn handle_sal(spin: &mut SpellBuilder<'_>, items: &[&CStr]) {
    let slot = match items[1].to_bytes() {
        b"followup" => Some(&mut spin.si_followup),
        b"collapse_result" => Some(&mut spin.si_collapse),
        b"remove_accents" => Some(&mut spin.si_rem_accents),
        _ => None,
    };
    if let Some(slot) = slot {
        *slot = c_int::from(sal_to_bool(items[2]));
        return;
    }
    // "_" means the rule deletes what it matched.
    let to = if items[2] == c"_" { c"" } else { items[2] };
    let chars = Chars {
        table: &spin.table,
        words: &spin.si_chars,
    };
    add_fromto(&mut spin.si_sal, chars, items[1], to);
}

/// Add a case-folded from/to pair to one of the substitution tables.
pub(super) fn add_fromto(out: &mut Vec<RepItem>, chars: Chars<'_>, from: &CStr, to: &CStr) {
    // `word` is MAXWLEN, the bound `Chars::casefold` is given.
    let folded = |s: &CStr| -> Box<[u8]> {
        let mut word = [0u8; MAXWLEN];
        let _ = chars.casefold(s.to_bytes(), s.count_bytes(), &mut word);
        cstr::until_nul(&word).into()
    };
    out.push(RepItem {
        from: folded(from),
        to: folded(to),
    });
}

/// `1` and `true` are the affirmative values a `SAL` setting takes.
pub(super) fn sal_to_bool(s: &CStr) -> bool {
    s == c"1" || s == c"true"
}
