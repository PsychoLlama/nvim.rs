//! Loading spell files into the editor: the file on the execution stack
//! while it is read, its character table, and the messages.

#![forbid(unsafe_code)]

use core::ffi::CStr;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::cstr;
use crate::drawscreen::{UPD_SOME_VALID, redraw_all_later};
use crate::message::{verbose_enter, verbose_leave};
use crate::message_fmt::{emsg_text, msg_cstr};
use crate::option::vars::p_verbose;
use crate::path::{EQUAL_FILES, path_full_compare, path_tail};
use crate::runtime::defs::{ETYPE_SPELL, FrameName};
use crate::runtime::{estack_pop, estack_push};
use crate::smsg;
use crate::spell::editor::Editor;
use crate::spell::host::Host;
use crate::spell::{
    DICTIONARIES, LangId, SpellLang, languages, parse_spelllang, put_lang, slang_clear, take_lang,
    with_lang,
};
use crate::strings::has_bytes;
use crate::types::LineNr;
use crate::winlayer::Win;
use i18n::tr;

use super::SPL_FNAME_ADD;
use super::spl::Spl;

/// Whether `slang` was read from the file `fname` names.
pub(crate) fn is_read_from(slang: &SpellLang, fname: &CStr) -> bool {
    let read = cstr::owned(slang.sl_fname.as_os_str().as_bytes());
    path_full_compare(fname, &read, false, true) == EQUAL_FILES
}

/// Load a spell file, returning the language it describes.
///
/// The language is named `lang` (none for a file read only to be looked
/// at); the caller lists it. A `.add` file is recognised by its name and
/// adds to the language it is loaded with rather than defining one. A
/// `silent` load says it cannot open the file only under `'verbose'`.
pub fn spell_load_file(fname: &CStr, lang: Option<&[u8]>, silent: bool) -> Option<Box<SpellLang>> {
    let path = Path::new(OsStr::from_bytes(fname.to_bytes()));
    let mut slang = SpellLang::new(lang.unwrap_or_default(), path);
    // ".add.spl" files add to an existing language rather than defining one.
    slang.sl_add = has_bytes(path_tail(fname), SPL_FNAME_ADD.to_bytes());
    read_into(fname, &mut slang, silent).then_some(slang)
}

/// Read `fname` into the empty `slang`. Answers whether the language is
/// usable; if not, why has been said.
fn read_into(fname: &CStr, slang: &mut SpellLang, silent: bool) -> bool {
    let path = Path::new(OsStr::from_bytes(fname.to_bytes()));
    let Ok(mut file) = Spl::open(path) else {
        let message = tr!("E484: Can't open file {}", msg_cstr(fname));
        if !silent {
            emsg_text(message);
        } else if p_verbose() > 2 {
            verbose_enter();
            smsg!(0, "{message}");
            verbose_leave();
        }
        return false;
    };
    if p_verbose() > 2 {
        verbose_enter();
        let fname = msg_cstr(fname);
        smsg!(0, "Reading spell file \"{fname}\"");
        verbose_leave();
    }

    // Read into a copy, because the reader gives messages; what the file says
    // of the characters holds even when the rest of it is no good.
    let mut table = DICTIONARIES.with(|dicts| dicts.table.clone());
    estack_push(ETYPE_SPELL, FrameName::owned(fname), LineNr::ZERO);
    let read = file.read_language(slang, &mut table, &Editor);
    DICTIONARIES.with_mut(|dicts| dicts.table = table);
    // Said before the file leaves the execution stack, so that it starts
    // with "Error in <file>:".
    if let Some(message) = read.as_ref().err().and_then(|err| err.message()) {
        emsg_text(message);
    }
    estack_pop();
    read.is_ok()
}

/// Load the `.sug` file for every language of the current window that has
/// one and has not tried yet.
///
/// A `.sug` is optional and best-effort: anything wrong with it is
/// reported and the language carries on without sound-a-like suggestions.
pub fn suggest_load_files() {
    let ids: Vec<LangId> = Win::current()
        .syntax()
        .read()
        .b_spell
        .langs
        .iter()
        .map(|lp| lp.slang)
        .collect();
    for id in ids {
        // Out of its slot while the file is read: reading gives messages.
        let Some(mut slang) = take_lang(id) else {
            continue;
        };
        if let Err(err) = slang.load_sug(&Editor) {
            Editor.error(&err.to_string());
        }
        put_lang(id, slang);
    }
}

/// Re-read every loaded language that came from `fname`, and redraw the
/// windows that were spell-checking with it.
pub(super) fn spell_reload_one(fname: &CStr, added_word: bool) {
    let mut didit = false;
    for id in languages() {
        if with_lang(id, |slang| is_read_from(slang, fname)) != Some(true) {
            continue;
        }
        // Reload in its slot, so every window naming this language keeps
        // naming it; out of the slot while the file is read.
        let Some(mut slang) = take_lang(id) else {
            continue;
        };
        slang_clear(&mut slang);
        if !read_into(fname, &mut slang, false) {
            // Leave it empty rather than half-read.
            slang_clear(&mut slang);
        }
        put_lang(id, slang);
        redraw_all_later(UPD_SOME_VALID);
        didit = true;
    }

    // A word was added to a file no window had loaded; re-resolving
    // 'spelllang' is what picks it up.
    if added_word && !didit {
        let _ = parse_spelllang(Win::current());
    }
}
