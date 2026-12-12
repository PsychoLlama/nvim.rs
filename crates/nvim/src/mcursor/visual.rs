//! The Visual side: the fake selections a dry run of the pending selection
//! keys shows at each cursor (upstream's `mc_vsel_*`).
//!
//! Selection keys never edit, so they are never cascaded for real: after
//! each command of a Visual session the pending tail (the session's
//! uncascaded keys) runs at each cursor inside a replay sandbox, with
//! autocommands and `vim.on_key()` blocked and errors silenced, and the
//! selection it makes is drawn as extmarks (namespace
//! `nvim.multicursor.visual`), the selection's end as a cursor
//! (`nvim.multicursor.cursor`). Only the edit-bearing spans of the session
//! cascade (`atom_visual_span_flush`).

#![forbid(unsafe_code)]

use super::cascade::{
    mc_cleanup, mc_ctx_load, mc_sandbox_enter, mc_sandbox_leave, peek_cursor, store_positions,
};
use super::{LazyNs, MC, mc_buf_has_cursors, mc_count, mc_cur_resolve};
use crate::api::vim::nvim_feedkeys;
use crate::autocmd::{block_autocmds, unblock_autocmds};
use crate::decoration::DECOR_HIGHLIGHT_INLINE_INIT;
use crate::decoration::defs::{DecorHighlightInline, DecorInline};
use crate::extmark::mark::mark_tag;
use crate::extmark::{extmark_clear, extmark_set_pos};
use crate::highlight_group::syn_check_group;
use crate::input::cmdatom::CmdAtom;
use crate::input::{block_on_key, unblock_on_key};
use crate::memline::ml_get_len;
use crate::message::state::EMSG_SILENT;
use crate::normal::defs::MotionType;
use crate::normal::{VisualMode, set_visual_active, visual_active, visual_anchor, visual_mode};
use crate::ops::{getregionpos_line, getregionpos_prep};
use crate::option::vars::P_SEL;
use crate::state::mode::VIRTUAL_OP;
use crate::state::virtual_active;
use crate::types::{ApiString, ColNr, LineNr, Pos};
use crate::winlayer::{Buf, Win};

/// The selection-end cursors. While they exist they are where the cursors
/// are shown; `nvim.multicursor` holds the selection anchors.
static NS_VCUR: LazyNs = LazyNs::new(c"nvim.multicursor.cursor");
/// The fake Visual selections.
static NS_VSEL: LazyNs = LazyNs::new(c"nvim.multicursor.visual");

/// Remove the fake selections: clear their namespaces.
pub(crate) fn mc_vsel_clear() {
    let shown = MC.with_mut(|s| s.vsel_buf.take());
    if let Some(buffer) = shown.and_then(|b| b.get()) {
        let (l, c) = (LineNr::MAX.get(), ColNr::MAX);
        extmark_clear(buffer, NS_VSEL.get(), 0, ColNr::ZERO, l, c);
        extmark_clear(buffer, NS_VCUR.get(), 0, ColNr::ZERO, l, c);
    }
}

/// Store a fake selection (end-exclusive) as an extmark.
fn mc_vsel_mark(start_lnum: LineNr, start_col: ColNr, end_lnum: LineNr, end_col: ColNr) {
    let hl = DecorHighlightInline {
        hl_id: syn_check_group(b"MCursorVisual"),
        ..DECOR_HIGHLIGHT_INLINE_INIT
    };
    let mut mark = 0;
    Buf::current().set_extmark(
        NS_VSEL.get(),
        Some(&mut mark),
        start_lnum.get() - 1,
        start_col,
        end_lnum.get() - 1,
        end_col,
        DecorInline::Hl(hl),
        mark_tag::DECOR_HL,
        false,
        false,
        true,
        false,
    );
}

/// A selection-end cursor at `pos`; the anchor extmark stays put (where the
/// eventual replay starts).
fn mc_vsel_cursor(pos: Pos) {
    let mut mark = 0;
    extmark_set_pos(
        Buf::current(),
        NS_VCUR.get(),
        &mut mark,
        pos,
        false,
        true,
        true,
    );
}

/// Show a fake Visual selection at each cursor, by a dry run of the pending
/// `span`. May drop a cursor (`gv` with no Visual area there).
///
/// The keys must not edit the buffer (upstream #42005).
pub(crate) fn mc_vsel_refresh(span: &CmdAtom) {
    mc_vsel_clear();
    let keys = match span.keys.as_deref() {
        Some(keys) if !keys.is_empty() => keys,
        _ => return,
    };
    let buffer = Buf::current();
    if !mc_buf_has_cursors(buffer) {
        return;
    }
    MC.with_mut(|s| s.vsel_buf = Some(buffer.id()));
    // The primary-overlapping cursor: not replayed, it follows the primary.
    let origin_buf = span.origin.buf.get().map(|b| b.id());
    let mut scratch = Pos::NOWHERE;
    let overlap = if mc_cur_resolve(origin_buf, span.origin.mcursor, &mut scratch) {
        span.origin.mcursor
    } else {
        0
    };
    if overlap != 0 {
        // Shown at the primary's selection end (else, with no other
        // selection ends, it shows at its anchor).
        mc_vsel_cursor(Win::current().w_cursor());
    }

    // The primary's state (its selection included) is set aside, as for a
    // replay.
    let sb = mc_sandbox_enter(false);
    block_autocmds();
    block_on_key();
    EMSG_SILENT.set(EMSG_SILENT.get() + 1);

    let mut idx = 0;
    while idx < mc_count() {
        dry_run(idx, span, keys, overlap);
        idx += 1;
    }

    EMSG_SILENT.set(EMSG_SILENT.get() - 1);
    unblock_on_key();
    unblock_autocmds();
    mc_sandbox_leave(sb);
    // Sweep the cursors `mc_ctx_load` dropped.
    mc_cleanup(false, None, 0);
}

/// Run `keys` at cursor `idx` and draw the selection they make there.
fn dry_run(idx: usize, span: &CmdAtom, keys: &[u8], overlap: u32) {
    let Some(mut ctx) = peek_cursor(idx) else {
        return;
    };
    let loaded = mc_ctx_load(&mut ctx, span, overlap);
    // The load refreshed the cached positions, in place upstream.
    store_positions(idx, &ctx);
    if loaded.is_none() {
        return; // Not replayed.
    }
    nvim_feedkeys(
        ApiString::from_bytes(keys),
        ApiString::from_bytes(b"nix"),
        false,
    );
    if !visual_active() {
        return;
    }
    let win = Win::current();
    let mode = visual_mode();
    let motion_type = if mode == VisualMode::LINE {
        MotionType::LineWise
    } else if mode == VisualMode::BLOCK {
        MotionType::BlockWise
    } else {
        MotionType::CharWise
    };
    // Left set, as upstream's `virtual_op = virtual_active(curwin)`.
    VIRTUAL_OP.set(Some(virtual_active(win)));
    let exclusive = P_SEL.first_byte() == b'e';
    let mut region = getregionpos_prep(visual_anchor(), win.w_cursor(), motion_type, exclusive, 0);
    let (s, e) = (region.p1, region.p2);
    match motion_type {
        MotionType::LineWise => mc_vsel_mark(s.lnum, ColNr::ZERO, e.lnum, ml_get_len(e.lnum)),
        MotionType::BlockWise => {
            if win.w_curswant() == ColNr::MAX {
                // `$`: to the end of every line.
                region.op.end_vcol = ColNr::MAX;
            }
            // One range per line.
            for lnum in s.lnum.through(e.lnum) {
                // One-based columns.
                let (rs, re) = getregionpos_line(&region, lnum, false);
                if rs.col > ColNr::ZERO {
                    // Else no part of the block is on this line.
                    mc_vsel_mark(lnum, rs.col - 1, lnum, re.col);
                }
            }
        }
        _ => {
            // `e` is on the last byte of the last character, or on the NUL
            // (the end-of-line cell is selected).
            mc_vsel_mark(s.lnum, s.col, e.lnum, e.col + 1);
        }
    }
    mc_vsel_cursor(win.w_cursor());
    set_visual_active(false);
}

/// `buffer` was freed: the fake selections in it died with it.
pub(super) fn mc_vsel_buf_freed(buffer: Buf) {
    MC.with_mut(|s| {
        if s.vsel_buf == Some(buffer.id()) {
            s.vsel_buf = None;
        }
    });
}
