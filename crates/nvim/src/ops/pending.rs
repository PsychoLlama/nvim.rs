//! `do_pending_operator` -- the operator dispatcher.
//!
//! Normal mode reads an operator and then a motion; this runs when both have
//! arrived, and it is a pipeline whose *last* step is the switch that calls
//! one of this module's operators. Everything before it decides what the
//! region actually is, and that is where the complexity lives:
//!
//! | step | what it decides |
//! | --- | --- |
//! | [`apply_motion_force`] | `v`/`V`/CTRL-V typed between the operator and the motion |
//! | [`atom_capture_op`] | what `.` will replay, and which operators are not replayable at all |
//! | [`start_visual_region`] | the operator was typed *after* a selection, so the region is the selection |
//! | [`order_region`] | which end is the start, and closed folds swallowed whole |
//! | [`save_visual_resel`] | the selection's size, for `{count}v` to reselect one like it |
//! | [`finish_visual_region`] | linewise/charwise fixups, and switching Visual off |
//! | [`adjust_region_end`] | an exclusive end in column one belongs to the line before |
//! | [`run_operator`] | the switch |
//!
//! Two things thread through all of it. 'linebreak' is turned off at the top
//! and put back at every exit, because it changes what `getvcol` answers and
//! every column here is measured without it -- which is why so many switch
//! arms call `restore_lbr` before handing control to Insert mode or to a
//! user callback. And the Visual area's size is process-wide state: `.`
//! after a Visual operator replays `1v` plus the operator, and `1v` reselects
//! an area of the *same size* at the cursor.

#![forbid(unsafe_code)]

use crate::indent::Indenter;
use crate::input::cmdatom::{VisualIns, atom_ins_end, atom_ins_start, atom_visual_redoable};
use crate::keycodes::SpecialKey;
use crate::mbyte::Codepoint;
use crate::mcursor::mc_zq;
use crate::normal::defs::{MotionType, Outcome};
use crate::option::vars::{P_FP, P_SEL};
use crate::types::Key;
use crate::winlayer::{Buf, Win};
use core::ffi::c_int;

use super::*;
use crate::r#move::WinValid;
use crate::normal::{
    VISUAL_RESEL, VisualExtent, VisualMode, set_visual_active, set_visual_anchor, set_visual_mode,
    set_visual_select, visual_active, visual_anchor, visual_mode, visual_select,
};
use crate::option::cpo_has;
use crate::option::defs::{CpoFlag, FoFlag};
use crate::optionstr::OptString;

/// Run the operator that a motion (or a Visual selection) has just completed.
///
/// `old_col` is the column to return to when 'startofline' is off.
/// `gui_yank` marks the yank the clipboard does behind the user's back: it
/// must not clear the selection, redraw, or leave a `.` behind.
pub fn do_pending_operator(cmd_arg: &mut CmdArg, old_col: c_int, gui_yank: bool) {
    let op = cmd_arg.op();
    let lbr_saved = Win::current().wo_lbr();
    let old_cursor = Win::current().w_cursor();
    // Where the operator started (before the motion).
    let op_origin = op.start();

    if (!FINISH_OP.get() && !visual_active()) || op.op_type() == OpType::Nop {
        restore_lbr(lbr_saved);
        return;
    }

    // A yank can be redone when 'cpoptions' has `y`, but never the one the
    // clipboard does for itself.
    let redo_yank = cpo_has(CpoFlag::YANK) && !gui_yank;

    // Unwanted line breaks would move every column measured below.
    reset_lbr();
    op.edit().is_visual = visual_active();
    apply_motion_force(op);
    atom_capture_op(op, cmd_arg, redo_yank);

    let mut include_line_break = false;
    if visual_active() {
        include_line_break = start_visual_region(op, gui_yank);
    }

    order_region(op);

    // Just in case lines were deleted that make the position invalid.
    check_pos(Win::current().buffer(), &mut op.edit().end);
    let value = op.end().lnum - op.start().lnum + 1;
    op.edit().line_count = value;
    // Set before `VIsual_active` is reset below.
    let virt = virtual_active(Win::current());
    VIRTUAL_OP.set(Some(virt));

    if visual_active() {
        get_op_vcol(&mut op.edit(), true);
        if !gui_yank {
            save_visual_resel(op);
        }
        finish_visual_region(op, include_line_break, gui_yank, lbr_saved);
    }

    // Include the trailing byte of a multi-byte character.
    if op.inclusive() {
        // `op.end` is a position of the current buffer, so the cache
        // answers with the line it sits on.
        let l = {
            let mut lines = Lines::current();
            let line = lines.line(op.end().lnum);
            let col = usize::try_from(op.end().col).unwrap_or(0).min(line.len());
            c_int::try_from(cluster_len(&line[col..])).unwrap_or(c_int::MAX)
        };
        if l > 1 {
            op.edit().end.col += l - 1;
        }
    }
    Win::current().set_w_set_curswant(true);

    // `empty` is set when start and end are the same. `inclusive` affects
    // that too, unless yanking with the end on a NUL. For a block `end` is
    // already the last column (vim 9.2.1233).
    // The `gchar_pos` reads a live position of the current buffer,
    // and only when the operator is a yank -- the chain is left as it is so
    // that it stays as conditional as upstream wrote it.
    let empty = op.motion_type() != MotionType::LineWise
        && ((!op.inclusive() && op.motion_type() != MotionType::BlockWise)
            || (op.op_type() == OpType::Yank && gchar_pos(&op.end()) == Codepoint::NUL))
        && equalpos(op.start(), op.end())
        && !(op_virtual() && op.start().coladd != op.end().coladd);
    op.edit().empty = empty;
    // For delete, change and yank it is an error to operate on an empty
    // region when 'cpoptions' has `E` (Vi compatible).
    let empty_region_error = op.empty() && cpo_has(CpoFlag::EMPTYREGION);

    // Force a redraw for an empty Visual region, an unmodifiable buffer,
    // or a fold: none of those will redraw by themselves.
    if op.is_visual() && (op.empty() || !Buf::current().b_p_ma() || op.op_type() == OpType::Fold) {
        restore_lbr(lbr_saved);
        redraw_curbuf_later(UPD_INVERTED);
    }

    adjust_region_end(cmd_arg, op);
    run_operator(
        cmd_arg,
        op,
        empty_region_error,
        gui_yank,
        lbr_saved,
        op_origin,
    );

    VIRTUAL_OP.set(None);
    if gui_yank {
        Win::current().set_w_cursor(old_cursor);
    } else if !p_sol()
        && op.motion_type() == MotionType::LineWise
        && !op.end_adjusted()
        && (op.op_type() == OpType::Lshift
            || op.op_type() == OpType::Rshift
            || op.op_type() == OpType::Delete)
    {
        // 'startofline' is off: go back to the column the command started
        // in.
        reset_lbr();
        Win::current().set_w_curswant(ColNr::new(old_col));
        Win::current().coladvance(Win::current().w_curswant());
    }
    clear_op(op);
    MOTION_FORCE.set(Key::NUL);

    restore_lbr(lbr_saved);
}

/// `v`, `V` or CTRL-V typed between the operator and its motion.
fn apply_motion_force(op: Op) {
    if op.motion_force().is('V') {
        op.edit().motion_type = MotionType::LineWise;
    } else if op.motion_force().is('v') {
        if op.motion_type() == MotionType::LineWise {
            // A linewise motion never set `inclusive`; "exclusive" is the
            // consistent reading, and makes `dvj` behave.
            op.edit().inclusive = false;
        } else if op.motion_type() == MotionType::CharWise {
            let value = !op.inclusive();
            op.edit().inclusive = value;
        }
        op.edit().motion_type = MotionType::CharWise;
    } else if op.motion_force() == Key::CTRL_V {
        // Turn a line- or charwise motion into a Visual block.
        if !visual_active() {
            set_visual_active(true);
            set_visual_anchor(op.start());
        }
        set_visual_mode(VisualMode::BLOCK);
        set_visual_select(false);
        VISUAL_RESELECT.set(0);
    }
}

/// The operator was typed after a selection: the region is the selection.
///
/// Answers `include_line_break`, which 'selection' `exclusive` sets when the
/// backed-off end lands on a line break.
///
/// A Visual selection must be active.
fn start_visual_region(op: Op, gui_yank: bool) -> bool {
    let mut include_line_break = false;

    // Not when the operator's target made the Visual area (`cgn`,
    // `d<C-v>j`, an omap running `:normal! viw`): the user's own `'<`/`'>`,
    // `gv` and `visualmode()` stay.
    if !gui_yank && !FINISH_OP.get() {
        // Keep the area for `'<`/`'>` and for `gv`.
        Buf::current().edit().b_visual.vi_start = visual_anchor();
        Buf::current().edit().b_visual.vi_end = Win::current().w_cursor();
        Buf::current().edit().b_visual.vi_mode = visual_mode().raw();
        restore_visual_mode();
        Buf::current().edit().b_visual.vi_curswant = Win::current().w_curswant();
        Buf::current().set_b_visual_mode_eval(visual_mode().raw());
    }

    // In Select mode a linewise selection is operated on like a charwise
    // one. `gH<Del>`, which deletes the last line, is the exception.
    // Both lines are the current buffer's -- one holds the cursor,
    // the other the Visual anchor. `unadjust_for_sel` only moves the cursor.
    if visual_select() && visual_mode().is_line() && op.op_type() != OpType::Delete {
        if visual_anchor().is_before(Win::current().w_cursor()) {
            set_visual_anchor(visual_anchor().with_col(ColNr::ZERO));
            let lnum = Win::current().cursor().lnum();
            Win::current()
                .cursor()
                .set_col(Lines::current().line_len(lnum));
        } else {
            Win::current().cursor().set_col(ColNr::ZERO);
            let end = Lines::current().line_len(visual_anchor().lnum);
            set_visual_anchor(visual_anchor().with_col(end));
        }
        set_visual_mode(VisualMode::CHAR);
    } else if visual_mode().is_char() {
        // 'selection' "exclusive": back off one character.
        include_line_break = unadjust_for_sel();
    }

    op.edit().start = visual_anchor();
    if visual_mode().is_line() {
        op.edit().start.col = ColNr::ZERO;
        op.edit().start.coladd = 0;
    }
    include_line_break
}

/// Put `op.start` at the first position of the region and `op.end` at the
/// last, with the cursor on the start.
///
/// Outside Visual mode a closed fold at either end is swallowed whole, which
/// is why this is more than a swap.
fn order_region(op: Op) {
    let win = Win::current();
    if op.start().is_before(Win::current().w_cursor()) {
        if !visual_active() {
            if let Some(first) = win.fold_first(op.start().lnum) {
                op.edit().start.lnum = first;
                op.edit().start.col = ColNr::ZERO;
            }
            let past_start = Win::current().cursor().col() > ColNr::ZERO
                || op.inclusive()
                || op.motion_type() == MotionType::LineWise;
            if past_start && let Some(last) = win.fold_end(Win::current().cursor().lnum()) {
                Win::current().cursor().set_lnum(last);
                // The cursor line is a line of the buffer.
                Win::current().cursor().set_col(get_cursor_line_len());
            }
        }
        op.edit().end = Win::current().w_cursor();
        Win::current().set_w_cursor(op.start());
        // `w_virtcol` was updated for the old position and is not
        // recomputed automatically when the cursor goes back.
        Win::current().set_w_valid(Win::current().w_valid().without(WinValid::VIRTCOL));
    } else {
        if !visual_active() && op.motion_type() == MotionType::LineWise {
            if let Some(first) = win.fold_first(Win::current().cursor().lnum()) {
                Win::current().cursor().set_lnum(first);
                Win::current().cursor().set_col(ColNr::ZERO);
            }
            if let Some(last) = win.fold_end(op.start().lnum) {
                op.edit().start.lnum = last;
                op.edit().start.col = Lines::current().line_len(last);
            }
        }
        let value = op.start();
        op.edit().end = value;
        op.edit().start = Win::current().w_cursor();
    }
}

/// Remember the selection's *size*, for `{count}v` to reselect one like it
/// (`:h visual-repeat`) -- which is what `.` after a Visual operator does.
///
/// A Visual selection must be active.
fn save_visual_resel(op: Op) {
    let vcol = if Win::current().w_curswant() == ColNr::MAX {
        ColNr::MAX
    } else {
        if !visual_mode().is_block() {
            let value = getvvcol(Win::current(), &mut op.edit().end).2;
            op.edit().end_vcol = value;
        }
        if visual_mode().is_block() || op.line_count() <= 1 {
            // A block, or a one-line region: the size is a width.
            if !visual_mode().is_block() {
                let value = getvvcol(Win::current(), &mut op.edit().start).0;
                op.edit().start_vcol = value;
            }
            ColNr::new(op.end_vcol() - op.start_vcol() + 1)
        } else {
            // Several lines: the size is the end column.
            op.end_vcol()
        }
    };
    VISUAL_RESEL.set(VisualExtent {
        mode: visual_mode(),
        line_count: op.line_count(),
        vcol,
    });
}

/// Turn the Visual mode letter into a motion type, and switch Visual off.
///
/// Visual goes off *now* rather than after the operator so that the screen
/// update does not show inverted text. `OpType::Yank`, `OpType::Colon`, `OpType::Function`
/// and `OpType::Filter` do not redraw by themselves, so they get one here.
fn finish_visual_region(op: Op, include_line_break: bool, gui_yank: bool, lbr_saved: bool) {
    // `inclusive` defaults to true; an end on a NUL (an empty line) makes
    // it false, which is what makes `d}P` and `v}dP` behave the same.
    if op.motion_force().is_nul() || op.motion_type() == MotionType::LineWise {
        op.edit().inclusive = true;
    }
    if visual_mode().is_line() {
        op.edit().motion_type = MotionType::LineWise;
    } else if visual_mode().is_char() {
        op.edit().motion_type = MotionType::CharWise;
        // `op.end` is a position of the current buffer, so the cache answers
        // with the line it sits on; a column past its end reads as the NUL.
        let ends_on_nul = {
            let mut lines = Lines::current();
            let line = lines.line(op.end().lnum);
            byte_at(&line, usize::try_from(op.end().col).unwrap_or(0)) == 0
        };
        if ends_on_nul && (include_line_break || !op_virtual()) {
            op.edit().inclusive = false;
            // Take the line break too, unless the operator only works on
            // whole lines anyway.
            if P_SEL.first_byte() != b'o'
                && !op_on_lines(op.op_type())
                && op.end().lnum < Buf::current().line_count()
            {
                op.edit().end.lnum += 1;
                op.edit().end.col = ColNr::ZERO;
                op.edit().end.coladd = 0;
                op.edit().line_count += 1;
            }
        }
    } else if visual_mode().is_block() {
        // Only now: `inclusive` above is decided by the motion's own type,
        // so a forced-blockwise exclusive motion (`y<C-V>w`) stays
        // exclusive.
        op.edit().motion_type = MotionType::BlockWise;
    }

    if !gui_yank {
        set_visual_active(false);
        setmouse();
        MOUSE_DRAGGING.set(0);
        may_clear_cmdline();
        if (op.op_type() == OpType::Yank
            || op.op_type() == OpType::Colon
            || op.op_type() == OpType::Function
            || op.op_type() == OpType::Filter)
            && op.motion_force().is_nul()
        {
            restore_lbr(lbr_saved);
            redraw_curbuf_later(UPD_INVERTED);
        }
    }
}

/// An exclusive charwise end in column one belongs to the *previous* line.
///
/// And if the start is on or before that line's first non-blank, the operator
/// becomes linewise -- strange, but that is what vi does.
fn adjust_region_end(cmd_arg: &CmdArg, op: Op) {
    if !(op.motion_type() == MotionType::CharWise
        && !op.inclusive()
        && !cmd_arg.outcome.has(Outcome::NO_ADJ_OP_END)
        && op.end().col == ColNr::ZERO
        && (!op.is_visual() || P_SEL.first_byte() == b'o')
        && op.line_count() > 1)
    {
        op.edit().end_adjusted = false;
        return;
    }

    // Remembered, because the cursor column is restored differently after
    // an adjusted region.
    op.edit().end_adjusted = true;
    op.edit().line_count -= 1;
    op.edit().end.lnum -= 1;
    if inindent(0) {
        op.edit().motion_type = MotionType::LineWise;
    } else {
        let value = Lines::current().line_len(op.end().lnum);
        op.edit().end.col = value;
        if op.end().col != ColNr::ZERO {
            op.edit().end.col -= 1;
            op.edit().inclusive = true;
        }
    }
}

/// The switch: hand the region to the operator that was typed.
///
/// `empty_region_error` is 'cpoptions' `E` having refused an empty region;
/// every operator that would change text beeps instead. `lbr_saved` is
/// 'linebreak' as it was before the dispatcher turned it off -- the arms that
/// give control away (Insert mode, 'operatorfunc', an external filter) have to
/// put it back first, because the user is about to look at the screen.
fn run_operator(
    cmd_arg: &mut CmdArg,
    op: Op,
    empty_region_error: bool,
    gui_yank: bool,
    lbr_saved: bool,
    op_origin: Pos,
) {
    /// Refuse an empty region: beep and drop the half-recorded `.`.
    fn refuse() {
        vim_beep(OPT_BO_FLAG_OPERATOR as ::core::ffi::c_uint);
        redo_cancel();
    }

    // Each operator works on a copy of the frame's operator (`Op::on_copy`):
    // every one of them may run user code.
    match op.op_type() {
        OpType::Lshift | OpType::Rshift => {
            let amount = if op.is_visual() { cmd_arg.count1 } else { 1 };
            op.on_copy(|arg| op_shift(arg, true, amount));
            auto_format(false, true);
        }

        OpType::JoinNs | OpType::Join => {
            let value = op.line_count().max(2);
            op.edit().line_count = value;
            if Win::current().cursor().lnum() + op.line_count() - 1 > Buf::current().line_count() {
                beep_flush();
            } else {
                let count = size_t::try_from(op.line_count()).unwrap_or(0);
                let _ = do_join(count, op.op_type() == OpType::Join, true, true, true);
                auto_format(false, true);
            }
        }

        OpType::Delete => {
            // Do not reselect now.
            VISUAL_RESELECT.set(0);
            if empty_region_error {
                refuse();
            } else {
                // Nothing to do about a refusal: the message is out and
                // the buffer is untouched.
                let _ = op.on_copy(op_delete);
                // Save the cursor line for undo if that has not happened.
                if op.motion_type() == MotionType::LineWise
                    && has_format_option(FoFlag::AUTO)
                    && u_save_cursor().is_ok()
                {
                    auto_format(false, true);
                }
            }
        }

        OpType::Yank => {
            if empty_region_error {
                if !gui_yank {
                    refuse();
                }
            } else {
                restore_lbr(lbr_saved);
                // `zy` yanks without the trailing white space.
                op.edit().excl_tr_ws = cmd_arg.cmdchar.is('z');
                if op.read().restore_cursor {
                    Win::current().set_w_cursor(op.read().cursor_start);
                }
                // A copy: TextYankPost runs user code.
                let arg = OpArg::clone(&op.read());
                op_yank(&arg, !gui_yank);
            }
            check_cursor_col(Win::current());
        }

        OpType::Change => {
            VISUAL_RESELECT.set(0);
            if empty_region_error {
                refuse();
            } else {
                run_change(cmd_arg, op, lbr_saved);
            }
        }

        OpType::Filter => run_filter(op),
        OpType::Indent | OpType::Colon => indent_or_colon(op),

        OpType::Tilde | OpType::Upper | OpType::Lower | OpType::Rot13 => {
            if empty_region_error {
                refuse();
            } else {
                op.on_copy(op_tilde);
            }
            check_cursor_col(Win::current());
        }

        OpType::Format => {
            if Buf::current().read().b_p_fex.is_set() {
                // A copy: the expression is user code.
                let arg = OpArg::clone(&op.read());
                op_formatexpr(&arg);
            } else if P_FP.first_byte() != 0
                || c_int::from(Buf::current().read().b_p_fp.first_byte()) != 0
            {
                // An external program; a copy, since the command line runs
                // before it returns.
                let arg = OpArg::clone(&op.read());
                op_colon(&arg);
            } else {
                let arg = OpArg::clone(&op.read());
                op_format(&arg, false);
            }
        }
        OpType::Format2 => {
            let arg = OpArg::clone(&op.read());
            op_format(&arg, true);
        }

        OpType::Function => {
            restore_lbr(lbr_saved);
            // A copy: the function is user code.
            let arg = OpArg::clone(&op.read());
            op_function(&arg);
        }

        OpType::Insert | OpType::Append => {
            VISUAL_RESELECT.set(0);
            if empty_region_error {
                refuse();
            } else {
                run_block_insert(cmd_arg, op, lbr_saved);
            }
        }

        OpType::Replace => {
            VISUAL_RESELECT.set(0);
            if empty_region_error {
                refuse();
            } else {
                restore_lbr(lbr_saved);
                let _ = op.on_copy(|arg| op_replace(arg, cmd_arg.nchar));
            }
        }

        OpType::Fold => {
            VISUAL_RESELECT.set(0);
            fold_create(Win::current(), op.start(), op.end());
        }
        OpType::Mcursor => {
            // 'linebreak' back, so the steps move like typed motions (`gj`).
            restore_lbr(lbr_saved);
            // A copy: the steps run Normal-mode commands.
            let arg = OpArg::clone(&op.read());
            mc_zq(&arg, cmd_arg, op_origin);
        }
        OpType::Foldopen | OpType::Foldopenrec | OpType::Foldclose | OpType::Foldcloserec => {
            VISUAL_RESELECT.set(0);
            let opening = op.op_type() == OpType::Foldopen || op.op_type() == OpType::Foldopenrec;
            let recursive =
                op.op_type() == OpType::Foldopenrec || op.op_type() == OpType::Foldcloserec;
            let (start, end, visual) = (op.start(), op.end(), op.is_visual());
            let (opening, recursive) = (c_int::from(opening), c_int::from(recursive));
            op_fold_range(start, end, opening, recursive, visual);
        }
        OpType::Folddel | OpType::Folddelrec => {
            VISUAL_RESELECT.set(0);
            let recursive = c_int::from(op.op_type() == OpType::Folddelrec);
            let (first, last, visual) = (op.start().lnum, op.end().lnum, op.is_visual());
            delete_fold(Win::current(), first, last, recursive, visual);
        }

        OpType::NrAdd | OpType::NrSub => {
            if empty_region_error {
                refuse();
            } else {
                // `op_addsub` reads `VIsual_active` to decide whether the
                // region or the cursor line is meant, and this dispatcher
                // has already switched it off.
                set_visual_active(true);
                restore_lbr(lbr_saved);
                let (count, g) = (LineNr::new(cmd_arg.count1), cmd_arg.arg != 0);
                op.on_copy(|arg| op_addsub(arg, count.get(), g));
                set_visual_active(false);
            }
            check_cursor_col(Win::current());
        }

        _ => clear_op_beep(op),
    }
}

/// `!`: put the range and a `!` on a command line for the user to finish.
fn run_filter(op: Op) {
    if cpo_has(CpoFlag::FILTER) {
        // Use whichever `!cmd` was last used.
        redo_append_str(b"!\r");
    } else {
        // `do_bang` will put the command in the redo buffer.
        BANGREDO.set(true);
    }
    indent_or_colon(op);
    // The command line may have been cancelled or its `!` edited away: a
    // later `:!cmd` is not part of this change.
    BANGREDO.set(false);
}

/// `=` and `:` -- and `!`, which falls through to here.
///
/// With an empty 'equalprg' the indenting is done internally; otherwise the
/// region is handed to a `:` command line.
fn indent_or_colon(op: Op) {
    if op.op_type() != OpType::Indent || !get_equalprg().is_empty() {
        // A copy: the command line runs (user code) before it returns.
        let arg = OpArg::clone(&op.read());
        op_colon(&arg);
        return;
    }
    if Buf::current().b_p_lisp() {
        let indent = if use_indentexpr_for_lisp() {
            Indenter::Expr
        } else {
            Indenter::Lisp
        };
        let arg = OpArg::clone(&op.read());
        op_reindent(&arg, indent);
        return;
    }
    let indent = if Buf::current().read().b_p_inde.is_set() {
        Indenter::Expr
    } else {
        Indenter::C
    };
    let arg = OpArg::clone(&op.read());
    op_reindent(&arg, indent);
}

/// The `c` arm: run `op_change`, which enters Insert mode.
fn run_change(cmd_arg: &mut CmdArg, op: Op, lbr_saved: bool) {
    // A new edit command, not a restart. Remembering that is what makes
    // `i_CTRL-O` work with a mapping for Visual mode -- but only when the
    // key was not typed.
    let restart_edit_save = if KEY_TYPED.get() {
        Key::NUL
    } else {
        RESTART_EDIT.get()
    };
    RESTART_EDIT.set(Key::NUL);

    // The user is about to edit: 'linebreak' has to look as it did.
    restore_lbr(lbr_saved);
    // Trigger TextChangedI.
    Buf::current().set_b_last_changedtick_i(Buf::current().b_changedtick());

    let (vis, vblock) = {
        let arg = op.read();
        (
            op_ins_visual(&arg, cmd_arg),
            arg.is_visual && arg.motion_type == MotionType::BlockWise,
        )
    };
    let session = atom_ins_start(Key::ascii(b'c'), cmd_arg.count0, vis, vblock);
    // `edit()` returns early for a CTRL-O command.
    let busy = op.on_copy(op_change) != 0;
    if busy {
        cmd_arg.outcome |= Outcome::COMMAND_BUSY;
    }
    if RESTART_EDIT.get().is_nul() {
        RESTART_EDIT.set(restart_edit_save);
    }
    atom_ins_end(session, busy);
}

/// How an insert-entering operator was entered from Visual mode, which
/// decides its session's redo and capture.
fn op_ins_visual(op: &OpArg, cmd_arg: &CmdArg) -> VisualIns {
    if !op.is_visual {
        return VisualIns::None;
    }
    let cmdchar = cmd_arg.cmdchar;
    if cmdchar.is(':') || cmdchar == SpecialKey::Command || cmdchar == SpecialKey::Lua {
        return VisualIns::Motion; // An omap selected it: the redo replays the omap.
    }
    let self_select = op_self_select(cmd_arg);
    if self_select && !cmd_arg.nchar.is('v') && op.motion_force.is_nul() {
        return VisualIns::Motion; // `gn` searches from the cursor: the redo replays it.
    }
    if !op.motion_force.is_nul() || self_select {
        // A self-selecting motion (`gv`) or a forced motion: the redo replays
        // its keys.
        return VisualIns::Other;
    }
    // A selection that cannot be replayed (void, absent, `gv`) reselects
    // the same size (`1v`).
    if atom_visual_redoable() {
        VisualIns::Keys
    } else {
        VisualIns::Other
    }
}

/// The `I`/`A` arm: run `op_insert`, which enters Insert mode.
fn run_block_insert(cmd_arg: &mut CmdArg, op: Op, lbr_saved: bool) {
    let restart_edit_save = RESTART_EDIT.get();
    RESTART_EDIT.set(Key::NUL);

    restore_lbr(lbr_saved);
    Buf::current().set_b_last_changedtick_i(Buf::current().b_changedtick());

    let (vis, vblock) = {
        let arg = op.read();
        (
            op_ins_visual(&arg, cmd_arg),
            arg.motion_type == MotionType::BlockWise,
        )
    };
    let session = atom_ins_start(Key::ascii(b'I'), cmd_arg.count1, vis, vblock);
    op.on_copy(|arg| op_insert(arg, cmd_arg.count1));
    atom_ins_end(session, false);

    // Back off again, so that formatting measures columns correctly.
    reset_lbr();
    auto_format(false, true);

    if RESTART_EDIT.get().is_nul() {
        RESTART_EDIT.set(restart_edit_save);
    } else {
        cmd_arg.outcome |= Outcome::COMMAND_BUSY;
    }
}
