//! The Vimscript and completion views of a tag.
//!
//! [`get_tags`] is `taglist()`: every match as a dictionary, one entry per
//! field of the tags line. [`tag_matches`] is the command-line completion
//! of tag names, which reshapes each match into the three NUL-separated
//! parts the completion display wants.

#![forbid(unsafe_code)]

use super::*;
use crate::mbyte::c_cluster_len;
use crate::memory::XString;
use crate::message_fmt::msg_bytes;
use crate::path::MAXPATHL;
use crate::smsg;
use crate::types::Failed;
use crate::winlayer::Buf;
use core::ffi::{CStr, c_int};

/// Command-line completion of tag names: the tags `pat` matches, owned.
///
/// With `tagnames`, the matches are bare names (`:tag <Tab>`). Otherwise
/// each match is `<name>NUL<kind>NUL<file name>`, which is the form the
/// completion menu displays and matches against, and the string keeps all
/// three.
///
/// `Err` -- the completion's "no list", which skips E480 -- when the search
/// could not run ([`find_tags`]'s `None`).
pub(crate) fn tag_matches(tagnames: bool, pat: &CStr) -> Option<Vec<XString>> {
    let mut flags = TagFlags::REGEXP | TagFlags::VERBOSE;
    // A leading '/' asks for the rest to be read as a regexp; without
    // one the pattern is a literal name, and case is then not folded.
    let pat = match pat.to_bytes() {
        [b'/', rest @ ..] => rest,
        pat => {
            flags |= TagFlags::NOIC;
            pat
        }
    };

    let mincount = TAG_MANY;
    // A copy: the search must not hold a borrow of the buffer.
    let buf_ffname = Buf::current().read().name.full().map(XString::from_cstr);
    let buf_ffname = buf_ffname.as_ref().map(XString::as_cstr);
    if tagnames {
        return find_tag_names(pat, flags, mincount, buf_ffname);
    }
    let found = find_tags(pat, flags, mincount, buf_ffname)?;
    Some(found.iter().map(reshape_match).collect())
}

/// One match as `<name>NUL<kind>NUL<file name>`.
///
/// A match with no command of its own still has its name and file name,
/// and is reshaped all the same.
fn reshape_match(found: &TagMatch) -> XString {
    let entry = found.entry();
    let (name, fname) = (entry.name, entry.file);
    // A match with no kind of its own is reported as a function. The kind
    // may be a multibyte character: all of its bytes are kept.
    let kind = entry
        .details()
        .kind()
        .filter(|kind| !kind.is_empty())
        .map_or(&b"f"[..], |kind| &kind[..c_cluster_len(kind)]);

    let mut text = XString::with_capacity(name.len() + kind.len() + fname.len() + 2);
    text.push_bytes(name);
    text.push_bytes(&[0]);
    text.push_bytes(kind);
    text.push_bytes(&[0]);
    text.push_bytes(fname);
    text
}

/// `taglist()` — append a dictionary per match of `pat` to `list`.
///
/// `buf_fname` names the buffer whose matches sort first. `'tagfunc'` may
/// run, before anything is appended. A search that could not run appends
/// nothing; a match whose fields could not all be recorded is appended as
/// far as it got.
pub fn get_tags(list: &mut List, pat: &CStr, buf_fname: Option<&CStr>) {
    let flags = TagFlags::REGEXP | TagFlags::NOIC;
    let mincount = c_int::MAX;
    let Some(found) = find_tags(pat.to_bytes(), flags, mincount, buf_fname) else {
        return;
    };
    for found in &found {
        let _ = describe_match(list, found);
    }
}

/// `text` less the CR and NL bytes it ends with.
fn trim_eol(mut text: &[u8]) -> &[u8] {
    while let [rest @ .., b'\r' | b'\n'] = text {
        text = rest;
    }
    text
}

/// Append one match to `list` as a dictionary.
///
/// Answers `false` only when a field could not be recorded. A match that
/// is not a tag line, or is one of a tags file's own `!_TAG_` header
/// lines, is silently passed over.
fn describe_match(list: &mut List, found: &TagMatch) -> bool {
    let entry = found.entry();
    // A pseudo-tag line is the file's own metadata, not a tag.
    if found.line().starts_with(b"!_TAG_") {
        return true;
    }
    let details = entry.details();

    let held = tv_dict_alloc();
    let mut dict = held.edit();

    // Short-circuiting is upstream's: once one field fails, the rest
    // of these are not tried.
    let full_fname = tag_full_fname(found);
    let mut ok = add_tag_field(&mut dict, b"name", Some(entry.name)).is_ok()
        && add_tag_field(&mut dict, b"filename", Some(trim_eol(&full_fname))).is_ok()
        && add_tag_field(&mut dict, b"cmd", Some(trim_eol(details.command))).is_ok()
        && add_tag_field(&mut dict, b"kind", details.kind()).is_ok()
        && dict
            .add_number(b"static", VarNumber::from(entry.is_static()))
            .is_ok();
    // The others, under the names that the line has for them.
    for (name, value) in details.named_fields() {
        ok &= add_tag_field(&mut dict, name, Some(value)).is_ok();
    }
    drop(dict);
    list.push_dict(Some(held));
    ok
}

/// Add one field of a tag to the dictionary describing it.
///
/// `None` records an empty value. The value is cut where upstream's
/// `MAXPATHL` buffer cut it. Answers `Err` on failure.
fn add_tag_field(dict: &mut Dict, field_name: &[u8], value: Option<&[u8]>) -> Result<(), Failed> {
    // A dictionary holds one value per key, so a field name the tags
    // line repeats is dropped rather than replacing the first.
    if dict_find(Some(&*dict), field_name).is_some() {
        if p_verbose() > 0 {
            verbose_enter();
            let field_name = msg_bytes(field_name);
            smsg!(0, "Duplicate field name: {field_name}");
            verbose_leave();
        }
        return Err(Failed);
    }

    let value = value.unwrap_or_default();
    let value = &value[..value.len().min(MAXPATHL as usize - 1)];
    dict.add_str_len(field_name, Some(value))
}
