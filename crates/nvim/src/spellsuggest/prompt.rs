//! The `z=` command: offer the suggestions, and make the change.
//!
//! This is the only interactive part of the spell-suggestion machinery.
//! Everything else in this module tree produces a list; here that list is
//! handed to the user and one entry of it is put into the buffer.
//!
//! A run is: decide which word is the bad one, ask [`spell_find_suggest`]
//! what could replace it, and then either edit the line with the
//! suggestion `z=`'s count picks, or hand the list to (asynchronous)
//! `vim.ui.select()` through `vim._core.spell.select_suggest`, whose choice
//! comes back later as `:normal! {n}z=`.
//!
//! # A state that has to be put back
//!
//! `z=` works even where `'spell'` is off: it turns the option on, which
//! is what loads `'spelllang'`, and has to turn it back off again on every
//! way out -- including the early ones, and before the list goes to Lua.
//! [`spell_suggest`] is therefore a wrapper whose only job is that restore,
//! around [`suggest_and_replace`], which is free to return where the C used
//! a `goto`.
//!
//! # What the replacement leaves behind
//!
//! Besides the changed line, an accepted suggestion sets `LAST_REPLACEMENT`
//! so that `:spellrepall` can repeat it over the whole buffer,
//! and fills the redo buffer with `ciw{word}<Esc>` so that `.` can.

#![forbid(unsafe_code)]

use crate::types::Failed;

use crate::change::inserted_bytes;
use crate::cursor::check_cursor;
use crate::cursor::get_cursor_line_len;
use crate::eval::typval::{tv_dict_alloc, tv_list_alloc};
use crate::input::{
    CmdSpec, RedoPrep, beep_flush, prep_redo, redo_append_char, redo_append_lit_len,
};
use crate::lua::executor::nlua_call_typval;
use crate::mbyte::{c_cluster_len, head_off};
use crate::memline::{Lines, ml_replace_owned};
use crate::memory::ThinCString;
use crate::memory::XString;
use crate::message::E_NO_SPELL;
use crate::message::IOSIZE;
use crate::message::state::{LINES_LEFT, MSG_SCROLL};
use crate::message::{emsg, msg, msg_ext_set_kind};
use crate::narrow::as_index;
use crate::narrow::len_as_int;
use crate::normal::{end_visual_mode, visual_active, visual_anchor};
use crate::options::OPT_BO_FLAG_SPELL;
use crate::optionstr::OptString;
use crate::os::libc::int64_t;
use crate::os::libc::ptrdiff_t;
use crate::search::FORWARD;
use crate::smsg;
use crate::spell::{
    DICTIONARIES, LAST_REPLACEMENT, SMT_ALL, SpellReplacement, check_need_cap, parse_spelllang,
};
use crate::spellsuggest::{
    SPELL_SUGGEST_TIMEOUT, SPS_BEST, SPS_DOUBLE, SPS_FLAGS, SPS_LIMIT, SugInfo, Suggest,
    spell_find_suggest,
};
use crate::types::Key;
use crate::types::{BoolVarValue, TypVal, VarNumber};
use crate::types::{ColNr, Pos};
use crate::ui::state::ROWS;
use crate::ui::vim_beep;
use crate::undo::u_save_cursor;
use crate::winlayer::Win;
use core::ffi::c_int;
use i18n::gettext;

/// `z=`: suggest replacements for the badly spelled word under or after
/// the cursor.
///
/// In Visual mode the highlighted text is the bad word. A non-zero `count`
/// picks that suggestion without asking.
pub(crate) fn spell_suggest(count: c_int) {
    let msg_scroll_save = MSG_SCROLL.get();

    // `z=` works with 'spell' off, but 'spelllang' has to be parsed
    // for it, which is what turning the option on does.
    let wo_spell_save = Win::current().wo_spell();
    if Win::current().wo_spell() == 0 {
        let _ = parse_spelllang(Win::current());
        Win::current().set_wo_spell(1);
    }
    // Autocommands may have changed the buffer and made the cursor
    // invalid.
    check_cursor(Win::current());
    let prev_cursor = Win::current().w_cursor();

    // A failure has been reported; 'spell' goes back all the same.
    let to_select = suggest_and_replace(count, prev_cursor).unwrap_or(None);

    // Every way out of the body comes through here; the list goes to Lua
    // with 'spell' as the user had it.
    Win::current().set_wo_spell(wo_spell_save);
    if let Some(sug) = to_select {
        select_spell_suggestion(&sug);
        LINES_LEFT.set(ROWS.get()); // avoid the more-prompt
        // Don't delay for 'smd' in normal_cmd().
        MSG_SCROLL.set(msg_scroll_save);
    }
}

/// The body of `z=`, with `'spell'` already on. Answers the suggestions
/// when the user is to pick one (no count): the cursor is left on the bad
/// word for the choice to replace.
fn suggest_and_replace(count: c_int, prev_cursor: Pos) -> Result<Option<SugInfo>, Failed> {
    if c_int::from(Win::current().syntax().read().b_p_spl.first_byte()) == 0 {
        emsg(gettext(E_NO_SPELL));
        return Err(Failed);
    }

    let Some(badlen) = move_to_bad_word(prev_cursor) else {
        return Ok(None);
    };

    // Should the replacement start with a capital?
    let lnum = Win::current().cursor().lnum();
    let col = Win::current().cursor().col();
    let need_cap = check_need_cap(Win::current(), lnum, col);

    // Autocommands may free the line, so work from a copy.
    let line = Lines::current().line(lnum).to_vec();
    SPELL_SUGGEST_TIMEOUT.set(5000);

    // List at most as many as fit on the screen, or as `'spellsuggest'`
    // allows, whichever is smaller.
    let limit = SPS_LIMIT.get().min(ROWS.get() - 2);
    let mut sug = SugInfo::new();
    let col = Win::current()
        .w_cursor()
        .col
        .max(ColNr::ZERO)
        .as_usize()
        .min(line.len());
    spell_find_suggest(&line[col..], badlen, &mut sug, limit, true, need_cap, true);

    let selected = count;
    if sug.su_ga.is_empty() {
        msg_ext_set_kind(c"wmsg");
        msg(gettext(c"No suggestions"), 0);
    } else if count > 0 {
        if count > len_as_int(sug.su_ga.len()) {
            msg_ext_set_kind(c"wmsg");
            let found = int64_t::from(len_as_int(sug.su_ga.len()));
            smsg!(0, "Only {} suggestions", found);
        }
    } else {
        return Ok(Some(sug));
    }

    if selected > 0 && selected <= len_as_int(sug.su_ga.len()) && u_save_cursor().is_ok() {
        let stp = &sug.su_ga[as_index(selected) - 1];
        apply_suggestion(&sug, stp, &line, col);
    } else {
        Win::current().set_w_cursor(prev_cursor);
    }
    Ok(None)
}

/// Put the cursor on the word `z=` should work on.
///
/// Returns how much of the line the bad word covers, or 0 to let the spell
/// checker decide; `None` means there is nothing to suggest for, and the
/// beep has already been made.
fn move_to_bad_word(prev_cursor: Pos) -> Option<c_int> {
    if visual_active() {
        // The Visual selection is the bad word, but only within a
        // single line.
        if Win::current().cursor().lnum() != visual_anchor().lnum {
            vim_beep(OPT_BO_FLAG_SPELL as core::ffi::c_uint);
            return None;
        }
        let mut badlen = Win::current().cursor().col() - visual_anchor().col;
        if badlen < 0 {
            badlen = -badlen;
        } else {
            Win::current().cursor().set_col(visual_anchor().col);
        }
        badlen += 1;
        end_visual_mode();
        // Leave out the NUL at the end of the line.
        return Some(badlen.min(get_cursor_line_len() - Win::current().cursor().col()));
    }

    let win = Win::current();
    let moved = win.spell_move_to(FORWARD as c_int, SMT_ALL, true, None);
    if moved != 0 && Win::current().cursor().col() <= prev_cursor.col {
        return Some(0);
    }

    // No bad word, or the one found starts after the cursor: take the
    // word under the cursor instead.
    Win::current().set_w_cursor(prev_cursor);
    let mut lines = Lines::current();
    let curline = lines.line(prev_cursor.lnum);
    let mut p = prev_cursor
        .col
        .max(ColNr::ZERO)
        .as_usize()
        .min(curline.len());
    // Back up to before the start of the word...
    let win = Win::current();
    let syn = win.syntax().read();
    let on_word = DICTIONARIES.with(|dicts| {
        let chars = dicts.chars(&syn.b_spell.words);
        while p > 0 && chars.is_word_not_mid(&curline[p..]) {
            p -= head_off(&curline, p - 1) + 1;
        }
        // ...then forward to its start.
        while p < curline.len() && !chars.is_word_not_mid(&curline[p..]) {
            p += c_cluster_len(&curline[p..]);
        }
        chars.is_word_not_mid(&curline[p..])
    });
    drop(syn);
    if !on_word {
        beep_flush(); // no word at all
        return None;
    }
    drop(curline);
    Win::current().cursor().set_col(ColNr::from_index(p));
    Some(0)
}

/// Let the user pick one of `sug`'s suggestions, through (asynchronous)
/// `vim.ui.select()`. Each goes as a dictionary of the word (with the rest
/// of the bad word when it replaces only part of it), the wider text it
/// replaces (`extra`) and its scores, which Lua renders as it likes.
fn select_spell_suggestion(sug: &SugInfo) {
    let items = tv_list_alloc(ptrdiff_t::try_from(sug.su_ga.len()).unwrap_or(ptrdiff_t::MAX));
    let double = SPS_FLAGS.get() & (SPS_DOUBLE | SPS_BEST) != 0;
    for stp in &sug.su_ga {
        let item = tv_dict_alloc();
        {
            let mut item = item.edit();
            // The suggestion may replace only part of the bad word: the
            // rest of it goes on the end.
            let mut word = stp.word_bytes().to_vec();
            let rest = sug.su_badlen - stp.st_orglen;
            if rest > 0 {
                let tail = sug.bad_from(as_index(stp.st_orglen));
                word.extend_from_slice(&tail[..tail.len().min(as_index(rest))]);
            }
            let _ = item.add_str_len(b"word", Some(&word));
            // It may also replace MORE of the line than the bad word.
            if sug.su_badlen < stp.st_orglen {
                let _ = item.add_str_len(b"extra", Some(bad_prefix(sug, stp.st_orglen)));
            }
            let _ = item.add_number(b"score", VarNumber::from(stp.st_score));
            if double {
                let _ = item.add_number(b"altscore", VarNumber::from(stp.st_altscore));
                let _ = item.add_bool(b"salscore", BoolVarValue::from(stp.st_salscore));
            }
        }
        items.edit().push_dict(Some(item));
    }
    let bad = TypVal::string(Some(ThinCString::from_bytes(bad_prefix(
        sug,
        sug.su_badlen,
    ))));
    let args = [TypVal::list(Some(items)), bad];
    nlua_call_typval("vim._core.spell", "select_suggest", &args, None);
}

/// The first `len` bytes of the bad word's line, or as many as it has.
fn bad_prefix(sug: &SugInfo, len: c_int) -> &[u8] {
    &sug.su_bad[..usize::try_from(len).unwrap_or(0).min(sug.su_bad.len())]
}

/// Put the chosen suggestion into the line, and record it for
/// `:spellrepall` and for redo.
///
/// `line` is the copy of the cursor line the bad word was taken from, at
/// `col`; the undo state must already have been saved.
fn apply_suggestion(sug: &SugInfo, stp: &Suggest, line: &[u8], col: usize) {
    // What `:spellrepall` will repeat.
    let replacement = if sug.su_badlen > stp.st_orglen {
        // Replacing less than the bad word: what is left of it goes on
        // the end of the replacement.
        let from = bad_prefix(sug, sug.su_badlen);
        let rest = &from[usize::try_from(stp.st_orglen).unwrap_or(0).min(from.len())..];
        let mut repl = stp.word_bytes().to_vec();
        repl.extend_from_slice(rest);
        // `IOSIZE` was upstream's scratch buffer, and it truncated there.
        repl.truncate(IOSIZE as usize - 1);
        SpellReplacement {
            from: XString::from_bytes(from),
            to: XString::from_bytes(&repl),
        }
    } else {
        // Replacing the whole bad word, or more of the line than it
        // covers.
        SpellReplacement {
            from: XString::from_bytes(bad_prefix(sug, stp.st_orglen)),
            to: XString::from_bytes(stp.word_bytes()),
        }
    };
    LAST_REPLACEMENT.set(Some(replacement));

    // Build the new line: what came before the bad word, the
    // suggestion, and what came after what it replaces.
    let mut newline = Vec::with_capacity(line.len() + stp.word_bytes().len());
    newline.extend_from_slice(&line[..col]);
    newline.extend_from_slice(stp.word_bytes());
    newline.extend_from_slice(sug.bad_from(as_index(stp.st_orglen)));

    // Redo is a change-word command.
    prep_redo(
        RedoPrep::Exempt,
        CmdSpec {
            op: Key::ascii(b'c'),
            cmd: Key::ascii(b'i'),
            cmd2: Key::ascii(b'w'),
            ..CmdSpec::EMPTY
        },
    );
    let replaced_len = as_index((stp.st_wordlen + sug.su_badlen - stp.st_orglen).max(0));
    // Quoting a trailing `0` or `^` looks at the end of the line, not at
    // where the replaced text stops.
    redo_append_lit_len(&newline[col..], replaced_len);
    redo_append_char(Key::ESC);

    let lnum = Win::current().cursor().lnum();
    let _ = ml_replace_owned(lnum, XString::from_vec(newline));
    Win::current().cursor().set_col(ColNr::from_index(col));
    inserted_bytes(lnum, ColNr::from_index(col), stp.st_orglen, stp.st_wordlen);
}
