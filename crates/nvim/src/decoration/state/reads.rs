//! What the drawing code reads off the [`DecorState`](super::DecorState):
//! small accessors, each one borrow.

#![forbid(unsafe_code)]

use super::{read_state, with_state};
use crate::decoration::defs::DecorRangeSlot;
use crate::decoration::{DECOR_KIND_VIRT_TEXT, SH_CONCEAL_CONT, V_POS_INLINE, with_decor_virt};
use crate::types::ScreenChar;
use crate::winlayer::Win;
use core::ffi::c_int;

/// Where the state stands, for the drawing code: the row it is on, the
/// active list `ranges_i[..current_end]`, the later-starting list
/// `ranges_i[future_begin..count]`, and the column the end-of-line virtual
/// texts start at (-1 for none yet).
#[derive(Copy, Clone, Debug)]
pub(crate) struct DecorLists {
    pub(crate) row: c_int,
    pub(crate) current_end: usize,
    pub(crate) future_begin: usize,
    pub(crate) count: usize,
    pub(crate) eol_col: c_int,
}

/// A copy of where the state stands; see [`DecorLists`].
#[inline]
pub(crate) fn decor_lists() -> DecorLists {
    read_state(|state| DecorLists {
        row: state.row,
        current_end: state.current_end,
        future_begin: state.future_begin,
        count: state.ranges_i.len(),
        eol_col: state.eol_col,
    })
}

/// Whether a range on the state's row draws inline virtual text at or
/// after byte `v` and is not drawn yet — in the active list or among the
/// ranges that start later.
///
/// The character loop asks this per character, so it is one borrow, and it
/// reads the store only for a range that could answer yes.
pub(crate) fn decor_inline_virt_from(v: isize) -> bool {
    read_state(|state| {
        let row = state.row;
        let count = state.ranges_i.len();
        let spans = [(0, state.current_end), (state.future_begin, count)];
        spans.into_iter().any(|(from, to)| {
            state.ranges_i[from..to].iter().any(|&slot| {
                let DecorRangeSlot::Range(item) = &state.slots[slot] else {
                    unreachable!("decor: a sorted index names a freed slot")
                };
                item.start_row == row
                    && item.kind == DECOR_KIND_VIRT_TEXT
                    && item.draw_col >= -1
                    && item.start_col as isize >= v
                    && with_decor_virt(item.data.virt(), |vt| {
                        vt.pos == V_POS_INLINE && vt.width != 0
                    })
            })
        })
    })
}

/// Moves where the next end-of-line virtual text goes.
#[inline]
pub(crate) fn set_decor_eol_col(eol_col: c_int) {
    with_state(|state| state.eol_col = eol_col);
}

/// The part of the last [`decor_redraw_col`] attribute that comes from
/// `hl_eol` ranges: what may draw where no buffer text shows.
#[inline]
pub(crate) fn decor_hl_eol_attr() -> c_int {
    read_state(|state| state.current_hl_eol)
}

/// What the last [`decor_redraw_col`] said about concealing: 0 not
/// concealed, 1 concealed, 2 the first cell of a concealed range; with the
/// replacement character and its attribute, for the first cell.
#[inline]
pub(crate) fn decor_conceal() -> (c_int, ScreenChar, c_int) {
    read_state(|state| (state.conceal, state.conceal_char, state.conceal_attr))
}

/// What the last [`decor_redraw_col`] said about spell checking: forced on,
/// forced off, or `None` for "as the window says".
#[inline]
pub(crate) fn decor_spell() -> Option<bool> {
    read_state(|state| state.spell)
}

/// What the last [`decor_redraw_col`] said about concealing, for measuring:
/// the conceal level (see [`decor_conceal`]), the last column the answer
/// holds through, and whether a stored (not ephemeral) mark conceals it --
/// "extmark-conceal", which reflows 'wrap'.
#[inline]
pub(crate) fn decor_conceal_extent() -> (c_int, c_int, bool) {
    read_state(|state| {
        (
            state.conceal,
            state.col_last,
            state.conceal_slot_i.is_some(),
        )
    })
}

/// Turns the (fresh) state into a measuring one: only conceal ranges are
/// added, and no virtual text. See [`super::decor_state_set_aside`].
pub(crate) fn decor_state_measure_conceal() {
    with_state(|state| state.conceal_only = true);
}

/// The character shown for concealed text: `cchar`, else 'listchars'
/// "conceal" or a space at 'conceallevel' 1, or NUL when the text is hidden.
/// Only the start of a concealed region shows one.
pub(crate) fn conceal_replacement(window: Win, is_start: bool, cchar: ScreenChar) -> ScreenChar {
    let cole = window.wo_cole();
    if !is_start || cole == 3 || (cchar == ScreenChar::EMPTY && cole != 1) {
        return ScreenChar::EMPTY;
    }
    if cchar != ScreenChar::EMPTY {
        return cchar;
    }
    let lcs = window.read().w_p_lcs_chars.conceal;
    if lcs != ScreenChar::EMPTY {
        lcs
    } else {
        ScreenChar::ascii(b' ')
    }
}

/// The replacement at the start of a concealed region the last
/// [`decor_redraw_col`] answered for, or NUL when it is fully hidden.
pub(crate) fn decor_conceal_char(window: Win) -> ScreenChar {
    let (conceal, cchar) = read_state(|state| (state.conceal, state.conceal_char));
    conceal_replacement(window, conceal > 1, cchar)
}

/// The extmark-conceal replacement at buffer column `col`, and its highlight
/// (zero for the default). Call after [`decor_redraw_col`].
pub(crate) fn decor_extconceal_char(window: Win, col: c_int) -> (ScreenChar, c_int) {
    let found = read_state(|state| {
        let slot = state.conceal_slot_i?;
        let DecorRangeSlot::Range(r) = &state.slots[slot] else {
            unreachable!("decor: the conceal slot names a freed slot")
        };
        let sh = r.data.highlight();
        let is_start =
            r.start_row == state.row && r.start_col == col && sh.flags & SH_CONCEAL_CONT == 0;
        Some((is_start, sh.conceal_char, r.attr_id))
    });
    let Some((is_start, cchar, attr_id)) = found else {
        return (ScreenChar::EMPTY, 0);
    };
    let replacement = conceal_replacement(window, is_start, cchar);
    let attr = if replacement != ScreenChar::EMPTY && cchar != ScreenChar::EMPTY {
        attr_id
    } else {
        0
    };
    (replacement, attr)
}
