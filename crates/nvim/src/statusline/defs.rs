#![forbid(unsafe_code)]
use crate::fold::FoldInfo;
use crate::types::{ColNr, LineNr};
use core::ffi::c_int;

/// What a click on one cell of a line does.
#[derive(Copy, Clone, Default, Debug)]
pub enum CellClick {
    /// Nothing.
    #[default]
    Nothing,
    /// Go to this tab page; 0 is the next one.
    SwitchTab(c_int),
    /// Close this tab page; 999 is the current one.
    CloseTab(c_int),
    /// Call a function.
    Call {
        /// Its place in the line's [`ClickLine::funcs`].
        function: usize,
        /// Its first argument.
        argument: c_int,
    },
}
/// One line's click definitions -- a status line's, a winbar's, a
/// `'statuscolumn'`'s or the tab page line's -- kept from the redraw that
/// built them until the click that reads them: one per screen cell, and
/// the handler names they refer to. Empty until the line is first drawn.
#[derive(Default, Debug)]
pub struct ClickLine {
    pub cells: Vec<CellClick>,
    pub funcs: Vec<::std::ffi::CString>,
}

impl ClickLine {
    /// The handler that a [`CellClick::Call`] of this line names.
    pub fn func(&self, function: usize) -> Option<&::core::ffi::CStr> {
        self.funcs.get(function).map(::std::ffi::CString::as_c_str)
    }
}

/// A window's click definitions, for the click that lands on one of its
/// lines.
#[derive(Default, Debug)]
pub struct WinClickDefs {
    pub status: ClickLine,
    pub winbar: ClickLine,
    /// One per `'statuscolumn'` row ever drawn with a click item, filed
    /// under the `v:lnum` and `v:virtnum` it was drawn with: each row has
    /// its own (69160854c5). Upstream's map never forgets a row either.
    pub statuscol: ::std::collections::HashMap<(c_int, c_int), ClickLine>,
}

/// Where the last `'statuscolumn'` row drawn in a window left `v:virtnum`, so
/// that every filler row of a line gets a number of its own: the next row
/// of the same line in the same redraw counts on from it.
#[derive(Clone, Default, Debug)]
pub(crate) struct StcVirtnum {
    /// The redraw (`display_tick`) it was drawn in.
    pub(crate) tick: u64,
    /// The line it belonged to; 0 forces the next row to start over.
    pub(crate) lnum: LineNr,
    /// The last filler row's `v:virtnum`.
    pub(crate) virtnum: c_int,
}
/// What `win_line` and `nvim_eval_statusline` tell a `'statuscolumn'`
/// expansion about the line, and the fold column's virtual columns it
/// answers.
#[derive(Clone, Default, Debug)]
pub struct StatusCol {
    pub width: c_int,
    pub lnum: LineNr,
    pub sign_cul_id: c_int,
    pub draw: bool,
    pub foldinfo: FoldInfo,
    pub fold_vcol: [ColNr; 9],
}
