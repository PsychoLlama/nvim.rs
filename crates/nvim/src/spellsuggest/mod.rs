//! Spelling suggestions in the editor. The search is the `nvim-spell`
//! crate's; here is what `'spellsuggest'` makes of it.
//!
//! The two entry points are [`spell_suggest`], the interactive `z=` command,
//! and [`spell_suggest_list`], which is what the `spellsuggest()` Vimscript
//! function is built on.
//!
//! - [`prompt`] -- the `z=` command itself: find the bad word, list the
//!   numbered choices, ask, and make the replacement.
//! - [`sps`] -- the `'spellsuggest'` option itself: parsing its items, and
//!   the two outside sources (`expr:`, `file:`) they can name.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};

use ::spell::suggest::{Method, Request, Search};

use crate::charset::atoi;
use crate::cstr::until_nul;
use crate::global_cell::GlobalCell;
use crate::input::state::GOT_INT;
use crate::memory::XString;
use crate::narrow::as_index;
use crate::option::split_option_part;
use crate::option::vars::P_SPS;
use crate::os::input::os_breakcheck;
use crate::path::MAXPATHL;
use crate::spell::DICTIONARIES;
use crate::spell::editor::Editor;
use crate::spellfile::suggest_load_files;
use crate::winlayer::{Buf, Win};

mod prompt;
mod sps;

pub(crate) use prompt::spell_suggest;
pub(crate) use sps::{spell_apply_sps, spell_check_sps};
use sps::{spell_suggest_expr, spell_suggest_file};

/// How long the trie walk may run for, in milliseconds; `timeout:` in
/// `'spellsuggest'` sets it, and a fresh `z=` resets it.
static SPELL_SUGGEST_TIMEOUT: GlobalCell<c_int> = GlobalCell::new(5000);

/// How `'spellsuggest'` asks for the search to be done.
static SPS_METHOD: GlobalCell<Method> = GlobalCell::new(Method::Best);

/// How many suggestions `z=` may list; the number in `'spellsuggest'`.
static SPS_LIMIT: GlobalCell<c_int> = GlobalCell::new(9999);

/// Find suggestions for `word`, at most `maxcount` of them.
///
/// This is what the `spellsuggest()` Vimscript function is built on.
pub(crate) fn spell_suggest_list(
    word: &CStr,
    maxcount: c_int,
    need_cap: bool,
    interactive: bool,
) -> Vec<XString> {
    let request = Request {
        text: word.to_bytes(),
        len: 0,
        sallang: None,
        max: maxcount,
        ban: false,
        need_cap,
    };
    let Some(sug) = spell_find_suggest(request, interactive) else {
        return Vec::new();
    };

    sug.suggestions()
        .iter()
        .map(|stp| {
            // A suggestion may replace only part of `word`; what it does
            // not replace goes on the end.
            let mut word = XString::from_bytes(stp.word_bytes());
            word.push_bytes(sug.bad_from(as_index(stp.replaced_len)));
            word
        })
        .collect()
}

/// The suggestions for the bad word `request` is about, from every source
/// `'spellsuggest'` names; `None` for an empty text.
///
/// The word is checked in the current window, and sound-folded with the first
/// of its buffer's languages that can. That is right for several files of one
/// language and not too bad for a mixture like "pl,en".
fn spell_find_suggest(mut request: Request<'_>, interactive: bool) -> Option<Search> {
    // A `expr:` item may itself call `spellsuggest()`, which lands
    // back here; the inner call must not evaluate the expression
    // again.
    static EXPR_BUSY: GlobalCell<bool> = GlobalCell::new(false);

    request.sallang = Buf::current()
        .syntax()
        .read()
        .b_spell
        .langs
        .iter()
        .find_map(|lp| lp.sallang);
    // A copy: an `expr:` item runs user code.
    let context = Win::current().syntax().read().b_spell.clone();
    let mut su = DICTIONARIES.with(|dicts| Search::new(dicts, context, &request))?;

    // An expression may change 'spellsuggest' while it runs, so this walks
    // a copy.
    let sps = P_SPS.get();
    let mut rest: &[u8] = until_nul(&sps);
    // How the internal search was done, once it was.
    let mut searched = None;
    while !rest.is_empty() {
        let (part, after) = split_option_part(rest, MAXPATHL as usize, b",");
        rest = after;

        if let Some(expr) = part.strip_prefix(b"expr:") {
            if !EXPR_BUSY.get() {
                EXPR_BUSY.set(true);
                spell_suggest_expr(&mut su, expr);
                EXPR_BUSY.set(false);
            }
        } else if let Some(fname) = part.strip_prefix(b"file:") {
            spell_suggest_file(&mut su, fname);
        } else if let Some(ms) = part.strip_prefix(b"timeout:") {
            SPELL_SUGGEST_TIMEOUT.set(atoi(ms));
        } else if searched.is_none() {
            // The internal method runs at most once.
            suggest_load_files();
            let method = SPS_METHOD.get();
            let timeout = SPELL_SUGGEST_TIMEOUT.get();
            DICTIONARIES.with(|dicts| su.search(dicts, &Editor, method, timeout));
            // Interrupted searches still show what they found. `GOT_INT` is
            // only cleared for a command, not for `spellsuggest()`.
            os_breakcheck();
            if interactive {
                GOT_INT.set(false);
            }
            DICTIONARIES.with(|dicts| su.finish_search(dicts));
            searched = Some(method);
        }
    }

    if searched == Some(Method::Double) {
        DICTIONARIES.with(|dicts| su.combine(dicts));
    }
    Some(su)
}
