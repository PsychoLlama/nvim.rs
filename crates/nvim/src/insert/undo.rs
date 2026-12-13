//! Where one undoable insert ends and the next begins.
//!
//! Insert mode is one undo block from the first character typed to `<Esc>`
//! -- unless the cursor is *moved* in between, which starts a new one.
//! [`start_arrow`] is that: called by every motion key, it closes the current
//! block and remembers where the insert ended.  [`stop_arrow`] is the mirror,
//! called before any change, and is where the `u_save` for the block actually
//! happens (`INS_NEED_UNDO`).
//!
//! The pair is spelled with two flags rather than one state: `INS_MOVED`
//! means "the block is closed", `INS_NEED_UNDO` means "the next change still
//! owes a `u_save`", and `stop_arrow` answers `FAIL` when either is still
//! true afterwards, which is the caller's signal not to change the buffer at
//! all.
//!
//! A move does not end the *redo*, though, unless it is one the redo cannot
//! replay. A cursor key is captured in it (`InsArrow::Arrow`), so `.` after
//! `iab<Left>c<Esc>` replays `ab<Left>c`; only an uncaptured jump (the
//! mouse, `<PageUp>`, a CTRL-O command: `InsArrow::Jump`) closes it with
//! `<Esc>` and restarts it as `1i` at the next edit. Either way undo and the
//! text `".` holds restart at each move.
//!
//! [`stop_insert`] is the whole of leaving the mode: save the text for `".`,
//! auto-format if 'formatoptions' `a` asked for it, trim the auto-indent the
//! user never typed on, and set `'[`/`']`.  [`ins_apply_autocmds`] is here
//! because an autocommand may change the buffer, and that change needs an
//! undo block of its own.

#![forbid(unsafe_code)]

use crate::input::cmdatom::{CmdOrigin, atom_ins_opaque_end, atom_origin};
use crate::mbyte::Codepoint;
use crate::mcursor::{mc_ins_cascade_restart, mc_ins_replaying};
use crate::narrow::len_as_int;
use crate::types::Key;
use crate::winlayer::{Buf, Win};
use core::ffi::c_int;

use super::*;
use crate::normal::visual_active;
use crate::option::cpo_has;
use crate::option::defs::{CpoFlag, FoFlag};
use crate::types::Failed;

/// Where an insert ended, as [`stop_insert`] reads it.
///
/// Upstream passes a `pos_T *`, and the callers point it either at a copy of
/// the position or at the window's own cursor -- which `stop_insert` then
/// sees move as it moves the cursor itself. The two are two arms here.
#[derive(Clone, Copy, Debug)]
pub(crate) enum InsertEnd {
    /// This position.
    At(Pos),
    /// `win`'s cursor, wherever it is each time it is read.
    CursorOf(Win),
}

impl InsertEnd {
    /// The current window's cursor, read live.
    pub(crate) fn cursor() -> Self {
        Self::CursorOf(Win::current())
    }

    fn pos(self) -> Pos {
        match self {
            Self::At(pos) => pos,
            Self::CursorOf(win) => win.w_cursor(),
        }
    }
}

/// Called when the cursor moves in Insert mode without editing text (the
/// arrows, `<Home>`, the mouse). For undo it resembles hitting `<Esc>`.
///
/// `end_insert_pos` is `None` when the insert's end is not known (another
/// buffer is current now); `end_change` is false while `i_CTRL-G_U` keeps the
/// change open. `move_key` is the cursor key, captured in the redo so that
/// `.` (and the cascade at other cursors) replays the move; `NUL` for an
/// uncaptured jump (the mouse, `<PageUp>`, `<C-Home>`), after which the next
/// edit restarts the session ([`stop_arrow`]).
pub(crate) fn start_arrow(end_insert_pos: Option<InsertEnd>, end_change: bool, move_key: Key) {
    if INS_MOVED.get() == InsArrow::None && end_change {
        // Something has been inserted: this stops the current insert.
        stop_insert(end_insert_pos, false, false);
    }
    if INS_MOVED.get() != InsArrow::Jump {
        if move_key.is_nul() {
            redo_append_str(ESC_STR.to_bytes());
            INS_MOVED.set(InsArrow::Jump);
        } else {
            if !move_key.is_special() {
                // `CTRL-G j`/`k`: the only captured moves typed as plain
                // characters.
                redo_append_char(Key::CTRL_G);
            }
            redo_append_char(move_key);
            if end_change {
                INS_MOVED.set(InsArrow::Arrow);
            }
        }
    }
    check_spell_redraw();
}

/// [`start_arrow`]; when `end_change` is false (`i_CTRL-G_U` pending), the
/// `CTRL-G U` keys are captured too, ahead of `move_key`, so that a replay
/// runs the whole `<C-G>U<Left>`.
///
/// Capturing them before `start_arrow` cannot spoil the text `stop_insert`
/// saves for `".`: they are appended only when `end_change` is false, and
/// `stop_insert` runs only when it is true.
pub(crate) fn start_arrow_with_change(
    end_insert_pos: Option<InsertEnd>,
    end_change: bool,
    move_key: Key,
) {
    if !end_change && INS_MOVED.get() != InsArrow::Jump {
        redo_append_char(Key::CTRL_G);
        redo_append_char(Key::ascii(b'U'));
    }
    start_arrow(end_insert_pos, end_change, move_key);
}

/// Highlight the word at the cursor if that was skipped while typing.
///
/// It may be skipped again, so the line number is cleared first.
pub(crate) fn check_spell_redraw() {
    if SPELL_REDRAW_LNUM.get() != LineNr::ZERO {
        let lnum = SPELL_REDRAW_LNUM.get();
        SPELL_REDRAW_LNUM.set(LineNr::ZERO);
        redraw_win_line(Win::current(), lnum);
    }
}

/// Called before any change in Insert mode: after a cursor move the change
/// starts a new insertion (`INS_START`).
///
/// `Err` when undo is impossible, in which case the caller must not insert.
pub(crate) fn stop_arrow() -> Result<(), Failed> {
    if INS_MOVED.get().moved() {
        INS_START.set(Win::current().w_cursor()); // new insertion starts here
        if INS_START.get().col > INS_START_ORIG.get().col && !INS_NEED_UNDO.get() {
            // Don't update the original insert position when moved to the
            // right, except when nothing was inserted yet.
            UPDATE_INS_START_ORIG.set(false);
        }
        INS_START_TEXTLEN.set(ColNr::new(linetabsize_str(
            &Lines::current().line(Win::current().cursor().lnum()),
        )));

        let jumped = INS_MOVED.get() == InsArrow::Jump;
        if save_cursor_line().is_ok() {
            INS_MOVED.set(InsArrow::None);
            INS_NEED_UNDO.set(false);
        }
        AI_COL.set(ColNr::ZERO);
        if STATE.get() & VREPLACE_FLAG != 0 {
            ORIG_LINE_COUNT.set(Buf::current().line_count());
            VR_LINES_CHANGED.set(1);
        }
        if jumped {
            // An uncaptured move (the mouse, `<PageUp>`, ...): restart the
            // capture as a `1i` insertion. The count is a spec field, not
            // body bytes, so `[count].` replaces it (`3i...`).
            prep_redo(
                RedoPrep::Exempt,
                CmdSpec {
                    count: 1,
                    cmd: Key::ascii(b'i'),
                    ..CmdSpec::EMPTY
                },
            );
            NEW_INSERT_SKIP.set(2);
            mc_ins_cascade_restart();
        } else {
            // The move was captured (`start_arrow`) and `.` replays it; only
            // the text `".` and `i_CTRL-A` read restarts here, as in Vim.
            NEW_INSERT_SKIP.set(len_as_int(redo_keys(None).len()));
        }
    } else if INS_NEED_UNDO.get() && save_cursor_line().is_ok() {
        // A command or event may have moved the cursor before the next
        // edit. Pull the insert start back only when the cursor went above
        // it, so that later edits can decide whether an extra undo entry is
        // needed; advancing it would misplace `'[` after a register paste.
        let cursor = Win::current().w_cursor();
        if crate::pos::lt(cursor, INS_START.get()) {
            INS_START.set(cursor);
            let mut lines = Lines::current();
            INS_START_TEXTLEN.set(ColNr::new(linetabsize_str(&lines.line(cursor.lnum))));
        }
        INS_NEED_UNDO.set(false);
    }

    // Always open a fold at the cursor line when inserting something.
    fold_open_cursor();

    if INS_MOVED.get().moved() || INS_NEED_UNDO.get() {
        Err(Failed)
    } else {
        Ok(())
    }
}

/// Do the few things that stop an insert.
///
/// `end_insert_pos` is where the insert ended, and is `None` when another
/// window or buffer has already been jumped to -- in which case neither the
/// trimming nor the `'[`/`']` marks happen.  `esc` says the caller is
/// `ins_esc`, and `nomove` is `i_CTRL-\_CTRL-O`, which must not move the
/// cursor.
pub(crate) fn stop_insert(end_insert_pos: Option<InsertEnd>, esc: bool, nomove: bool) {
    stop_redo_ins();

    // Abandon the replace stack (this reinitialises it).
    replace_stack_clear();

    // Save the inserted text for a later `.`/CTRL-@/CTRL-A.  Not when
    // `RESTART_EDIT` was set and nothing was inserted, or `CTRL-O w`
    // followed by `<Left>` would clear `LAST_INSERT`.
    let redo = redo_keys(None);
    let added = if redo.is_empty() {
        0
    } else {
        c_int::try_from(redo.len()).expect("inserted text is never longer than an int")
            - NEW_INSERT_SKIP.get()
    };
    let inserted = if redo.is_empty() {
        ApiString::NULL
    } else {
        ApiString::from_bytes(&redo)
    };
    if DID_RESTART_EDIT.get().is_nul() || added > 0 {
        LAST_INSERT.set(inserted);
        LAST_INSERT_SKIP.set(if added < 0 { 0 } else { NEW_INSERT_SKIP.get() });
    }

    if !INS_MOVED.get().moved()
        && let Some(end_insert_pos) = end_insert_pos
    {
        // Auto-format now.  It looks odd to do this when *stopping* an
        // insertion, but appending a line that ends in a space needs it.
        // Only when something was actually inserted, or undo breaks.
        let mut cc;
        if !INS_NEED_UNDO.get() && has_format_option(FoFlag::AUTO) {
            let tpos = Win::current().w_cursor();

            // At the end of a line after a space, formatting would move
            // the cursor to the following word; move it onto the space
            // first so it does not.
            cc = c_int::from(b'x');
            if Win::current().cursor().col() > ColNr::ZERO && char_at_cursor() == 0 {
                dec_cursor();
                cc = char_at_cursor();
                if !ascii_iswhite(cc) {
                    Win::current().set_w_cursor(tpos);
                }
            }

            auto_format(true, false);

            if ascii_iswhite(cc) {
                if char_at_cursor() != 0 {
                    inc_cursor();
                }
                // Still on the same character: keep its `coladd` too.
                if char_at_cursor() == 0
                    && Win::current().cursor().lnum() == tpos.lnum
                    && Win::current().cursor().col() == tpos.col
                {
                    Win::current().cursor().set_coladd(tpos.coladd);
                }
            }
        }

        // Remove a space that was inserted only for auto-formatting.
        check_auto_format(true);

        // After an auto-indent the user typed nothing on, take the white
        // space off the end of the line again and put the cursor back.
        // Only when ESC was used or the cursor moved to another line, and
        // only if the remembered position is still in the buffer -- the
        // text may have changed unexpectedly.
        // Not for a span's replay at a cursor: its synthetic <Esc> ends the
        // nested session early.
        if !nomove
            && DID_AI.get()
            && !mc_ins_replaying()
            && (esc
                || (!cpo_has(CpoFlag::INDENT)
                    && Win::current().cursor().lnum() != end_insert_pos.pos().lnum))
            && end_insert_pos.pos().lnum <= Buf::current().line_count()
        {
            let mut tpos = Win::current().w_cursor();
            let prev_col = end_insert_pos.pos().col;

            Win::current().set_w_cursor(end_insert_pos.pos());
            check_cursor_col(Win::current()); // make sure it is not past the line

            // Where the loop would actually start (back up if on the NUL).
            let mut strip_col = Win::current().cursor().col();
            if char_at_cursor() == 0 && strip_col > ColNr::ZERO {
                strip_col -= 1;
            }

            // Don't strip if non-white space follows: setline() from a
            // <Cmd> mapping or a CursorHoldI autocommand may have inserted
            // text.
            let mut lines = Lines::current();
            let line = lines.line(Win::current().cursor().lnum());
            let rest = line.get(strip_col.as_usize()..).unwrap_or_default();
            let only_white = rest.iter().all(|&b| b == b' ' || b == b'\t');
            drop(line);
            if only_white {
                Win::current().cursor().set_col(strip_col);
                loop {
                    if char_at_cursor() == 0 && Win::current().cursor().col() > ColNr::ZERO {
                        Win::current()
                            .cursor()
                            .set_col(Win::current().cursor().col() - 1);
                    }
                    cc = char_at_cursor();
                    if !ascii_iswhite(cc) || del_char(true).is_err() {
                        break;
                    }
                }

                if Win::current().cursor().lnum() != tpos.lnum {
                    Win::current().set_w_cursor(tpos);
                } else if Win::current().cursor().col() < prev_col {
                    // Reset `tpos`: the loop above may have invalidated it.
                    tpos = Win::current().w_cursor();
                    tpos.col += 1;
                    if cc != 0 && gchar_pos(&tpos) == Codepoint::NUL {
                        Win::current()
                            .cursor()
                            .set_col(Win::current().cursor().col() + 1); // put the cursor back on the NUL
                    }
                }

                // `<C-S-Right>` may have started Visual mode; adjust its
                // position for the characters just deleted.
                if visual_active() {
                    check_visual_pos();
                }
            } else {
                // Non-white space follows: keep the cursor where it was.
                Win::current().set_w_cursor(tpos);
            }
        }
    }

    DID_AI.set(false);
    DID_SI.set(false);
    CAN_SI.set(false);
    CAN_SI_BACK.set(false);

    // Set `'[` and `']` to the inserted text.  A null `end_insert_pos`
    // means a different buffer is current now.
    if let Some(end_insert_pos) = end_insert_pos {
        Buf::current().set_b_op_start(INS_START.get());
        Buf::current().set_b_op_start_orig(INS_START_ORIG.get());
        Buf::current().set_b_op_end(end_insert_pos.pos());
    }
}

/// Trigger `event` and take care of fixing undo.
///
/// Answers whether any autocommand ran.
pub(crate) fn ins_apply_autocmds(event: AutoEvent) -> bool {
    let origin = atom_origin();
    let r = apply_autocmds(event, None, None, false, Buf::current_or_none());
    ins_autocmd_done(event, &origin);
    r
}

/// After an Insert-mode autocommand for `event` ran, from `origin`.
///
/// Any change it made belongs to an undo block of its own -- except for
/// `InsertLeave`'s, which is still part of the insert. And a change or
/// cursor move it made mid-session is opaque to the session's capture.
pub(crate) fn ins_autocmd_done(event: AutoEvent, origin: &CmdOrigin) {
    // If `u_savesub()` was called we are not prepared to start a new line:
    // a `u_save()` with no contents fixes that.
    if event != AutoEvent::InsertLeave && origin.tick != buf_get_changedtick(Buf::current()) {
        let _ = u_save(
            Win::current().cursor().lnum(),
            Win::current().cursor().lnum() + 1,
        );
    }
    // Mid-session only: not before the capture starts, nor after `<Esc>`
    // ended it.
    if !matches!(
        event,
        AutoEvent::InsertEnter | AutoEvent::InsertLeavePre | AutoEvent::InsertLeave
    ) {
        atom_ins_opaque_end(origin);
    }
}

/// The character under the cursor, `NUL` at the end of the line.
#[inline(always)]
fn char_at_cursor() -> c_int {
    gchar_cursor().get()
}

/// Save the cursor's line for undo, answering `Ok` when it was saved.
#[inline(always)]
fn save_cursor_line() -> Result<(), Failed> {
    u_save_cursor()
}
