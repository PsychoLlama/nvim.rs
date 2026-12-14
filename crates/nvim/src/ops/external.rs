//! The two operators that hand the region to someone else.
//!
//! [`op_colon`] builds a `:` command line with the region's line range already
//! filled in and *stuffs* it into the read buffer -- it does not run anything,
//! `do_cmdline` does the rest once the main loop reads what was queued. That
//! is the whole of `:` in Visual mode, and also how `=` and `gq` reach an
//! external program, because 'equalprg'/'formatprg' turn them into a `!`
//! filter command.
//!
//! [`op_function`] is `g@`: it sets `'[`/`']` to the region and calls
//! 'operatorfunc' with `"line"`, `"char"` or `"block"`; the garbage
//! collector's mark hook for that option's callback lives here too.

#![forbid(unsafe_code)]

use crate::eval::typval::TV_INITIAL_VALUE;
use crate::normal::defs::MotionType;
use crate::option::vars::{P_FP, P_OPFUNC};
use crate::types::CopyId;
use crate::types::Key;
use crate::winlayer::{Buf, Win};
use core::ffi::c_int;

use super::*;
use crate::ex_docmd::{DoCmdOpts, LineSource, cmdmod_has, do_cmdline};
use crate::input::cmdatom::atom_suppress;
use crate::input::{RedoState, restore_redobuff, save_redobuff};
use crate::normal::exec_stuffed;
use crate::optionstr::{OptString, OptStringRef};

/// `:` for a Visual region, and the `!` filter `=` and `gq` fall back to.
///
/// Stuffs the `:[range]...` command line and runs it here; for `:` and `!`
/// the user types the rest after the stuffed part. The range is spelled the
/// way a human would type it (`.`, `$`, `.+N`) so that `:` in the
/// command-line history reads well and can be repeated.
pub(crate) fn op_colon(op: &OpArg) {
    if op.is_visual {
        stuff_readbuf(b"'<,'>");
    } else {
        // Make the range look nice, so it can be repeated.
        if op.start.lnum == Win::current().cursor().lnum() {
            stuff_readbuf_char(Key::ascii(b'.'));
        } else {
            stuff_readbuf_number(op.start.lnum.get());
        }

        // When using !! on a closed fold the range ".!" works best to
        // operate on: it is made the whole closed fold later.
        let end_of_start_fold = Win::current().fold_last(op.start.lnum);
        if op.end.lnum != op.start.lnum && op.end.lnum != end_of_start_fold {
            // Make it a range with the end line.
            stuff_readbuf_char(Key::ascii(b','));
            if op.end.lnum == Win::current().cursor().lnum() {
                stuff_readbuf_char(Key::ascii(b'.'));
            } else if op.end.lnum == Buf::current().line_count() {
                stuff_readbuf_char(Key::ascii(b'$'));
            } else if op.start.lnum == Win::current().cursor().lnum()
                // Not ".+number" for a closed fold: that would count the
                // folded lines twice.
                && !Win::current().fold_span(op.end.lnum).0
            {
                stuff_readbuf(b".+");
                stuff_readbuf_number(op.line_count - 1);
            } else {
                stuff_readbuf_number(op.end.lnum.get());
            }
        }
    }
    if op.op_type != OpType::Colon {
        stuff_readbuf(b"!");
    }
    if op.op_type == OpType::Indent {
        stuff_readbuf(get_equalprg().as_cstr().to_bytes());
        stuff_readbuf(b"\n");
    } else if op.op_type == OpType::Format {
        if c_int::from(Buf::current().read().b_p_fp.first_byte()) != 0 {
            let arg = Buf::current().read().b_p_fp.cstr().to_bytes().to_vec();
            stuff_readbuf(&arg);
        } else if P_FP.first_byte() != 0 {
            p_fp(|fp| stuff_readbuf(fp.to_bytes()));
        } else {
            stuff_readbuf(b"fmt");
        }
        // The trailing `']` puts the cursor back at the end of the range
        // once the filter has replaced it.
        stuff_readbuf(b"\n']");
    }

    // A failed command has given its message.
    let _ = do_cmdline(None, Some(&mut LineSource::Typed), DoCmdOpts::NONE);
    // Keys stuffed past the command line (`']` for `gq`): internal cleanup,
    // not an atom of their own.
    atom_suppress(true);
    exec_stuffed(None);
    atom_suppress(false);
}

/// Mark the 'operatorfunc' callback with `copy_id` so the collector keeps it.
pub fn set_ref_in_opfunc(copy_id: CopyId) -> bool {
    P_OPFUNC.with(|cb| set_ref_in_callback(cb, copy_id, None, None))
}

/// `g@` -- call 'operatorfunc' with the region in `'[`/`']`.
///
/// The callback runs arbitrary Vimscript, so everything it might reasonably
/// want to change is saved and restored around it: 'virtualedit' (through
/// `VIRTUAL_OP`, which would otherwise pin the old value) and `FINISH_OP`, so
/// that `mode()` answers what the user sees rather than "an operator is
/// pending" -- and the redo, which the `g@` prepped. `:lockmarks` restores
/// the marks afterwards.
pub(crate) fn op_function(op: &OpArg) {
    let orig_start: Pos = Buf::current().b_op_start();
    let orig_end: Pos = Buf::current().b_op_end();

    if !P_OPFUNC.is_set() {
        emsg(gettext(c"E774: 'operatorfunc' is empty"));
        return;
    }

    // Set '[ and '] to the text to be operated on.
    Buf::current().set_b_op_start(op.start);
    Buf::current().set_b_op_end(op.end);
    if op.motion_type == MotionType::CharWise && !op.inclusive {
        // Exclude the end position; a block includes its corner.
        let mut end = Buf::current().b_op_end();
        decl(&mut end);
        Buf::current().set_b_op_end(end);
    }

    let kind = match op.motion_type {
        MotionType::LineWise => c"line",
        MotionType::BlockWise => c"block",
        _ => c"char",
    };
    // A copy of the static name, which the array owns and releases.
    let argv = [TypVal::string_from(kind.to_bytes())];

    // Reset virtual_op so that 'virtualedit' can be changed in the
    // function, and finish_op so that mode() returns the right value.
    let save_virtual_op: Option<bool> = VIRTUAL_OP.get();
    VIRTUAL_OP.set(None);
    let save_finish_op: bool = FINISH_OP.get();
    FINISH_OP.set(false);

    // A second reference, so that the call holds no borrow of the cell: the
    // function may set 'operatorfunc' again.
    let mut callback = P_OPFUNC.get();
    // Keep the prepped `g@` redo from the callback's own commands, as a
    // Vimscript function call does.
    let mut save_redo = RedoState::default();
    save_redobuff(&mut save_redo);
    let mut rettv: TypVal = TV_INITIAL_VALUE;
    if callback_call(&callback, &argv, &mut rettv) == Ok(true) {
        tv_clear(&mut rettv);
    }
    restore_redobuff(&mut save_redo);
    callback.clear();

    VIRTUAL_OP.set(save_virtual_op);
    FINISH_OP.set(save_finish_op);
    if cmdmod_has(CmdModFlags::LOCKMARKS) {
        Buf::current().set_b_op_start(orig_start);
        Buf::current().set_b_op_end(orig_end);
    }
}
