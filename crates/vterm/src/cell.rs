//! Translating between a screen cell's internal pen and its reported form.
//!
//! The grid stores a [`ScreenPen`] per cell, which carries the layout bits
//! (double-width/height, protection) the emulator needs. What a consumer
//! reads back is a [`Cell`], whose attributes are the same
//! rendition minus the protection bit — and with the screen-wide reverse
//! folded in, so that reversing the whole screen costs nothing per cell.
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]

use crate::host::Glyph;
use crate::internal::{ScreenCell, ScreenPen};
use crate::types::{Cell, CellAttrs, Color};

/// The `schar` of the cell hidden behind a double-width glyph.
pub(crate) const SCHAR_CONTINUATION: Glyph = Glyph::MAX;

/// The pen an erased cell is left with: the current colours, everything else
/// back to its reset state. The caller stamps the line's double-width and
/// double-height marks on afterwards.
pub(crate) const fn erased_pen(fg: Color, bg: Color) -> ScreenPen {
    ScreenPen {
        fg,
        bg,
        uri: 0,
        attrs: CellAttrs::NONE,
    }
}

/// Writes a stored pen into the reported form of its cell: everything but
/// the protected mark, with the screen-wide reverse folded in.
pub(crate) fn export_pen(pen: &ScreenPen, global_reverse: bool, cell: &mut Cell) {
    cell.attrs = pen.attrs;
    cell.attrs.set_protected(false);
    cell.attrs.set_reverse(pen.attrs.reverse() ^ global_reverse);
    cell.fg = pen.fg;
    cell.bg = pen.bg;
    cell.uri = pen.uri;
}

/// The inverse of [`export_pen`], for a row coming back out of scrollback.
/// The marks a reported cell does not own -- protection and the line's
/// double width and height -- stay as the stored pen had them.
pub(crate) fn import_pen(cell: &Cell, global_reverse: bool, pen: &mut ScreenPen) {
    let kept = pen.attrs;
    pen.attrs = cell.attrs;
    pen.attrs.set_reverse(cell.attrs.reverse() ^ global_reverse);
    pen.attrs.set_protected(kept.protected());
    pen.attrs.set_double_width(kept.double_width());
    pen.attrs.set_double_height(kept.double_height());
    pen.fg = cell.fg;
    pen.bg = cell.bg;
    pen.uri = cell.uri;
}

/// Blanks `cells`, leaving each with `pen`.
pub(crate) fn blank_cells(cells: &mut [ScreenCell], pen: &ScreenPen) {
    for cell in cells {
        cell.schar = 0;
        cell.pen = *pen;
    }
}

/// Copies a row of reported cells into the grid, re-creating the gap behind
/// each double-width glyph, and blanks whatever of `dst` the row did not
/// reach.
pub(crate) fn import_row(
    src: &[Cell],
    dst: &mut [ScreenCell],
    global_reverse: bool,
    blank: &ScreenPen,
) {
    let mut col = 0;
    while col < src.len() && col < dst.len() {
        let cell = &src[col];
        dst[col].schar = cell.glyph;
        import_pen(cell, global_reverse, &mut dst[col].pen);
        if cell.width == 2 && col + 1 < dst.len() {
            dst[col + 1].schar = SCHAR_CONTINUATION;
        }
        // A width libvterm's signed byte read as negative steps one cell,
        // as a zero one does.
        col += match cell.width {
            0 | 128.. => 1,
            width => usize::from(width),
        };
    }
    let tail = col.min(dst.len());
    blank_cells(&mut dst[tail..], blank);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Baseline, DoubleHeight, Underline};

    fn black() -> Color {
        Color::rgb(0, 0, 0)
    }

    fn blank_cell() -> Cell {
        Cell {
            glyph: 0,
            width: 1,
            attrs: CellAttrs::NONE,
            fg: black(),
            bg: black(),
            uri: 0,
        }
    }

    fn decorated_pen() -> ScreenPen {
        let mut pen = erased_pen(black(), black());
        pen.attrs.set_bold(true);
        pen.attrs.set_underline(Underline::Curly);
        pen.attrs.set_italic(true);
        pen.attrs.set_blink(true);
        pen.attrs.set_conceal(true);
        pen.attrs.set_strike(true);
        pen.attrs.set_font(5);
        pen.attrs.set_small(true);
        pen.attrs.set_baseline(Baseline::Lower);
        pen.attrs.set_dim(true);
        pen.attrs.set_overline(true);
        pen.uri = 7;
        pen
    }

    #[test]
    fn an_erased_pen_keeps_only_the_colours() {
        let pen = erased_pen(black(), black());
        assert!(!pen.attrs.bold());
        assert_eq!(pen.attrs.underline(), Underline::Off);
        assert_eq!(pen.uri, 0);
        assert!(!pen.attrs.protected());
        assert!(!pen.attrs.double_width());
        assert_eq!(pen.attrs.double_height(), DoubleHeight::Off);
    }

    #[test]
    fn a_pen_survives_a_round_trip_through_the_reported_form() {
        let pen = decorated_pen();
        let mut cell = blank_cell();
        export_pen(&pen, false, &mut cell);
        let mut back = erased_pen(black(), black());
        import_pen(&cell, false, &mut back);

        assert!(back.attrs.bold());
        assert_eq!(back.attrs.underline(), Underline::Curly);
        assert_eq!(back.attrs.font(), 5);
        assert_eq!(back.attrs.baseline(), Baseline::Lower);
        assert!(back.attrs.overline());
        assert_eq!(back.uri, 7);
    }

    #[test]
    fn the_screen_wide_reverse_is_folded_in_and_back_out() {
        let mut pen = erased_pen(black(), black());
        pen.attrs.set_reverse(true);

        let mut cell = blank_cell();
        export_pen(&pen, true, &mut cell);
        assert!(!cell.attrs.reverse());

        let mut back = erased_pen(black(), black());
        import_pen(&cell, true, &mut back);
        assert!(back.attrs.reverse());
    }

    fn blank_row(cols: usize) -> Vec<ScreenCell> {
        vec![
            ScreenCell {
                schar: 0,
                pen: erased_pen(black(), black()),
            };
            cols
        ]
    }

    #[test]
    fn an_imported_row_keeps_a_gap_behind_a_wide_glyph() {
        let mut src = vec![blank_cell(); 4];
        src[0].glyph = 'a' as Glyph;
        src[1].glyph = 0x4e00;
        src[1].width = 2;
        src[3].glyph = 'b' as Glyph;

        let mut dst = blank_row(4);
        import_row(&src, &mut dst, false, &erased_pen(black(), black()));
        assert_eq!(dst[0].schar, 'a' as Glyph);
        assert_eq!(dst[1].schar, 0x4e00);
        assert_eq!(dst[2].schar, SCHAR_CONTINUATION);
        assert_eq!(dst[3].schar, 'b' as Glyph);
    }

    #[test]
    fn an_imported_row_is_blanked_past_the_shorter_of_the_two() {
        let mut src = vec![blank_cell(); 2];
        src[0].glyph = 'a' as Glyph;
        src[1].glyph = 'b' as Glyph;

        let mut dst = blank_row(4);
        for cell in &mut dst {
            cell.schar = 'z' as Glyph;
        }
        import_row(&src, &mut dst, false, &erased_pen(black(), black()));
        assert_eq!(dst[1].schar, 'b' as Glyph);
        assert_eq!(dst[2].schar, 0);
        assert_eq!(dst[3].schar, 0);

        // Narrower destination: the extra source cells are dropped.
        let mut dst = blank_row(1);
        import_row(&src, &mut dst, false, &erased_pen(black(), black()));
        assert_eq!(dst[0].schar, 'a' as Glyph);
    }

    #[test]
    fn a_zero_width_cell_does_not_stall_the_import() {
        let mut src = vec![blank_cell(); 2];
        src[0].width = 0;
        src[1].glyph = 'b' as Glyph;
        let mut dst = blank_row(2);
        import_row(&src, &mut dst, false, &erased_pen(black(), black()));
        assert_eq!(dst[1].schar, 'b' as Glyph);
    }

    #[test]
    fn the_protection_bit_does_not_survive_scrollback() {
        let mut pen = decorated_pen();
        pen.attrs.set_protected(true);
        pen.attrs.set_double_width(true);

        let mut cell = blank_cell();
        export_pen(&pen, false, &mut cell);
        let mut back = erased_pen(black(), black());
        import_pen(&cell, false, &mut back);

        assert!(!back.attrs.protected());
        assert!(!back.attrs.double_width());
    }
}
