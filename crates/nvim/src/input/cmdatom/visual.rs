//! The Visual session: an atom whose lifetime is not one command's.
//!
//! It is not collected yet. Without collected selection keys every Visual
//! operator takes upstream's own fallback, a `1v` reselect of the same
//! size, and an insert entered from Visual mode is the unreplayable kind
//! (`VisualIns::Other`).

#![forbid(unsafe_code)]

use super::{ATOMS, CmdAtom, CmdAtomType, CmdOrigin};
use crate::input::{CmdSpec, prep_redo_visual, redo_append_str, redo_keys};
use crate::mcursor::{mc_replaying, mc_vsel_clear};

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

/// Whether the pending session is user input (`kVatomTyped`).
pub(super) fn atom_visual_typed() -> bool {
    // BRINGUP-STUB(i): no Visual session is collected yet.
    false
}

/// Where the pending session started.
pub(super) fn atom_visual_origin() -> CmdOrigin {
    // BRINGUP-STUB(i): no Visual session is collected yet, so it has no
    // origin; only a session with collected keys (`VisualIns::Keys`) or a
    // replayable selection asks, and neither exists yet.
    CmdOrigin::NONE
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
