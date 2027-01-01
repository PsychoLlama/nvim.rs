//! Showing the matches to the user.
//!
//! [`select_tag_match`] hands the matches to `vim.ui.select()` for
//! `:tselect` and an ambiguous `:tjump`; [`add_llist_tags`] puts them in a
//! location list for `:ltag`.

#![forbid(unsafe_code)]

use super::*;
use crate::charset::atoi;
use crate::cstr;
use crate::formatted;
use crate::lua::executor::nlua_call_excmd;
use crate::message::IOSIZE;
use crate::os::libc::ptrdiff_t;
use crate::path::MAXPATHL;
use crate::tag::CMDBUFFSIZE;
use crate::types::{BoolVarValue, ExArg, TypVal};
use crate::winlayer::Win;
use core::ffi::c_int;

/// A `:ltag` entry's tag name is truncated to this many bytes.
const MAX_LTAG_NAME: usize = 128;

/// How a match was found, in the order the match's bucket byte numbers
/// them: F(ull, not a partial match) / S(tatic, local to its file) /
/// C(ase matched).
const PRIORITY: [&[u8]; 8] = [
    b"FSC", b"F C", b"F  ", b"FS ", b" SC", b"  C", b"   ", b" S ",
];

/// Let the user pick one of `matches`, through (asynchronous)
/// `vim.ui.select()`: `vim._core.tag.select_tag` lists them and, once one is
/// chosen, re-runs the command as `:[mods] {n}tag {name}` (`stag` for the
/// split forms), which `excmd` tells it.
///
/// `new_tag` says this is a fresh listing rather than a re-listing of the
/// matches already jumped into, in which case one entry is marked as the
/// current one -- taken from the preview tag, or from the tag stack when
/// `use_tagstack`. Interrupted while the items are gathered, nothing is
/// shown.
pub(crate) fn select_tag_match(
    excmd: &ExArg,
    new_tag: bool,
    use_tagstack: bool,
    target: TagTarget,
    matches: &[TagMatch],
    name: &[u8],
) {
    let items = tv_list_alloc(ptrdiff_t::try_from(matches.len()).unwrap_or(ptrdiff_t::MAX));
    for (i, found) in matches.iter().enumerate() {
        os_breakcheck();
        if GOT_INT.get() {
            return;
        }
        let entry = found.entry();
        let number = c_int::try_from(i).unwrap_or(c_int::MAX);
        let current = !new_tag && is_current(number, use_tagstack, target);

        let item = tv_dict_alloc();
        {
            let mut item = item.edit();
            let _ = item.add_str_len(b"tag", Some(entry.name));
            let priority = PRIORITY[usize::from(found.priority) & MT_MASK];
            let _ = item.add_str_len(b"pri", Some(priority));
            if let Some(kind) = entry.details().kind() {
                let _ = item.add_str_len(b"kind", Some(kind));
            }
            let fname = tag_full_fname(found);
            let _ = item.add_str(b"file", Some(fname.as_cstr()));
            let _ = item.add_bool(b"cur", BoolVarValue::from(current));
        }
        items.edit().push_dict(Some(item));
    }

    // The items and the tag name go as the second argument; Lua tells
    // `:tag` from `:stag` by the command's name.
    let extra = tv_dict_alloc();
    {
        let mut extra = extra.edit();
        let _ = extra.add_list(b"items", Some(items));
        let _ = extra.add_str_len(b"tagname", Some(name));
    }
    let extra = TypVal::dict(Some(extra));
    let _ = nlua_call_excmd(c"vim._core.tag", c"select_tag", excmd, Some(&extra));
}

/// Whether entry `i` is the match currently jumped to.
fn is_current(i: c_int, use_tagstack: bool, target: TagTarget) -> bool {
    if target.is_preview() && i == PREVIEW_ENTRY.with(|entry| entry.cur_match) {
        return true;
    }
    if !use_tagstack {
        return false;
    }
    // The index is one past the end when nothing has been popped;
    // upstream reads that slot anyway.
    let win = Win::current();
    let at = usize::try_from(win.w_tagstackidx()).unwrap_or(usize::MAX);
    win.read()
        .w_tagstack
        .get(at)
        .is_some_and(|entry| i == entry.cur_match)
}

/// `:ltag` — put the matches in the current window's location list.
///
/// Each entry carries the tag's name, its file, and either the line number
/// or a very-nomagic form of the search pattern that finds it.
pub(crate) fn add_llist_tags(tag: &[u8], matches: &[TagMatch]) {
    let held = tv_list_alloc(0);

    for found in matches {
        let entry = found.entry();
        let command = entry.details().command;

        let name = entry.name;
        let name = cstr::owned(&name[..name.len().min(MAX_LTAG_NAME)]);

        // Upstream copies it into a `MAXPATHL` buffer; the truncation
        // is kept.
        let full_fname = tag_full_fname(found);
        let full_fname: &[u8] = &full_fname;
        let fname = cstr::owned(&full_fname[..full_fname.len().min(MAXPATHL as usize - 1)]);

        // A command that starts with a digit is a line number;
        // anything else is a search pattern.
        let lnum = if command.first().is_some_and(u8::is_ascii_digit) {
            atoi(command)
        } else {
            0
        };

        let dict = tv_dict_alloc();
        let mut entry = dict.edit();
        let _ = entry.add_str(b"text", Some(&name));
        let _ = entry.add_str(b"filename", Some(&fname));
        let _ = entry.add_number(b"lnum", VarNumber::from(lnum));
        if lnum == 0 {
            let _ = entry.add_str_len(b"pattern", Some(&search_pattern(command)));
        }
        drop(entry);
        held.edit().push_dict(Some(dict));
    }

    // The list's title, cut where upstream's `IOSIZE` scratch cut it.
    let mut title = formatted!(IOSIZE as usize, b"ltag %s", tag);
    title.push(0);
    // Answers `Ok` for a plain entry list; upstream discarded it too.
    let _ = set_errorlist(
        Win::current_or_none(),
        Some(held),
        b' ',
        cstr::in_bytes(&title),
        None,
    );
}

/// The location-list pattern that finds one tag: its `command`, made very
/// nomagic so that nothing in it is read as a regexp.
fn search_pattern(command: &[u8]) -> Vec<u8> {
    // Drop the delimiters a search pattern is wrapped in.
    let text = match command {
        [b'/' | b'?', text @ ..] => text,
        text => text,
    };
    let text = match text {
        [text @ .., b'/' | b'?'] => text,
        text => text,
    };

    let mut cmd = Vec::with_capacity(text.len() + 4);
    // A leading anchor has to stay in front of the \V.
    let text = match text {
        [b'^', text @ ..] => {
            cmd.push(b'^');
            text
        }
        text => text,
    };
    cmd.extend_from_slice(b"\\V");
    cmd.extend_from_slice(&text[..text.len().min(CMDBUFFSIZE - 5)]);

    if cmd.last() == Some(&b'$') {
        // A trailing '$' would anchor the pattern at the end of the
        // line, which the tags file did not ask for.
        cmd.pop();
        cmd.extend_from_slice(b"\\$");
    }
    cmd
}
