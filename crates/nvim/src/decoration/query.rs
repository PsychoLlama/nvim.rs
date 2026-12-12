//! Asking the marktree about a row without drawing it.
//!
//! The questions the layout code needs answered before it knows how tall a
//! line is: does it have virtual text ([`decor_find_virttext`]), is it
//! concealed ([`decor_conceal_line`]), and how many virtual lines does it
//! carry ([`Win::virt_lines`]) — plus [`next_virt_text_chunk`], which every
//! drawer of virtual text walks its chunks with.
//!
//! `plines.rs` and `move.rs` call into here on paths that run per line of a
//! redraw, so each entry point starts with a [`Buf::meta_total`] test: a
//! buffer with no marks of the kind in question does not touch the marktree
//! at all.

#![forbid(unsafe_code)]

use super::{VL_LEFTCOL, VT_IS_LINES, VT_LINES_ABOVE, mark_virt_chain, ns_in_win, with_decor_virt};
use crate::decoration::defs::{VirtLine, VirtLineOverflow, VirtTextChunk};
use crate::decoration::{MT_META_CONCEAL, MT_META_CONCEAL_LINES, MT_META_LINES};
use crate::decoration_provider::decor_providers_invoke_conceal;
use crate::drawscreen::conceal_cursor_line;
use crate::extmark::cursor::Cursor;
use crate::extmark::mark::{
    FILTER_SELECT, META_COUNT, MarkCursor, MarkFlags, MarkKey, MetaCount, MetaIndex, mark_tag,
    mt_invalid,
};
use crate::highlight::hl_combine_attr;
use crate::highlight_group::syn_id2attr;
use crate::mbyte::{c_cells_at, c_cluster_len};
use crate::memory::XString;
use crate::narrow::len_as_int;
use crate::os::libc::{size_t, uint32_t, uint64_t};
use crate::types::{ColNr, LineNr, OptInt};
use crate::winlayer::{Buf, Win};
use core::ffi::{CStr, c_int};

/// The marktree filter, indexed by `MetaIndex`, that selects virtual lines
/// (`MT_META_LINES` is 1).
static LINES_FILTER: MetaCount = [0, FILTER_SELECT, 0, 0, 0, 0];

impl Win {
    /// Whether `'concealcursor'` says the cursor line conceals too.
    fn conceals_cursor_line(self) -> bool {
        conceal_cursor_line(self)
    }
}

/// The texts of every chunk of `vt`, joined: how a reader that wants flat
/// text takes a chunked answer (a list 'foldtext' asked of by
/// `foldtextresult()`).
pub(crate) fn virt_text_into_string(vt: &[VirtTextChunk]) -> XString {
    let mut text = XString::new();
    let (mut at, mut attr) = (0, 0);
    while let Some(chunk) = next_virt_text_chunk(vt, &mut at, &mut attr) {
        text.push_bytes(chunk.to_bytes());
    }
    text
}

/// The text of the next chunk of `vt`, or `None` when there are no more.
///
/// `pos` is the walk's position and is advanced past the chunk answered;
/// `attr` accumulates the highlights of every chunk passed, including the
/// empty ones that are skipped over. A chunk with `hl_id` of 0 still lifts
/// `attr` from -1 ("no highlight given") to 0, which is how a caller tells
/// "explicitly unhighlighted" from "nothing said".
///
pub fn next_virt_text_chunk<'a>(
    chunks: &'a [VirtTextChunk],
    pos: &mut size_t,
    attr: &mut c_int,
) -> Option<&'a CStr> {
    while let Some(chunk) = chunks.get(*pos) {
        if chunk.hl_id >= 0 {
            *attr = (*attr).max(0);
            if chunk.hl_id > 0 {
                *attr = hl_combine_attr(*attr, syn_id2attr(chunk.hl_id));
            }
        }
        *pos += 1;
        if let Some(text) = &chunk.text {
            return Some(text);
        }
    }
    None
}

/// The first virtual *text* on `row` — skipping virtual *lines*, which are a
/// different thing on the same chain — from namespace `ns_id`, or from any
/// namespace when that is 0: its index in the virtual-text store, `None` if
/// the row has none.
pub fn decor_find_virttext(buffer: Buf, row: c_int, ns_id: uint64_t) -> Option<uint32_t> {
    let mut itr = MarkCursor::default();
    let mut walk = Cursor::in_buffer(buffer, &mut itr);
    walk.seek(row, 0);
    loop {
        let mark = walk.current();
        if mark.pos.row < 0 || mark.pos.row > row {
            return None;
        }
        if !mt_invalid(mark)
            && (ns_id == 0 || ns_id == uint64_t::from(mark.ns))
            && let Some(vt) = mark_virt_chain(mark)
                .find(|&vt| with_decor_virt(vt, |l| l.flags & VT_IS_LINES == 0))
        {
            return Some(vt);
        }
        walk.step();
    }
}

/// Whether a mark carrying `flag` (counted in `meta`) of a namespace shown in
/// `window` overlaps `row`.
fn decor_row_has_mark(window: Win, row: c_int, meta: MetaIndex, flag: MarkFlags) -> bool {
    let buf = window.buffer();
    if buf.meta_total(meta) == 0 {
        return false;
    }
    let mut filter: MetaCount = [0; META_COUNT];
    filter[meta as usize] = FILTER_SELECT;

    let mut itr = MarkCursor::default();
    let mut walk = Cursor::in_buffer(buf, &mut itr);
    let counts =
        |key: MarkKey| !mt_invalid(key) && key.flags.has(flag) && ns_in_win(key.ns, window);

    walk.seek_overlap(row, 0);
    while let Some(pair) = walk.step_overlap() {
        if counts(pair.start) {
            return true;
        }
    }

    walk.step_out_filter(&filter);
    while !walk.is_empty() {
        let mark = walk.current();
        if mark.pos.row > row {
            break;
        }
        if counts(mark) {
            return true;
        }
        walk.step_filter(row + 1, 0, &filter);
    }
    false
}

/// Whether an extmark-conceal mark of `window` overlaps `row`. Does not
/// invoke `_on_conceal`.
pub(crate) fn decor_row_has_conceal(window: Win, row: c_int) -> bool {
    decor_row_has_mark(window, row, MT_META_CONCEAL, mark_tag::DECOR_CONCEAL)
}

/// Whether `row` of `window` is hidden entirely by a `conceal_lines` decoration.
///
/// `check_cursor` asks for the answer the row would get if it were not the
/// cursor line: the cursor line is normally exempt (unless `'concealcursor'`
/// says otherwise), but some callers still need to know.
///
/// Invokes the providers' `_on_conceal_line` callbacks first (which may place
/// marks), then scans the marktree.
pub fn decor_conceal_line(window: Win, row: c_int, check_cursor: bool) -> bool {
    if row < 0
        || LineNr::new(row) >= window.buffer().line_count()
        || window.wo_cole() < 2 as OptInt
        || (!check_cursor
            && window.is_current()
            && LineNr::new(row) + 1 == window.cursor().lnum()
            && !window.conceals_cursor_line())
    {
        return false;
    }

    decor_providers_invoke_conceal(window, row, true);
    decor_row_has_mark(
        window,
        row,
        MT_META_CONCEAL_LINES,
        mark_tag::DECOR_CONCEAL_LINES,
    )
}

/// Whether `window` may have folded or concealed lines at all — the cheap test
/// that lets the layout code skip the per-row questions above.
pub fn win_lines_concealed(window: Win) -> bool {
    window.has_any_folding() || window.wo_cole() >= 2 as OptInt
}

impl Win {
    /// How many virtual lines fall in the window rows `start_row..end_row`.
    ///
    /// A virtual-lines block is drawn above or below the line its mark sits on,
    /// so a mark one row before `start_row` can still contribute. `lines`, when
    /// given, receives where each virtual line is ([`VirtLineRef`]); `num_below` counts
    /// only the ones drawn *below* their mark; `apply_folds` drops the blocks
    /// whose own line is folded away or concealed.
    pub(crate) fn virt_lines(
        self,
        start_row: c_int,
        end_row: c_int,
        mut num_below: Option<&mut c_int>,
        mut lines: Option<&mut Vec<VirtLineRef>>,
        apply_folds: bool,
    ) -> c_int {
        let wp = self;
        let buf = wp.buffer();
        // Only pay for what you use: in a buffer with no virt_lines the layout
        // code does not reach the marktree at all.
        if buf.meta_total(MT_META_LINES) == 0 {
            return 0;
        }

        let mut itr = MarkCursor::default();
        let mut walk = Cursor::in_buffer(buf, &mut itr);
        if !walk.seek_filter((start_row - 1).max(0), 0, end_row, 0, &LINES_FILTER) {
            return 0;
        }
        debug_assert!(start_row >= 0);

        let mut virt_lines = 0;
        loop {
            let mark = walk.current();
            if !mt_invalid(mark) && ns_in_win(mark.ns, wp) {
                for vt in mark_virt_chain(mark) {
                    let (flags, count) = with_decor_virt(vt, |link| {
                        let count = if link.flags & VT_IS_LINES != 0 {
                            link.data.lines().len()
                        } else {
                            0
                        };
                        (link.flags, count)
                    });
                    if flags & VT_IS_LINES == 0 || count == 0 {
                        continue;
                    }
                    let above = flags & VT_LINES_ABOVE != 0;
                    let mrow = mark.pos.row;
                    let draw_row = mrow + c_int::from(!above);
                    // The fold and conceal tests stay inside the `&&` chain:
                    // `decor_conceal_line` runs the providers' Lua, so asking it
                    // for a row that is out of range would be a new side effect,
                    // not just extra work.
                    if draw_row >= start_row
                        && draw_row < end_row
                        && (!apply_folds
                            || !(wp.fold_span(LineNr::new(mrow) + 1).0
                                || wp.conceal_line(mrow, false)))
                    {
                        // All virtual lines of one mark share the overflow, and
                        // only wrapping ones need their rows counted.
                        let rows = with_decor_virt(vt, |link| {
                            let block = link.data.lines();
                            if decor_virt_line_wrap(wp, block[0].overflow) {
                                block
                                    .iter()
                                    .map(|line| decor_virt_line_rows(wp, line, None))
                                    .sum()
                            } else {
                                len_as_int(count)
                            }
                        });
                        virt_lines += rows;
                        if let Some(lines) = lines.as_deref_mut() {
                            let link = vt;
                            lines.extend((0..count).map(|line| VirtLineRef {
                                link,
                                line: uint32_t::try_from(line).expect("a block's lines fit a u32"),
                            }));
                        }
                        if let (false, Some(num_below)) = (above, num_below.as_deref_mut()) {
                            *num_below += rows;
                        }
                    }
                }
            }

            if !walk.step_filter(end_row, 0, &LINES_FILTER) {
                return virt_lines;
            }
        }
    }
}

/// Whether a virtual line with `overflow` wraps in `window`.
#[inline]
pub(crate) fn decor_virt_line_wrap(window: Win, overflow: VirtLineOverflow) -> bool {
    overflow == VirtLineOverflow::Wrap
        || (overflow == VirtLineOverflow::Auto && window.wo_wrap() != 0)
}

/// Rows the virtual line `vl` occupies in `window`. With `target_row`, also
/// answers the cell offset where that row (relative to the line) begins.
pub(crate) fn decor_virt_line_rows(
    window: Win,
    vl: &VirtLine,
    target_row: Option<(c_int, &mut c_int)>,
) -> c_int {
    let mut target_row = target_row;
    if let Some((_, skip_cells)) = target_row.as_mut() {
        **skip_cells = 0;
    }
    if !decor_virt_line_wrap(window, vl.overflow) {
        return 1;
    }
    let row_width = window.w_view_width()
        - if vl.flags & VL_LEFTCOL != 0 {
            0
        } else {
            window.col_off()
        };
    if row_width <= 0 {
        return 1;
    }
    let buf = window.buffer();
    let (mut vcol, mut row_cells, mut row) = (0, 0, 0);
    for text in vl.line.iter().filter_map(|chunk| chunk.text.as_deref()) {
        let mut rest = text.to_bytes();
        while let Some(&first) = rest.first() {
            // Cell widths: a TAB to its tab stop, a wide character two.
            let cells = if first == b'\t' {
                buf.tab_padding(ColNr::new(vcol))
            } else {
                c_cells_at(rest)
            };
            rest = &rest[c_cluster_len(rest).max(1)..];
            // Wrap before the row would exceed the window, so a wide
            // character is never split at the boundary.
            if row_cells + cells > row_width {
                row += 1;
                if let Some((target, skip_cells)) = target_row.as_mut()
                    && row == *target
                {
                    **skip_cells = vcol;
                }
                row_cells = 0;
            }
            row_cells += cells;
            vcol += cells;
        }
    }
    row + 1
}

impl Win {
    /// [`decor_conceal_line`] for a window already promised live.
    fn conceal_line(self, row: c_int, check_cursor: bool) -> bool {
        decor_conceal_line(self, row, check_cursor)
    }
}

/// Where one virtual line [`Win::virt_lines`] collected lives: line `line`
/// of virtual-text link `link`, which the mark it came from owns for the rest
/// of the redraw (a provider deleting it defers the free).
#[derive(Copy, Clone, Debug)]
pub(crate) struct VirtLineRef {
    pub(crate) link: uint32_t,
    pub(crate) line: uint32_t,
}

/// The chunks a virtual-text drawer walks: the caller's own, an inline
/// text in the virtual-text store, or one line of a stored virtual-lines
/// block.
///
/// The stored forms are walked a chunk at a time, borrowing the store for
/// the read of one chunk only: resolving a chunk's highlight can run a
/// provider's `hl_def` Lua, which may reach the store again.
#[derive(Copy, Clone, Debug)]
pub(crate) enum VirtChunks<'a> {
    Owned(&'a [VirtTextChunk]),
    Text(uint32_t),
    Line(VirtLineRef),
}

impl VirtChunks<'_> {
    /// Runs `f` on the chunks, borrowing the store for the call.
    pub(crate) fn with<R>(self, f: impl FnOnce(&[VirtTextChunk]) -> R) -> R {
        match self {
            VirtChunks::Owned(chunks) => f(chunks),
            VirtChunks::Text(link) => with_decor_virt(link, |vt| f(vt.data.text())),
            VirtChunks::Line(at) => {
                with_decor_virt(at.link, |vt| f(&vt.data.lines()[at.line as usize].line))
            }
        }
    }

    /// How many chunks there are.
    pub(crate) fn len(self) -> size_t {
        self.with(<[VirtTextChunk]>::len)
    }

    /// [`next_virt_text_chunk`], handing the chunk's text to `take` rather
    /// than answering it: a stored chunk is borrowed for that call only.
    /// `take` must not reach the store.
    pub(crate) fn next<R>(
        self,
        pos: &mut size_t,
        attr: &mut c_int,
        mut take: impl FnMut(&CStr) -> R,
    ) -> Option<R> {
        loop {
            let (hl_id, text) = self.with(|chunks| {
                let chunk = chunks.get(*pos)?;
                Some((chunk.hl_id, chunk.text.as_deref().map(&mut take)))
            })?;
            if hl_id >= 0 {
                *attr = (*attr).max(0);
                if hl_id > 0 {
                    *attr = hl_combine_attr(*attr, syn_id2attr(hl_id));
                }
            }
            *pos += 1;
            if text.is_some() {
                return text;
            }
        }
    }
}
