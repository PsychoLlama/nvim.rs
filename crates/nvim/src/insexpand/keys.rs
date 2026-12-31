//! The keys typed while a completion is up, and how one ends.
//!
//! [`ins_compl_prep`] sees every key first and decides whether it belongs to
//! the completion, ends it, or is inserted; [`ins_compl_stop`] is the unwind.
//! [`ins_compl_bs`] and [`ins_compl_addleader`] are the two that edit the
//! leader and re-filter what is shown.

#![forbid(unsafe_code)]

use super::*;
use crate::input::state::REG_EXECUTING;
use crate::insert::InsertCharFlags;
use crate::keycodes::SpecialKey;
use crate::mbyte::Codepoint;
use crate::mbyte::head_off;
use crate::mbyte::{char_at, cluster_len, encode_char};
use crate::mcursor::mc_ins_compl_done;
use crate::memline::Lines;
use crate::option::defs::{BsFlag, ShmFlag};
use crate::register::RegName;
use crate::types::Key;
use crate::winlayer::Buf;
use crate::winlayer::Win;

/// Delete one character before the cursor and show the subset of the matches
/// that match the word now before it.
///
/// Answers the character to use, or NUL when the work is done and another
/// character is to be got from the user.
pub fn ins_compl_bs() -> Key {
    if ins_compl_preinsert_effect() {
        ins_compl_delete(false);
    }

    // C's MB_PTR_BACK from the cursor: step back over one whole character.
    let p_off = {
        let mut lines = Lines::current();
        let line = lines.line(Win::current().cursor().lnum());
        let col = usize::try_from(Win::current().cursor().col())
            .unwrap_or(usize::MAX)
            .min(line.len());
        let back = if col > 0 {
            head_off(&line, col - 1) + 1
        } else {
            1
        };
        drop(line);
        let to_c = |n: usize| c_int::try_from(n).unwrap_or(c_int::MAX);
        to_c(col) - to_c(back)
    };
    let from_start = p_off - COMPL_COL.get().get();

    // Stop completion when the whole word was deleted.  For Omni
    // completion allow the word to be deleted, we won't match everything.
    // Respect the 'backspace' option.
    if from_start < 0
        || (from_start == 0 && !ctrl_x_mode_omni())
        || ctrl_x_mode_eval()
        || (!can_bs(BsFlag::START) && from_start - COMPL_LENGTH.get() < 0)
    {
        return Key::from(SpecialKey::Bs);
    }

    // Deleted more than what was used to find matches, or didn't finish
    // finding all matches: look for matches all over again.
    if Win::current().cursor().col() <= COMPL_COL.get() + COMPL_LENGTH.get()
        || ins_compl_need_restart()
    {
        ins_compl_restart();
    }

    // ins_compl_restart() calls update_screen(), so the line is read
    // afresh.
    // TODO(bfredl): get rid of random update_screen() calls deep inside
    // completion logic
    compl_leader().set(cursor_line_part(COMPL_COL.get(), ColNr::new(p_off)));

    // Clear the selection if a menu item is currently selected in
    // autocompletion.
    if COMPL_AUTOCOMPLETE.get() && COMPL_FIRST_MATCH.get().is_some() && !ins_compl_has_preinsert() {
        COMPL_SHOWN_MATCH.set(COMPL_FIRST_MATCH.get());
    }

    ins_compl_new_leader();
    if COMPL_SHOWN_MATCH.get().is_some() {
        // Make sure the current match is not a hidden item.
        COMPL_CURR_MATCH.set(COMPL_SHOWN_MATCH.get());
    }
    Key::NUL
}

/// Called after changing `compl_leader`: show the popup menu with a different
/// set of matches, searching again if the previous search was interrupted.
pub(crate) fn ins_compl_new_leader() {
    ins_compl_del_pum();
    ins_compl_delete(true);
    ins_compl_insert_text(untyped_part(&compl_leader().to_vec()));
    COMPL_USED_MATCH.set(false);

    let save_w_wrow = Win::current().w_wrow();
    let save_w_leftcol = Win::current().w_leftcol();
    if COMPL_STARTED.get() {
        ins_compl_set_original_text(&compl_leader().to_vec());
        if is_cpt_func_refresh_always() {
            cpt_compl_refresh();
        }
        if cot_fuzzy() {
            ins_compl_fuzzy_sort();
        }
    } else {
        SPELL_BAD_LEN.set(0); // need to redetect bad word
        // Matches were cleared, need to search for them now. Set
        // "compl_restarting" to avoid that the first match is inserted.
        COMPL_RESTARTING.set(true);
        if ins_compl_has_autocomplete() {
            ins_compl_enable_autocomplete();
        } else {
            COMPL_AUTOCOMPLETE.set(false);
        }
        if ins_complete(Key::CTRL_N, false).is_err() {
            COMPL_CONT_STATUS.set(0);
        }
        COMPL_RESTARTING.set(false);
    }

    COMPL_ENTER_SELECTS.set(!COMPL_USED_MATCH.get() && COMPL_SELECTED_ITEM.get() != -1);

    // Show the popup menu with a different set of matches.  With
    // 'autocompletedelay' the menu is already visible here, so it is
    // updated right away rather than the delay armed again, like a zero
    // delay does. A restart that was interrupted shows nothing.
    if !COMPL_INTERRUPTED.get() {
        show_pum(save_w_wrow, save_w_leftcol.get());
    }

    // Don't let Enter select the original text when there is no popup menu.
    if compl_match_array().is_unset() {
        COMPL_ENTER_SELECTS.set(false);
    } else if ins_compl_has_preinsert() && !compl_leader().is_empty() {
        ins_compl_insert(true, false);
    } else if COMPL_STARTED.get()
        && ins_compl_preinsert_longest()
        && !compl_leader().is_empty()
        && !ins_compl_preinsert_effect()
    {
        ins_compl_insert(true, true);
    }
    // Don't let Enter select when a user function with refresh_always is used.
    if ins_compl_refresh_always() {
        COMPL_ENTER_SELECTS.set(false);
    }
}

/// Append one character to the match leader. May reduce the number of matches.
pub fn ins_compl_addleader(c: Codepoint) {
    if ins_compl_preinsert_effect() {
        ins_compl_delete(false);
    }

    if stop_arrow().is_err() {
        return;
    }
    if c.utf8_len() > 1 {
        let mut buf = [0u8; MB_MAXCHAR];
        let len = encode_char(c, &mut buf);
        insert_chars(&buf[..len]);
    } else {
        ins_char(c);
    }

    // If we didn't complete finding matches we must search again.
    if ins_compl_need_restart() {
        ins_compl_restart();
    }

    compl_leader().set(cursor_line_part(
        COMPL_COL.get(),
        Win::current().cursor().col(),
    ));
    ins_compl_new_leader();
}

/// Set up for finding completions again without leaving CTRL-X mode, after BS
/// or a key was typed while still searching for matches.
pub(crate) fn ins_compl_restart() {
    // Update the screen before restarting, so that if completion is
    // blocked we stay at the last popup menu and reduce flicker.
    let _ = update_screen(); // TODO(bfredl): no.
    ins_compl_free();
    COMPL_STARTED.set(false);
    COMPL_MATCHES.set(0);
    COMPL_CONT_STATUS.set(0);
    COMPL_CONT_MODE.set(CtrlXMode::Normal);
    cpt_sources().clear();
    COMPL_AUTOCOMPLETE.set(false);
    COMPL_FROM_NONKEYWORD.set(false);
    COMPL_AUTOSTARTED.set(false);
    COMPL_NUM_BESTS.set(0);
}

/// Replace the first match — the original text — with `text`.
pub(crate) fn ins_compl_set_original_text(text: &[u8]) {
    if let Some(m) = MATCHES.with(ComplMatches::find_original_text) {
        // The assignment releases the text the match already had.
        m.update(|m| m.text = XString::from_bytes(text));
    }
}

/// Append the next character of the shown match to the leader.
pub fn ins_compl_addfrommatch() {
    let shown = shown_match().expect("a running completion has a shown match");
    let len =
        usize::try_from(Win::current().cursor().col() - COMPL_COL.get()).unwrap_or(usize::MAX);
    let text = if shown.text_len() <= len {
        // The match is too short. When still at the original match use the
        // first entry that matches the leader.
        if !shown.is_original() {
            return;
        }
        let mut found = None;
        let mut next = shown.next().filter(|cp| !cp.is_first());
        while let Some(cp) = next {
            if compl_leader().is_unset() || ins_compl_equal(cp, compl_leader()) {
                found = Some(cp.text_copy());
                break;
            }
            next = cp.next().filter(|cp| !cp.is_first());
        }
        match found {
            Some(text) if text.len() > len => text,
            _ => return,
        }
    } else {
        shown.text_copy()
    };
    // The next character of the match's text.
    ins_compl_addleader(char_at(&text[len..]));
}

/// Stop insert completion mode.
pub(crate) fn ins_compl_stop(c: Key, prev_mode: CtrlXMode, mut retval: bool) -> bool {
    // Remove pre-inserted text when present.
    if ins_compl_preinsert_effect() && ins_compl_win_active(Win::current()) {
        ins_compl_delete(false);
    }

    // Get here when we have finished typing a sequence of ^N and ^P or
    // other completion characters in CTRL-X mode.  Free up memory that was
    // used, and make sure we can redo the insert.
    if COMPL_CURR_MATCH.get().is_some() || !compl_leader().is_unset() || c == Key::CTRL_E {
        // If any of the original typed text has been changed, e.g. when
        // 'ignorecase' is set, we must add back-spaces to the redo buffer.
        // We add as few as necessary to delete just the part of the
        // original text that has changed. When using the longest match,
        // when the match was edited or when CTRL-E was used, don't use the
        // current match.
        let used = curr_match()
            .filter(|_| COMPL_USED_MATCH.get() && c != Key::CTRL_E)
            .map(|m| XString::from_bytes(&m.text_copy()[ins_compl_skip(m)..]));
        ins_compl_fix_redo_buf_for_leader(used.as_ref().map(XString::as_cstr));
    }

    let mut want_cindent = get_can_cindent() && cindent_on();

    // When completing whole lines: fix indent for 'cindent'.
    // Otherwise, break the line if it's too long.
    if COMPL_CONT_MODE.get() == CtrlXMode::WholeLine {
        // Re-indent the current line.
        if want_cindent {
            do_c_expr_indent();
            want_cindent = false; // don't do it again
        }
    } else if !COMPL_AUTOCOMPLETE.get() || COMPL_USED_MATCH.get() {
        let prev_col = Win::current().cursor().col();

        // Put the cursor on the last char, for 'tw' formatting.
        if prev_col > ColNr::ZERO {
            dec_cursor();
        }
        // Only format when something was inserted.
        if !INS_MOVED.get().moved() && !ins_need_undo_get() && c != Key::CTRL_E {
            insertchar(Codepoint::NUL, InsertCharFlags::NONE, -1);
        }
        if prev_col > ColNr::ZERO && Win::current().cursor().col() < get_cursor_line_len() {
            inc_cursor();
        }
    }

    // If the popup menu is displayed, pressing CTRL-Y means accepting the
    // selection without inserting anything.  When compl_enter_selects is
    // set the Enter key does the same.
    // Unlike CTRL-Y, a commit character accepts the match but is not
    // consumed.
    let mut word: Option<XString> = None;
    let is_commit = pum_visible() && ins_compl_commit_char(c);
    if (c == Key::CTRL_Y
        || is_commit
        || (COMPL_ENTER_SELECTS.get()
            && (c == Key::CAR || c == SpecialKey::Kenter || c == Key::NL)))
        && pum_visible()
    {
        word = shown_match().map(MatchId::text_copy);
        if !is_commit {
            retval = true;
        }
        // May need to remove ComplMatchIns highlight.
        redraw_win_line(Win::current(), Win::current().cursor().lnum());
    }

    // When a match was inserted but the pum was never displayed (e.g. only
    // one match with 'completeopt' "menu" without "menuone"), the user had
    // no opportunity to explicitly accept or dismiss it, so treat this as
    // an implicit accept (#38160).
    if word.is_none()
        && c != Key::CTRL_E
        && COMPL_USED_MATCH.get()
        && compl_match_array().is_unset()
    {
        word = curr_match().map(MatchId::text_copy);
    }

    // CTRL-E means completion is Ended: go back to the typed text, but
    // only if the popup is still visible.
    if c == Key::CTRL_E {
        ins_compl_delete(false);
        let text = if !compl_leader().is_unset() {
            Some(compl_leader())
        } else if COMPL_FIRST_MATCH.get().is_some() && !compl_orig_text().is_unset() {
            Some(compl_orig_text())
        } else {
            None
        };
        if let Some(text) = text.map(ComplStr::to_vec) {
            let compl_len = get_compl_len();
            if text.len() > compl_len {
                ins_compl_insert_text(&text[compl_len..]);
            }
        }
        compl_orig_extmarks().restore();
        retval = true;
    }

    auto_format(false, true);

    // Trigger the CompleteDonePre event to give scripts a chance to act
    // upon the completion before clearing the info, and restore
    // ctrl_x_mode so that complete_info() can be used.
    CTRL_X_MODE.set(prev_mode);
    ins_apply_autocmds(AutoEvent::CompleteDonePre);

    ins_compl_free();
    COMPL_STARTED.set(false);
    COMPL_MATCHES.set(0);
    if !shortmess(ShmFlag::COMPLETIONMENU) {
        msg_clr_cmdline(); // necessary for "noshowmode"
    }
    CTRL_X_MODE.set(CtrlXMode::Normal);
    COMPL_ENTER_SELECTS.set(false);
    if EDIT_SUBMODE.get().is_some() {
        EDIT_SUBMODE.set(None);
        REDRAW_MODE.set(true);
    }
    COMPL_AUTOCOMPLETE.set(false);
    COMPL_FROM_NONKEYWORD.set(false);
    COMPL_AUTOSTARTED.set(false);
    COMPL_NUM_BESTS.set(0);
    COMPL_INS_END_COL.set(ColNr::ZERO);

    if c == Key::CTRL_C && buf_is_cmdwin(Buf::current_or_none()) {
        // Avoid the popup menu remaining displayed when leaving the
        // command line window.
        let _ = update_screen();
    }

    // Indent now if a key was typed that is in 'cinkeys'.
    if want_cindent && in_cinkeys(Key::COMPLETED, When::After, inindent(0)) {
        do_c_expr_indent();
    }
    // Trigger the CompleteDone event to give scripts a chance to act upon
    // the end of completion.
    do_autocmd_completedone(c, prev_mode, word.as_ref().map(XString::as_cstr));

    mc_ins_compl_done();
    retval
}

/// Cancel completion.
pub fn ins_compl_cancel() -> bool {
    // NUL, not a pretended space: a selected item with a space in its
    // `commit_chars` must be discarded, not accepted.
    ins_compl_stop(Key::NUL, CTRL_X_MODE.get(), true)
}

/// Prepare for Insert mode completion, or stop it; called just after typing a
/// character in Insert mode.
///
/// Answers true when `c` is not to be inserted.
pub fn ins_compl_prep(c: Key) -> bool {
    let mut retval = false;
    let prev_mode = CTRL_X_MODE.get();

    // Forget any previous 'special' messages if this is actually a ^X mode
    // key — bar ^R, in which case we wait to see what it gives us.
    if c != Key::CTRL_R && vim_is_ctrl_x_key(c) {
        EDIT_SUBMODE_EXTRA.set(None);
    }

    // Ignore end of Select mode mapping and mouse scroll/movement.
    if matches!(
        c.special(),
        Some(
            SpecialKey::Select
                | SpecialKey::Mousedown
                | SpecialKey::Mouseup
                | SpecialKey::Mouseleft
                | SpecialKey::Mouseright
                | SpecialKey::Mousemove
                | SpecialKey::Event
                | SpecialKey::Command
                | SpecialKey::Lua
        )
    ) {
        return retval;
    }

    if CTRL_X_MODE.get() == CtrlXMode::CmdlineCtrlX && c != Key::CTRL_X {
        if c == Key::CTRL_V
            || c == Key::CTRL_Q
            || c == Key::CTRL_Z
            || ins_compl_pum_key(c)
            || !vim_is_ctrl_x_key(c)
        {
            // Not starting another completion mode.
            CTRL_X_MODE.set(CtrlXMode::Cmdline);
            // CTRL-X CTRL-Z should stop completion without inserting anything.
            if c == Key::CTRL_Z {
                retval = true;
            }
        } else {
            CTRL_X_MODE.set(CtrlXMode::Cmdline);
            // Other CTRL-X keys first stop completion, then start another
            // completion mode.
            ins_compl_prep(Key::NUL);
            CTRL_X_MODE.set(CtrlXMode::NotDefinedYet);
        }
    }

    // Set "compl_get_longest" when finding the first matches.
    if ctrl_x_mode_not_defined_yet() || (ctrl_x_mode_normal() && !COMPL_STARTED.get()) {
        COMPL_GET_LONGEST.set(completeopt_flags() & OPT_COT_FLAG_LONGEST as c_uint != 0);
        COMPL_USED_MATCH.set(true);
    }

    if ctrl_x_mode_not_defined_yet() {
        // We have just typed CTRL-X and aren't quite sure which CTRL-X
        // mode it will be yet.  Now we decide.
        retval = set_ctrl_x_mode(c);
    } else if ctrl_x_mode_not_default() {
        // We're already in CTRL-X mode, do we stay in it? CTRL-R is
        // checked by what it gives.
        if c != Key::CTRL_R && !vim_is_ctrl_x_key(c) {
            CTRL_X_MODE.set(if ctrl_x_mode_scroll() {
                CtrlXMode::Normal
            } else {
                CtrlXMode::Finished
            });
            EDIT_SUBMODE.set(None);
        }
        REDRAW_MODE.set(true);
    }

    if COMPL_STARTED.get() || CTRL_X_MODE.get() == CtrlXMode::Finished {
        // Show the error message from an attempted keyword completion
        // (probably 'Pattern not found') until another key is hit, then go
        // back to showing what mode we are in.
        REDRAW_MODE.set(true);
        if (ctrl_x_mode_normal()
            && c != Key::CTRL_N
            && c != Key::CTRL_P
            && c != Key::CTRL_R
            && !ins_compl_pum_key(c))
            || CTRL_X_MODE.get() == CtrlXMode::Finished
        {
            retval = ins_compl_stop(c, prev_mode, retval);
        }
    }

    may_trigger_modechanged();

    // Reset continue_* if we left expansion mode; if we stay they'll be
    // (re)set properly in ins_complete().
    if c != Key::CTRL_R && !vim_is_ctrl_x_key(c) {
        COMPL_CONT_STATUS.set(0);
        COMPL_CONT_MODE.set(CtrlXMode::Normal);
    }

    retval
}

/// Fix the redo buffer for the completion leader replacing some of the typed
/// text: insert backspaces and append the changed text.
///
/// `known` is the known leader text, or `None` to use `compl_leader`.
pub(crate) fn ins_compl_fix_redo_buf_for_leader(known: Option<&CStr>) {
    let leader;
    let text = match known {
        Some(text) => text,
        None if compl_leader().is_unset() => return, // nothing to do
        None => {
            leader = compl_leader().to_owned();
            leader.as_cstr()
        }
    };
    let bytes = text.to_bytes();
    let mut len = 0;
    if !compl_orig_text().is_unset() {
        // Kept terminated: `head_off` may look past the last byte.
        let orig = compl_orig_text().to_owned();
        let orig = orig.as_bytes();
        // Length of the common prefix between the original text and the
        // new completion.
        while len < orig.len() && bytes.get(len) == Some(&orig[len]) {
            len += 1;
        }
        // Don't break inside a multi-byte character.
        if len > 0 {
            len -= head_off(orig, len);
        }
        // A backspace for each remaining character of the original text.
        let mut p = len;
        while p < orig.len() {
            redo_append_char(Key::from(SpecialKey::Bs));
            p += cluster_len(&orig[p..]);
        }
    }
    // The append reads up to the terminator, one byte past what it appends,
    // so it is handed the rest of the terminated string.
    let rest = CStr::from_bytes_with_nul(&text.to_bytes_with_nul()[len..])
        .expect("a tail of a C string is one");
    redo_append_lit(rest.to_bytes());
}

/// While collecting matches, watch for a key that should change what is shown
/// or leave completion; and show a completion as soon as possible while
/// `COMPL_PENDING` is non-zero.
///
/// `frequency` says out of how many calls we actually check. `in_compl_func`
/// is true when called from `complete_check()`, where `COMPL_CURR_MATCH` must
/// not be set.
pub fn ins_compl_check_keys(frequency: c_int, in_compl_func: bool) {
    // Don't check when reading keys from a script, :normal or feedkeys().
    // That would break the test scripts.  But do check for keys when
    // called from complete_check().
    if !in_compl_func && (using_script() != 0 || EX_NORMAL_BUSY.get() != 0) {
        return;
    }

    // Only do this at regular intervals.
    CHECK_KEYS_COUNT.set(CHECK_KEYS_COUNT.get() + 1);
    if CHECK_KEYS_COUNT.get() < frequency {
        return;
    }
    CHECK_KEYS_COUNT.set(0);

    // Check for a typed key.  Do use mappings, otherwise
    // vim_is_ctrl_x_key() can't do its work correctly.
    let mut c = vpeekc_any();
    if !c.is_nul() && !test_disable_char_avail.get() {
        if vim_is_ctrl_x_key(c) && c != Key::CTRL_X && c != Key::CTRL_R {
            c = safe_vgetc(); // Eat the character
            COMPL_SHOWS_DIR.set(ins_compl_key2dir(c));
            let (repeat, allow_get) = (
                ins_compl_key2count(c),
                !matches!(c.special(), Some(SpecialKey::Up | SpecialKey::Down)),
            );
            ins_compl_next(false, repeat, allow_get);
        } else {
            // Need to get the character to have KeyTyped set.  We'll put it
            // back with vungetc() below.  But skip K_IGNORE.
            c = safe_vgetc();
            if c != SpecialKey::Ignore {
                // Typed keys that get mapped lose KeyTyped. Still let
                // complete_check() interrupt, except during @r replay.
                if c != Key::CTRL_R
                    && (KEY_TYPED.get()
                        || (in_compl_func && REG_EXECUTING.get() == RegName::UNNAMED))
                {
                    COMPL_INTERRUPTED.set(true);
                }
                vungetc(c);
            }
        }
    } else {
        let normal_mode_strict = ctrl_x_mode_normal()
            && !ctrl_x_mode_line_or_eval()
            && COMPL_CONT_STATUS.get() & CONT_LOCAL == 0
            && !cpt_sources().is_unset()
            && cpt_sources().index() >= 0;
        if normal_mode_strict && (COMPL_AUTOCOMPLETE.get() || p_cto() > 0) {
            check_elapsed_time();
        }
    }

    if COMPL_PENDING.get() != 0
        && !GOT_INT.get()
        && COT_FLAGS.get() & (OPT_COT_FLAG_NOINSERT as c_uint | OPT_COT_FLAG_FUZZY as c_uint) == 0
        && (!COMPL_AUTOCOMPLETE.get() || ins_compl_has_preinsert())
    {
        // Insert the first match immediately and advance
        // compl_shown_match, before finding other matches.
        let todo = COMPL_PENDING.get().abs();
        COMPL_PENDING.set(0);
        ins_compl_next(false, todo, true);
    }
}
