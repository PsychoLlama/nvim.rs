#![forbid(unsafe_code)]

//! Extmark-conceal in the layout: conceal from stored (not ephemeral)
//! extmarks, treesitter's included, reflows 'wrap'.
//!
//! Measuring a line copies the row's extmark-conceal into [`ConcealSpans`]
//! ([`line_conceal_spans`]), after running the `_on_conceal` providers, so
//! rows not yet drawn are measured concealed. A walk seated on the spans
//! ([`CharsizeArg::new_extconceal`]) counts the hidden cells in
//! [`CharsizeArg::extconceal_off`]: `vcol - extconceal_off` is the
//! "displayed vcol" that places wrap prefixes, 'linebreak' and line heights,
//! while `getvcol()`, marks and 'virtualedit' keep the raw vcol.
//! [`extconceal_vcol_map`] maps between the two.
//!
//! `:syntax`, `matchadd()` and ephemeral conceal exist only while drawing,
//! so measuring cannot see them: the drawing code hides their cells and
//! keeps the raw layout.
//!
//! Rows without conceal marks take the fast path: everything here first asks
//! [`line_has_extconceal`], which reads no marktree.

use super::*;
use crate::decoration::{
    MT_META_CONCEAL, decor_conceal_char, decor_conceal_extent, decor_redraw_col, decor_redraw_line,
    decor_row_has_conceal, decor_state_measure_conceal, decor_state_restore, decor_state_set_aside,
};
use crate::decoration_provider::decor_providers_invoke_conceal;
use crate::drawscreen::conceal_cursor_reveals_line;
use crate::grid::schar_get_first_byte;
use crate::memline::ml_get_buf_len;
use crate::types::ScreenChar;

/// Extmark-conceal of a line as one disjoint byte range, in order with the
/// others of the line. A copy, so a callback that changes the marktree
/// cannot invalidate it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConcealSpan {
    pub start_col: c_int,
    /// The byte after the range.
    pub end_col: c_int,
    /// Shown at `start_col` (see `conceal_replacement`), or NUL.
    pub replacement: ScreenChar,
}

/// The extmark-conceal of a line, see [`conceal_spans_collect`].
pub(crate) type ConcealSpans = Vec<ConcealSpan>;

/// Whether extmark-conceal may hide cells on line `lnum` of `window` (see
/// [`has_extconceal`]), and 'concealcursor' does not reveal the line.
/// Cheap: reads no marktree.
pub(crate) fn line_has_extconceal(window: Win, lnum: LineNr) -> bool {
    lnum > LineNr::ZERO
        && lnum <= window.buffer().line_count()
        && has_extconceal(window)
        && !conceal_cursor_reveals_line(window, lnum)
}

/// Whether extmark-conceal, including marks an `_on_conceal` provider adds on
/// demand, may change the layout of `window`.
pub(crate) fn has_extconceal(window: Win) -> bool {
    window.wo_wrap() != 0
        && window.wo_cole() > 0
        && (window.buffer().meta_total(MT_META_CONCEAL) != 0
            || window.buffer().read().b_conceal_providers > 0)
}

/// The extmark-conceal of line `lnum` of `window`, after running its
/// `_on_conceal` provider -- which may change the buffer's lines, so read
/// the line after this. Empty (and unallocated) for a line without any.
pub(crate) fn line_conceal_spans(window: Win, lnum: LineNr) -> ConcealSpans {
    let mut spans = ConcealSpans::new();
    if line_has_extconceal(window, lnum) {
        decor_providers_invoke_conceal(window, (lnum - 1).get(), false);
        conceal_spans_collect(window, (lnum - 1).get(), &mut spans);
    }
    spans
}

/// Collects the extmark-conceal of row `row` into `spans`, without invoking
/// `_on_conceal`.
///
/// The decoration state is one global cell, so the drawing walk in it is put
/// aside for a measuring one and put back after.
pub(crate) fn conceal_spans_collect(window: Win, row: c_int, spans: &mut ConcealSpans) {
    if !decor_row_has_conceal(window, row) {
        return;
    }
    let len = ml_get_buf_len(window.buffer(), LineNr::new(row + 1)).get();
    let saved = decor_state_set_aside();
    decor_state_measure_conceal();
    window.decor_redraw_reset();
    decor_redraw_line(window, row);
    // The state holds from `col` through its last column; include the NUL,
    // which a multiline mark can conceal.
    let mut col = 0;
    while col <= len {
        decor_redraw_col(window, col, -1, false, len);
        let (conceal, col_last, _) = decor_conceal_extent();
        if conceal != 0 {
            // A continuation (no replacement of its own) extends the
            // previous span.
            match spans.last_mut() {
                Some(last) if conceal == 1 && last.end_col == col => last.end_col = col_last + 1,
                _ => spans.push(ConcealSpan {
                    start_col: col,
                    end_col: col_last + 1,
                    replacement: decor_conceal_char(window),
                }),
            }
        }
        col = col_last.max(col) + 1;
    }
    decor_state_restore(saved);
}

/// The span of `spans` containing byte `col`.
#[inline]
pub(super) fn conceal_span_at(spans: &[ConcealSpan], col: c_int) -> Option<&ConcealSpan> {
    let i = spans.partition_point(|span| span.end_col <= col);
    spans.get(i).filter(|span| span.start_col <= col)
}

/// The replacement shown for the character at byte `col` of `span`, or NUL
/// when it is hidden.
#[inline]
pub(super) fn conceal_span_char(span: &ConcealSpan, col: c_int) -> ScreenChar {
    if span.start_col == col {
        span.replacement
    } else {
        ScreenChar::EMPTY
    }
}

/// Cells of the character's own `width` at byte `col` that `span` hides.
#[inline]
pub(super) fn conceal_span_hidden(span: Option<&ConcealSpan>, col: c_int, width: c_int) -> c_int {
    let Some(span) = span else {
        return 0;
    };
    let replacement = conceal_span_char(span, col);
    if replacement == ScreenChar::EMPTY {
        width
    } else {
        width - schar_cells(replacement)
    }
}

/// The first displayed byte of the character at byte `col` of `line`, whose
/// extmark-conceal is `spans`: a replacement or the text itself. NUL when
/// it is hidden.
pub(crate) fn conceal_disp_byte_in(spans: &[ConcealSpan], line: &[u8], col: usize) -> u8 {
    let at = c_int::try_from(col).unwrap_or(c_int::MAX);
    let Some(span) = conceal_span_at(spans, at) else {
        return byte_at(line, col);
    };
    let replacement = conceal_span_char(span, at);
    if replacement == ScreenChar::EMPTY {
        0
    } else {
        schar_get_first_byte(replacement)
    }
}

impl<'a> CharsizeArg<'a> {
    /// Like [`CharsizeArg::new`], but extmark-conceal hides cells: `spans`
    /// is line `lnum`'s, from [`line_conceal_spans`] (called before `line`
    /// was read).
    #[inline(always)]
    pub(crate) fn new_extconceal(
        window: Win,
        lnum: LineNr,
        line: &'a [u8],
        spans: &'a [ConcealSpan],
    ) -> (Self, CharsizeKind) {
        let (mut csarg, kind) = Self::new(window, lnum, line);
        if spans.is_empty() {
            return (csarg, kind);
        }
        csarg.extconceal = Some(spans);
        (csarg, CharsizeKind::Regular)
    }
}

/// Converts the displayed cell at `disp_vcol` (see
/// [`CharsizeArg::extconceal_off`]) to its raw vcol. `MAXCOL` stays `MAXCOL`.
pub(crate) fn disp_vcol2vcol(window: Win, lnum: LineNr, disp_vcol: ColNr) -> ColNr {
    if disp_vcol == ColNr::MAX {
        return ColNr::MAX;
    }
    let mapped = extconceal_vcol_map(window, lnum, int64_t::from(disp_vcol.get()), false, true);
    ColNr::new(c_int::try_from(mapped.min(int64_t::from(MAXCOL - 1))).unwrap_or(0))
}

/// Converts the raw cell at `vcol` to its displayed vcol (see
/// [`disp_vcol2vcol`]).
pub(crate) fn vcol2disp_vcol(window: Win, lnum: LineNr, vcol: ColNr) -> ColNr {
    if vcol == ColNr::MAX {
        return ColNr::MAX;
    }
    let mapped = extconceal_vcol_map(window, lnum, int64_t::from(vcol.get()), true, true);
    ColNr::new(c_int::try_from(mapped.min(int64_t::from(MAXCOL - 1))).unwrap_or(0))
}

/// Like [`linetabsize`], but leaves out the cells extmark-conceal hides.
pub(crate) fn linetabsize_disp(window: Win, lnum: LineNr) -> c_int {
    let spans = line_conceal_spans(window, lnum);
    let mut lines = window.buffer().lines();
    let line = lines.line(lnum);
    let (mut csarg, kind) = CharsizeArg::new_extconceal(window, lnum, &line, &spans);
    let size = match kind {
        CharsizeKind::Fast => linesize_fast(&csarg, 0, ColNr::MAX),
        CharsizeKind::Regular => linesize_regular(&mut csarg, 0, ColNr::MAX),
    };
    drop(line);
    size
}

/// Like [`linetabsize_disp`], but counts the 'listchars' "eol".
pub(crate) fn linetabsize_disp_eol(window: Win, lnum: LineNr) -> c_int {
    let eol = window.wo_list() != 0 && window.read().w_p_lcs_chars.eol != ScreenChar::EMPTY;
    linetabsize_disp(window, lnum) + c_int::from(eol)
}

/// Maps `target` on line `lnum` between raw and displayed vcols (see
/// [`CharsizeArg::extconceal_off`]).
///
/// `to_disp` maps raw to displayed, else displayed to raw. With `cell`,
/// `target` is a cell (and stays in its character), else the boundary
/// before it.
pub(super) fn extconceal_vcol_map(
    window: Win,
    lnum: LineNr,
    target: int64_t,
    to_disp: bool,
    cell: bool,
) -> int64_t {
    if target < int64_t::from(!cell) || !line_has_extconceal(window, lnum) {
        return target;
    }
    let spans = line_conceal_spans(window, lnum);
    if spans.is_empty() {
        return target;
    }
    let mut lines = window.buffer().lines();
    let line = lines.line(lnum);

    // Walk the line in both layouts, `rawarg` without extmark-conceal and
    // `csarg` with it, counting positions of `target`'s kind in `from` and
    // of the other kind in `to`.
    let (mut csarg, _) = CharsizeArg::new_extconceal(window, lnum, &line, &spans);
    let (mut rawarg, _) = CharsizeArg::new(window, lnum, &line);
    let mut raw_vcol: int64_t = 0;
    let mut vcol: int64_t = 0;
    let mut from: int64_t = 0;
    let mut to: int64_t = 0;
    let mut at = 0;
    let mut chr = c_char_info(&line, 0);
    let narrow = |v: int64_t| ColNr::new(c_int::try_from(v).unwrap_or(MAXCOL));
    while (from < target || !to_disp) && !ends_at(&line, at, chr) {
        let raw = charsize_regular(&mut rawarg, at, narrow(raw_vcol), chr.value);
        let cs = charsize_regular(&mut csarg, at, narrow(vcol), chr.value);
        let hidden = cs.hidden;
        let raw_width = int64_t::from(raw.width);
        let disp_width = int64_t::from(cs.width - hidden);
        let (from_width, to_width) = if to_disp {
            (raw_width, disp_width)
        } else {
            (disp_width, raw_width)
        };

        // The whole character comes before `target`.
        if target - from >= from_width {
            from += from_width;
            to += to_width;
            raw_vcol += raw_width;
            vcol += int64_t::from(cs.width);
            (at, chr) = c_next_cluster(&line, at, chr);
            continue;
        }

        // A tab undoes hidden cells at its start (see `CharSize::hidden`):
        // align its cells at the end.
        let col = c_int::try_from(at).unwrap_or(c_int::MAX);
        let tab_end = chr.value == c_int::from(TAB)
            && csarg.use_tabstop
            && conceal_span_at(&spans, col).is_none();
        // Map within the character, part by part: wrap prefix, its own cells,
        // 'linebreak' tail.
        let own_raw = raw.body - rawarg.cur_text_width_left - rawarg.cur_text_width_right;
        let own_cs = cs.body - csarg.cur_text_width_left - csarg.cur_text_width_right;
        let raw_parts = [raw.width - raw.tail - own_raw, own_raw, raw.tail];
        let disp_parts = [cs.width - cs.tail - own_cs, own_cs - hidden, cs.tail];
        let (from_parts, to_parts) = if to_disp {
            (raw_parts, disp_parts)
        } else {
            (disp_parts, raw_parts)
        };
        let to_start = to;
        let mut remaining = target - from;
        for (i, (&from_part, &to_part)) in from_parts.iter().zip(&to_parts).enumerate() {
            let (from_part, to_part) = (int64_t::from(from_part), int64_t::from(to_part));
            if remaining < from_part {
                to += if i == 1 && tab_end {
                    (remaining + to_part - from_part).max(0)
                } else {
                    remaining.min(to_part)
                };
                break;
            }
            remaining -= from_part;
            to += to_part;
        }
        if cell && to_width > 0 {
            // Like :syntax conceal, a replacement stands for the last cell of
            // its source.
            to = if !to_disp && hidden > 0 {
                to_start + to_width - 1
            } else {
                to.min(to_start + to_width - 1)
            };
        }
        from = target;
        break;
    }
    drop(line);

    // Past the end of the line, positions map one to one.
    to + target - from
}
