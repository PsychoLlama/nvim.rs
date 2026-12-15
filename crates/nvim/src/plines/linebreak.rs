#![forbid(unsafe_code)]

//! The 'linebreak' half of [`charsize_regular`](super::charsize_regular):
//! whether a blank ends the line here, and how far it stretches so the
//! following word starts on the next screen line. Extmark-conceal takes part:
//! a hidden character neither ends nor widens a word, and a replacement, not
//! its source, decides whether a character is a break character.

use super::*;

/// Total width of the inline virtual text at byte `col` of row `row`,
/// advancing `iter` past it. Call with non-decreasing `col`.
fn inline_virt_text_width(window: Win, iter: &mut MarkCursor, row: c_int, col: int32_t) -> c_int {
    let mut walk = Cursor::in_buffer(window.buffer(), iter);
    let mut width = 0;
    loop {
        let mark = walk.current();
        if mark.pos.row != row || mark.pos.col > col {
            return width;
        }
        if mark.pos.col == col && !mt_invalid(mark) && ns_in_win(mark.ns, window) {
            width += mark_virt_chain(mark)
                .filter_map(|link| {
                    with_decor_virt(link, |vt| {
                        let inline =
                            vt.flags & VT_IS_LINES == 0 && vt.pos as uint32_t == VPOS_INLINE;
                        inline.then_some(vt.width)
                    })
                })
                .sum::<c_int>();
        }
        walk.step_filter(row + 1, 0, &INLINE_FILTER);
    }
}

/// Whether a 'breakat' character tests `c`, a codepoint below 256.
#[inline]
fn is_break(c: c_int) -> bool {
    (0..256).contains(&c) && vim_isbreak(Codepoint::new(c))
}

/// Whether the character at byte `at`, displayed as `lbr_char` (NUL when
/// extmark-conceal hides it), is where 'linebreak' would break the line: a
/// blank followed by a non-blank, outside the leading whitespace.
pub(super) fn breaks_here(csarg: &CharsizeArg<'_>, at: usize, lbr_char: c_int) -> bool {
    let wp = csarg.win;
    if wp.wo_lbr() == 0 || wp.wo_wrap() == 0 || wp.w_view_width() == 0 {
        return false;
    }
    if lbr_char <= 0 || !is_break(lbr_char) {
        return false;
    }
    let line = csarg.line;
    let next_col = at + c_cluster_len(line.get(at..).unwrap_or(&[]));
    // A byte hidden by extmark-conceal never reaches the screen, so the run
    // of 'breakat' characters ends at the next displayed byte.
    let next_c = match csarg.extconceal {
        Some(spans) => conceal_next_byte(spans, line, next_col),
        None => byte_at(line, next_col),
    };
    if vim_isbreak(Codepoint::from(next_c)) {
        return false;
    }
    // 'linebreak' is only needed when not in leading whitespace. NUL is not
    // a break character, so the walk stops inside the line.
    let mut t = 0;
    while vim_isbreak(Codepoint::from(byte_at(line, t))) {
        t += 1;
    }
    at >= t
}

/// The first displayed byte at or after byte `col` of `line` (see
/// [`conceal_disp_byte_in`]); NUL when the rest of the line is hidden.
fn conceal_next_byte(spans: &[ConcealSpan], line: &[u8], mut col: usize) -> u8 {
    while byte_at(line, col) != 0 {
        let c = conceal_disp_byte_in(spans, line, col);
        if c != 0 {
            return c;
        }
        col += c_cluster_len(&line[col..]);
    }
    0
}

/// [`linebreak_size`] for a line with neither extmark-conceal nor inline
/// virtual text, where raw and displayed vcols agree: the common case, kept
/// to the walk it had before either was counted, as it runs for every blank.
fn linebreak_size_plain(win: Win, line: &[u8], at: usize, vcol: ColNr, size: c_int) -> c_int {
    let numberextra = win.col_off();
    let col_adj = size - 1;
    let mut colmax = win.w_view_width() - numberextra - col_adj;
    if vcol >= ColNr::new(colmax) {
        colmax += col_adj;
        let n = colmax + win.col_off2();
        if n > 0 {
            colmax += ((vcol + col_adj - colmax).get() / n + 1) * n - col_adj;
        }
    }

    let mut s = at;
    let mut vcol2 = vcol;
    loop {
        let ps = s;
        s += c_cluster_len(line.get(s..).unwrap_or(&[]));
        let (c, prev) = (
            c_int::from(byte_at(line, s)),
            c_int::from(byte_at(line, ps)),
        );
        // The word ends where the next one starts, after break characters.
        if c == 0 || !(is_break(c) || vcol2 == vcol || !is_break(prev)) {
            return size;
        }
        vcol2 += win_chartabsize(win, &line[s..], vcol2);
        if vcol2 >= ColNr::new(colmax) {
            // Doesn't fit.
            return colmax - vcol.get() + col_adj;
        }
    }
}

/// Stretches the blank at byte `at` (raw virtual column `vcol`, `body`
/// cells of its own of which `hidden` are concealed, `size` cells so far)
/// so that the following word starts on the next screen line.
pub(super) fn linebreak_size(
    csarg: &CharsizeArg<'_>,
    at: usize,
    vcol: ColNr,
    body: c_int,
    hidden: c_int,
    size: c_int,
) -> c_int {
    let win = csarg.win;
    let buf = win.buffer();
    let line = csarg.line;
    let virt_row = csarg.virt_row;
    let spans = csarg.extconceal;
    if spans.is_none() && virt_row < 0 {
        return linebreak_size_plain(win, line, at, vcol, size);
    }
    let disp_vcol = (vcol - csarg.extconceal_off).get();

    // Count all characters from the first non-blank after a blank up to the
    // next non-blank after a blank.
    let numberextra = win.col_off();
    let col_adj = size - 1;
    let mut colmax = win.w_view_width() - numberextra - col_adj;
    if disp_vcol >= colmax {
        colmax += col_adj;
        let n = colmax + win.col_off2();
        if n > 0 {
            colmax += ((disp_vcol + col_adj - colmax) / n + 1) * n - col_adj;
        }
    }

    // Inline virtual text widens the word, so it is counted too. It needs
    // a walk of its own: this looks ahead of the caller's. `None` until the
    // first character asks; the walk then says whether there is any.
    let mut virt_iter = MarkCursor::default();
    let mut has_virt = (virt_row < 0).then_some(false);
    // Cells hidden since the previous tab (see `CharSize::hidden`).
    let mut lbr_off = csarg.extconceal_off + hidden;
    // Measure from raw vcols once extmark-conceal separates them from
    // displayed vcols.
    let mut use_raw_width = lbr_off != 0;
    let mut raw_vcol2 = vcol.get() + body;
    let mut vcol2 = disp_vcol;
    let mut prev_break = true;
    let mut s = at;
    loop {
        s += c_cluster_len(line.get(s..).unwrap_or(&[]));
        let mut c = c_int::from(byte_at(line, s));
        if c == 0 {
            return size;
        }
        let col = int32_t::try_from(s).unwrap_or(int32_t::MAX);
        let has = *has_virt.get_or_insert_with(|| {
            let mut walk = Cursor::in_buffer(win.buffer(), &mut virt_iter);
            walk.seek_filter(virt_row, col, virt_row + 1, 0, &INLINE_FILTER)
        });
        let virt_width = if has {
            inline_virt_text_width(win, &mut virt_iter, virt_row, col)
        } else {
            0
        };

        // The size at the raw vcol (where tabs get their tab stops), and the
        // size this walk counts.
        let text = &line[s..];
        let is_tab = text[0] == TAB && csarg.use_tabstop;
        let raw_w = match spans {
            None => 0,
            Some(_) if is_tab => buf.tab_padding(ColNr::new(raw_vcol2 + virt_width)),
            Some(_) => win_chartabsize(win, text, ColNr::new(raw_vcol2)),
        };
        let mut w = if use_raw_width {
            raw_w
        } else {
            win_chartabsize(win, text, ColNr::new(vcol2 + virt_width))
        };

        let span = spans.and_then(|spans| conceal_span_at(spans, col));
        let mut lookahead_hidden = conceal_span_hidden(span, col, w);
        // From the first hidden cell on, size at raw vcols, so a later tab
        // counts what it absorbs.
        if !use_raw_width && lookahead_hidden != 0 {
            use_raw_width = true;
            if is_tab {
                lookahead_hidden += raw_w - w;
                w = raw_w;
            }
        }
        if use_raw_width && is_tab && span.is_none() {
            // See `CharSize::hidden`.
            lookahead_hidden = (-lbr_off).min(w - 1);
        }
        lbr_off += lookahead_hidden;
        raw_vcol2 += raw_w + virt_width;

        // A fully hidden character takes no cell: it neither ends nor widens
        // the word.
        if w == lookahead_hidden && virt_width == 0 {
            continue;
        }

        // A replacement, not its source, decides whether this is a break
        // character.
        if let Some(span) = span {
            let replacement = conceal_span_char(span, col);
            if replacement != ScreenChar::EMPTY {
                c = schar_get_first_codepoint(replacement);
            }
        }
        let is_break = is_break(c);
        // The word ends where the next one starts, after break characters.
        if !is_break && prev_break && vcol2 != disp_vcol {
            return size;
        }
        prev_break = is_break;
        vcol2 += w + virt_width - lookahead_hidden;
        if vcol2 >= colmax {
            // Doesn't fit.
            return colmax - disp_vcol + col_adj;
        }
    }
}
