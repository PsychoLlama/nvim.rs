//! A [`Context`]'s in-memory sections: the cursor, the buffer-local marks a
//! command leaves (`'[ '] '. '^`), the Visual area (`'< '>`, `gv`) and the
//! last command's counts. They are never encoded: one Context per
//! multicursor holds them, swapped in and out around each replay.
//!
//! A saved position is tracked by an extmark in namespace `nvim.context`,
//! so edits made before the load (other cursors' replays) shift it.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use super::{CTX_COUNT, CTX_CURSOR, CTX_MARKS, CTX_VISUAL, Context};
use crate::api::extmark::nvim_create_namespace;
use crate::cursor::check_pos;
use crate::eval::vars::{get_vim_var_nr, set_vim_var_nr};
use crate::extmark::{extmark_del_id, extmark_get_pos, extmark_set_pos};
use crate::global_cell::GlobalCell;
use crate::types::{ApiString, LineNr, Pos, Vv};
use crate::winlayer::{Buf, Win};

/// The `nvim.context` namespace; 0 until first asked for, as namespace ids
/// are user-observable.
static MARKS_NS: GlobalCell<u32> = GlobalCell::new(0);

/// The namespace of the extmarks tracking a Context's saved positions.
fn ctx_marks_ns() -> u32 {
    let ns = MARKS_NS.get();
    if ns != 0 {
        return ns;
    }
    let ns = u32::try_from(nvim_create_namespace(ApiString::from(c"nvim.context")))
        .expect("a namespace id is positive");
    MARKS_NS.set(ns);
    ns
}

/// Which of `ctx`'s tracked positions `flags` selects, in `pos_marks` order.
fn tracked(flags: c_int) -> [bool; 6] {
    let visual = flags & CTX_VISUAL != 0;
    let marks = flags & CTX_MARKS != 0;
    [visual, visual, marks, marks, marks, marks]
}

/// The tracked position `i` of `ctx` (`pos_marks` order).
fn position(ctx: &mut Context, i: usize) -> &mut Pos {
    match i {
        0 => &mut ctx.visual.vi_start,
        1 => &mut ctx.visual.vi_end,
        2 => &mut ctx.op_start,
        3 => &mut ctx.op_end,
        4 => &mut ctx.last_change.mark,
        _ => &mut ctx.last_insert.mark,
    }
}

/// Delete the extmarks tracking `ctx`'s positions (they died with the
/// buffer if it is gone).
pub(super) fn free_marks(ctx: &mut Context) {
    if let Some(buffer) = ctx.buf.and_then(|b| b.get()) {
        for &mark in ctx.pos_marks.iter().filter(|&&m| m != 0) {
            extmark_del_id(buffer, ctx_marks_ns(), mark);
        }
    }
    ctx.pos_marks = [0; 6];
}

/// Save the in-memory sections `flags` selects from the current window and
/// buffer.
pub(super) fn save(ctx: &mut Context, flags: c_int) {
    let win = Win::current();
    let buffer = win.buffer();
    if flags & (CTX_CURSOR | CTX_VISUAL | CTX_MARKS) != 0 {
        // Its extmarks live in its buffer: a Context is re-saved only there.
        assert!(
            ctx.buf.is_none_or(|b| b == buffer.id()),
            "a Context with positions is re-saved only in its own buffer"
        );
        ctx.buf = Some(buffer.id());
        ctx.pos = win.w_cursor();
    }
    if flags & CTX_CURSOR != 0 {
        ctx.curswant = (!win.w_set_curswant()).then(|| win.w_curswant());
    }
    if flags & CTX_COUNT != 0 {
        ctx.count = get_vim_var_nr(Vv::Count);
        ctx.count1 = get_vim_var_nr(Vv::Count1);
        ctx.prevcount = get_vim_var_nr(Vv::Prevcount);
    }
    if flags & CTX_VISUAL != 0 {
        ctx.visual = buffer.b_visual();
        ctx.visual_mode_eval = buffer.b_visual_mode_eval();
    }
    if flags & CTX_MARKS != 0 {
        let b = buffer.read();
        ctx.op_start = b.b_op_start;
        ctx.op_end = b.b_op_end;
        ctx.last_change = b.b_last_change.clone();
        ctx.last_insert = b.b_last_insert.clone();
    }
    // Track the positions by extmarks, so edits before the load shift them.
    for (i, wanted) in tracked(flags).into_iter().enumerate() {
        if !wanted {
            continue;
        }
        let mut p = *position(ctx, i);
        if p.lnum == LineNr::ZERO {
            // An unset mark has no extmark.
            if ctx.pos_marks[i] != 0 {
                extmark_del_id(buffer, ctx_marks_ns(), ctx.pos_marks[i]);
                ctx.pos_marks[i] = 0;
            }
            continue;
        }
        // Vim clamps a mark where it is used; an extmark needs a valid place.
        check_pos(buffer, &mut p);
        extmark_set_pos(
            buffer,
            ctx_marks_ns(),
            &mut ctx.pos_marks[i],
            p,
            true,
            true,
            false,
        );
    }
}

/// Load the in-memory sections `flags` selects into the current window and
/// the Context's buffer. The caller clamps the cursor.
pub(super) fn load(ctx: &mut Context, flags: c_int) {
    if flags & CTX_CURSOR != 0 {
        let win = Win::current();
        assert!(
            ctx.buf == Some(win.buffer().id()),
            "a Context's cursor is loaded in its own buffer"
        );
        win.set_w_cursor(ctx.pos);
        // Unset: derived from the position, like a new cursor's.
        match ctx.curswant {
            Some(curswant) => {
                win.set_w_curswant(curswant);
                win.set_w_set_curswant(false);
            }
            None => win.set_w_set_curswant(true),
        }
    }
    if flags & CTX_COUNT != 0 {
        set_vim_var_nr(Vv::Count, ctx.count);
        set_vim_var_nr(Vv::Count1, ctx.count1);
        set_vim_var_nr(Vv::Prevcount, ctx.prevcount);
    }
    let Some(buffer) = ctx.buf.and_then(|b| b.get()) else {
        return;
    };
    if flags & (CTX_VISUAL | CTX_MARKS) == 0 {
        return;
    }
    for (i, wanted) in tracked(flags).into_iter().enumerate() {
        let mark = ctx.pos_marks[i];
        if wanted && mark != 0 {
            // Shifted by edits since the save; a deleted mark keeps the
            // saved position.
            extmark_get_pos(buffer, ctx_marks_ns(), mark, position(ctx, i));
        }
    }
    load_buffer_marks(ctx, buffer, flags);
}

/// Write `ctx`'s Visual area and marks into `buffer`.
fn load_buffer_marks(ctx: &Context, buffer: Buf, flags: c_int) {
    let mut b = buffer.edit();
    if flags & CTX_VISUAL != 0 {
        b.b_visual = ctx.visual;
        b.b_visual_mode_eval = ctx.visual_mode_eval;
    }
    if flags & CTX_MARKS != 0 {
        b.b_op_start = ctx.op_start;
        b.b_op_end = ctx.op_end;
        b.b_last_change = ctx.last_change.clone();
        b.b_last_insert = ctx.last_insert.clone();
    }
    drop(b);
}
