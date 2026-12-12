//! A region as per-line segments: `getregionpos()`'s geometry, shared with
//! the multicursor selection preview (upstream's `getregionpos_prep()` and
//! `getregionpos_line()` in `ops.c`).
//!
//! Original: `src/nvim/ops.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use crate::cstr;
use crate::mbyte::{cluster_len, head_off};
use crate::memline::Lines;
use crate::normal::defs::{MotionType, OpArg};
use crate::normal::unadjust_for_sel_inner;
use crate::ops::{BlockDef, OpType, block_def, charwise_block_def, reset_lbr, restore_lbr};
use crate::pos::{equalpos, lt};
use crate::state::mode::VIRTUAL_OP;
use crate::types::{ColNr, LineNr, Pos};
use crate::winlayer::{Buf, Win};

/// A region prepped for per-line extraction ([`getregionpos_line`]).
#[derive(Debug)]
pub(crate) struct Region {
    /// The upper-left corner, after the swap and the exclusivity
    /// adjustment.
    pub(crate) p1: Pos,
    /// The lower-right corner, on the last byte of its character.
    pub(crate) p2: Pos,
    /// Charwise: whether `p2`'s character is part of the region.
    pub(crate) inclusive: bool,
    pub(crate) region_type: MotionType,
    /// Blockwise: the block's columns, which [`block_def`] reads per line.
    pub(crate) op: OpArg,
}

/// Prep the region from `p1` to `p2` (zero-based columns, in the current
/// buffer) for per-line extraction: order the corners, apply `exclusive`
/// ('selection'), and move `p2` to the last byte of its character.
/// Blockwise, a `block_width` > 0 sets the width, else the corners decide
/// it. Reads `VIRTUAL_OP`.
pub(crate) fn getregionpos_prep(
    mut p1: Pos,
    mut p2: Pos,
    region_type: MotionType,
    exclusive: bool,
    block_width: c_int,
) -> Region {
    let mut inclusive = true;
    if !lt(p1, p2) {
        core::mem::swap(&mut p1, &mut p2);
    }
    let mut op = OpArg::ZERO;
    if region_type == MotionType::CharWise {
        if exclusive && !equalpos(p1, p2) {
            // Backing up to the previous line makes it exclusive.
            inclusive = !unadjust_for_sel_inner(&mut p2);
        }
        // An inclusive region ending on the line terminator does not
        // actually cover a character, unless 'virtualedit' is on.
        if inclusive && VIRTUAL_OP.get() == Some(false) && byte_at(p2) == b'\0' {
            inclusive = false;
        }
    } else if region_type == MotionType::BlockWise {
        op = block_oparg(p1, p2, exclusive, block_width);
    }

    // Extend the far corner over the rest of a multibyte character.
    let l = cluster_at(p2);
    if l > ColNr::new(1) {
        p2.col += (l - 1).get();
    }
    Region {
        p1,
        p2,
        inclusive,
        region_type,
        op,
    }
}

/// The byte at `pos` of the current buffer, NUL at the end of its line.
fn byte_at(pos: Pos) -> u8 {
    let mut lines = Buf::current().lines();
    cstr::byte_at(&lines.line(pos.lnum), usize::try_from(pos.col).unwrap_or(0))
}

/// How many bytes the grapheme cluster at `pos` takes, 0 at the end of the
/// line -- which is what `utfc_ptr2len` answered for the terminator.
fn cluster_at(pos: Pos) -> ColNr {
    let mut lines = Buf::current().lines();
    let line = lines.line(pos.lnum);
    let at = usize::try_from(pos.col).unwrap_or(0);
    if at >= line.len() {
        return ColNr::ZERO;
    }
    ColNr::try_from(cluster_len(&line[at..])).unwrap_or(ColNr::ZERO)
}

/// The operator argument a blockwise region needs, which is what
/// `block_prep` reads per line.
/// `p1` and `p2` name positions in the current buffer.
fn block_oparg(p1: Pos, p2: Pos, exclusive: bool, block_width: c_int) -> OpArg {
    // 'linebreak' is turned off around the virtual-column measurements so
    // that a wrapped line does not change where the block's edges are.
    let lbr_saved = reset_lbr();
    let (sc1, ec1) = Win::current().virtual_vcol_span_at(p1);
    let (sc2, ec2) = Win::current().virtual_vcol_span_at(p2);
    restore_lbr(lbr_saved);
    let start_vcol = sc1.min(sc2);
    OpArg {
        motion_type: MotionType::BlockWise,
        inclusive: true,
        op_type: OpType::Nop,
        start: p1,
        end: p2,
        start_vcol,
        end_vcol: if block_width > 0 {
            // An explicit width wins over where the corners landed.
            start_vcol + block_width - 1
        } else if exclusive && ec1 < sc2 && sc2 > ColNr::ZERO && ec2 > ec1 {
            // Exclusive: the far corner's own column is not covered.
            sc2 - 1
        } else {
            ec1.max(ec2)
        },
        ..OpArg::ZERO
    }
}

/// Where a block description's text starts in its line: its column, or the
/// line's start for a charwise block that begins past the end.
pub(crate) fn text_start(bd: &BlockDef, line: &[u8]) -> usize {
    usize::try_from(bd.textcol)
        .ok()
        .filter(|&at| at <= line.len())
        .unwrap_or(0)
}

/// The segment of region `r` on line `lnum` of the current buffer: its
/// start and end, one-based columns with a virtual offset. Without
/// `allow_eol` a segment past the line's end is column 0 ("nothing here").
pub(crate) fn getregionpos_line(r: &Region, lnum: LineNr, allow_eol: bool) -> (Pos, Pos) {
    let (mut p1, mut p2) = line_corners(r, lnum);
    let line_len = ColNr::from_index(Lines::current().line(lnum).len());
    clamp_corners(&mut p1, &mut p2, line_len, allow_eol);
    p1.lnum = lnum;
    p2.lnum = lnum;
    (p1, p2)
}

/// Where the region starts and ends on one line, in one-based columns with
/// a virtual offset.
fn line_corners(r: &Region, lnum: LineNr) -> (Pos, Pos) {
    if r.region_type == MotionType::LineWise {
        // A linewise region always covers the whole line.
        return (
            Pos {
                col: ColNr::new(1),
                ..Pos::NOWHERE
            },
            Pos {
                col: ColNr::MAX,
                ..Pos::NOWHERE
            },
        );
    }
    let mut bd = if r.region_type == MotionType::BlockWise {
        block_def(&r.op, lnum)
    } else {
        charwise_block_def(r.p1, r.p2, lnum, r.inclusive)
    };
    // The one-based column of the character before the block's text.
    let before_text = |bd: &BlockDef| {
        let mut lines = Lines::current();
        let line = lines.line(lnum);
        let at = text_start(bd, &line);
        let prev = if at == 0 {
            0
        } else {
            at - head_off(&line, at - 1) - 1
        };
        drop(line);
        ColNr::from_index(prev) + 1
    };

    let mut p1 = Pos::NOWHERE;
    if bd.is_one_char {
        if r.region_type == MotionType::BlockWise {
            p1.col = before_text(&bd);
            p1.coladd = bd.start_char_vcols - (bd.start_vcol - r.op.start_vcol);
        } else {
            p1.col = r.p1.col + 1;
            p1.coladd = r.p1.coladd;
        }
    } else if r.region_type == MotionType::BlockWise && r.op.start_vcol > bd.start_vcol {
        // The block starts inside a character that begins before it.
        p1.col = ColNr::MAX;
        p1.coladd = r.op.start_vcol - bd.start_vcol;
        bd.is_one_char = true;
    } else if bd.startspaces > 0 {
        p1.col = before_text(&bd);
        p1.coladd = bd.start_char_vcols - bd.startspaces;
    } else {
        p1.col = bd.textcol + 1;
    }

    let mut p2 = Pos::NOWHERE;
    if bd.is_one_char {
        p2.col = p1.col;
        p2.coladd = p1.coladd + bd.startspaces + bd.endspaces;
    } else if bd.endspaces > 0 {
        p2.col = bd.textcol + bd.textlen + 1;
        p2.coladd = bd.endspaces;
    } else {
        p2.col = bd.textcol + bd.textlen;
    }
    (p1, p2)
}

/// Pull both corners back onto the line. Without `eol` a corner past the
/// last byte collapses to zero — "nothing here" — rather than to the line
/// end.
fn clamp_corners(p1: &mut Pos, p2: &mut Pos, line_len: ColNr, allow_eol: bool) {
    if !allow_eol && p1.col > line_len {
        p1.col = ColNr::ZERO;
        p1.coladd = 0;
    } else if p1.col > line_len + 1 {
        p1.col = line_len + 1;
    }
    if !allow_eol && p2.col > line_len {
        // The end follows the start into "nothing here".
        p2.col = if p1.col == ColNr::ZERO {
            ColNr::ZERO
        } else {
            line_len
        };
        p2.coladd = 0;
    } else if p2.col > line_len + 1 {
        p2.col = line_len + 1;
    }
}
