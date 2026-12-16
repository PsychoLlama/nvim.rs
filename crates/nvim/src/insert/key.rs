//! [`insert_handle_key`] -- what a key means in Insert mode.
//!
//! One switch over every key that is *not* simply inserted: the CTRL-
//! commands, the arrows and their shifted forms, backspace and delete, TAB
//! and CR, the completion keys, the mouse, and the two dozen that only differ
//! from a plain character under an option ('paste', 'revins', 'digraph',
//! 'keymodel').  Everything else falls through to [`insert_normal_char`],
//! which is the only place a byte reaches `insertchar`.
//!
//! Upstream is a C `switch` with seven fall-through targets and two `goto`
//! labels, which is what the transpiler rendered as eight nested labelled
//! blocks.  Here every arm answers a [`Next`] and the `match` is the table:
//! an arm that does more than one call is a `key_*` handler, among them
//! the fall-through targets that more than one key shares:
//! [`key_end_insert`] (`<Esc>`/CTRL-C), [`key_stuff_last_insert`]
//! (CTRL-A/CTRL-@), [`key_shift`] (CTRL-D/CTRL-T), [`key_tab`],
//! [`key_eol`] (CR/NL), [`key_complete`] (CTRL-N/CTRL-P/CTRL-L),
//! [`key_sideways`] and [`key_vertical`] (the arrows).
//!
//! The one thing the dispatcher itself does is order the tails: `Normal`
//! runs [`insert_normal_char`] and then joins `Continue` in running
//! `insert_handle_key_post`. The keys that run arbitrary code share
//! [`key_opaque`], upstream's `check_pum:` label.

#![forbid(unsafe_code)]

use crate::keycodes::ModMask;
use crate::keycodes::SpecialKey;
use crate::mbyte::{c_cluster_len, char_at};
use crate::mcursor::mc_ins_cascade;
use crate::state::Step;
use crate::types::{Key, KeyKind};
use crate::winlayer::{Buf, Win};
use core::ffi::c_int;

use super::*;
use crate::ex_docmd::{DoCmdOpts, LineSource, do_cmdline};
use crate::input::cmdatom::{atom_ins_opaque_end, atom_origin, atom_origin_changed};
use crate::optionstr::OptString;

/// `CTRL-X s`, the second spelling of `CTRL-X CTRL-S`.
const SPELL_S: Key = Key::ascii(b's');

/// What the dispatcher does after an arm has run.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Next {
    /// The key is done with: run the per-key tail and ask for another.
    Continue,
    /// Leave Insert mode.
    Leave,
    /// Insert the key as an ordinary character (upstream's `normalchar:`).
    Normal,
}

/// Handle a character in Insert mode.
///
/// Answers [`Step::Leave`] to leave the mode and [`Step::Go`] to go on,
/// which is the state loop's contract.
pub(crate) fn insert_handle_key(s: &mut InsertState) -> Step {
    // TODO(tarruda, upstream): this could look better with a lookup
    // table, the way Normal mode's `NV_CMD_TABLE[]` does it.
    let mut next = match s.c.kind() {
        // End input mode.
        KeyKind::Char(Key::ESC | Key::CTRL_C) => key_end_insert(s),

        KeyKind::Char(Key::CTRL_O) => key_ctrl_o(s),

        // Toggle insert/replace mode.
        KeyKind::Special(SpecialKey::Ins | SpecialKey::Kins) => {
            ins_insert(s.replace_state);
            Next::Continue
        }

        // Help key works like CTRL-O.
        KeyKind::Special(SpecialKey::Help | SpecialKey::F1 | SpecialKey::Xf1) => {
            stuff_readbuf_char(Key::from(SpecialKey::Help));
            Next::Leave
        }

        // CTRL-@ arrives as a CTRL-modified space on some terminals.
        KeyKind::Char(Key::SPACE) if MOD_MASK.get() != ModMask::CTRL => Next::Normal,
        KeyKind::Special(SpecialKey::Zero) | KeyKind::Char(Key::SPACE | Key::NUL | Key::CTRL_A) => {
            key_stuff_last_insert(s)
        }

        KeyKind::Char(Key::CTRL_R) => key_ctrl_r(s),
        KeyKind::Char(Key::CTRL_G) => {
            ins_ctrl_g();
            Next::Continue
        }
        KeyKind::Char(Key::CTRL_HAT) => {
            ins_ctrl_hat();
            Next::Continue
        }
        // CTRL-_ toggles 'revins', but only with 'allowrevins'.
        KeyKind::Char(Key::CTRL_UNDERSCORE) if !p_ari() => Next::Normal,
        KeyKind::Char(Key::CTRL_UNDERSCORE) => {
            ins_ctrl_();
            Next::Continue
        }

        KeyKind::Char(Key::CTRL_D | Key::CTRL_T) => key_shift(s),

        KeyKind::Special(SpecialKey::Del | SpecialKey::Kdel) => {
            ins_del();
            autoformat(true);
            Next::Continue
        }
        KeyKind::Special(SpecialKey::Bs) | KeyKind::Char(Key::CTRL_H) => {
            do_backspace(s, Backspace::Char);
            Next::Continue
        }
        KeyKind::Char(Key::CTRL_W) => key_ctrl_w(s),
        KeyKind::Char(Key::CTRL_U) => key_ctrl_u(s),

        KeyKind::Special(
            SpecialKey::Leftmouse
            | SpecialKey::LeftmouseNm
            | SpecialKey::Leftdrag
            | SpecialKey::Leftrelease
            | SpecialKey::LeftreleaseNm
            | SpecialKey::Mousemove
            | SpecialKey::Middlemouse
            | SpecialKey::Middledrag
            | SpecialKey::Middlerelease
            | SpecialKey::Rightmouse
            | SpecialKey::Rightdrag
            | SpecialKey::Rightrelease
            | SpecialKey::X1mouse
            | SpecialKey::X1drag
            | SpecialKey::X1release
            | SpecialKey::X2mouse
            | SpecialKey::X2drag
            | SpecialKey::X2release,
        ) => {
            ins_mouse(s.c);
            Next::Continue
        }
        KeyKind::Special(SpecialKey::Mousedown) => key_mousescroll(MSCR_DOWN),
        KeyKind::Special(SpecialKey::Mouseup) => key_mousescroll(MSCR_UP),
        KeyKind::Special(SpecialKey::Mouseleft) => key_mousescroll(MSCR_LEFT),
        KeyKind::Special(SpecialKey::Mouseright) => key_mousescroll(MSCR_RIGHT),

        // Something mapped to nothing.
        KeyKind::Special(SpecialKey::Select | SpecialKey::Ignore) => Next::Continue,

        // The keys that run arbitrary code: a paste, an event, `<Cmd>…<CR>`,
        // a Lua mapping.
        KeyKind::Special(
            key @ (SpecialKey::PasteStart
            | SpecialKey::Event
            | SpecialKey::Command
            | SpecialKey::Lua),
        ) => {
            key_opaque(s, key);
            Next::Continue
        }

        KeyKind::Special(SpecialKey::CompleteDelay) => {
            key_complete_delay(s);
            Next::Continue
        }

        KeyKind::Special(
            SpecialKey::Home | SpecialKey::Khome | SpecialKey::SHome | SpecialKey::CHome,
        ) => {
            ins_home(s.c);
            Next::Continue
        }
        KeyKind::Special(
            SpecialKey::End | SpecialKey::Kend | SpecialKey::SEnd | SpecialKey::CEnd,
        ) => {
            ins_end(s.c);
            Next::Continue
        }
        // A plain arrow with Shift or Ctrl held is the word motion.
        KeyKind::Special(SpecialKey::Left) => key_sideways(false, false),
        KeyKind::Special(SpecialKey::SLeft | SpecialKey::CLeft) => key_sideways(false, true),
        KeyKind::Special(SpecialKey::Right) => key_sideways(true, false),
        KeyKind::Special(SpecialKey::SRight | SpecialKey::CRight) => key_sideways(true, true),

        // A plain arrow with Shift held is the page motion.
        KeyKind::Special(SpecialKey::Up) => key_vertical(s, true, false),
        KeyKind::Special(SpecialKey::SUp | SpecialKey::Pageup | SpecialKey::Kpageup) => {
            key_vertical(s, true, true)
        }
        KeyKind::Special(SpecialKey::Down) => key_vertical(s, false, false),
        KeyKind::Special(SpecialKey::SDown | SpecialKey::Pagedown | SpecialKey::Kpagedown) => {
            key_vertical(s, false, true)
        }

        // Shift-TAB is a TAB in Insert mode.
        KeyKind::Special(SpecialKey::STab) => {
            s.c = Key::TAB;
            key_tab(s)
        }
        KeyKind::Char(Key::TAB) => key_tab(s),

        KeyKind::Special(SpecialKey::Kenter) => {
            s.c = Key::CAR;
            key_eol(s)
        }
        KeyKind::Char(Key::CAR | Key::NL) => key_eol(s),

        KeyKind::Char(Key::CTRL_K) => key_ctrl_k(s),
        KeyKind::Char(Key::CTRL_X) => {
            ins_ctrl_x();
            Next::Continue
        }

        // The CTRL-X submodes that reuse an ordinary key: each is only a
        // command while its submode is active.
        KeyKind::Char(Key::CTRL_RSB) if !ctrl_x_mode_tags() => Next::Normal,
        KeyKind::Char(Key::CTRL_F) if !ctrl_x_mode_files() => Next::Normal,
        KeyKind::Char(SPELL_S | Key::CTRL_S) if !ctrl_x_mode_spell() => Next::Normal,
        KeyKind::Char(Key::CTRL_RSB | Key::CTRL_F | SPELL_S | Key::CTRL_S) => {
            insert_do_complete(s);
            Next::Continue
        }

        KeyKind::Char(Key::CTRL_L) if !ctrl_x_mode_whole_line() => Next::Normal,
        KeyKind::Char(Key::CTRL_L | Key::CTRL_P | Key::CTRL_N) => key_complete(s),

        // Copy from the line above or below, or scroll.
        KeyKind::Char(Key::CTRL_Y | Key::CTRL_E) => {
            s.c = ins_ctrl_ey(s.c);
            Next::Continue
        }

        // CTRL-Z is inserted as an ordinary character (upstream says
        // so explicitly), and so is everything else.
        _ => Next::Normal,
    };

    if next == Next::Normal {
        insert_normal_char(s);
        next = Next::Continue;
    }
    if next == Next::Leave {
        return Step::Leave;
    }

    insert_handle_key_post(s);
    Step::Go // continue
}

/// CTRL-O: one Normal-mode command, then back -- unless CTRL-X CTRL-O
/// completes with 'omnifunc', or an abbreviation takes the key.
fn key_ctrl_o(s: &mut InsertState) -> Next {
    if ctrl_x_mode_omni() {
        insert_do_complete(s);
        return Next::Continue;
    }
    if check_abbr(Key::CTRL_O, true) {
        return Next::Continue;
    }
    ins_ctrl_o();
    // Don't move the cursor left when 'virtualedit' has "onemore".
    if get_ve_flags(Win::current()) & OPT_VE_FLAG_ONEMORE as ::core::ffi::c_uint != 0 {
        INS_AT_EOL.set(false);
        s.nomove = true;
    }
    s.count = 0;
    Next::Leave
}

/// CTRL-R: insert a register -- unless CTRL-X CTRL-R completes with the
/// registers.
fn key_ctrl_r(s: &mut InsertState) -> Next {
    if ctrl_x_mode_register() && !ins_compl_active() {
        insert_do_complete(s);
    } else {
        ins_reg();
        autoformat(true);
        s.inserted_space = false;
    }
    Next::Continue
}

/// CTRL-W: delete the word before the cursor. In a prompt buffer plain
/// CTRL-W is the window prefix, so Shift-CTRL-W is what deletes a word.
fn key_ctrl_w(s: &mut InsertState) -> Next {
    if in_prompt_buf() && !MOD_MASK.get().has(ModMask::SHIFT) {
        stuff_readbuf_char(Key::ctrl(b'W'));
        RESTART_EDIT.set(Key::ascii(b'A'));
        s.nomove = true;
        s.count = 0;
        return Next::Leave;
    }
    do_backspace(s, Backspace::Word);
    Next::Continue
}

/// CTRL-U: delete what was inserted on the line -- unless CTRL-X CTRL-U
/// completes with 'completefunc'.
fn key_ctrl_u(s: &mut InsertState) -> Next {
    if ctrl_x_mode_function() {
        insert_do_complete(s);
    } else {
        // Not `do_backspace`: upstream clears `inserted_space` *before*
        // the autocompletion runs, and that can call out to
        // 'completefunc'.
        s.did_backspace = ins_bs(s.c, Backspace::Line, &mut s.inserted_space);
        autoformat(true);
        s.inserted_space = false;
        if s.did_backspace {
            may_autocomplete_before_cursor(s);
        }
    }
    Next::Continue
}

/// The scroll wheel, in `dir`.
fn key_mousescroll(dir: c_int) -> Next {
    ins_mousescroll(dir);
    Next::Continue
}

/// A key that runs arbitrary code: `<PasteStart>`, `<Event>`, `<Cmd>` or a
/// Lua mapping. Its effect is not in its keys, so it is diffed against the
/// state from before it.
fn key_opaque(s: &mut InsertState, key: SpecialKey) {
    let origin = atom_origin();
    match key {
        SpecialKey::PasteStart => paste_repeat(1),
        SpecialKey::Event => {
            state_handle_k_event(false);
            // If CTRL-G U was used, apply it to the next typed key.
            if DONT_SYNC_UNDO.get() == KeepUndo::Now {
                DONT_SYNC_UNDO.set(KeepUndo::Armed);
            }
        }
        SpecialKey::Command => {
            let _ = do_cmdline(None, Some(&mut LineSource::CmdKey), DoCmdOpts::NONE);
        }
        _ => {
            let _ = map_execute_lua(false, false);
        }
    }
    check_pum(s);

    let changed = origin.buf.is(Buf::current_or_none()) && atom_origin_changed(&origin);
    if Buf::current().undo().is_closed() || changed {
        // The key synced undo or changed this buffer: save the cursor line
        // before the next typed edit.
        INS_NEED_UNDO.set(true);
    }
    atom_ins_opaque_end(&origin);
}

/// The horizontal arrows: a character, or a word when `by_word` (the
/// shifted keys) or when Shift or Ctrl is held on the plain one.
fn key_sideways(right: bool, by_word: bool) -> Next {
    let by_word = by_word || MOD_MASK.get().has(ModMask::SHIFT | ModMask::CTRL);
    match (right, by_word) {
        (false, false) => ins_left(),
        (false, true) => ins_s_left(),
        (true, false) => ins_right(),
        (true, true) => ins_s_right(),
    }
    Next::Continue
}

/// The vertical arrows and the page keys: a line, or a page when `by_page`
/// (the shifted and page keys) or when Shift is held on the plain arrow.
/// With the popup menu up they walk it instead.
fn key_vertical(s: &mut InsertState, up: bool, by_page: bool) -> Next {
    if pum_visible() {
        insert_do_complete(s);
    } else if by_page || MOD_MASK.get().has(ModMask::SHIFT) {
        ins_page(up);
    } else {
        ins_updown(up, false);
    }
    Next::Continue
}

/// CTRL-K: a digraph, which produces a character to insert -- or nothing,
/// if it was cancelled -- unless CTRL-X CTRL-K completes with the
/// 'dictionary'.
fn key_ctrl_k(s: &mut InsertState) -> Next {
    if ctrl_x_mode_dictionary() {
        if compl_option_ok(true) {
            insert_do_complete(s);
        }
        return Next::Continue;
    }
    s.c = ins_digraph();
    if s.c.is_nul() {
        Next::Continue
    } else {
        Next::Normal
    }
}

/// `<Esc>` and CTRL-C: end input mode -- unless an abbreviation or a window
/// here wants them.
fn key_end_insert(s: &mut InsertState) -> Next {
    // An abbreviation ending in `<Esc>` is expanded instead.
    if s.c == Key::ESC && check_abbr(Key::ESC, true) {
        return Next::Continue;
    }
    if s.c == Key::CTRL_C && buf_is_cmdwin(current_buf()) {
        // Close the command-line window and put its line back on the
        // command line.
        cmdwin_do_action("cancel");
        return Next::Leave;
    }
    if s.c == Key::CTRL_C && in_prompt_buf() && invoke_prompt_interrupt() {
        if !in_prompt_buf() {
            // The buffer changed to a non-prompt one; leave Insert mode.
            return Next::Leave;
        }
        return Next::Continue;
    }
    Next::Leave
}

/// CTRL-A and CTRL-@: insert the previously inserted text, and for CTRL-@
/// leave the mode afterwards.
fn key_stuff_last_insert(s: &mut InsertState) -> Next {
    if stuff_inserted(Key::NUL, 1, s.c == Key::CTRL_A).is_err() && s.c != Key::CTRL_A {
        return Next::Leave;
    }
    s.inserted_space = false;
    Next::Continue
}

/// CTRL-D and CTRL-T: one 'shiftwidth' less or more indent -- unless CTRL-D
/// is the defined-identifier completion or CTRL-T the 'thesaurus' one.
fn key_shift(s: &mut InsertState) -> Next {
    // CTRL-X CTRL-D completes with the defined identifiers.
    if s.c == Key::CTRL_D && ctrl_x_mode_path_defines() {
        insert_do_complete(s);
        return Next::Continue;
    }
    if s.c == Key::CTRL_T && ctrl_x_mode_thesaurus() {
        if compl_option_ok(false) {
            insert_do_complete(s);
        }
        return Next::Continue;
    }
    ins_shift(s.c, s.lastc);
    autoformat(true);
    s.inserted_space = false;
    Next::Continue
}

/// TAB and Shift-TAB -- unless CTRL-X CTRL-D's sibling, the 'include' path
/// completion, is active.
///
/// `ins_tab` answering true means the TAB is to go in as an ordinary
/// character.
fn key_tab(s: &mut InsertState) -> Next {
    if ctrl_x_mode_path_patterns() {
        insert_do_complete(s);
        return Next::Continue;
    }
    s.inserted_space = false;
    if ins_tab() {
        return Next::Normal;
    }
    autoformat(true);
    Next::Continue
}

/// CR, NL and `<kEnter>`: open a line -- or, in the buffers where `<CR>` means
/// something else, do that instead.
fn key_eol(s: &mut InsertState) -> Next {
    // In a quickfix or location-list window, `<CR>` jumps to the entry.
    if buf_is_quickfix(current_buf()) && s.c == Key::CAR {
        if Win::current().w_llist_ref().is_none() {
            let _ = do_cmdline_cmd(c".cc");
        } else {
            let _ = do_cmdline_cmd(c".ll");
        }
        return Next::Continue;
    }
    // In the command-line window it runs the line under the cursor.
    if s.c == Key::CAR && buf_is_cmdwin(current_buf()) {
        cmdwin_do_action("confirm");
        return Next::Leave;
    }
    // In a prompt buffer it submits, unless Shift is held.
    if !MOD_MASK.get().has(ModMask::SHIFT) && in_prompt_buf() {
        prompt_invoke_callback();
        if !in_prompt_buf() {
            // The callback turned this into an ordinary buffer.
            return Next::Leave;
        }
        return Next::Continue;
    }

    if ins_eol(s.c).is_err() {
        return Next::Leave;
    }
    autoformat(false);
    s.inserted_space = false;
    Next::Continue
}

/// CTRL-N, CTRL-P and CTRL-L: complete -- unless 'complete' is empty and no
/// CTRL-X submode is running, in which case there is nothing to complete
/// with and the key is inserted.
fn key_complete(s: &mut InsertState) -> Next {
    if c_int::from(Buf::current().read().b_p_cpt.first_byte()) == 0
        && (ctrl_x_mode_normal() || ctrl_x_mode_whole_line())
        && !compl_status_local()
    {
        return Next::Normal;
    }
    insert_do_complete(s);
    Next::Continue
}

/// One backspace of `mode`, and everything the three backspace keys share
/// afterwards.
fn do_backspace(s: &mut InsertState, mode: Backspace) {
    s.did_backspace = ins_bs(s.c, mode, &mut s.inserted_space);
    autoformat(true);
    if s.did_backspace {
        may_autocomplete_before_cursor(s);
    }
}

/// Upstream's `MAY_TRIGGER_AUTOCOMPLETE`: after a deletion, start completing
/// again on whatever word character is now in front of the cursor.
///
/// Only while nothing else is typed ahead -- autocompletion must never make
/// a burst of keys slow.
fn may_autocomplete_before_cursor(s: &mut InsertState) {
    if !(ins_compl_has_autocomplete()
        && !char_avail()
        && Win::current().cursor().col() > ColNr::ZERO)
    {
        return;
    }
    // Upstream leaves its −1 in the key when there is no character.
    s.c = char_before_cursor().map_or(Key::from_raw(-1), Key::from_code);
    if printable(s.c) {
        start_autocomplete(s);
    }
}

/// Upstream's `check_pum:` -- the popup-menu tail of the keys that can run
/// *arbitrary code*.
///
/// `nvim_select_popupmenu_item()` may have been called while handling a
/// `K_EVENT`, `K_COMMAND` or `K_LUA`; going through `insert_do_complete`
/// here makes that equivalent to selecting the item with a typed key.
fn check_pum(s: &mut InsertState) {
    if PUM_WANT.get().active {
        if pum_visible() {
            // Null so that `ins_complete` updates the message.
            EDIT_SUBMODE_EXTRA.set(None);
            insert_do_complete(s);
            if PUM_WANT.get().finish {
                // Accept the item and stop completing.
                ins_compl_prep(Key::CTRL_Y);
            }
        }
        pum_ext_want_done();
    }
}

/// Upstream's `normalchar:` -- insert the key as an ordinary character.
///
/// Three things happen before the insert.  `InsertCharPre` may replace the
/// character with a whole *string*, which then goes in a character at a time
/// and leaves nothing for the rest of the function.  'smartindent' gets a
/// look at it.  And a non-word character may complete an abbreviation, in
/// which case it is *not* inserted here -- `check_abbr` has stuffed the
/// expansion and the character back into the typeahead.
fn insert_normal_char(s: &mut InsertState) {
    if !p_paste() {
        if let Some(text) = do_insert_char_pre(s.c) {
            if !text.is_empty() && stop_arrow().is_ok() {
                // Insert the new value of v:char literally.
                let mut at = 0;
                while at < text.len() {
                    let c = char_at(&text[at..]);
                    s.c = Key::from_code(c);
                    if s.c == Key::CAR || s.c == Key::NL {
                        let _ = ins_eol(s.c);
                    } else {
                        ins_char(c);
                    }
                    at += c_cluster_len(&text[at..]);
                }
                redo_append_lit(&text);
            }
            s.c = Key::NUL;
        }
        // The new value is already in, or was an empty string.
        if s.c.is_nul() {
            return;
        }
    }

    ins_try_si(s.c.raw());

    if s.c.is(' ') {
        s.inserted_space = true;
        if inindent(0) {
            CAN_CINDENT.set(false);
        }
        if INS_START_BLANK_VCOL.get() == ColNr::MAX
            && Win::current().cursor().lnum() == INS_START.get().lnum
        {
            INS_START_BLANK_VCOL.set(get_nolist_virtcol());
        }
    }

    // Insert the character, checking for an abbreviation on a special
    // one.  `CTRL-]` expands an abbreviation without being inserted
    // itself.  A character above 0x100 needs no CTRL-V in front of it.
    let code = s.c.codepoint();
    if code.is_some_and(vim_iswordc)
        || (!check_abbr(s.c, code.is_some_and(|c| c.get() >= 0x100)) && s.c != Key::CTRL_RSB)
    {
        insert_special(s.c, false, false);
        REVINS_LEGAL.set(REVINS_LEGAL.get() + 1);
        REVINS_CHARS.set(REVINS_CHARS.get() + 1);
    }

    autoformat(true);

    // The cursor line must never be in a closed fold after an insert.
    fold_open_cursor();

    // Autocompletion, on the character just inserted.
    if ins_compl_has_autocomplete() && !char_avail() && printable(s.c) {
        start_autocomplete(s);
    }
}

/// Show the text as it now stands, then start completing on it -- or,
/// with `'autocompletedelay'`, arm the delay and let the main loop fire the
/// Insert-mode autocommands: the menu comes on `K_COMPLETE_DELAY`.
#[inline(always)]
fn start_autocomplete(s: &mut InsertState) {
    // Multicursor: replay the pending keys, completion having refused
    // `edit()`.
    mc_ins_cascade();
    redraw_later(Win::current(), UPD_VALID);
    let _ = update_screen();
    ui_flush();
    ins_compl_enable_autocomplete();
    ins_compl_arm_autostart();
    if !ins_compl_arm_autocomplete_delay() {
        insert_do_complete(s);
    }
}

/// `K_COMPLETE_DELAY`: `'autocompletedelay'` expired, so start completing
/// on the character before the cursor, as a zero delay would have.
fn key_complete_delay(s: &mut InsertState) {
    // If CTRL-G U was used, apply it to the next typed key.
    if DONT_SYNC_UNDO.get() == KeepUndo::Now {
        DONT_SYNC_UNDO.set(KeepUndo::Armed);
    }
    ins_compl_clear_autocomplete_delay();
    if !ins_compl_has_autocomplete() || char_avail() || Win::current().cursor().col() == ColNr::ZERO
    {
        return;
    }
    s.c = char_before_cursor().map_or(Key::from_raw(-1), Key::from_code);
    if !printable(s.c) {
        return;
    }
    // The completion may have been cleared while waiting, so enable
    // autocompletion again, to match a zero delay.
    ins_compl_enable_autocomplete();
    ins_compl_arm_autostart();
    insert_do_complete(s);
}

/// Re-format the paragraph the cursor is in, if 'formatoptions' asks for it.
/// `prev_line` also looks at the line before the cursor's.
#[inline(always)]
fn autoformat(prev_line: bool) {
    auto_format(false, prev_line)
}

/// Is the current buffer a prompt buffer?
#[inline(always)]
fn in_prompt_buf() -> bool {
    buf_is_prompt(current_buf())
}

/// Did `c` end an abbreviation?  If so it has been stuffed back along with
/// the expansion, and the key must not be inserted here.  `literal` says it
/// goes back without a CTRL-V in front.
#[inline(always)]
fn check_abbr(c: Key, literal: bool) -> bool {
    echeck_abbr(c, literal)
}

/// Is 'complete' set to something this completion mode can use?
#[inline(always)]
fn compl_option_ok(cpt_only: bool) -> bool {
    check_compl_option(cpt_only)
}

/// Is `c` a character that can be shown on the screen?
#[inline(always)]
fn printable(c: Key) -> bool {
    c.codepoint().is_some_and(vim_isprintc)
}
