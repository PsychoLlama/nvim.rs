//! Multiple cursors: the cursors other than the primary, each a [`Context`]
//! snapshot tracked by an extmark, and the cascade that replays the
//! primary's command atoms at every one of them (`cascade`). Upstream's
//! `mcursor.c`; the design is `dev_arch.txt`'s `*dev-cmdatom*`.
//!
//! The extmark is authoritative: a cursor is created by setting an extmark
//! in namespace `nvim.multicursor` (`Q` does, and so may a plugin), and
//! deleted with it. Edits move the marks; nothing fixes positions by hand.
//!
//! The cursors live in one cell, borrowed only for short reads and writes:
//! every extmark operation can re-enter here (`mc_on_extmark_set`,
//! `mc_ns_clearing`), and a replay runs user code.

#![forbid(unsafe_code)]

mod cascade;
mod insert;
mod regs;
mod visual;
mod zq;

use self::cascade::mc_cleanup;
pub(crate) use self::cascade::mc_clock_edge;
pub(crate) use self::insert::{
    mc_ins_cascade, mc_ins_cascade_restart, mc_ins_cascade_start, mc_ins_cascaded,
    mc_ins_cascading, mc_ins_commit, mc_ins_compl_done, mc_ins_join, mc_ins_opaque_change,
    mc_ins_replay_can_join, mc_ins_replaying,
};
pub(crate) use self::visual::{mc_vsel_clear, mc_vsel_refresh};
pub(crate) use self::zq::{mc_zq, mc_zq_start};

use crate::api::extmark::nvim_create_namespace;
use crate::context::{CTX_REGS, Context, ctx_save};
use crate::eval::vars::set_vim_var_bool;
use crate::extmark::cursor::Cursor;
use crate::extmark::mark::MarkCursor;
use crate::extmark::{extmark_clear, extmark_del_id, extmark_get_pos, extmark_set_pos};
use crate::global_cell::GlobalCell;
use crate::input::cmdatom::{atom_did_global_op, atom_queue_clear, atom_visual_reset};
use crate::lua::executor::nlua_call_typval;
use crate::option::defs::{OptVal, OptionSetFlags};
use crate::option::set_option_value_give_err;
use crate::options::OPT_FOLLOW;
use crate::register::reg_write_time;
use crate::startup::EXITING;
use crate::types::{
    ApiString, BOOL_VAR_FALSE, BOOL_VAR_TRUE, ColNr, LineNr, Pos, Timestamp, TypVal, Vv,
};
use crate::winlayer::{Buf, Win};
use core::ffi::c_int;

/// The cursors and the session they belong to.
#[derive(Debug)]
struct McState {
    /// The cursors, in creation order: the cascade replays in this order.
    cursors: Vec<Context>,
    /// When the session started (the first cursor), nanoseconds: a register
    /// written since is a cursor's own.
    start_time: Timestamp,
    /// The registers at the session's start, which every cursor replays
    /// against: a cursor's own registers are a delta on these. `None`
    /// outside a session.
    start_ctx: Option<Context>,
    /// `v:cascading`, mirrored: asked on every captured key.
    cascading: bool,
    /// The primary's current insert span deleted a line break (`<BS>` or
    /// `CTRL-U` at column 0).
    ins_joined: bool,
    /// The insert cascade.
    span: insert::InsSpan,
    /// The buffer showing the fake Visual selections; `None` for none.
    vsel_buf: Option<crate::winlayer::BufId>,
}

static MC: GlobalCell<McState> = GlobalCell::new(McState {
    cursors: Vec::new(),
    start_time: 0,
    start_ctx: None,
    cascading: false,
    ins_joined: false,
    span: insert::InsSpan::EMPTY,
    vsel_buf: None,
});

/// Set `v:cascading`.
fn set_cascading(on: bool) {
    MC.with_mut(|s| s.cascading = on);
    set_vim_var_bool(
        Vv::Cascading,
        if on { BOOL_VAR_TRUE } else { BOOL_VAR_FALSE },
    );
}

/// A namespace created when first asked for (namespace ids are
/// user-observable), kept outside [`MC`] so the extmark hooks can read it
/// while the cursors are borrowed.
struct LazyNs {
    id: GlobalCell<u32>,
    name: &'static core::ffi::CStr,
}

impl LazyNs {
    const fn new(name: &'static core::ffi::CStr) -> Self {
        Self {
            id: GlobalCell::new(0),
            name,
        }
    }

    fn get(&self) -> u32 {
        let id = self.id.get();
        if id != 0 {
            return id;
        }
        let id = u32::try_from(nvim_create_namespace(ApiString::from(self.name)))
            .expect("a namespace id is positive");
        self.id.set(id);
        id
    }
}

/// The cursors' extmarks.
static NS_CURSORS: LazyNs = LazyNs::new(c"nvim.multicursor");
/// The previous session's cursors, snapshotted when they were cleared, for
/// `gQ`. Mark id 1 is the primary's position.
static NS_LAST: LazyNs = LazyNs::new(c"nvim.multicursor.last");
/// Session-internal marks: the primary's cursor and topline across a cascade.
static NS_SESSION: LazyNs = LazyNs::new(c"nvim.multicursor._session");

/// The cursors' namespace.
fn mc_ns() -> u32 {
    NS_CURSORS.get()
}

/// Create the cursors' namespace, eagerly, so an extmark hook can assume it
/// exists.
pub(crate) fn mc_init() {
    mc_ns();
}

/// How many cursors there are besides the primary; 0 outside a session.
pub(crate) fn mc_count() -> usize {
    MC.with(|s| s.cursors.len())
}

/// The 'showcmd' indicator (`=3× `, `=` in follow mode); empty with no
/// cursors.
pub(crate) fn mc_showcmd() -> Vec<u8> {
    let count = mc_count();
    if count == 0 {
        return Vec::new();
    }
    let follow = if mc_following() { "=" } else { "" };
    let mut text = format!("{follow}{count}× ").into_bytes();
    // Upstream's 16-byte buffer: at most 15 bytes.
    text.truncate(15);
    text
}

/// During a replay (`v:cascading`): keys re-executed internally, not new
/// user input.
#[inline]
pub(crate) fn mc_replaying() -> bool {
    MC.with(|s| s.cascading)
}

/// Create or move the (UI-watched) extmark tracking a cursor. Recorded in
/// undo, so undo and redo put the cursors back.
fn mc_mark_upd(buffer: Buf, mark: &mut u32, pos: Pos) {
    extmark_set_pos(buffer, mc_ns(), mark, pos, true, false, true);
}

/// Create or move an undecorated session-internal mark (the primary's
/// cursor or topline across a cascade).
fn mc_track_upd(buffer: Buf, mark: &mut u32, pos: Pos) {
    extmark_set_pos(buffer, NS_SESSION.get(), mark, pos, true, true, false);
}

/// Resolve where the cursor `mark` of buffer `buf` is now into `pos`: its
/// line and column, its `coladd` kept (as `extmark_get_pos` does). False,
/// `pos` untouched, when `buf` is not the current buffer or the mark is
/// gone.
fn mc_cur_resolve(buf: Option<crate::winlayer::BufId>, mark: u32, pos: &mut Pos) -> bool {
    let buffer = Buf::current();
    buf == Some(buffer.id()) && mark != 0 && extmark_get_pos(buffer, mc_ns(), mark, pos)
}

/// Whether `buffer` has cursors. Hot: asked on every key.
#[inline]
pub(crate) fn mc_buf_has_cursors(buffer: Buf) -> bool {
    MC.with(|s| {
        !s.cursors.is_empty() && {
            let id = buffer.id();
            s.cursors.iter().any(|c| c.buf == Some(id))
        }
    })
}

/// Whether follow mode ('follow') is on in the current buffer.
pub(crate) fn mc_following() -> bool {
    Win::current().buffer().b_p_follow() != 0
}

/// Tell `vim._core.mcursor` that a session started (the first cursor) or
/// ended (the last one went): it draws the cursors.
fn mc_lua_enable(enable: bool) {
    if EXITING.get() {
        return;
    }
    nlua_call_typval(
        "vim._core.mcursor",
        "enable",
        &[TypVal::Bool(enable.into())],
        None,
    );
}

/// The first cursor extmark other than `skip` at `pos` in `buffer`; 0 for
/// none.
#[inline]
pub(crate) fn mc_mark_at(buffer: Buf, pos: Pos, skip: u32) -> u32 {
    if mc_count() == 0 {
        return 0;
    }
    mark_at(buffer, pos, skip)
}

/// [`mc_mark_at`] without the "no session" shortcut, for a caller that
/// holds the cursors outside [`MC`].
fn mark_at(buffer: Buf, pos: Pos, skip: u32) -> u32 {
    let ns = mc_ns();
    let (row, col) = (pos.lnum.get() - 1, pos.col.get());
    let mut iter = MarkCursor::default();
    let mut walk = Cursor::in_buffer(buffer, &mut iter);
    // Bisect the marktree rather than scan the cursors (quadratic).
    walk.seek(row, col);
    loop {
        let key = walk.current();
        if key.id == 0 || key.pos.row != row || key.pos.col != col {
            return 0;
        }
        if key.ns == ns && !key.is_end() && key.id != skip {
            return key.id;
        }
        if !walk.step() {
            return 0;
        }
    }
}

/// `g CTRL-A` with cursors: insert an ascending number at each one.
pub(crate) fn mc_counter(count1: c_int) {
    atom_did_global_op();
    nlua_call_typval(
        "vim._core.mcursor",
        "number",
        &[TypVal::Number(count1.into())],
        None,
    );
}

/// Set follow mode (`q=`), which applies to the executing atom. `None`
/// toggles it; `Some` forces it (`1q=` on, `2q=` off).
pub(crate) fn mc_follow_set(on: Option<bool>) {
    if mc_replaying() {
        // Follow mode is the session's, not a cursor's.
        return;
    }
    let current = Buf::current().b_p_follow() != 0;
    let follow = on.unwrap_or(!current);
    if current != follow {
        set_option_value_give_err(
            OPT_FOLLOW,
            OptVal::Boolean(Some(follow)),
            OptionSetFlags::LOCAL,
        );
    }
}

/// Place a cursor at `pos` in `buffer`, or remove the one already there.
/// `on`: `None` toggles, `Some(true)` only adds (`1Q`), `Some(false)` only
/// removes (`2Q`). `end_follow` turns follow mode off.
pub(crate) fn mc_toggle(buffer: Buf, pos: Pos, end_follow: bool, on: Option<bool>) {
    if mc_replaying() {
        // Replayed input (a `Q` in a mapping's atom) does not manage cursors.
        return;
    }
    atom_did_global_op(); // `Q` must not cascade, even from a mapping.
    if end_follow {
        mc_follow_set(Some(false));
    }
    let mark = mc_mark_at(buffer, pos, 0);
    if mark != 0 && on != Some(true) {
        extmark_del_id(buffer, mc_ns(), mark);
        mc_cleanup(false, None, 0);
    } else if mark == 0 && on != Some(false) {
        mc_add(buffer, pos);
    }
}

/// Place a cursor at `pos` in `buffer`. Answers the mark of the cursor
/// there (a new one, or the one already there); `None` when none was
/// placed (during a cascade).
pub(crate) fn mc_add(buffer: Buf, pos: Pos) -> Option<u32> {
    let existing = mc_mark_at(buffer, pos, 0);
    if existing != 0 {
        let id = buffer.id();
        return MC
            .with(|s| {
                s.cursors
                    .iter()
                    .any(|c| c.buf == Some(id) && c.mark == existing)
            })
            .then_some(existing);
    }
    let count = mc_count();
    let mut mark = 0;
    mc_mark_upd(buffer, &mut mark, pos);
    (mc_count() > count).then_some(mark)
}

/// An extmark was set: one set in the cursors' namespace is a new cursor.
///
/// Deletes the new mark when a cursor is already there, or during a
/// cascade, which iterates the cursors.
pub(crate) fn mc_on_extmark_set(buffer: Buf, ns: u32, id: u32, pos: Pos) {
    if ns != mc_ns() {
        return;
    }
    if mc_replaying() {
        extmark_del_id(buffer, ns, id);
        return;
    }
    // The pending Visual atom would cascade to the cursor made here.
    atom_visual_reset();
    atom_did_global_op(); // "Add cursor" must not cascade, even from a mapping.
    if mark_at(buffer, pos, id) != 0 {
        // A duplicate (`nvim_buf_set_extmark()` at a cursor).
        extmark_del_id(buffer, ns, id);
        return;
    }
    let mut id = id;
    mc_mark_upd(buffer, &mut id, pos); // Our extmark flags.
    if mc_count() == 0 {
        // The session starts: snapshot the primary's registers.
        let mut start = Context::default();
        ctx_save(&mut start, CTX_REGS);
        MC.with_mut(|s| {
            s.start_time = reg_write_time();
            s.start_ctx = Some(start);
        });
        mc_lua_enable(true);
    }
    let cursor = Context {
        buf: Some(buffer.id()),
        pos,
        mark: id,
        ..Context::default()
    };
    MC.with_mut(|s| s.cursors.push(cursor));
}

/// A reload or a wipe invalidated the tracked positions: the cursors and
/// the `gQ` snapshot go.
pub(crate) fn mc_buf_clear(buffer: Buf) {
    if mc_replaying() {
        return;
    }
    extmark_clear(
        buffer,
        mc_ns(),
        0,
        ColNr::ZERO,
        LineNr::MAX.get(),
        ColNr::MAX,
    );
    extmark_clear(
        buffer,
        NS_LAST.get(),
        0,
        ColNr::ZERO,
        LineNr::MAX.get(),
        ColNr::MAX,
    );
}

/// A buffer's extmarks were freed: its cursors died with them.
pub(crate) fn mc_buf_free(buffer: Buf) {
    if mc_replaying() {
        // The cascade iterates the cursors.
        return;
    }
    mc_cleanup(false, None, 0);
    visual::mc_vsel_buf_freed(buffer);
}

/// Time-travel undo (`g-`, `:earlier`) crosses cascade boundaries, where
/// per-cursor state means nothing: the buffer's cursors are deleted.
pub(crate) fn mc_undo_time() {
    atom_did_global_op(); // Undo must not cascade, even from a mapping.
    let buffer = Buf::current();
    extmark_clear(
        buffer,
        mc_ns(),
        0,
        ColNr::ZERO,
        LineNr::MAX.get(),
        ColNr::MAX,
    );
}

/// Namespace `ns` of `buffer` (0: every namespace) is about to be cleared:
/// refresh the cursors' cached positions, so the `gQ` snapshot sees where
/// edits that did not cascade moved them.
pub(crate) fn mc_ns_clearing(buffer: Buf, ns: u32) {
    if (ns != mc_ns() && ns != 0) || mc_replaying() {
        return;
    }
    let marks: Vec<(usize, u32)> = MC.with(|s| {
        let id = buffer.id();
        s.cursors
            .iter()
            .enumerate()
            .filter(|(_, c)| c.buf == Some(id) && c.mark != 0)
            .map(|(i, c)| (i, c.mark))
            .collect()
    });
    for (i, mark) in marks {
        let mut pos = Pos::NOWHERE;
        if extmark_get_pos(buffer, mc_ns(), mark, &mut pos) {
            MC.with_mut(|s| {
                if let Some(c) = s.cursors.get_mut(i) {
                    c.pos.lnum = pos.lnum;
                    c.pos.col = pos.col;
                }
            });
        }
    }
}

/// Namespace `ns` of `buffer` (0: every namespace) was cleared: its cursors
/// are deleted. Their positions are snapshotted for `gQ` (mark id 1 is the
/// primary), and when no cursor is left the per-cursor registers are
/// gathered into the primary's.
pub(crate) fn mc_ns_cleared(buffer: Buf, ns: u32) {
    if (ns != mc_ns() && ns != 0) || mc_replaying() || !mc_buf_has_cursors(buffer) {
        return;
    }
    // The session ends only when no cursor is alive.
    let marks: Vec<_> = MC.with(|s| s.cursors.iter().map(|c| (c.buf, c.mark)).collect());
    let others = marks
        .into_iter()
        .any(|(buf, mark)| buf != Some(buffer.id()) || mark != 0 && mark_alive(buffer, mark));
    if !others {
        // "DWIM yank": before the session ends, join the cursors' yanks
        // into the primary's registers.
        regs::mc_reg_gather();
    }

    if !EXITING.get() {
        let last = NS_LAST.get();
        extmark_clear(buffer, last, 0, ColNr::ZERO, LineNr::MAX.get(), ColNr::MAX);
        if Buf::current() == buffer {
            let mut primary = 1; // Id 1 is the primary's.
            extmark_set_pos(
                buffer,
                last,
                &mut primary,
                Win::current().w_cursor(),
                true,
                false,
                false,
            );
        }
        let positions: Vec<Pos> = MC.with(|s| {
            let id = buffer.id();
            s.cursors
                .iter()
                .filter(|c| c.buf == Some(id))
                .map(|c| c.pos)
                .collect()
        });
        for pos in positions {
            let mut mark = 0;
            extmark_set_pos(buffer, last, &mut mark, pos, true, false, false);
        }
    }
    mc_cleanup(false, None, 0);
    if mc_count() == 0 {
        // The session ended: drop the pending cascade.
        atom_queue_clear();
    }
}

/// Whether cursor extmark `mark` still exists in `buffer`.
fn mark_alive(buffer: Buf, mark: u32) -> bool {
    let mut pos = Pos::NOWHERE;
    extmark_get_pos(buffer, mc_ns(), mark, &mut pos)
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
