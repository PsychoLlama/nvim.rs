//! The insert cascade: an insert session at the cursors while it runs, by
//! previewing the primary's text at each one and replaying its keys there
//! at a flush and at its end (upstream's `mc_ins_span`).
//!
//! Not ported yet: no session is ever active, which is upstream's own path
//! for a session that does not qualify. With cursors, an insert session is
//! still captured whole and cascades at its `<Esc>`, as one atom.

#![forbid(unsafe_code)]

use super::{MC, mc_replaying};
use crate::input::cmdatom::CmdOrigin;

/// Insert-mode backspacing deleted a line break.
pub(crate) fn mc_ins_join() {
    if !mc_replaying() {
        MC.with_mut(|s| s.ins_joined = true);
    }
}

/// Whether a replay may delete a line break: only when the primary's own
/// span did. A replayed `<BS>` reaching column 0 where the primary's had
/// more to delete must not join, which could collapse other cursors' lines.
pub(crate) fn mc_ins_replay_can_join() -> bool {
    !mc_replaying() || MC.with(|s| s.ins_joined)
}

/// Start an insert cascade, before Insert mode is entered from a
/// Normal-mode command. `cascade`: the session qualifies.
pub(crate) fn mc_ins_cascade_start(
    cascade: bool,
    origin: &CmdOrigin,
    root_frame: u64,
    vsel: Option<&[u8]>,
) {
    if mc_replaying() {
        // A nested replay session: the primary's session state stays.
        return;
    }
    MC.with_mut(|s| s.ins_joined = false);
    // BRINGUP-STUB(m): the insert cascade is not ported; the session never
    // becomes active (upstream's path for a session that does not
    // qualify), so it cascades whole at its `<Esc>`.
    let _ = (cascade, origin, root_frame, vsel);
}

/// The entry span (the command that entered Insert mode) has not cascaded
/// yet.
pub(super) fn mc_ins_span_first() -> bool {
    // BRINGUP-STUB(m): no insert cascade, so no span.
    false
}

/// An insert span restarted (an uncaptured cursor move, an opaque change).
pub(crate) fn mc_ins_cascade_restart() {
    // BRINGUP-STUB(m): inert, as upstream's is with no active session.
}

/// An opaque action changed the buffer during an insert session.
pub(crate) fn mc_ins_opaque_change() {
    // BRINGUP-STUB(m): inert, as upstream's is with no active session.
}

/// Insert-mode completion finished.
pub(crate) fn mc_ins_compl_done() {
    // BRINGUP-STUB(m): inert, as upstream's is with no active session.
}

/// During an insert span's replay: its synthetic `<Esc>` does not end the
/// primary's session.
pub(crate) fn mc_ins_replaying() -> bool {
    mc_replaying() && mc_ins_cascading()
}

/// During an insert cascade.
pub(crate) fn mc_ins_cascading() -> bool {
    // BRINGUP-STUB(m): no session is ever active.
    false
}

/// Whether the insert session started by `root_frame` cascaded a span.
pub(crate) fn mc_ins_cascaded(root_frame: u64) -> bool {
    // BRINGUP-STUB(m): no span ever cascades.
    let _ = root_frame;
    false
}

/// Cascade the insert session, after each Insert-mode key.
pub(crate) fn mc_ins_cascade() {
    // BRINGUP-STUB(m): inert, as upstream's is with no active session.
}

/// The insert cascade's commit, at the session's end. Answers whether the
/// session cascaded.
pub(crate) fn mc_ins_commit() -> bool {
    // BRINGUP-STUB(m): no session is ever active, so none cascaded.
    false
}
