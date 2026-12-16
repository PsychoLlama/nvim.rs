#![forbid(unsafe_code)]

//! What the editor keeps in a buffer's tree of changes: the tree itself, which
//! change leads to which and the lines each replaced, is the `undotree` crate's.

use crate::extmark::ExtmarkUndoObject;
use crate::mark::defs::SavedMark;
use crate::memory::XString;
use crate::types::{Buffer, ColNr, Pos};
use crate::winlayer::Buf;
use slot::{EditPart, ReadPart};

/// The changes a buffer went through.
pub type UndoTree = ::undotree::Tree<XString, UndoState>;
/// One of them.
pub type UndoChange = ::undotree::Change<XString, UndoState>;
/// The lines that a change replaced.
pub type UndoEdit = ::undotree::Edit<XString>;

/// What undo puts back besides lines.
#[derive(Clone, Debug, Default)]
pub struct UndoState {
    /// Where the cursor was before the change: undo puts it back.
    pub cursor: Pos,
    pub cursor_vcol: ColNr,
    /// Where the cursor was after the change, restored by redo; line 0 for
    /// none. Not written to the undo file.
    pub cursor_after: Pos,
    /// `UH_CHANGED` and its like.
    pub flags: ::core::ffi::c_int,
    /// The named marks before the change, without their ShaDa extra data.
    pub named_marks: [SavedMark; 26],
    /// What the change did to extmarks, in the order it did it.
    pub extmarks: Vec<ExtmarkUndoObject>,
    pub visual: VisualInfo,
}

#[derive(Copy, Clone, Debug, Default)]
pub struct VisualInfo {
    pub vi_start: Pos,
    pub vi_end: Pos,
    pub vi_mode: ::core::ffi::c_int,
    pub vi_curswant: ColNr,
}

impl Buf {
    /// The buffer's tree of changes. Nothing may hold this across a call that
    /// changes the buffer, or reads a line of it: look it up again.
    #[inline]
    pub fn undo<'a>(self) -> ReadPart<'a, Buffer, UndoTree> {
        self.read().map(|buffer| &buffer.b_undo)
    }

    /// [`undo`](Self::undo), for writing.
    #[inline]
    pub fn undo_mut<'a>(self) -> EditPart<'a, Buffer, UndoTree> {
        self.edit().map(|buffer| &mut buffer.b_undo)
    }
}
