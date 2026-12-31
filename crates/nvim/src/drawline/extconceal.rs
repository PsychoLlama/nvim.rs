//! Extmark-conceal that reflows `'wrap'`.
//!
//! Syntax, `matchadd()` and ephemeral conceal keep the old model: a concealed
//! cell is drawn as nothing but still takes a (bogus) screen column, so the
//! line wraps where it would unconcealed. A concealed range from a stored
//! extmark instead takes no cell at all in a wrapped window: the line wraps
//! where the *displayed* text reaches the edge, the way
//! [`plines_win`](crate::plines) counts it. The loop then runs in displayed
//! vcols, and [`WinLineVars::extconceal_off`] counts the cells hidden since
//! the last Tab, so Tab stops keep their raw columns.
//!
//! None of this costs anything on a line without such a mark:
//! [`Cells::display_char`] answers from the cell itself unless the line has
//! decorations and concealing is on, and the per-line state is set up from
//! the cheap [`line_has_extconceal`] test.

#![forbid(unsafe_code)]

use super::*;
use crate::decoration::{decor_conceal_char, decor_conceal_extent, decor_extconceal_char};
use crate::r#move::cursor_disp_vcol;
use crate::plines::{ConcealSpans, linetabsize_disp_eol};

/// What the loop knows about extmark-conceal for the whole line.
#[derive(Debug)]
pub(crate) struct LineConceal {
    /// `'conceallevel'` is set and `'concealcursor'` does not reveal the line.
    pub(crate) enabled: bool,
    /// The cursor's displayed vcol, when this is its line (`w_virtcol`
    /// otherwise).
    pub(crate) cursor_vcol: ColNr,
    /// The line's extmark-conceal, collected only for `'linebreak'`, which
    /// looks ahead over the next word. Freed by hand at the end of the line:
    /// this state is drop-free.
    pub(crate) spans: ManuallyDrop<ConcealSpans>,
    /// The vcol a Tab replaced by a `>` (its double-width replacement did not
    /// fit) was at, so the Tab keeps its width on the next row; -1 for none.
    pub(crate) tab_vcol: ::core::ffi::c_int,
    /// The vcol this row's `'breakindent'`/`'showbreak'` started at, -1
    /// before the first row.
    pub(crate) prefix_vcol: ::core::ffi::c_int,
    /// How many cells that prefix took.
    pub(crate) prefix_width: ::core::ffi::c_int,
    /// The displayed size of the line ([`linetabsize_disp_eol`]), worked out
    /// the first time a row ends inside a concealed range.
    pub(crate) disp_len: Option<::core::ffi::c_int>,
}

impl LineConceal {
    /// The state for line `lnum` of `window`.
    pub(crate) fn new(window: Win, lnum: LineNr, has_fold: bool) -> Self {
        LineConceal {
            enabled: window.wo_cole() > 0 && !conceal_cursor_reveals_line(window, lnum),
            cursor_vcol: if lnum == window.cursor().lnum() && !has_fold {
                cursor_disp_vcol(window)
            } else {
                window.w_virtcol()
            },
            spans: ManuallyDrop::new(ConcealSpans::new()),
            tab_vcol: -1,
            prefix_vcol: -1,
            prefix_width: 0,
            disp_len: None,
        }
    }
}

/// What the loop knows about extmark-conceal for the cell being drawn.
/// Reset at the start of every cell.
#[derive(Clone, Default, Debug)]
pub(crate) struct CellConceal {
    /// A stored mark conceals the character: the decoration state's conceal
    /// slot is set.
    pub(crate) has_slot: bool,
    /// The character is extmark-concealed and drawn with its displayed
    /// layout: its hidden cells take no screen cell.
    pub(crate) reflow: bool,
    /// The character is extmark-concealed, reflowing or not.
    pub(crate) extconceal: bool,
    /// The character as displayed: the cell itself, or its replacement, or
    /// NUL when it is hidden.
    pub(crate) disp_char: ScreenChar,
    /// The replacement of a reflowing character, NUL when hidden.
    pub(crate) cchar: ScreenChar,
    /// Its highlight, 0 for `Conceal`.
    pub(crate) attr: ::core::ffi::c_int,
    /// Cells of the replacement past its first (a double-width one's second
    /// takes no vcol of its own).
    pub(crate) replacement_extra: ::core::ffi::c_int,
    /// The `'linebreak'` sizes of the blank before a word, when it breaks.
    pub(crate) lbr_body: ::core::ffi::c_int,
    /// See [`CellConceal::lbr_body`].
    pub(crate) lbr_tail: ::core::ffi::c_int,
    /// The cell is hidden: it takes no screen cell and no displayed vcol.
    pub(crate) hidden: bool,
}

impl Cells {
    /// The character as displayed (see [`CellConceal::disp_char`]), noting
    /// in [`Cells::cc`] how extmark-conceal treats it. Call with the read
    /// cursor still on the character, after the decoration walk.
    #[inline(always)]
    pub(super) fn display_char(&mut self, wlv: &WinLineVars, window: Win) -> ScreenChar {
        if !(self.has_decor && self.lc.enabled) || self.line_break_past_edge(wlv) {
            return self.cell_char;
        }
        self.display_char_concealed(window)
    }

    /// The line's text filled the row, so there is no cell left on it for a
    /// replacement of the line break, and the line does not wrap for one.
    pub(super) fn line_break_past_edge(&self, wlv: &WinLineVars) -> bool {
        self.cell_char == ScreenChar::EMPTY && wlv.col >= self.view_width
    }

    #[inline(never)]
    fn display_char_concealed(&mut self, window: Win) -> ScreenChar {
        let (conceal, _, has_slot) = decor_conceal_extent();
        self.cc.has_slot = has_slot;
        if !has_slot {
            return self.cell_char;
        }
        self.cc.reflow = self.is_wrapped;
        if self.cc.reflow {
            (self.cc.cchar, self.cc.attr) = decor_extconceal_char(window, self.byte_col());
        }
        self.cc.extconceal = self.is_wrapped || conceal != 0;
        self.cc.disp_char = if !self.cc.extconceal {
            self.cell_char
        } else if self.cc.reflow {
            self.cc.cchar
        } else {
            decor_conceal_char(window)
        };
        self.cc.disp_char
    }

    /// Account for a cell extmark-conceal hides: no screen cell and no
    /// displayed vcol; its source cells go to `extconceal_off`.
    pub(super) fn hide_cell(&mut self, wlv: &mut WinLineVars) {
        wlv.skip_cells -= 1;
        wlv.extconceal_off +=
            1 + ::core::ffi::c_int::from(self.cell_wide()) + wlv.extra_todo.max(0);
        wlv.extra_todo = 0;
        wlv.n_attr = 0;
        self.cc.hidden = true;
    }

    /// A row ended inside a concealed range: when everything left of the
    /// line is hidden, skip it, as it gets no row (see `plines_win_nofold`).
    pub(super) fn skip_hidden_tail(&mut self, wlv: &WinLineVars, window: Win) {
        if !self.lc.enabled || !decor_conceal_extent().2 {
            return;
        }
        let disp_len = match self.lc.disp_len {
            Some(len) => len,
            None => {
                // Runs the `_on_conceal` provider, which may change the line.
                let len = linetabsize_disp_eol(window, wlv.lnum);
                self.recopy_line(window, wlv.lnum);
                self.lc.disp_len = Some(len);
                len
            }
        };
        if wlv.vcol.get() >= disp_len {
            self.pos = self.line.text().len();
        }
    }
}
