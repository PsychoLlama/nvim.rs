//! `PFX` and `SFX` blocks of a `.aff` file.
//!
//! A block opens with a header naming the affix, saying whether it may
//! combine with an affix at the other end of the word, and how many entries
//! follow. Each entry gives what to chop off the stem, what to add, and the
//! condition the stem must satisfy for the affix to apply.
//!
//! # Postponed prefixes
//!
//! `PFXPOSTPONE` asks for prefixes to be applied when a word is checked
//! rather than expanded into the word list, which keeps the `.spl` far
//! smaller. Only a prefix that chops nothing can work that way, so
//! [`postpone_prefix`] first tries to turn a chop-one-add-one prefix into a
//! capitalisation rule, which chops nothing; whatever is left over with a
//! chop is expanded normally after all.
//!
//! Each postponed prefix takes an id, handed out when its block opens. If
//! no entry in the block turns out to be postponable the id is given back,
//! since ids are a scarce single byte shared with compound flags.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};
use std::path::Path;

use super::aff::{AffState, item_number};
use super::flags::{aff_process_flags, affitem2flag, check_renumber};
use super::wordtree::{AFF_ENTRY_BYTES, AFF_HEADER_BYTES, tree_add_word};
use super::{
    AH_KEY_LEN, AffEntry, AffFile, AffHeader, AffixKind, MAXLINELEN, PFX_FLAGS, SpellBuilder,
    WFP_COMPFORBID, WFP_COMPPERMIT, WFP_NC, WFP_UP, msg_path,
};
use crate::host::say_warning;
use crate::pattern::compiled;
use crate::text::{
    Codepoint, any_non_ascii, c_cluster_len, char_at, find_char, head_off, len_as_int,
};
use logmsg::arg::msg_cstr;
use regexp::Regex;

/// An affix condition as a pattern: `before` and `after` anchor it. Cut
/// where upstream's `MAXLINELEN` buffer cut it.
fn condition(before: &[u8], cond: &[u8], after: &[u8]) -> Vec<u8> {
    let mut pattern = [before, cond, after].concat();
    pattern.truncate(MAXLINELEN as usize - 1);
    pattern
}

/// The header line of a `PFX`/`SFX` block. Returns false to stop reading.
pub(super) fn handle_affix_header(
    spin: &mut SpellBuilder<'_>,
    aff: &mut AffFile,
    st: &mut AffState,
    items: &[&CStr],
    fname: &Path,
    lnum: c_int,
) -> bool {
    let kind = if items[0].to_bytes().starts_with(b"P") {
        AffixKind::Prefix
    } else {
        AffixKind::Suffix
    };
    let name = items[1].to_bytes();
    // The table keys on the name cut to the key's room.
    let key = &name[..name.len().min(AH_KEY_LEN as usize - 1)];
    let combines = items[2].to_bytes().starts_with(b"Y");

    let at = match aff.affixes(kind).find(key) {
        Some(at) => {
            // A continued block for an affix already defined.
            let ah = aff.affixes(kind).get(at);
            if (ah.combine != 0) != combines {
                let (file, item) = (msg_path(fname), msg_cstr(items[1]));
                say_warning!(
                    spin.host,
                    "Different combining flag in continued affix block in {file} line {lnum}: {item}"
                );
            }
            if ah.follows == 0 {
                let (fname, arg2) = (msg_path(fname), msg_cstr(items[1]));
                say_warning!(
                    spin.host,
                    "Duplicate affix in {fname} line {}: {arg2}",
                    lnum
                );
            }
            at
        }
        None => {
            spin.arena.charge(AFF_HEADER_BYTES, true);
            // An unusable name is fatal: the flag could not be read (which
            // is warned about), or the key would not fit.
            let flag = match affitem2flag(aff.flag_type, name) {
                Ok(flag) if name.len() < AH_KEY_LEN as usize => flag,
                Ok(_) => {
                    st.cur_aff = None;
                    return false;
                }
                Err(err) => {
                    err.report(spin.host, aff.flag_type, name, fname, lnum);
                    st.cur_aff = None;
                    return false;
                }
            };
            let clashes = [
                aff.bad,
                aff.rare,
                aff.keep_case,
                aff.need_affix,
                aff.circumfix,
                aff.no_suggest,
                aff.need_compound,
                aff.compound_root,
            ];
            if clashes.contains(&flag) {
                let (fname, arg2) = (msg_path(fname), msg_cstr(items[1]));
                say_warning!(
                    spin.host,
                    "Affix also used for BAD/RARE/KEEPCASE/NEEDAFFIX/NEEDCOMPOUND/NOSUGGEST in {fname} line {}: {arg2}",
                    lnum
                );
            }
            aff.affixes_mut(kind).insert(AffHeader {
                key: name.to_vec(),
                flag,
                new_id: 0,
                combine: c_int::from(combines),
                follows: 0,
                entries: Vec::new(),
            })
        }
    };
    st.cur_aff = Some((kind, at));

    // An "S" after the count says another block for this affix follows.
    let mut lasti = 4;
    let follows = items.len() > lasti && items[lasti] == c"S";
    if follows {
        lasti += 1;
    }
    aff.affixes_mut(kind).get_mut(at).follows = c_int::from(follows);
    if items.len() > lasti && !aff.ignore_extra && !items[lasti].to_bytes().starts_with(b"#") {
        let (file, item) = (msg_path(fname), msg_cstr(items[lasti]));
        say_warning!(spin.host, "Trailing text in {file} line {lnum}: {item}");
    }
    if items[2] != c"Y" && items[2] != c"N" {
        let (fname, arg2) = (msg_path(fname), msg_cstr(items[2]));
        say_warning!(
            spin.host,
            "Expected Y or N in {fname} line {}: {arg2}",
            lnum
        );
    }

    if kind == AffixKind::Prefix && aff.postpones_prefixes != 0 {
        if aff.prefixes.get(at).new_id == 0 {
            check_renumber(spin);
            spin.next_prefix_id += 1;
            aff.prefixes.get_mut(at).new_id = spin.next_prefix_id;
            // Nothing has used the id yet; it is given back at the end
            // of the block if nothing does.
            st.did_postpone_prefix = false;
        } else {
            st.did_postpone_prefix = true;
        }
    }
    st.aff_todo = item_number(items[3]);
    true
}

/// One entry of a `PFX`/`SFX` block.
pub(super) fn handle_affix_entry(
    spin: &mut SpellBuilder<'_>,
    aff: &mut AffFile,
    st: &mut AffState,
    items: &[&CStr],
    fname: &Path,
    lnum: c_int,
) {
    let lasti = 5;
    // A lone "-" is Hunspell's morphological field separator.
    if items.len() > lasti
        && !items[lasti].to_bytes().starts_with(b"#")
        && (items[lasti] != c"-" || items.len() != lasti + 1)
    {
        let (file, item) = (msg_path(fname), msg_cstr(items[lasti]));
        say_warning!(spin.host, "Trailing text in {file} line {lnum}: {item}");
    }
    st.aff_todo -= 1;
    let (kind, at) = st.cur_aff.expect("an entry follows its block's header");

    spin.arena.charge(AFF_ENTRY_BYTES, true);
    let mut entry = AffEntry {
        chop: None,
        add: None,
        own_flags: None,
        condition: None,
        regex: None,
        compound_forbid: false,
        compound_permit: false,
    };
    if items[2] != c"0" {
        let chop = items[2].to_bytes();
        spin.arena.charge_str(chop);
        entry.chop = Some(chop.to_vec());
    }
    if items[3] != c"0" {
        let mut add = items[3].to_bytes().to_vec();
        spin.arena.charge_str(&add);
        // Flags the added form itself carries follow a "/".
        if let Some(slash) = find_char(&add, Codepoint::byte(b'/')) {
            entry.own_flags = Some(add[slash + 1..].to_vec());
            add.truncate(slash);
            entry.add = Some(add);
            aff_process_flags(aff, &mut entry);
        } else {
            entry.add = Some(add);
        }
    }

    // With 'ascii' set, an affix that needs more than ASCII is dropped.
    if spin.ascii
        && (any_non_ascii(entry.chop.as_deref().unwrap_or_default())
            || any_non_ascii(entry.add.as_deref().unwrap_or_default()))
    {
        return;
    }

    let is_prefix = kind == AffixKind::Prefix;
    if items[4] != c"." {
        let cond = items[4].to_bytes();
        spin.arena.charge_str(cond);
        entry.condition = Some(cond.to_vec());
        // A prefix condition anchors at the start, a suffix at the end.
        let (before, after): (&[u8], &[u8]) = if is_prefix { (b"^", b"") } else { (b"", b"$") };
        let pattern = condition(before, cond, after);
        let prog = compiled(Regex::builder().strict(true).build(&pattern), spin.host);
        if prog.is_none() {
            let (fname, arg2) = (msg_path(fname), msg_cstr(items[4]));
            say_warning!(
                spin.host,
                "Broken condition in {fname} line {}: {arg2}",
                lnum
            );
        }
        entry.regex = prog;
    }

    if is_prefix && aff.postpones_prefixes != 0 && entry.own_flags.is_none() {
        postpone_prefix(spin, aff, st, &mut entry, items);
    }
    aff.affixes_mut(kind).get_mut(at).entries.push(entry);
}

/// File a prefix in the prefix tree instead of expanding it into words.
pub(super) fn postpone_prefix(
    spin: &mut SpellBuilder<'_>,
    aff: &mut AffFile,
    st: &mut AffState,
    entry: &mut AffEntry,
    items: &[&CStr],
) {
    // A prefix that chops one letter and adds the same letter upper
    // cased is really a capitalisation rule; record it as one so the
    // checker can apply it without a chop.
    let mut upper = false;
    if let (Some(chop), Some(add)) = (&entry.chop, &mut entry.add)
        && c_cluster_len(chop) == chop.len()
    {
        let c = char_at(chop);
        let c_up = spin.table.to_upper(c);
        if c_up != c
            && entry
                .condition
                .as_deref()
                .is_none_or(|cond| char_at(cond) == c)
        {
            // Step back to the last character of what is added.
            let last = add
                .len()
                .checked_sub(1)
                .map_or(0, |end| end - head_off(add, end));
            if char_at(&add[last..]) == c_up {
                upper = true;
                add.truncate(last);
                entry.chop = None;
                if entry.condition.is_some() {
                    // The condition has to match the capitalised form.
                    let mut buf = [0u8; MAXLINELEN as usize];
                    spin.table.onecap_copy(items[4].to_bytes(), &mut buf, true);
                    let cond = crate::text::until_nul(&buf).to_vec();
                    spin.arena.charge_str(&cond);
                    let pattern = condition(b"^", &cond, b"");
                    entry.regex = compiled(Regex::new(&pattern), spin.host);
                    entry.condition = Some(cond);
                }
            }
        }
    }

    // Only a prefix with nothing to chop can be applied at match time.
    if entry.chop.is_none() {
        file_postponed_prefix(spin, aff, st, entry, upper);
    }

    // Nothing in the block was postponed after all; give the id back.
    if st.aff_todo == 0 && !st.did_postpone_prefix {
        spin.next_prefix_id -= 1;
        let (kind, at) = st.cur_aff.expect("an entry follows its block's header");
        aff.affixes_mut(kind).get_mut(at).new_id = 0;
    }
}

/// Put one postponed prefix into the prefix tree.
pub(super) fn file_postponed_prefix(
    spin: &mut SpellBuilder<'_>,
    aff: &AffFile,
    st: &mut AffState,
    entry: &AffEntry,
    upper: bool,
) {
    // Conditions are shared: the tree stores an index into prefix_conditions.
    let want: Option<&[u8]> = entry.condition.as_deref();
    let found = spin
        .prefix_conditions
        .iter()
        .rposition(|held| held.as_deref() == want);
    let idx = match found {
        Some(at) => len_as_int(at),
        None => {
            spin.prefix_conditions.push(want.map(Into::into));
            len_as_int(spin.prefix_conditions.len()) - 1
        }
    };

    let added = entry.add.as_deref().unwrap_or_default();
    let (kind, at) = st.cur_aff.expect("an entry follows its block's header");
    let ah = aff.affixes(kind).get(at);
    let mut n = PFX_FLAGS;
    if ah.combine == 0 {
        n |= WFP_NC.cast_signed();
    }
    if upper {
        n |= WFP_UP.cast_signed();
    }
    if entry.compound_permit {
        n |= WFP_COMPPERMIT.cast_signed();
    }
    if entry.compound_forbid {
        n |= WFP_COMPFORBID.cast_signed();
    }
    let prefroot = spin.prefix_root.expect("mkspell allocates the roots first");
    let new_id = ah.new_id;
    tree_add_word(spin, added, prefroot, n, idx, new_id);
    st.did_postpone_prefix = true;
}
