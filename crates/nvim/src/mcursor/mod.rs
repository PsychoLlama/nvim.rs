//! Multiple cursors: the cursors other than the primary, each a context
//! snapshot at an extmark, and the cascade that replays the primary's
//! command atoms at every one of them. Upstream's `mcursor.c`.
//!
//! No cursor can be created yet, so every function answers what upstream
//! answers with no cursors: the callers are threaded through already.

#![forbid(unsafe_code)]

use crate::input::cmdatom::{
    CmdAtom, CmdOrigin, atom_composite_active, atom_composite_queued, atom_did_global_op,
    atom_lhs_replay_queue, atom_queue_is_empty,
};
use crate::normal::defs::{CmdArg, OpArg};
use crate::normal::visual_active;
use crate::types::Pos;
use crate::winlayer::{Buf, Win};
use core::ffi::c_int;

/// Create the cursors' namespace, eagerly, so an extmark hook can assume it
/// exists.
pub(crate) fn mc_init() {
    // BRINGUP-STUB(m): upstream creates the "nvim.multicursor" namespace
    // here; namespace ids are user-observable.
}

/// How many cursors there are besides the primary; 0 outside a session.
#[cfg_attr(not(test), expect(dead_code, reason = "the cursor count readers"))]
pub(crate) fn mc_count() -> usize {
    // BRINGUP-STUB(m): no cursors yet.
    0
}

/// The 'showcmd' indicator (`=3× `); empty with no cursors.
pub(crate) fn mc_showcmd() -> &'static [u8] {
    // BRINGUP-STUB(m): no cursors yet.
    b""
}

/// During a replay (`v:cascading`): keys re-executed internally, not new
/// user input.
#[inline]
pub(crate) fn mc_replaying() -> bool {
    // BRINGUP-STUB(m): nothing replays yet, so `v:cascading` is never set.
    false
}

/// The clock edge: cascade the composite and the queued atoms at every
/// cursor, at the end of a toplevel typed command. `map_edit`: the
/// composite edited the buffer; `map_moved`: it moved the cursor;
/// `follow`: follow mode (`q=`) when the queued motions ran.
pub(crate) fn mc_clock_edge(map_edit: bool, map_moved: bool, follow: bool) {
    if mc_buf_has_cursors(Win::current().buffer())
        && (map_edit || (follow && map_moved && !visual_active()))
        && !atom_composite_queued()
        && atom_queue_is_empty()
        && atom_composite_active()
    {
        // The mapping edited the buffer, or moved the cursor in follow mode,
        // through `:normal`, Lua, ... so no atom was captured: replay its
        // label.
        atom_lhs_replay_queue();
    }
    // BRINGUP-STUB(m): with no cursors nothing cascades; the queued atoms
    // would be cascaded or dropped here.
}

/// Insert-mode backspacing deleted a line break.
pub(crate) fn mc_ins_join() {
    // BRINGUP-STUB(m): only a replay reads the flag this sets.
}

/// Whether a replay may delete a line break: only when the primary's own
/// span did.
pub(crate) fn mc_ins_replay_can_join() -> bool {
    // BRINGUP-STUB(m): nothing replays yet.
    true
}

/// Start an insert cascade, before Insert mode is entered from a
/// Normal-mode command. `cascade`: the session qualifies.
pub(crate) fn mc_ins_cascade_start(
    cascade: bool,
    origin: &CmdOrigin,
    root_frame: u64,
    vsel: Option<&[u8]>,
) {
    // BRINGUP-STUB(m): with no cursors the session is never active.
    let _ = (cascade, origin, root_frame, vsel);
}

/// An insert span restarted (a cursor key, a completion).
#[expect(
    dead_code,
    reason = "the insert session's uncaptured-move restart calls it"
)]
pub(crate) fn mc_ins_cascade_restart() {
    // BRINGUP-STUB(m): with no cursors there is no span.
}

/// An opaque action changed the buffer during an insert session.
#[expect(
    dead_code,
    reason = "the insert session's opaque-change check calls it"
)]
pub(crate) fn mc_ins_opaque_change() {
    // BRINGUP-STUB(m): with no cursors there are no previews.
}

/// Insert-mode completion finished.
pub(crate) fn mc_ins_compl_done() {
    // BRINGUP-STUB(m): with no cursors there is no span.
}

/// During an insert replay.
pub(crate) fn mc_ins_replaying() -> bool {
    // BRINGUP-STUB(m): nothing replays yet.
    false
}

/// During an insert cascade.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the insert session's `<C-R>x` redo form asks it")
)]
pub(crate) fn mc_ins_cascading() -> bool {
    // BRINGUP-STUB(m): with no cursors no session cascades.
    false
}

/// Whether the insert session started by `root_frame` cascaded a span.
pub(crate) fn mc_ins_cascaded(root_frame: u64) -> bool {
    // BRINGUP-STUB(m): with no cursors no span cascades.
    let _ = root_frame;
    false
}

/// Cascade the insert session, after each Insert-mode key.
pub(crate) fn mc_ins_cascade() {
    // BRINGUP-STUB(m): with no cursors no session cascades.
}

/// The insert cascade's commit, at the session's end. Answers whether the
/// session cascaded.
pub(crate) fn mc_ins_commit() -> bool {
    // BRINGUP-STUB(m): with no cursors no session cascades.
    false
}

/// Clear the fake selections at the cursors.
pub(crate) fn mc_vsel_clear() {
    // BRINGUP-STUB(m): with no cursors there is no fake selection.
}

/// Show a fake selection at each cursor, by a dry run of `span`.
pub(crate) fn mc_vsel_refresh(span: &CmdAtom) {
    // BRINGUP-STUB(m): with no cursors there is nothing to show.
    let _ = span;
}

/// Time-travel undo (`g-`, `:earlier`) crosses cascade boundaries: the
/// buffer's cursors are deleted.
pub(crate) fn mc_undo_time() {
    atom_did_global_op(); // Undo must not cascade, even from a mapping.
    // BRINGUP-STUB(m): with no cursors there are no cursor extmarks to
    // clear.
}

/// Whether `buffer` has cursors. Hot: asked on every key.
#[inline]
pub(crate) fn mc_buf_has_cursors(buffer: Buf) -> bool {
    // BRINGUP-STUB(m): no cursors yet.
    let _ = buffer;
    false
}

/// Whether follow mode ('follow') is on in the current buffer.
pub(crate) fn mc_following() -> bool {
    Win::current().buffer().b_p_follow() != 0
}

/// The first cursor extmark other than `skip` at `pos` in `buffer`; 0 for
/// none.
#[inline]
pub(crate) fn mc_mark_at(buffer: Buf, pos: Pos, skip: u32) -> u32 {
    // BRINGUP-STUB(m): no cursors yet.
    let _ = (buffer, pos, skip);
    0
}

/// `zq`: start the operator that adds cursors over a region.
#[expect(dead_code, reason = "`zq` calls it")]
pub(crate) fn mc_zq_start(cmd_arg: &CmdArg) {
    // BRINGUP-STUB(m): `zq` is not ported yet.
    let _ = cmd_arg;
}

/// `zq{motion}`: add cursors over the operated region.
#[expect(dead_code, reason = "`zq`'s operator calls it")]
pub(crate) fn mc_zq(op: &OpArg, cmd_arg: &CmdArg, origin: Pos) {
    // BRINGUP-STUB(m): `zq` is not ported yet.
    let _ = (op, cmd_arg, origin);
}

/// `g CTRL-A` with cursors: number them.
pub(crate) fn mc_counter(count1: c_int) {
    // BRINGUP-STUB(m): only reached with cursors.
    let _ = count1;
}

/// `q=`: set follow mode; `None` toggles it.
#[expect(dead_code, reason = "`q=` and Visual `Q` call it")]
pub(crate) fn mc_follow_set(on: Option<bool>) {
    // BRINGUP-STUB(m): `q=` is not ported yet.
    let _ = on;
}

/// Toggle a cursor at `pos` in `buffer`; `on` forces it (`None` toggles).
#[expect(dead_code, reason = "`Q` and the cursor-toggling click call it")]
pub(crate) fn mc_toggle(buffer: Buf, pos: Pos, end_follow: bool, on: Option<bool>) {
    // BRINGUP-STUB(m): cursors cannot be created yet.
    let _ = (buffer, pos, end_follow, on);
}

/// An extmark was set: a cursor extmark set by the API becomes a cursor.
pub(crate) fn mc_on_extmark_set(buffer: Buf, ns: u32, id: u32, pos: Pos) {
    // BRINGUP-STUB(m): the cursors' namespace does not exist yet.
    let _ = (buffer, ns, id, pos);
}

/// The buffer's text went (a reload, `:edit`): its cursor positions died
/// with it.
pub(crate) fn mc_buf_clear(buffer: Buf) {
    // BRINGUP-STUB(m): no cursors yet.
    let _ = buffer;
}

/// The buffer is freed: its cursors died with their extmarks.
pub(crate) fn mc_buf_free(buffer: Buf) {
    // BRINGUP-STUB(m): no cursors yet.
    let _ = buffer;
}

/// Namespace `ns` of `buffer` is about to be cleared.
pub(crate) fn mc_ns_clearing(buffer: Buf, ns: u32) {
    // BRINGUP-STUB(m): the cursors' namespace does not exist yet.
    let _ = (buffer, ns);
}

/// Namespace `ns` of `buffer` was cleared.
pub(crate) fn mc_ns_cleared(buffer: Buf, ns: u32) {
    // BRINGUP-STUB(m): the cursors' namespace does not exist yet.
    let _ = (buffer, ns);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_cursors_answers() {
        assert_eq!(mc_count(), 0);
        assert!(mc_showcmd().is_empty());
        assert!(!mc_replaying());
        assert!(mc_ins_replay_can_join());
        assert!(!mc_ins_cascading());
        assert!(!mc_ins_commit());
    }
}
