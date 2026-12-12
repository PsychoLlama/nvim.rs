//! The Visual side: the fake selections a dry run of the pending selection
//! keys shows at each cursor (upstream's `mc_vsel_*`), and `zq`.
//!
//! Not ported yet. The Visual atoms themselves cascade (the engine replays
//! a whole Visual session, or its edit-bearing spans); only the display of
//! the pending selection at the cursors is missing.

#![forbid(unsafe_code)]

use crate::input::cmdatom::CmdAtom;
use crate::normal::defs::{CmdArg, OpArg};
use crate::types::Pos;
use crate::winlayer::Buf;

/// Clear the fake selections at the cursors.
pub(crate) fn mc_vsel_clear() {
    // BRINGUP-STUB(m): no fake selection is ever shown.
}

/// Show a fake selection at each cursor, by a dry run of `span`.
pub(crate) fn mc_vsel_refresh(span: &CmdAtom) {
    // BRINGUP-STUB(m): the pending selection is not shown at the cursors.
    let _ = span;
}

/// `buffer` was freed: the fake selections in it died with it.
pub(super) fn mc_vsel_buf_freed(buffer: Buf) {
    // BRINGUP-STUB(m): no fake selection is ever shown.
    let _ = buffer;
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
