//! The insert session: from the command that enters Insert mode to the
//! `<Esc>` that leaves it, captured as one atom.
//!
//! Its keys are the session's redo, so they include the cursor keys typed
//! in it (`iab<Left>c<Esc>`); an uncaptured jump (the mouse, `<PageUp>`)
//! restarts the redo, and the atom is then the session's last part. Its text
//! is the last insert (`".`). An action whose effect the keys do not
//! describe -- `<Cmd>`, a Lua mapping, an RPC event, an autocommand -- is
//! bracketed by [`atom_origin`] and [`atom_ins_opaque_end`].

#![forbid(unsafe_code)]

use super::capture::{atom_from_redo, atom_push_raw};
use super::composite::{atom_composite_active, atom_is_user_input};
use super::frame::{atom_buf_has_consumers, atom_origin_moved};
use super::visual::{
    atom_visual_origin, atom_visual_redoable, atom_visual_replayable, atom_visual_reset,
    atom_visual_span, atom_visual_typed,
};
use super::{ATOMS, CmdAtomType, CmdOrigin, atom_origin, atom_origin_changed};
use crate::ascii::ESC;
use crate::autocmd::defs::AutoEvent;
use crate::autocmd::has_event;
use crate::input::state::MAPTICK;
use crate::insert::get_last_insert_save;
use crate::mcursor::{
    mc_buf_has_cursors, mc_ins_cascade_start, mc_ins_commit, mc_ins_opaque_change, mc_replaying,
};
use crate::memory::XString;
use crate::state::mode::RESTART_EDIT;
use crate::types::Key;
use crate::winlayer::{Buf, Win};
use core::ffi::c_int;

/// How an insert-entering operator was entered from Visual mode, which
/// decides the session's redo and capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VisualIns {
    /// Not from Visual mode.
    None,
    /// An Operator-pending mapping or a self-selecting motion selected it:
    /// the redo replays the motion.
    Motion,
    /// The redo replays the operator's own keys (a forced motion, `gv`), or
    /// the selection cannot be replayed (`1v`).
    Other,
    /// The redo replays the session's collected selection keys.
    Keys,
}

/// An insert session, from its entry command to its end.
#[derive(Debug)]
pub(crate) struct InsSession {
    /// User input, sampled before the session.
    typed: bool,
    vis: VisualIns,
    /// Where the session started.
    origin: CmdOrigin,
    /// The selection keys that open the replay, for a selection that was
    /// replayable but not redoable.
    vsel: Option<Vec<u8>>,
}

/// Delimit an insert session, before its `edit()`. `cmd` is the entry
/// command as `edit()` takes it (`i`, `a`, `R`, `v` for `gr`, ...), `count`
/// its count, `vis` how it was entered from Visual mode and `vblock`
/// whether that selection was blockwise.
///
/// The session is cascaded live (span by span) only when it is typed, has
/// no count, is not Replace mode (whose continuation spans would re-enter
/// with `i`) or blockwise, and can be re-executed: not entered from Visual
/// mode without captured keys, nor by an Ex or Lua motion that read input.
pub(crate) fn atom_ins_start(cmd: Key, count: c_int, vis: VisualIns, vblock: bool) -> InsSession {
    let (frame_origin, root, payload_open, child) = ATOMS.with(|s| {
        (
            s.cur().map(|f| f.origin.clone()),
            s.frames.first().map(|f| f.id),
            s.cur().is_some_and(|f| f.payload.is_some()),
            s.is_child_frame(),
        )
    });
    let mut session = InsSession {
        typed: atom_is_user_input(),
        vis,
        // A consumed selection opens the redo body, so the atom starts where
        // the selection did. Else the frame's origin, from before the entry
        // moved the cursor (`a`, `A`, ...).
        origin: if vis == VisualIns::Keys {
            atom_visual_origin()
        } else {
            frame_origin.unwrap_or_else(atom_origin)
        },
        vsel: None,
    };
    if vis != VisualIns::None && !mc_replaying() && !child {
        if vis == VisualIns::Other && atom_visual_replayable() && !atom_visual_redoable() {
            session.vsel = atom_visual_span().keys;
            session.origin = atom_visual_origin();
        }
        if vis == VisualIns::Keys || session.vsel.is_some() {
            // Internal keys (`:normal`, a scheduled feedkeys) are not user
            // input, but a Visual-mode operator mapping (`xnoremap c c`) is.
            session.typed = atom_visual_replayable() && atom_visual_typed();
        }
        // The selection is consumed: it is already in the redo body. This
        // also clears the selection's display.
        atom_visual_reset();
    }
    let repl = ['R', 'V', 'r', 'v'].into_iter().any(|c| cmd.is(c));
    let reexec = matches!(vis, VisualIns::None | VisualIns::Keys)
        || session.vsel.is_some()
        || (vis == VisualIns::Motion && !payload_open);
    mc_ins_cascade_start(
        session.typed && count <= 1 && !repl && !vblock && reexec,
        &session.origin,
        root.unwrap_or(0),
        session.vsel.as_deref(),
    );
    session
}

/// An opaque action (`<Cmd>`, Lua, RPC, an autocommand) during an insert
/// session edited the buffer or moved the cursor since `before`, which the
/// session's capture misses: the multicursor previews copy it as residual
/// text, not replayed.
pub(crate) fn atom_ins_opaque_end(before: &CmdOrigin) {
    if before.buf.is(Buf::current_or_none())
        && (atom_origin_changed(before) || atom_origin_moved(before))
    {
        mc_ins_opaque_change();
    }
}

/// End the insert session [`atom_ins_start`] delimited, capturing it as one
/// atom: replaying the whole session (not its spans) applies the entry's
/// cursor placement (`A`, `o`, `cw`) and autocommands. `busy`: `edit()`
/// returned early (i_CTRL-O), the session is incomplete.
pub(crate) fn atom_ins_end(session: InsSession, busy: bool) {
    let visual = session.vis != VisualIns::None;
    // A session is user input if user input occurred during it.
    let user_input = session.typed || MAPTICK.get() != session.origin.maptick;
    if mc_replaying() {
        return;
    }
    if mc_ins_commit() {
        // Not during a mapping: there the spans are its composite's subatoms.
        if has_event(AutoEvent::CmdAtom) && !atom_composite_active() {
            atom_ins_push(session, false);
        }
        return;
    }
    let restarting = !RESTART_EDIT.get().is_nul();
    if !user_input
        || busy
        || restarting
        || !atom_buf_has_consumers()
        || (visual && session.vis != VisualIns::Keys && session.vsel.is_none())
    {
        if user_input && (busy || restarting) && atom_composite_active() {
            // An incomplete session (i_CTRL-O): its resolution is never
            // captured.
            ATOMS.with_mut(|s| s.composite.lossy = true);
        }
        return;
    }
    atom_ins_push(session, mc_buf_has_cursors(Win::current().buffer()));
}

/// Push the ended insert session as one atom. A session not ending in
/// `<Esc>` is skipped, except a self-terminating `r<CR>` or `grx`.
fn atom_ins_push(session: InsSession, cascade: bool) {
    let mut atom = atom_from_redo(if session.vis == VisualIns::None {
        CmdAtomType::Insert
    } else {
        CmdAtomType::Visual
    });
    if let (Some(vsel), Some(keys)) = (session.vsel, atom.keys.as_mut()) {
        // Supplant the redo's `1v` fallback.
        debug_assert!(
            keys.starts_with(b"1v"),
            "a Visual insert's redo opens with 1v"
        );
        keys.splice(..2.min(keys.len()), vsel);
    }
    let replace = atom.spec.cmd.is('r') || (atom.spec.cmd.is('g') && atom.spec.cmd2.is('r'));
    let ends = atom
        .keys
        .as_deref()
        .and_then(<[u8]>::last)
        .is_some_and(|&last| replace || last == ESC);
    if !ends {
        return;
    }
    atom.text = get_last_insert_save().map(XString::into_vec_with_nul);
    atom.origin = session.origin;
    atom_push_raw(cascade, atom);
}
