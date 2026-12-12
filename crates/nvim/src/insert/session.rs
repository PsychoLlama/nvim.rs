//! The insert session: what one Insert-mode edit carries from key to key.
//!
//! Upstream's `InsState Ins` (`insert_defs.h`): the session's anchor
//! (`INS_START`), its autoindent and smartindent flags, its undo pairing
//! (`INS_MOVED`/`INS_NEED_UNDO`/`DONT_SYNC_UNDO`) and its 'revins' counters,
//! grouped so that a nested edit can put a whole session aside and back
//! ([`InsState::snapshot`], [`InsState::restore`]). What Normal mode tells
//! Insert mode (`RESTART_EDIT`, `INS_AT_EOL`, ...) is not session state and
//! stays in [`ModeState`](crate::state::mode::ModeState).
//!
//! Every field is read and written through its selector, one access at a
//! time: an insert runs autocommands, mappings and Lua, so nothing holds a
//! borrow of the record across a call.
#![forbid(unsafe_code)]

use crate::global_cell::state_record;
use crate::types::{ColNr, Key, LineNr, Pos};
use core::ffi::c_int;

/// Whether the cursor moved since the session's last edit, and how: a move
/// ends the undoable change and the text `".` holds, and the next edit
/// starts both again (`start_arrow`/`stop_arrow`).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum InsArrow {
    /// No move since the last edit: the insert is one contiguous change.
    None,
    /// A captured cursor key (`<Left>`, `<End>`, `CTRL-G j`, ...) moved the
    /// cursor: the key went into the redo, so `.` still replays the whole
    /// session.
    Arrow,
    /// An uncaptured jump (the mouse, `<PageUp>`, `<C-Home>`, a CTRL-O
    /// command): the redo was closed with `<Esc>`, and the next edit
    /// restarts it as a `1i` insertion.
    Jump,
}

impl InsArrow {
    /// Whether the cursor moved since the last edit.
    #[inline]
    pub(crate) fn moved(self) -> bool {
        self != Self::None
    }
}

/// Whether `i_CTRL-G_U` is holding the undoable change open across the
/// key being handled — upstream's `dont_sync_undo`.
///
/// A three-state latch, not a tri-state boolean: `Armed` is not "unknown",
/// it is "the *next* real key is the covered one".
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum KeepUndo {
    /// Normal: a cursor motion ends the undoable change.
    No,
    /// `CTRL-G U` was pressed; the next real key is the one it covers.
    Armed,
    /// The key being handled right now is the covered one.
    Now,
}

state_record! {
    /// The insert session. See the [module docs](self).
    #[derive(Clone)]
    pub(crate) struct InsState in INS as InsField;

    // -- where the insert started --
    /// Where the current insertion started: from here to the cursor is what
    /// undo, `'[` and `".` treat as one. Moves after a cursor key or
    /// `i_CTRL-G_u`.
    pub(crate) INS_START: Pos = Pos::NOWHERE;
    /// Where the user's insert started, for `op_insert`: follows `INS_START`
    /// until the insert starts right of it; a backspace before it pulls it
    /// back.
    pub(crate) INS_START_ORIG: Pos = Pos::NOWHERE;
    /// The line's length when the insert started.
    pub(crate) INS_START_TEXTLEN: ColNr = ColNr::ZERO;
    /// The column of the first blank inserted ('formatoptions' `b`).
    pub(crate) INS_START_BLANK_VCOL: ColNr = ColNr::ZERO;
    /// `INS_START_ORIG` still follows `INS_START`.
    pub(crate) UPDATE_INS_START_ORIG: bool = true;
    /// The length of the command in front of the inserted text (`3a` ...),
    /// measured when the insert started.
    pub(crate) NEW_INSERT_SKIP: c_int = 0;
    /// `RESTART_EDIT` as it was when `edit()` was called.
    pub(crate) DID_RESTART_EDIT: Key = Key::NUL;
    /// The line an `o` command opened, for a `CTRL-O .` that adds a line.
    pub(crate) O_LNUM: LineNr = LineNr::ZERO;

    // -- undo --
    /// The cursor moved since the last edit; see [`InsArrow`].
    pub(crate) INS_MOVED: InsArrow = InsArrow::None;
    /// Save for undo before the next inserted character. Set when `edit()`
    /// is called; after that `INS_MOVED` says it.
    pub(crate) INS_NEED_UNDO: bool = false;
    /// `i_CTRL-G_U`: the next left/right cursor key keeps the change open.
    pub(crate) DONT_SYNC_UNDO: KeepUndo = KeepUndo::No;
    /// Leave Insert mode at the next chance (`:stopinsert`).
    pub(crate) STOP_INSERT_MODE: bool = false;

    // -- autoindent, smartindent and 'cindent' --
    /// The next key may re-indent the line for 'cindent'.
    pub(crate) CAN_CINDENT: bool = false;
    /// Autoindent was done; undone if only a `<CR>` or `<Esc>` is typed on
    /// the line.
    pub(crate) DID_AI: bool = false;
    /// The column the autoindent reached; 0 when there was none.
    pub(crate) AI_COL: ColNr = ColNr::ZERO;
    /// The last byte of the end of a three-part comment leader just
    /// inserted, which typed closes the comment. Only valid with `DID_AI`.
    pub(crate) END_COMMENT_PENDING: Option<u8> = None;
    /// Smartindent was done: a `{` typed next takes the inserted tab back.
    pub(crate) DID_SI: bool = false;
    /// After an autoindent: a typed `}` removes one indent.
    pub(crate) CAN_SI: bool = false;
    /// After an `O` command: a typed `{` removes one indent.
    pub(crate) CAN_SI_BACK: bool = false;

    // -- 'revins' --
    /// Reverse insert is on.
    pub(crate) REVINS_ON: bool = false;
    /// How far to skip after an edit.
    pub(crate) REVINS_CHARS: c_int = 0;
    /// Whether the last character was "legal".
    pub(crate) REVINS_LEGAL: c_int = 0;
    /// The column the reverse insert started at.
    pub(crate) REVINS_SCOL: c_int = 0;
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the save and restore around a nested insert session"
    )
)]
impl InsState {
    /// The whole session, to put back with [`restore`](Self::restore).
    pub(crate) fn snapshot() -> Self {
        INS.with(Self::clone)
    }

    /// Make `self` the session again.
    pub(crate) fn restore(self) {
        INS.set(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_cell::editor_state_lock;

    #[test]
    fn a_snapshot_puts_the_whole_session_back() {
        let _lock = editor_state_lock();
        let outer = InsState::snapshot();
        let start = Pos {
            lnum: LineNr::new(3),
            col: ColNr::new(4),
            coladd: 0,
        };
        INS_START.set(start);
        INS_MOVED.set(InsArrow::Arrow);
        REVINS_CHARS.set(outer.REVINS_CHARS + 7);
        let inner = InsState::snapshot();

        outer.clone().restore();
        assert_eq!(INS_START.get(), outer.INS_START);
        assert_eq!(INS_MOVED.get(), outer.INS_MOVED);
        assert_eq!(REVINS_CHARS.get(), outer.REVINS_CHARS);

        inner.restore();
        assert_eq!(INS_START.get(), start);
        assert!(INS_MOVED.get().moved());
        assert_eq!(REVINS_CHARS.get(), outer.REVINS_CHARS + 7);
        outer.restore();
    }
}
