//! The arrow keys, and the two that start a selection.
//!
//! Every one of these is a Normal-mode motion plus the same Insert-mode
//! bookkeeping around it: open a fold if 'foldopen' has `hor`
//! ([`may_open_fold_hor`]), take the `$` off the screen, close the undo block
//! with `start_arrow` -- passing the position the *insert* ended at, not the
//! one the cursor is going to -- and beep if the motion could not happen.
//!
//! Two things vary.  The four that can extend an undoable change
//! (`ins_left`, `ins_right` and their shifted forms) go through
//! `start_arrow_with_change`, because `i_CTRL-G_U` asks them not to break
//! the block and that has to be recorded for redo.  And the shifted forms
//! reach [`ins_start_select`] first, which turns the key into a Select-mode
//! selection when 'keymodel' contains `startsel`.
//!
//! [`ins_updown`] and [`ins_page`] are each one function with a direction:
//! upstream's four are the same body twice apiece.

#![forbid(unsafe_code)]

use crate::keycodes::ModMask;
use crate::keycodes::SpecialKey;
use crate::mbyte::Codepoint;
use crate::mbyte::c_cluster_len;
use crate::types::Key;
use crate::winlayer::{Buf, Win, first_tab};
use core::ffi::c_int;

use super::*;

/// If 'keymodel' contains `startsel`, turn `c` into the start of a
/// Select-mode selection and stuff it back for Normal mode to handle.
///
/// Only the shifted keys do this, plus the un-shifted `<Home>`/`<End>`/page
/// keys when Shift is in `MOD_MASK`.  Answers whether a CTRL-O and the key
/// were stuffed.
pub(crate) fn ins_start_select(c: Key) -> bool {
    if !KM_STARTSEL.get() {
        return false;
    }
    let starts = match c.special() {
        Some(
            SpecialKey::Khome
            | SpecialKey::Kend
            | SpecialKey::Pageup
            | SpecialKey::Kpageup
            | SpecialKey::Pagedown
            | SpecialKey::Kpagedown,
        ) => MOD_MASK.get().has(ModMask::SHIFT),
        Some(
            SpecialKey::SLeft
            | SpecialKey::SRight
            | SpecialKey::SUp
            | SpecialKey::SDown
            | SpecialKey::SEnd
            | SpecialKey::SHome,
        ) => true,
        _ => false,
    };
    if !starts {
        return false;
    }

    start_selection();
    stuff_readbuf_char(Key::ctrl(b'O'));
    if !MOD_MASK.get().is_empty() {
        // The modifiers have to be stuffed back too, as the three-byte
        // K_SPECIAL sequence that carries them.
        let buf: [u8; 3] = [
            K_SPECIAL.to_le_bytes()[0],
            KS_MODIFIER.to_le_bytes()[0],
            MOD_MASK.get().bits().to_le_bytes()[0],
        ];
        stuff_readbuf_len(&buf);
    }
    stuff_readbuf_char(c);
    true
}

/// Open the fold under the cursor if 'foldopen' contains `hor` and the key
/// was typed rather than mapped.
fn may_open_fold_hor() {
    if FDO_FLAGS.get() & OPT_FDO_FLAG_HOR as ::core::ffi::c_uint != 0 && KEY_TYPED.get() {
        fold_open_cursor();
    }
}

/// Is the undoable change to be ended by this motion?
///
/// `i_CTRL-G_U` sets `DONT_SYNC_UNDO` for exactly one motion, which is what
/// lets an insert survive an arrow key as a single undo block.
fn ends_change() -> bool {
    DONT_SYNC_UNDO.get() == KeepUndo::No
}

/// `<Left>` in Insert mode.
pub(crate) fn ins_left() {
    let end_change = ends_change();
    may_open_fold_hor();
    hide_dollar();

    let tpos = Win::current().w_cursor();
    if oneleft().is_ok() {
        start_arrow_changing(InsertEnd::At(tpos), end_change, SpecialKey::Left.into());
        // Only the characters 'revins' itself put there are legal to go
        // back over.
        if REVINS_SCOL.get() != -1 && Win::current().cursor().col() >= ColNr::new(REVINS_SCOL.get())
        {
            REVINS_LEGAL.set(REVINS_LEGAL.get() + 1);
        }
        REVINS_CHARS.set(REVINS_CHARS.get() + 1);
    } else if p_ww(|value| value.to_bytes().contains(&b'['))
        && Win::current().cursor().lnum() > LineNr::ONE
    {
        // 'whichwrap' allows the motion to leave the line; moving up
        // always breaks undo.
        start_arrow_at(InsertEnd::At(tpos), SpecialKey::Left.into());
        Win::current()
            .cursor()
            .set_lnum(Win::current().cursor().lnum() - 1);
        coladvance_to(MAXCOL);
        Win::current().set_w_set_curswant(true);
    } else {
        beep_cursor();
    }
    DONT_SYNC_UNDO.set(KeepUndo::No);
}

/// `<Home>`, and `<C-Home>` -- which goes to the first line first.
pub(crate) fn ins_home(c: Key) {
    may_open_fold_hor();
    hide_dollar();

    let tpos = Win::current().w_cursor();
    if c == SpecialKey::CHome {
        Win::current().cursor().set_lnum(LineNr::ONE);
    }
    Win::current().cursor().set_col(ColNr::ZERO);
    Win::current().cursor().set_coladd(0);
    Win::current().set_w_curswant(ColNr::ZERO);
    // `<C-Home>` is an uncaptured jump.
    let key = if c == SpecialKey::CHome {
        Key::NUL
    } else {
        SpecialKey::Home.into()
    };
    start_arrow_at(InsertEnd::At(tpos), key);
}

/// `<End>`, and `<C-End>` -- which goes to the last line first.
pub(crate) fn ins_end(c: Key) {
    may_open_fold_hor();
    hide_dollar();

    let tpos = Win::current().w_cursor();
    if c == SpecialKey::CEnd {
        Win::current()
            .cursor()
            .set_lnum(Buf::current().line_count());
    }
    coladvance_to(MAXCOL);
    Win::current().set_w_curswant(ColNr::MAX);
    // `<C-End>` is an uncaptured jump.
    let key = if c == SpecialKey::CEnd {
        Key::NUL
    } else {
        SpecialKey::End.into()
    };
    start_arrow_at(InsertEnd::At(tpos), key);
}

/// `<S-Left>`: one word back.
pub(crate) fn ins_s_left() {
    let end_change = ends_change();
    may_open_fold_hor();
    hide_dollar();

    if Win::current().cursor().lnum() > LineNr::ONE || Win::current().cursor().col() > ColNr::ZERO {
        start_arrow_changing(InsertEnd::cursor(), end_change, SpecialKey::SLeft.into());
        let _ = bck_word(1, false, false);
        Win::current().set_w_set_curswant(true);
    } else {
        beep_cursor();
    }
    DONT_SYNC_UNDO.set(KeepUndo::No);
}

/// `<Right>` in Insert mode.
pub(crate) fn ins_right() {
    let end_change = ends_change();
    may_open_fold_hor();
    hide_dollar();

    if gchar_cursor() != Codepoint::NUL || virtual_active(Win::current()) {
        start_arrow_changing(InsertEnd::cursor(), end_change, SpecialKey::Right.into());
        Win::current().set_w_set_curswant(true);
        if virtual_active(Win::current()) {
            let _ = oneright();
        } else {
            let cursor = Win::current().w_cursor();
            let step = {
                let mut lines = Lines::current();
                let line = lines.line(cursor.lnum);
                c_cluster_len(
                    &line[usize::try_from(cursor.col)
                        .unwrap_or(usize::MAX)
                        .min(line.len())..],
                )
            };
            Win::current().cursor().set_col(
                Win::current().cursor().col() + ColNr::try_from(step).unwrap_or(ColNr::MAX).get(),
            );
        }

        REVINS_LEGAL.set(REVINS_LEGAL.get() + 1);
        if REVINS_CHARS.get() != 0 {
            REVINS_CHARS.set(REVINS_CHARS.get() - 1);
        }
    } else if p_ww(|value| value.to_bytes().contains(&b']'))
        && Win::current().cursor().lnum() < Buf::current().line_count()
    {
        // 'whichwrap' allows the motion to leave the line.
        start_arrow_at(InsertEnd::cursor(), SpecialKey::Right.into());
        Win::current().set_w_set_curswant(true);
        Win::current()
            .cursor()
            .set_lnum(Win::current().cursor().lnum() + 1);
        Win::current().cursor().set_col(ColNr::ZERO);
    } else {
        beep_cursor();
    }
    DONT_SYNC_UNDO.set(KeepUndo::No);
}

/// `<S-Right>`: one word forward.
pub(crate) fn ins_s_right() {
    // The strings walked below are NUL-terminated lines of that buffer, and
    // every step stops at the NUL.
    let end_change = ends_change();
    may_open_fold_hor();
    hide_dollar();

    if Win::current().cursor().lnum() < Buf::current().line_count()
        || gchar_cursor() != Codepoint::NUL
    {
        start_arrow_changing(InsertEnd::cursor(), end_change, SpecialKey::SRight.into());
        let _ = fwd_word(1, false, false);
        Win::current().set_w_set_curswant(true);
    } else {
        beep_cursor();
    }
    DONT_SYNC_UNDO.set(KeepUndo::No);
}

/// `<Up>` and `<Down>` in Insert mode.
///
/// With `startcol`, the cursor goes to the column the *insert* started at
/// rather than the one it is in now -- that is `<C-Up>`/`<C-Down>`.  The
/// `w_topline`/`w_topfill` check is because the motion may have scrolled the
/// window even when the cursor stayed in view.
pub(crate) fn ins_updown(up: bool, startcol: bool) {
    let old_topline = Win::current().w_topline();
    let old_topfill = Win::current().w_topfill();
    hide_dollar();

    let tpos = Win::current().w_cursor();
    let moved = if up {
        cursor_up(1, true)
    } else {
        cursor_down(1, true)
    };
    if moved.is_ok() {
        if startcol {
            // `getvcol_nolist` only reads: a copy keeps the global out
            // of the call's reach.
            coladvance_to(getvcol_nolist(&mut INS_START.get()).get());
        }
        if old_topline != Win::current().w_topline() || old_topfill != Win::current().w_topfill() {
            redraw_later(Win::current(), UPD_VALID);
        }
        // `CTRL-G k`/`j` (`startcol`) replay as typed.
        let key = match (startcol, up) {
            (true, true) => Key::ascii(b'k'),
            (true, false) => Key::ascii(b'j'),
            (false, true) => SpecialKey::Up.into(),
            (false, false) => SpecialKey::Down.into(),
        };
        start_arrow_at(InsertEnd::At(tpos), key);
        CAN_CINDENT.set(true);
    } else {
        beep_cursor();
    }
}

/// `<PageUp>` and `<PageDown>` in Insert mode -- or, with CTRL, the previous
/// and next tab page.
pub(crate) fn ins_page(back: bool) {
    hide_dollar();

    if MOD_MASK.get().has(ModMask::CTRL) {
        // <C-PageUp>/<C-PageDown>: another tab page, if there is one.
        if first_tab().is_some_and(|tp| tp.next().is_some()) {
            start_arrow_at(InsertEnd::cursor(), Key::NUL);
            goto_tabpage(if back { -1 } else { 0 });
        }
        return;
    }

    let tpos = Win::current().w_cursor();
    let dir = if back { BACKWARD } else { FORWARD };
    if pagescroll(dir, 1, false) {
        start_arrow_at(InsertEnd::At(tpos), Key::NUL);
        CAN_CINDENT.set(true);
    } else {
        beep_cursor();
    }
}

/// Beep, or flash, for a motion that could not go anywhere.
#[inline(always)]
fn beep_cursor() {
    vim_beep(OPT_BO_FLAG_CURSOR as ::core::ffi::c_uint)
}

/// Take the `$` 'cpoptions' puts at the end of a change off the screen.
#[inline(always)]
fn hide_dollar() {
    undisplay_dollar()
}

/// End the undoable insert before `move_key` (`NUL` for an uncaptured
/// jump) moves the cursor away from `pos`, the position the insert ended at.
#[inline(always)]
fn start_arrow_at(pos: InsertEnd, move_key: Key) {
    start_arrow(Some(pos), true, move_key);
}

/// [`start_arrow_at`], with `i_CTRL-G_U`'s answer for whether the change
/// ends here too.
#[inline(always)]
fn start_arrow_changing(pos: InsertEnd, end_change: bool, move_key: Key) {
    start_arrow_with_change(Some(pos), end_change, move_key);
}

/// Move the cursor to virtual column `vcol` of its line.
#[inline(always)]
fn coladvance_to(vcol: c_int) {
    coladvance(Win::current(), ColNr::new(vcol));
}
