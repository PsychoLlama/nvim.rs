//! The editing keys.
//!
//! [`command_line_handle_key`] is the big switch over every key that is not
//! handled earlier: the cursor motions, the erase keys, the register and
//! digraph insertions, history, and the keys that end the line.  The arms
//! long enough to need it have a helper of their own next to it.

#![forbid(unsafe_code)]

use super::*;
use crate::cmdexpand::defs::ExpandContext;
use crate::cmdexpand::{Expanded, WildMode, WildOpts};
use crate::guard::Keys;
use crate::keycodes::{ModMask, SpecialKey};
use crate::mbyte::MB_MAXCHAR;
use crate::message::msg_put_ascii;
use crate::mouse::{MSCR_DOWN, MSCR_LEFT, MSCR_RIGHT, MSCR_UP, cmdline_mousescroll};
use crate::narrow::len_as_int;
use crate::state::Step;
use crate::types::KeyKind;
use crate::winlayer::Buf;

/// Where the character before byte `at` of `line` starts: C's
/// `mb_prevptr`, which stays put at the start of the line.
fn prev_char(line: &[u8], at: usize) -> usize {
    if at == 0 {
        0
    } else {
        at - 1 - head_off(line, at - 1)
    }
}

/// Handle the erase keys: backspace, delete and CTRL-W.
///
/// Answers [`KeyOutcome::GotoNormalMode`] when erasing emptied a bare `:`
/// line, which leaves the command line altogether.
pub(crate) fn command_line_erase_chars(s: &mut CommandLineState) -> KeyOutcome {
    let cc = Cc::current();
    if s.c == SpecialKey::Kdel {
        s.c = Key::from(SpecialKey::Del);
    }

    // Deleting the current character is the same as a backspace on the
    // next character, except at the end of the line.
    if s.c == SpecialKey::Del && cc.cmdpos() != cc.len() {
        cc.set_cmdpos(cc.cmdpos() + 1);
    }
    if s.c == SpecialKey::Del {
        // C's `mb_off_next`: forward to the start of the next character
        // when the cursor is inside one.
        let line = cc.bytes();
        let at = usize::try_from(cc.cmdpos()).unwrap_or(0).min(line.len());
        let back = head_off(&line, at);
        let fwd = if back == 0 {
            0
        } else {
            c_cluster_len(&line[at - back..]) - back
        };
        cc.set_cmdpos(cc.cmdpos() + len_as_int(fwd));
    }

    if cc.cmdpos() > 0 {
        let j = cc.cmdpos();
        let line = cc.bytes();
        let mut p = prev_char(&line, usize::try_from(j).unwrap_or(0).min(line.len()));

        if s.c == Key::CTRL_W {
            while p > 0 && ascii_isspace(::core::ffi::c_int::from(line[p])) {
                p = prev_char(&line, p);
            }
            let class = class_in(&line[p..], Buf::current());
            while p > 0 && class_in(&line[p..], Buf::current()) == class {
                p = prev_char(&line, p);
            }
            if class_in(&line[p..], Buf::current()) != class {
                p += c_cluster_len(&line[p..]);
            }
        }

        cc.set_cmdpos(len_as_int(p));
        // Take the deleted bytes out; the tail and its terminator move down.
        let pos = cc.cmdpos();
        cc.with_mut(|line| line.cmdbuff.splice(pos, j, &[]));
        if cc.is_empty() {
            s.is_state.search_start = s.is_state.save_cursor;
            // Save the view settings, so that the screen won't be
            // restored at the wrong position.
            s.is_state.old_viewstate = s.is_state.init_viewstate.clone();
        }
        redrawcmd();
    } else if cc.is_empty()
        && s.c != Key::CTRL_W
        && cc.with(|line| line.cmdprompt.is_none())
        && s.indent == 0
    {
        // In debug mode it doesn't make sense to return.
        if cc.cmdfirstc() == b'>' {
            return KeyOutcome::NotChanged;
        }

        dealloc_cmdbuff(); // no command line to return

        if !CMD_SILENT.get() && !ui_has(UI_CMDLINE) {
            MSG_COL.set(0);
            msg_put_ascii(b' '); // delete ':'
        }
        s.is_state.search_start = s.is_state.save_cursor;
        REDRAW_CMDLINE.set(true);
        return KeyOutcome::GotoNormalMode;
    }
    KeyOutcome::Changed
}

/// Handle CTRL-^: toggle the use of the language `:lmap` mappings and/or the
/// Input Method.
pub(crate) fn command_line_toggle_langmap(s: &CommandLineState) {
    let b_im = s
        .b_im
        .filter(|&(_, id)| buf_valid(id))
        .and_then(|(which, id)| id.get().map(|buffer| (which, buffer)));
    if map_to_exists_mode(b"", MODE_LANGMAP, false) {
        // ":lmap" mappings exist; toggle the use of mappings.
        STATE.set(STATE.get() ^ MODE_LANGMAP);
        if let Some((which, buffer)) = b_im {
            let value = if STATE.get() & MODE_LANGMAP != 0 {
                B_IMODE_LMAP
            } else {
                B_IMODE_NONE
            };
            set_im_value(buffer, which, value);
        }
    }

    if let Some((which, buffer)) = b_im {
        // C compared `b_im_ptr` with `&CURBUF->b_p_iminsert`: the global
        // follows `'iminsert'` only when the option is the current buffer's.
        if which == ImOption::Insert && buffer == Buf::current() {
            set_iminsert_global(Buf::current());
        } else {
            set_imsearch_global(Buf::current());
        }
    }
    ui_cursor_shape(); // may show a different cursor shape
    // Show/unshow the value of 'keymap' in status lines later.
    status_redraw_curbuf();
}

/// Handle CTRL-R: insert the contents of a numbered or named register.
pub(crate) fn command_line_insert_reg(s: &mut CommandLineState) -> KeyOutcome {
    let cc = Cc::current();
    let save_new_cmdpos = NEW_CMDPOS.get();

    putcmdline(b'"'.cast_signed(), true);
    let raw_key = Keys::unmapped_with_codes();
    s.c = plain_vgetc(); // CTRL-R <char>
    let mut i = s.c;
    if i == Key::CTRL_O {
        i = Key::CTRL_R; // CTRL-R CTRL-O == CTRL-R CTRL-R
    }
    if i == Key::CTRL_R {
        s.c = plain_vgetc(); // CTRL-R CTRL-R <char>
    }
    drop(raw_key);

    // Insert the result of an expression.
    NEW_CMDPOS.set(-1);
    if s.c.is('=') {
        if cc.cmdfirstc() == b'='  // can't do this recursively
            || CMDLINE_STAR.get() > 0
        // or when typing a password
        {
            beep_flush();
            s.c = Key::ESC;
        } else {
            s.c = if get_expr_register() {
                Key::ascii(b'=')
            } else {
                Key::NUL
            };
        }
    }

    let mut literally = false;
    if s.c != Key::ESC {
        // ESC cancels inserting the register.
        // A key that is not a byte names no register, and pastes nothing.
        let regname = register_name(s.c);
        literally = i == Key::CTRL_R || regname.is_some_and(is_literal_register);
        if let Some(regname) = regname {
            cmdline_paste(regname, literally, false);
        }

        // When there was a serious error, abort getting the command line.
        if aborting() {
            // Will drop the command line after putting it in the history.
            s.gotesc = true;
            return KeyOutcome::GotoNormalMode;
        }
        KEY_TYPED.set(false); // don't do 'wildchar' completion
        if NEW_CMDPOS.get() >= 0 {
            // set_cmdline_pos() was used.
            cc.set_cmdpos(cc.len().min(NEW_CMDPOS.get()));
        }
    }
    NEW_CMDPOS.set(save_new_cmdpos);

    cc.set_special_char(0); // remove the double quote
    redrawcmd();

    // With "literally" the command line has already changed; otherwise the
    // text has been stuffed but the command line has not changed yet.
    if literally {
        KeyOutcome::Changed
    } else {
        KeyOutcome::NotChanged
    }
}

/// Handle a left or right mouse click: put the cursor where it landed.
pub(crate) fn command_line_left_right_mouse(s: &mut CommandLineState) {
    let cc = Cc::current();
    s.ignore_drag_release = s.c == SpecialKey::Leftrelease || s.c == SpecialKey::Rightrelease;

    cc.set_cmdspos(cmd_startcol());
    cc.set_cmdpos(0);
    while cc.cmdpos() < cc.len() {
        let cells = cmdline_charsize(cc.cmdpos());
        if MOUSE_ROW.get() <= CMDLINE_ROW.get() + cc.cmdspos() / COLUMNS.get()
            && MOUSE_COL.get() < cc.cmdspos() % COLUMNS.get() + cells
        {
            break;
        }

        // Count ">" for a double-wide character that doesn't fit.
        cc.set_cmdspos(correct_screencol(cc.cmdpos(), cells, cc.cmdspos()));
        cc.set_cmdpos(cc.cmdpos() + cluster_len_at(cc, cc.cmdpos()) - 1);
        cc.set_cmdspos(cc.cmdspos() + cells);
        cc.set_cmdpos(cc.cmdpos() + 1);
    }
}

/// The big switch over a typed command-line character.
///
/// `Some(rc)` is [`command_line_handle_key`]'s answer.  `None` stands for the
/// C's `break` out of that switch: the key was not handled specially — or its
/// handler asked for it to be treated as ordinary text — and falls through to
/// the abbreviation check and then to inserting it into the line.
///
/// The match is the table; an arm longer than a line has a `key_*` handler
/// below it, each answering the same `Option<Step>`.
fn command_line_dispatch_key(s: &mut CommandLineState) -> Option<Step> {
    match s.c.kind() {
        KeyKind::Special(SpecialKey::Bs | SpecialKey::Del | SpecialKey::Kdel)
        | KeyKind::Char(Key::CTRL_H | Key::CTRL_W) => {
            let outcome = command_line_erase_chars(s);
            Some(step_after(s, outcome))
        }
        KeyKind::Special(SpecialKey::Ins | SpecialKey::Kins) => Some(key_toggle_overstrike(s)),
        KeyKind::Char(Key::CTRL_HAT) => {
            command_line_toggle_langmap(s);
            Some(command_line_not_changed(s))
        }
        KeyKind::Char(Key::CTRL_U) => Some(key_delete_to_start(s)),
        // Reached if 'wildchar' is not ESC, or when ESC was typed twice.
        KeyKind::Char(Key::ESC | Key::CTRL_C) => Some(key_escape(s)),
        KeyKind::Char(Key::CTRL_R) => {
            let outcome = command_line_insert_reg(s);
            Some(step_after(s, outcome))
        }
        KeyKind::Char(Key::CTRL_D) => key_list_matches(),
        KeyKind::Special(SpecialKey::Right | SpecialKey::SRight | SpecialKey::CRight) => {
            Some(key_cursor_right(s))
        }
        KeyKind::Special(SpecialKey::Left | SpecialKey::SLeft | SpecialKey::CLeft) => {
            Some(key_cursor_left(s))
        }
        // Ignore a mouse event or an open_cmdwin() result, and the middle
        // button's drag and release.
        KeyKind::Special(
            SpecialKey::Ignore | SpecialKey::Middledrag | SpecialKey::Middlerelease,
        ) => Some(command_line_not_changed(s)),
        KeyKind::Special(SpecialKey::Middlemouse) => Some(key_paste_clipboard(s)),
        // Three C arms with a FALLTHROUGH between each pair: the
        // drag/release group falls into K_LEFTMOUSE, which falls into
        // K_RIGHTMOUSE.
        KeyKind::Special(
            SpecialKey::Leftdrag
            | SpecialKey::Leftrelease
            | SpecialKey::Rightdrag
            | SpecialKey::Rightrelease
            | SpecialKey::Leftmouse
            | SpecialKey::Rightmouse,
        ) => Some(key_click(s)),
        // Mouse scroll wheel: scroll the completion info popup when the
        // mouse is on top of it, otherwise ignored here.
        KeyKind::Special(
            wheel @ (SpecialKey::Mousedown
            | SpecialKey::Mouseup
            | SpecialKey::Mouseleft
            | SpecialKey::Mouseright),
        ) => {
            if cmdline_pum_active() {
                cmdline_mousescroll(match wheel {
                    SpecialKey::Mousedown => MSCR_DOWN,
                    SpecialKey::Mouseup => MSCR_UP,
                    SpecialKey::Mouseleft => MSCR_LEFT,
                    _ => MSCR_RIGHT,
                });
            }
            Some(command_line_not_changed(s))
        }
        // The alternate buttons are ignored here, as is the end of a
        // Select-mode mapping.
        KeyKind::Special(
            SpecialKey::X1mouse
            | SpecialKey::X1drag
            | SpecialKey::X1release
            | SpecialKey::X2mouse
            | SpecialKey::X2drag
            | SpecialKey::X2release
            | SpecialKey::Mousemove
            | SpecialKey::Select,
        ) => Some(command_line_not_changed(s)),
        // Beginning of the command line.
        KeyKind::Special(
            SpecialKey::Home | SpecialKey::Khome | SpecialKey::SHome | SpecialKey::CHome,
        )
        | KeyKind::Char(Key::CTRL_B) => {
            let cc = Cc::current();
            cc.set_cmdpos(0);
            cc.set_cmdspos(cmd_startcol());
            Some(command_line_not_changed(s))
        }
        // End of the command line.
        KeyKind::Special(
            SpecialKey::End | SpecialKey::Kend | SpecialKey::SEnd | SpecialKey::CEnd,
        )
        | KeyKind::Char(Key::CTRL_E) => {
            let cc = Cc::current();
            cc.set_cmdpos(cc.len());
            cc.set_cmdspos(cmd_screencol(cc.cmdpos()));
            Some(command_line_not_changed(s))
        }
        KeyKind::Char(Key::CTRL_A) => key_complete_all(s),
        KeyKind::Char(Key::CTRL_L) => key_complete_longest(s),
        // Ctrl_N/Ctrl_P are the next/previous match while completing, and
        // FALL THROUGH into the history keys otherwise.
        KeyKind::Special(
            SpecialKey::Up
            | SpecialKey::Down
            | SpecialKey::SUp
            | SpecialKey::SDown
            | SpecialKey::Pageup
            | SpecialKey::Kpageup
            | SpecialKey::Pagedown
            | SpecialKey::Kpagedown,
        )
        | KeyKind::Char(Key::CTRL_N | Key::CTRL_P) => key_match_or_history(s),
        // Next (CTRL-G) or previous (CTRL-T) 'incsearch' match.
        KeyKind::Char(Key::CTRL_G | Key::CTRL_T) => {
            let next = s.c == Key::CTRL_G;
            if may_do_command_line_next_incsearch(s.firstc, s.count, &mut s.is_state, next).is_err()
            {
                return Some(command_line_not_changed(s));
            }
            None
        }
        KeyKind::Char(Key::CTRL_V | Key::CTRL_Q) => {
            key_read_literal(s);
            None
        }
        KeyKind::Char(Key::CTRL_K) => key_read_digraph(s),
        // CTRL-_: switch language mode.
        KeyKind::Char(Key::CTRL_UNDERSCORE) => {
            if !p_ari() {
                return None;
            }
            Some(command_line_not_changed(s))
        }
        _ => key_other(s),
    }
}

/// The step a handler's [`KeyOutcome`] leads to.
fn step_after(s: &mut CommandLineState, outcome: KeyOutcome) -> Step {
    match outcome {
        KeyOutcome::NotChanged => command_line_not_changed(s),
        KeyOutcome::GotoNormalMode => Step::Leave, // back to cmd mode
        KeyOutcome::Changed => command_line_changed(s),
    }
}

/// `<Insert>`: toggle between inserting and overstriking.
fn key_toggle_overstrike(s: &mut CommandLineState) -> Step {
    let cc = Cc::current();
    cc.set_overstrike(!cc.overstrike());
    ui_cursor_shape(); // may show a different cursor shape
    may_trigger_modechanged();
    status_redraw_curbuf();
    redraw_statuslines();
    command_line_not_changed(s)
}

/// CTRL-U: delete all characters left of the cursor.
fn key_delete_to_start(s: &mut CommandLineState) -> Step {
    let cc = Cc::current();
    // Shift the tail down over everything left of the cursor; `set_len`
    // writes the terminator, so it comes after the move.
    let j = cc.cmdpos();
    cc.with_mut(|line| line.cmdbuff.splice(0, j, &[]));
    cc.set_cmdpos(0);
    if cc.is_empty() {
        s.is_state.search_start = s.is_state.save_cursor;
    }
    redrawcmd();
    command_line_changed(s)
}

/// `<Esc>` or CTRL-C: abandon the command line.
fn key_escape(s: &mut CommandLineState) -> Step {
    // When the highlight callback is active <C-c> should interrupt only it.
    if GETLN_INTERRUPTED_HIGHLIGHT.get() && s.c == Key::CTRL_C {
        GETLN_INTERRUPTED_HIGHLIGHT.set(false);
        return command_line_not_changed(s);
    }

    // Will drop the command line after putting it in the history.
    s.gotesc = true;
    Step::Leave // back to cmd mode
}

/// CTRL-D: list the completion matches, or insert a plain ^D when there are
/// none to list.
fn key_list_matches() -> Option<Step> {
    if show_matches(false, true, wim_has(0, OPT_WIM_FLAG_NOSELECT)) == Expanded::Nothing {
        return None; // use ^D as a normal character instead
    }
    redrawcmd();
    Some(Step::Go) // don't do incremental search now
}

/// Whether a cursor key moves by word: its shifted or controlled form, or
/// the plain key with Shift or Ctrl held.
fn moves_by_word(c: Key, shifted: SpecialKey, controlled: SpecialKey) -> bool {
    c == shifted || c == controlled || MOD_MASK.get().has(ModMask::SHIFT | ModMask::CTRL)
}

/// `<Right>` and its word forms: move the cursor right.
fn key_cursor_right(s: &mut CommandLineState) -> Step {
    let cc = Cc::current();
    let by_word = moves_by_word(s.c, SpecialKey::SRight, SpecialKey::CRight);
    while cc.cmdpos() < cc.len() {
        let cells = cmdline_charsize(cc.cmdpos());
        if KEY_TYPED.get() && cc.cmdspos() + cells >= COLUMNS.get() * ROWS.get() {
            break;
        }
        cc.set_cmdspos(cc.cmdspos() + cells);
        cc.set_cmdpos(cc.cmdpos() + cluster_len_at(cc, cc.cmdpos()));
        if !(by_word
            && cc.with(|line| {
                line.cmdbuff
                    .raw_byte_at(usize::try_from(line.cmdpos).unwrap_or(0))
            }) != b' ')
        {
            break;
        }
    }
    cc.set_cmdspos(cmd_screencol(cc.cmdpos()));
    command_line_not_changed(s)
}

/// `<Left>` and its word forms: move the cursor left.
fn key_cursor_left(s: &mut CommandLineState) -> Step {
    let cc = Cc::current();
    if cc.cmdpos() == 0 {
        return command_line_not_changed(s);
    }
    let by_word = moves_by_word(s.c, SpecialKey::SLeft, SpecialKey::CLeft);
    loop {
        cc.set_cmdpos(cc.cmdpos() - 1);
        // Move to the first byte of a possibly multibyte char.
        let back =
            cc.with(|line| head_off(line.bytes(), usize::try_from(line.cmdpos).unwrap_or(0)));
        cc.set_cmdpos(cc.cmdpos() - len_as_int(back));
        cc.set_cmdspos(cc.cmdspos() - cmdline_charsize(cc.cmdpos()));
        if !(cc.cmdpos() > 0 && by_word && cc.byte_at(cc.cmdpos() - 1) != b' ') {
            break;
        }
    }

    cc.set_cmdspos(cmd_screencol(cc.cmdpos()));
    if cc.special_char() != 0 {
        putcmdline(cc.special_char(), cc.special_shift());
    }
    command_line_not_changed(s)
}

/// The middle button: paste the clipboard (or the unnamed register when
/// there is no clipboard provider).
fn key_paste_clipboard(s: &mut CommandLineState) -> Step {
    let register = if eval_has_provider(c"clipboard") {
        RegName::STAR
    } else {
        RegName::UNNAMED
    };
    cmdline_paste(register, true, true);
    redrawcmd();
    command_line_changed(s)
}

/// A left or right click, drag or release.
fn key_click(s: &mut CommandLineState) -> Step {
    let cc = Cc::current();
    // Ignore drag and release events when the button-down wasn't seen
    // before.
    if s.c != SpecialKey::Leftmouse && s.c != SpecialKey::Rightmouse && s.ignore_drag_release {
        return command_line_not_changed(s);
    }
    // Return on a left click above a number prompt.
    if s.c != SpecialKey::Rightmouse && cc.mouse_prompt() && MOUSE_ROW.get() < CMDLINE_ROW.get() {
        cc.set_mouse_used(true);
        return Step::Leave;
    }
    command_line_left_right_mouse(s);
    command_line_not_changed(s)
}

/// CTRL-A: insert all the completion matches.
fn key_complete_all(s: &mut CommandLineState) -> Option<Step> {
    if cmdline_pum_active() {
        // As Ctrl-A completes all the matches, close the popup menu if there
        // is one.
        cmdline_pum_cleanup(Cc::current());
    }
    if !s.next_wild(WildMode::All, WildOpts::NONE) {
        return None;
    }
    completion_mut(|xpc| xpc.context = ExpandContext::Nothing);
    s.did_wild_list = false;
    Some(command_line_changed(s))
}

/// CTRL-L: add a character from the 'incsearch' match, or complete the
/// longest common part.
fn key_complete_longest(s: &mut CommandLineState) -> Option<Step> {
    if may_add_char_to_search(s.firstc, &mut s.c, &mut s.is_state).is_ok() {
        return Some(command_line_not_changed(s));
    }
    if !s.next_wild(WildMode::Longest, WildOpts::NONE) {
        return None;
    }
    Some(command_line_changed(s))
}

/// The up/down/page keys and CTRL-N/CTRL-P: the next or previous completion
/// match when completing, the popup menu's page when it is showing, and the
/// history otherwise.
fn key_match_or_history(s: &mut CommandLineState) -> Option<Step> {
    if (s.c == Key::CTRL_N || s.c == Key::CTRL_P) && match_count() > 0 {
        let wild_type = if s.c == Key::CTRL_P {
            WildMode::Prev
        } else {
            WildMode::Next
        };
        if !s.next_wild(wild_type, WildOpts::NONE) {
            return None;
        }
        return Some(command_line_changed(s));
    }

    let page_down = s.c == SpecialKey::Pagedown || s.c == SpecialKey::Kpagedown;
    let page_up = s.c == SpecialKey::Pageup || s.c == SpecialKey::Kpageup;
    if cmdline_pum_active() && (page_up || page_down) {
        // If the popup menu is displayed, PageUp and PageDown scroll the
        // menu.
        let wild_type = if page_down {
            WildMode::PageDown
        } else {
            WildMode::PageUp
        };
        if !s.next_wild(wild_type, WildOpts::NONE) {
            return None;
        }
        return Some(command_line_changed(s));
    }

    Some(match command_line_browse_history(s) {
        KeyOutcome::Changed => {
            s.did_hist_navigate = true;
            command_line_changed(s)
        }
        KeyOutcome::GotoNormalMode => Step::Leave,
        KeyOutcome::NotChanged => command_line_not_changed(s),
    })
}

/// CTRL-V or CTRL-Q: read the next key literally into `s.c`, to be inserted
/// as ordinary text.
fn key_read_literal(s: &mut CommandLineState) {
    let cc = Cc::current();
    s.ignore_drag_release = true;
    putcmdline(b'^'.cast_signed(), true);

    // Get the next (two) characters. Do not include the modifiers in the
    // key, for CTRL-SHIFT-V.
    s.c = get_literal(MOD_MASK.get().has(ModMask::SHIFT));

    s.do_abbr = false; // don't do abbreviation now
    cc.set_special_char(0);
    // May need to remove the ^ when a composing char was typed.
    if s.c.codepoint().is_some_and(utf_iscomposing_first) && !CMD_SILENT.get() {
        if ui_has(UI_CMDLINE) {
            // TODO(bfredl): why not make unputcmdline also work with true?
            unputcmdline();
        } else {
            draw_cmdline(cc.cmdpos(), cc.len() - cc.cmdpos());
            msg_put_ascii(b' ');
            cursorcmd();
        }
    }
}

/// CTRL-K: read a digraph into `s.c`, to be inserted as ordinary text.
fn key_read_digraph(s: &mut CommandLineState) -> Option<Step> {
    s.ignore_drag_release = true;
    putcmdline(b'?'.cast_signed(), true);
    s.c = get_digraph(true);
    Cc::current().set_special_char(0);

    if !s.c.is_nul() {
        return None;
    }
    redrawcmd();
    Some(command_line_not_changed(s))
}

/// Any other key: a `q` that answers a number prompt, or ordinary text.
fn key_other(s: &CommandLineState) -> Option<Step> {
    let cc = Cc::current();
    let c = s.c;
    // Number prompts use the mouse and return on a 'q' press; otherwise 'q'
    // FALLS THROUGH to the default arm.
    if c.is('q') && cc.mouse_prompt() {
        cc.with_mut(|line| line.cmdbuff.set_byte(0, 0));
        return Some(Step::Leave);
    }
    // A normal character with no special meaning. Just set mod_mask to 0x0,
    // so that typing Shift-Space in the GUI doesn't enter the string
    // <S-Space>. This should only happen after ^V.
    if !c.is_special() {
        MOD_MASK.set(ModMask::NONE);
    }
    None
}

pub(crate) fn command_line_handle_key(s: &mut CommandLineState) -> Step {
    let cc = Cc::current();
    // For a one-key prompt, avoid putting ESC and Ctrl-C onto the cmdline.
    // For all other keys, just put it onto the cmdline and exit — which is
    // the C's `goto end`.
    if !(cc.one_key() && s.c != Key::ESC && s.c != Key::CTRL_C) {
        if let Some(rc) = command_line_dispatch_key(s) {
            return rc;
        }

        // We come here if we have a normal character.
        if s.do_abbr
            && !s.c.codepoint().is_some_and(vim_iswordc)
            // A character above 0x100 needs no CTRL-V in front of it.
            && (ccheck_abbr(s.c, s.c.is_char() && s.c.as_byte().is_none())
                || s.c == Key::CTRL_RSB)
        {
            return command_line_changed(s);
        }
    }

    // C's `end:` — put the character in the command line.
    match s.c.codepoint().filter(|_| MOD_MASK.get().is_empty()) {
        None => {
            let name = key_notation(s.c, MOD_MASK.get());
            put_on_cmdline(name.as_bytes(), true);
        }
        Some(c) => {
            // One character, its own buffer, without its composing characters.
            let mut ch = [0u8; MB_MAXCHAR];
            let j = encode_char(c, &mut ch);
            put_on_cmdline(&ch[..j], true);
        }
    }
    if Cc::current().one_key() {
        Step::Leave
    } else {
        command_line_changed(s)
    }
}

/// The length of the character cluster at byte `i` of the command line: C's
/// `utfc_ptr2len(cmdbuff + i)`, 0 at the end.
pub(crate) fn cluster_len_at(cc: Cc, i: ::core::ffi::c_int) -> ::core::ffi::c_int {
    cc.with(|line| {
        let line = line.bytes();
        let at = usize::try_from(i).unwrap_or(0).min(line.len());
        let rest = &line[at..];
        // An ASCII character with no composing character after it: what
        // nearly every key typed on the command line is.
        match rest {
            [] => 0,
            [first, next, ..] if (1..0x80).contains(first) && *next < 0x80 => 1,
            [first] if (1..0x80).contains(first) => 1,
            _ => len_as_int(c_cluster_len(rest)),
        }
    })
}
