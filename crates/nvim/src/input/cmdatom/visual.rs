//! The Visual session and the insert session: the two atoms whose lifetime
//! is not one command's.
//!
//! Neither is collected yet. Without collected selection keys every Visual
//! operator takes upstream's own fallback, a `1v` reselect of the same
//! size; an insert session preps its redo but emits no atom.

#![forbid(unsafe_code)]

use super::composite::{atom_composite_active, atom_is_user_input};
use super::frame::atom_buf_has_consumers;
use super::{ATOMS, CmdAtom, CmdAtomType, CmdOrigin, atom_origin};
use crate::input::state::MAPTICK;
use crate::input::{CmdSpec, prep_redo_visual, redo_append_str, redo_keys, redo_spec};
use crate::mcursor::{mc_ins_cascade_start, mc_ins_commit, mc_replaying, mc_vsel_clear};
use crate::state::mode::RESTART_EDIT;
use crate::types::Key;
use core::ffi::c_int;

/// Discard the pending Visual session. Not a lifecycle end: also runs
/// before a session starts, and when a selection is consumed by a
/// non-operator.
pub(crate) fn atom_visual_reset() {
    // BRINGUP-STUB(i): no Visual session is collected yet, so there is no
    // `vatom` to clear; the selection preview is cleared as upstream does.
    mc_vsel_clear();
}

/// Whether a Visual atom is pending.
pub(super) fn atom_visual_pending() -> bool {
    // BRINGUP-STUB(i): no Visual session is collected yet.
    false
}

/// Whether the pending Visual atom can be replayed (not voided).
pub(super) fn atom_visual_replayable() -> bool {
    // BRINGUP-STUB(i): no Visual session is collected yet, so none is
    // replayable and every Visual redo takes the fixed-size `1v` fallback.
    false
}

/// Whether the pending Visual atom's keys can redo: replayable, and no `gv`
/// among them. Otherwise a Visual redo reselects with `1v`.
pub(crate) fn atom_visual_redoable() -> bool {
    // BRINGUP-STUB(i): follows `atom_visual_replayable`, which has no
    // session to answer for yet.
    atom_visual_replayable()
}

/// The redo body's opening keys for a Visual-mode command: the session's
/// collected keys when they can redo, else the fixed-size reselect.
fn visual_redo_keys() -> &'static [u8] {
    // BRINGUP-STUB(i): `atom_visual_redoable` never holds yet, so the
    // collected keys are never asked for.
    debug_assert!(
        !atom_visual_redoable(),
        "no Visual session is collected yet"
    );
    b"1v"
}

/// The pending Visual atom's uncascaded tail; no keys when there is none.
/// Replaying it makes the selection at each cursor.
pub(super) fn atom_visual_span() -> CmdAtom {
    // BRINGUP-STUB(i): no Visual session is collected yet, so the span is
    // always the inactive one.
    CmdAtom {
        kind: CmdAtomType::VisualSpan,
        ..CmdAtom::default()
    }
}

/// Cascade the session's uncascaded subatoms as a span, when one of them
/// edited the buffer.
pub(super) fn atom_visual_span_flush() {
    // BRINGUP-STUB(i): no Visual session is collected yet.
}

/// A frame that started without a selection ends with one: open the
/// session, from `origin`, unless a later frame already pushed into it.
pub(super) fn atom_visual_open(origin: CmdOrigin, frame: u64) {
    // BRINGUP-STUB(i): upstream resets `vatom` and opens it as fed input
    // (`kVatomFed`) from the frame's origin.
    let _ = (origin, frame);
}

/// Promote the pending session to user input (`kVatomTyped`).
pub(super) fn atom_visual_promote() {
    // BRINGUP-STUB(i): no Visual session is collected yet.
}

/// Void the pending session: it can no longer be replayed (`kVatomVoid`).
pub(super) fn atom_visual_void() {
    // BRINGUP-STUB(i): no Visual session is collected yet.
}

/// The frame that pushed the session's last subatom; 0 for none.
pub(super) fn atom_visual_frame() -> u64 {
    // BRINGUP-STUB(i): no Visual session is collected yet.
    0
}

/// How many subatoms the session collected.
pub(super) fn atom_visual_len() -> usize {
    // BRINGUP-STUB(i): no Visual session is collected yet.
    0
}

/// End the pending Visual session with `suffix`, the completing command's
/// keys (`None`: the session was left without one), and prep its redo when
/// `redoable`: the session's keys, or `1v` when it cannot redo, then
/// `suffix`. `spec` is the completing operator. Answers whether the redo was
/// prepped.
pub(super) fn atom_visual_end_suffix(
    suffix: Option<&[u8]>,
    spec: Option<&CmdSpec>,
    redoable: bool,
) -> bool {
    if mc_replaying() || ATOMS.with(|s| s.suppressed) {
        // A replay, or an internal operator applied during another command.
        return false;
    }
    let replayable = suffix.is_some() && atom_visual_replayable();
    // The tail (register, count, operator) comes from the suffix, so the
    // prep and the atom cannot diverge, and a suffix a spec cannot express
    // (`r<C-V><CR>`) is still replayable.
    let prepped = match (suffix, spec) {
        (Some(suffix), Some(spec)) if redoable && (replayable || !spec.op.is_nul()) => {
            prep_redo_visual(visual_redo_keys(), &CmdSpec::EMPTY);
            redo_append_str(suffix);
            true
        }
        _ => false,
    };
    // BRINGUP-STUB(i): a child frame would keep the session pending, and a
    // typed or a voided session would be staged as the command's Visual
    // atom here.
    atom_visual_reset();
    prepped
}

/// End the pending Visual session with the operator `spec` (`viwee` + `x`).
/// Answers whether the redo was prepped.
pub(crate) fn atom_visual_end(spec: &CmdSpec, redoable: bool) -> bool {
    if mc_replaying() {
        return false;
    }
    atom_visual_end_suffix(Some(&redo_keys(Some(spec))), Some(spec), redoable)
}

/// The redo body for an insert entered from Visual mode.
pub(super) fn visual_ins_redo_keys() -> &'static [u8] {
    visual_redo_keys()
}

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
pub(crate) fn atom_ins_start(cmd: Key, count: c_int, vis: VisualIns, vblock: bool) -> InsSession {
    let (origin, root, payload_open, child) = ATOMS.with(|s| {
        (
            s.cur().map(|f| f.origin.clone()),
            s.frames.first().map(|f| f.id),
            s.cur().is_some_and(|f| f.payload.is_some()),
            s.is_child_frame(),
        )
    });
    let session = InsSession {
        typed: atom_is_user_input(),
        vis,
        // The frame's origin, from before the entry moved the cursor
        // (`a`, `A`, ...).
        origin: origin.unwrap_or_else(atom_origin),
        vsel: None,
    };
    if vis != VisualIns::None && !mc_replaying() && !child {
        // BRINGUP-STUB(i): a replayable selection would hand the session its
        // keys (`vsel`) and origin here, and decide `typed` from the
        // session. The selection is consumed: it is already in the redo
        // body.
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

/// End the insert session [`atom_ins_start`] delimited, capturing it as one
/// atom. `busy`: `edit()` returned early (i_CTRL-O), the session is
/// incomplete.
pub(crate) fn atom_ins_end(session: InsSession, busy: bool) {
    let visual = session.vis != VisualIns::None;
    // A session is user input if user input occurred during it.
    let user_input = session.typed || MAPTICK.get() != session.origin.maptick;
    if mc_replaying() {
        return;
    }
    if mc_ins_commit() {
        // Not during a mapping: there the spans are its composite's subatoms.
        if crate::autocmd::has_event(crate::autocmd::defs::AutoEvent::CmdAtom)
            && !atom_composite_active()
        {
            atom_ins_push(&session);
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
    atom_ins_push(&session);
}

/// Push the ended insert session as one atom.
fn atom_ins_push(session: &InsSession) {
    // A session not ending in <Esc> is skipped, except a self-terminating
    // `r<CR>` or `grx`.
    let spec = redo_spec();
    let keys = redo_keys(None);
    let replace = spec.cmd.is('r') || (spec.cmd.is('g') && spec.cmd2.is('r'));
    if keys.is_empty() || (!replace && keys.last() != Some(&0x1b)) {
        return;
    }
    // BRINGUP-STUB(i): the session's atom (its redo, `".` as the text, the
    // session's origin) is not built yet. The capture clock still ticks, as
    // the push would, so the entry command is not captured as a command of
    // its own.
    let _ = session;
    ATOMS.with_mut(|s| s.captures += 1);
}
