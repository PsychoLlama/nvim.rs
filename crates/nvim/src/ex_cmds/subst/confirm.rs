//! The `c` flag: ask before each substitution.
//!
//! The match is highlighted in the buffer -- which means temporarily putting the *partly substituted* line back, since the earlier
//! substitutions on this line have not reached the buffer yet, and then
//! putting the original back before returning.
//!
//! Original: `src/nvim/ex_cmds.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use super::SUB_FLAGS;
use super::exec::Sub;
use crate::dialog::prompt_for_key;
use crate::drawscreen::{UPD_SOME_VALID, redraw_later, show_cursor_info_later, update_screen};
use crate::ex_getln::gotocmdline;
use crate::guard::{Allow, Suppress};
use crate::highlight_group::HLF_R;
use crate::memline::{Lines, ml_replace_buf_text};
use crate::memory::XString;
use crate::message::IOSIZE;
use crate::message::state::{MSG_DIDOUT, NEED_WAIT_RETURN};
use crate::mouse::setmouse;
use crate::r#move::{
    do_check_cursorbind, scrolldown_clamp, scrollup_clamp, update_topline, validate_cursor,
};
use crate::narrow::len_as_int;
use crate::option::cpo_has;
use crate::option::defs::CpoFlag;
use crate::option::vars::{P_LZ, p_lz};
use crate::os::cshim::gettext;
use crate::search::state::{SEARCH_HL_MATCH, SEARCH_MATCH_ENDCOL, SEARCH_MATCH_LINES};
use crate::state::mode::STATE;
use crate::types::ColNr;
use crate::types::Key;
use crate::winlayer::{Buf, Win};
use core::ffi::c_int;

/// What the prompt decided for this match.
#[derive(Debug)]
pub(super) enum Confirm {
    /// Replace it -- `y`, and also `a` and `l`, which change the flags first.
    Replace,
    /// Leave it: `n`.
    Skip,
    /// Stop the whole substitute: `q`, `<Esc>` or `CTRL-C`.
    Quit,
}

/// Does 'cpoptions' contain `u`?  Then undo is not synced while asking.
///
/// Re-read after the prompt, as upstream does: the user can change the option
/// from the command line the prompt runs.
fn cpo_no_undo_sync() -> bool {
    cpo_has(CpoFlag::UNDO)
}

// The answers the confirm prompt takes, beside CTRL-E/CTRL-Y (scroll), ESC
// and CTRL-C (quit).
const REPLACE_THIS: Key = Key::ascii(b'y');
const SKIP_THIS: Key = Key::ascii(b'n');
const REPLACE_REST: Key = Key::ascii(b'a');
const STOP: Key = Key::ascii(b'q');
const REPLACE_AND_STOP: Key = Key::ascii(b'l');

/// The screen prompt: highlight the match, ask, then put everything back.
fn prompt_visual(st: &Sub) -> Key {
    let mut orig_line: Option<Vec<u8>> = None;
    let mut len_change = 0 as c_int;
    let save_p_lz = p_lz();
    let save_p_fen = Win::current().wo_fen();
    Win::current().set_wo_fen(0);

    // Invert the matched string; the inversion is removed afterwards.
    let redraw = Allow::redraw();
    // Avoid calling update_screen() in vgetorpeek().
    P_LZ.set(false);

    if st.new_line.is_some() {
        // There already was a substitution and we would like to show it, but
        // we cannot really update the line -- that would change what matches.
        // Replace it temporarily and change it back afterwards.
        let saved = Lines::current().line(st.lnum).to_vec();
        // The line as it would look: what has been rebuilt so far, and the
        // rest of the old text after it.
        let mut shown = st.new_line().bytes().to_vec();
        shown.extend_from_slice(&st.old_line().bytes()[st.copied..]);
        // Position the cursor relative to the end of the line: the
        // previous substitute may have inserted or deleted characters
        // before it.
        len_change = len_as_int(shown.len()) - len_as_int(saved.len());
        Win::current()
            .cursor()
            .set_col(Win::current().cursor().col() + len_change);
        let _ = ml_replace_buf_text(Buf::current(), st.lnum, &shown);
        orig_line = Some(saved);
    }

    SEARCH_MATCH_LINES.set(st.regmatch.endpos[0].lnum - st.regmatch.startpos[0].lnum);
    SEARCH_MATCH_ENDCOL.set(st.regmatch.endpos[0].col + len_change);
    if SEARCH_MATCH_LINES.get() == 0 && SEARCH_MATCH_ENDCOL.get() == ColNr::ZERO {
        // Highlight at least one character for /^/.
        SEARCH_MATCH_ENDCOL.set(ColNr::new(1));
    }
    SEARCH_HL_MATCH.set(true);

    update_topline(Win::current());
    validate_cursor(Win::current());
    redraw_later(Win::current(), UPD_SOME_VALID);
    show_cursor_info_later(true);
    let _ = update_screen();
    redraw_later(Win::current(), UPD_SOME_VALID);
    Win::current().set_wo_fen(save_p_fen);

    let replacement = st.sub.as_cstr();
    let fmt = gettext(c"replace with %s? (y)es/(n)o/(a)ll/(q)uit/(l)ast/scroll up(^E)/down(^Y)");
    // Cut where upstream's `IObuff` cut it.
    let prompt = crate::formatted!(IOSIZE as usize, fmt.to_bytes(), replacement);
    let prompt = XString::from_bytes(&prompt);
    let typed = prompt_for_key(prompt.as_cstr(), HLF_R);
    SEARCH_HL_MATCH.set(false);

    MSG_DIDOUT.set(false); // don't scroll up
    gotocmdline(true);
    P_LZ.set(save_p_lz);
    drop(redraw);

    // Restore the line.
    if let Some(orig_line) = orig_line {
        let _ = ml_replace_buf_text(Buf::current(), st.lnum, &orig_line);
    }
    typed
}

/// Ask about this match, looping over the answers that only scroll.
pub(super) fn ask_confirm(st: &mut Sub) -> Confirm {
    let mut typed = Key::NUL;
    let save_state = STATE.get();
    Win::current().cursor().set_col(st.regmatch.startpos[0].col);
    if Win::current().wo_crb() != 0 {
        do_check_cursorbind();
    }
    // Held for the whole prompt: `'cpoptions'` is read once, where the C
    // read it again at the release and would have gone out of step with
    // itself had the prompt's own `CTRL-R =` changed the option.
    let no_sync = cpo_no_undo_sync().then(Suppress::undo_sync);

    // Loop until 'y', 'n', 'q', CTRL-E or CTRL-Y is typed.
    while SUB_FLAGS.with(|flags| flags.do_ask) {
        typed = prompt_visual(st);

        NEED_WAIT_RETURN.set(false); // no hit-return prompt
        if typed == STOP || typed == Key::ESC || typed == Key::CTRL_C {
            st.got_quit = true;
            break;
        }
        if typed == SKIP_THIS || typed == REPLACE_THIS {
            break;
        }
        if typed == REPLACE_AND_STOP {
            // Last: replace and then stop.
            SUB_FLAGS.with_mut(|flags| flags.do_all = false);
            st.line2 = st.lnum;
            break;
        }
        if typed == REPLACE_REST {
            SUB_FLAGS.with_mut(|flags| flags.do_ask = false);
            break;
        }
        if typed == Key::CTRL_E {
            scrollup_clamp();
        } else if typed == Key::CTRL_Y {
            scrolldown_clamp();
        }
    }
    STATE.set(save_state);
    setmouse();
    drop(no_sync);

    if typed == SKIP_THIS {
        // For a multi-line match, put matchcol at the NUL at the end of the
        // line and set nmatch to one, so that we continue looking for a match
        // on the next line.  Avoids that ":%s/\nB\@=//gc" and ":%s/\n/,\r/gc"
        // get stuck when pressing 'n'.
        if st.nmatch > 1 as c_int {
            st.matchcol = ColNr::from_index(st.old_line().len());
            st.skip_match = true;
        }
        return Confirm::Skip;
    }
    if st.got_quit {
        return Confirm::Quit;
    }
    Confirm::Replace
}
