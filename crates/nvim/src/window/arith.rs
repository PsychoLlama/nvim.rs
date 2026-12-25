//! The window arithmetic that touches no global and calls nothing back: where
//! the cursor sits as a fraction of a window's height, and what a window's frame
//! has besides the window. The sizes of the frames are [`winlayout`]'s.
//!
//! `:resize` and `'winheight'` accept any `int`, and the C then adds a status
//! line to it and relies on the overflow wrapping. The additions here saturate
//! instead, which turns a wrapped-negative height into the largest one the
//! layout can honour -- the answer the clamps further down were going to reach
//! anyway.
//!
//! Original: `src/nvim/window.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use super::FRACTION_MULT;

/// Sort `'colorcolumn'`'s columns ascending, which is what upstream's
/// `qsort(..., int_cmp)` does. Equal `int`s are indistinguishable, so an
/// unstable sort cannot be told from `qsort`'s.
pub(crate) fn sort_columns(columns: &mut [c_int]) {
    columns.sort_unstable();
}

/// A requested window height plus the rows below it that are not text, from
/// `win_setheight_win()`.
///
/// Saturating: `:resize 2147483647` reaches here, and the C's wrap turns the
/// tallest window anyone can ask for into the shortest. Everything downstream
/// clamps to the room actually available, so saturating and wrapping differ
/// only in which of the two answers comes out.
pub(crate) fn height_with_chrome(height: c_int, hsep_height: c_int, status_height: c_int) -> c_int {
    height
        .saturating_add(hsep_height)
        .saturating_add(status_height)
}

/// A requested window width plus its separator column, from
/// `win_setwidth_win()`. Saturating for the reason [`height_with_chrome`] is.
pub(crate) fn width_with_chrome(width: c_int, vsep_width: c_int) -> c_int {
    width.saturating_add(vsep_width)
}

/// Where the cursor sits in a window, as sixteen-thousandths of its height,
/// from `set_fraction()`.
///
/// A cursor on the first line counts as halfway down it, so two lines give
/// 25%, three 17%, and the last line 75%, 83% and so on.
pub(crate) fn cursor_fraction(wrow: c_int, view_height: c_int) -> c_int {
    (wrow * FRACTION_MULT + FRACTION_MULT / 2) / view_height
}

/// The inverse, from `scroll_to_fraction()`: the screen row a saved
/// [`cursor_fraction`] puts the cursor on in a window `height` rows tall.
pub(crate) fn fraction_row(fraction: c_int, height: c_int) -> c_int {
    (fraction * height - 1) / FRACTION_MULT
}

#[cfg(test)]
mod tests {
    //! Each expectation is derived from `v0.12.4`'s `src/nvim/window.c` rather
    //! than from the port.

    use super::*;

    // -------------------------------------------------------- the chrome additions
    //
    // `win_setheight_win()` adds the rows below the window to the height it was
    // asked for, and `win_setwidth_win()` the separator column. `:resize
    // 2147483647` reaches both, and the C's overflow wraps the tallest window
    // anyone can ask for into the shortest.

    #[test]
    fn an_ordinary_height_gains_its_chrome() {
        assert_eq!(height_with_chrome(10, 0, 1), 11);
        assert_eq!(height_with_chrome(10, 1, 1), 12);
        assert_eq!(height_with_chrome(10, 0, 0), 10);
    }

    #[test]
    fn an_absurd_height_saturates_instead_of_wrapping() {
        assert_eq!(height_with_chrome(c_int::MAX, 0, 1), c_int::MAX);
        assert_eq!(height_with_chrome(c_int::MAX, 1, 1), c_int::MAX);
    }

    #[test]
    fn a_negative_height_keeps_its_sign() {
        // `:resize -2147483647` is not clamped away either; `frame_setheight()`
        // takes it as "as small as possible".
        assert_eq!(height_with_chrome(-2147483647, 0, 1), -2147483646);
        assert_eq!(height_with_chrome(c_int::MIN, 0, 0), c_int::MIN);
    }

    #[test]
    fn a_width_gains_its_separator_and_saturates() {
        assert_eq!(width_with_chrome(10, 1), 11);
        assert_eq!(width_with_chrome(10, 0), 10);
        assert_eq!(width_with_chrome(c_int::MAX, 1), c_int::MAX);
    }

    // ----------------------------------------------------------- the cursor's row
    //
    // `set_fraction()`: wp->w_fraction = (w_wrow * FRACTION_MULT + FRACTION_MULT/2)
    //                                    / w_view_height
    // `scroll_to_fraction()`: wp->w_wrow = (w_fraction * height - 1) / FRACTION_MULT

    const MULT: c_int = 16384;

    #[test]
    fn a_cursor_on_the_first_line_counts_as_halfway_down_it() {
        // Two lines: 25%. Three: about 17%.
        assert_eq!(cursor_fraction(0, 2), MULT / 4);
        assert_eq!(cursor_fraction(0, 3), MULT / 6);
    }

    #[test]
    fn a_cursor_on_the_last_line_counts_as_halfway_down_that() {
        // Two lines: 75%. Three: about 83%.
        assert_eq!(cursor_fraction(1, 2), 3 * MULT / 4);
        assert_eq!(cursor_fraction(2, 3), 5 * MULT / 6);
    }

    #[test]
    fn the_fraction_of_a_middle_row_is_its_share_of_the_height() {
        assert_eq!(cursor_fraction(5, 10), MULT / 2 + MULT / 20);
    }

    #[test]
    fn the_row_a_fraction_names_is_its_share_of_the_new_height() {
        // A cursor halfway down a ten-row window lands on row five of a ten-row
        // one, and on row two of a five-row one.
        assert_eq!(fraction_row(MULT / 2, 10), 4);
        assert_eq!(fraction_row(MULT / 2, 20), 9);
        // Integer division truncates towards zero, so `(0 * height - 1) / MULT` is
        // zero rather than -1.
        assert_eq!(fraction_row(0, 20), 0);
        assert_eq!(fraction_row(MULT, 10), 9);
    }

    #[test]
    fn a_full_fraction_lands_on_the_last_row_of_any_height() {
        for height in 1..40 {
            assert_eq!(fraction_row(MULT, height), height - 1);
        }
    }

    #[test]
    fn the_two_are_each_others_inverse_to_within_a_row() {
        for height in 2..40 {
            for row in 0..height {
                let back = fraction_row(cursor_fraction(row, height), height);
                assert!(
                    (back - row).abs() <= 1,
                    "row {row} of {height} came back as {back}"
                );
            }
        }
    }

    // -------------------------------------------------------------- sort_columns
    //
    // `check_colorcolumn()` sorts the parsed columns with `qsort(..., int_cmp)`
    // before dropping the duplicates.

    #[test]
    fn columns_come_back_ascending() {
        let mut cols = [30, 10, 20, 0, -1];
        sort_columns(&mut cols);
        assert_eq!(cols, [-1, 0, 10, 20, 30]);
    }

    #[test]
    fn duplicates_survive_the_sort_next_to_each_other() {
        // `check_colorcolumn()` drops them afterwards, and only trusts the sort to
        // have put them together.
        let mut cols = [20, 10, 20, 10, 20];
        sort_columns(&mut cols);
        assert_eq!(cols, [10, 10, 20, 20, 20]);
    }

    #[test]
    fn an_empty_or_single_column_list_is_left_alone() {
        let mut none: [c_int; 0] = [];
        sort_columns(&mut none);
        let mut one = [7];
        sort_columns(&mut one);
        assert_eq!(one, [7]);
    }
}
