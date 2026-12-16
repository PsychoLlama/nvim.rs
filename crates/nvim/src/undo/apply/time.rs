//! Moving anywhere in the undo tree: `:earlier`, `:later`, `:undo N` and the
//! `g-`/`g+` shorthands.
//!
//! Where `u` and CTRL-R take one step along the branch the buffer is on, this
//! goes to a state that can be anywhere in the tree. `undotree` finds the way.

#![forbid(unsafe_code)]

use super::super::*;
use super::{u_undo_end, u_undoredo};
use crate::mcursor::mc_undo_time;
use crate::winlayer::Buf;
use ::undotree::{Goal, NotFound, Path, Progress};

impl From<NotFound> for UndoError {
    fn from(error: NotFound) -> Self {
        match error {
            NotFound::Number(number) => Self::NoSuchNumber(number),
            NotFound::AtOldest => Self::AtOldest,
            NotFound::AtNewest => Self::AtNewest,
        }
    }
}

/// Moves through the undo tree by changes, by time, by file write, or to a
/// number: `:earlier`/`:later` and their `g-`/`g+` shorthands, and `:undo N`.
pub fn undo_time(goal: Goal) {
    if text_locked() {
        text_locked_msg();
        return;
    }
    // Time travel crosses cascade boundaries: the multicursor session ends.
    mc_undo_time();
    // The change we are navigating past has to be synced first.
    if !Buf::current().undo().is_closed() {
        u_sync(true);
    }
    let buf = Buf::current();
    U_NEWCOUNT.set(0);
    let empty = buf.ml_flags().has(MlFlags::EMPTY);
    U_OLDCOUNT.set(if empty { -1 } else { 0 });

    let path = match buf.undo_mut().seek(goal, os_time_raw()) {
        Ok(path) => path,
        Err(error) => return UndoError::from(error).report(),
    };
    undo_on_path(&path);
    let did_undo = !redo_on_path(&path);
    u_undo_end(did_undo, matches!(goal, Goal::Number(_)), false);
}

/// Undoes up the tree to where the path goes down, or CTRL-C.
fn undo_on_path(path: &Path) {
    while !GOT_INT.get() {
        // The change warning first, for the reason `u_doit` gives.
        change_warning(Buf::current(), 0);
        if Buf::current().undo_mut().next_undo(path).is_none() {
            break;
        }
        u_undoredo(true, true);
    }
}

/// Redoes down the tree to the end of the path. Answers whether anything was
/// redone, which is what the message at the end reports as "after".
fn redo_on_path(path: &Path) -> bool {
    let mut did_redo = false;
    while !GOT_INT.get() {
        change_warning(Buf::current(), 0);
        let buf = Buf::current();
        let Some(link) = buf.undo_mut().next_redo(path) else {
            break;
        };
        u_undoredo(false, true);
        did_redo = true;
        let progress = buf.undo_mut().advance(path, link);
        match progress {
            Progress::More => {}
            Progress::Done => break,
            Progress::Lost => {
                internal_error(c"undo_time()");
                break;
            }
        }
    }
    did_redo
}
