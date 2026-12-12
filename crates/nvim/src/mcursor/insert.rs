//! The insert cascade: an insert session at the cursors while it runs
//! (upstream's `mc_ins_span`).
//!
//! PREVIEW/COMMIT: the entry command (`A`, `cw`) replays at each cursor when
//! Insert mode is entered; while the user types, the primary's inserted text
//! (its `region` mark) is mirrored as literal text at each cursor (a
//! preview); at the session's end the previews are deleted and the typed
//! keys replay at each cursor as one batch (the commit: abbreviations,
//! 'textwidth', ... run again per cursor).
//!
//! Why preview text rather than replay each key: completion cannot replay,
//! and the pending keys are not an append-only stream (completion and
//! abbreviations rewrite them mid-session). So:
//! - literal text is previewed;
//! - a non-literal key (`KeyClass::INS_FLUSH`) has per-cursor effects and
//!   flushes (an early commit);
//! - an uncaptured cursor move flushes (`start_arrow` appends `<Esc>`), and
//!   the cascade re-anchors;
//! - an opaque edit's text persists at the previews as residual text (see
//!   [`mc_ins_cascade_restart`]).
//!
//! Re-entrancy: a span's replay is a nested `edit()` per cursor, run from
//! `insert_check`; preview edits fire `on_bytes` listeners. [`MC`] (which holds
//! the span state) is only ever borrowed for a field read or write, never across an
//! extmark operation, a buffer edit, or a replay. The primary's session
//! (`InsState`) is put aside around every nested session and edit.

#![forbid(unsafe_code)]

use super::cascade::mc_cascade;
use super::{
    MC, NS_SESSION, mc_buf_has_cursors, mc_cur_resolve, mc_mark_upd, mc_ns, mc_replaying,
    mc_track_upd, set_cascading,
};
use crate::api::buffer::nvim_buf_set_text;
use crate::api::private::helpers::LUA_INTERNAL_CALL;
use crate::ascii::ESC;
use crate::autocmd::{block_autocmds, unblock_autocmds};
use crate::buffer::buf_get_changedtick;
use crate::decoration::DECOR_INLINE_INIT;
use crate::ex_docmd::state::CMDMOD;
use crate::extmark::mark::MarkFlags;
use crate::extmark::{extmark_del_id, extmark_from_id, extmark_get_pos};
use crate::input::cmdatom::{
    CmdAtom, CmdAtomType, CmdOrigin, KeyClass, atom_key_class, atom_push_raw, atom_queue_is_empty,
};
use crate::input::redo_keys;
use crate::insert::{AI_COL, CAN_SI, CAN_SI_BACK, DID_AI, DID_SI, END_COMMENT_PENDING, InsState};
use crate::insexpand::ins_compl_active;
use crate::keycodes::{K_SPECIAL, key_unescape};
use crate::log::{LOGLVL_DBG, logmsg};
use crate::memline::{dec, ml_region_text};
use crate::popupmenu::pum_visible;
use crate::pos::lt;
use crate::state::MODE_INSERT;
use crate::state::mode::STATE;
use crate::types::ex_cmds::CmdModFlags;
use crate::types::{ApiString, ColNr, Handle, Key, LineNr, Object, Pos, VarNumber};
use crate::undo::{u_forget_unchanged, u_save};
use crate::winlayer::{Buf, Win};

/// One cursor's preview of the primary's inserted text.
#[derive(Clone, Debug)]
struct Preview {
    /// The preview text's paired mark (session namespace), like the
    /// primary's `region`.
    region: u32,
    /// The cursor's mark (the cursors' namespace).
    cursor: u32,
}

/// The insert cascade's state.
#[derive(Debug)]
pub(super) struct InsSpan {
    /// Where the session started: its atoms diff against it.
    origin: CmdOrigin,
    previews: Vec<Preview>,
    /// The current insert session cascades.
    active: bool,
    /// The entry command has not cascaded yet (no span pushed).
    first: bool,
    /// Restart the capture when completion ends.
    restart: bool,
    /// The root frame that started the session.
    frame: u64,
    /// Bytes of the capture already consumed by replayed spans; the rest is
    /// pending.
    done_len: usize,
    /// The primary's inserted text (paired session mark); 0 for none.
    region: u32,
    /// Supplants the capture's `1v` (`InsSession::vsel`).
    vsel: Option<Vec<u8>>,
}

impl InsSpan {
    /// No insert session.
    pub(super) const EMPTY: Self = Self {
        origin: CmdOrigin::NONE,
        previews: Vec::new(),
        active: false,
        first: false,
        restart: false,
        frame: 0,
        done_len: 0,
        region: 0,
        vsel: None,
    };
}

/// Read the insert cascade's state (a short borrow of [`MC`]).
fn span<R>(f: impl FnOnce(&InsSpan) -> R) -> R {
    MC.with(|s| f(&s.span))
}

/// Change the insert cascade's state (a short borrow of [`MC`]).
fn span_mut<R>(f: impl FnOnce(&mut InsSpan) -> R) -> R {
    MC.with_mut(|s| f(&mut s.span))
}

/// The primary's insert session, put aside across a nested `edit()` or a
/// preview edit.
struct SavedSession {
    ins: InsState,
    last_changedtick: VarNumber,
    last_changedtick_i: VarNumber,
}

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
/// Normal-mode command. `cascade`: the session qualifies; `origin`: where it
/// starts; `vsel`: see `InsSession::vsel`.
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
    let active = cascade && mc_buf_has_cursors(Buf::current());
    span_mut(|s| {
        s.vsel = vsel.map(<[u8]>::to_vec);
        s.active = active;
        s.first = true;
        s.restart = false;
        s.frame = root_frame;
        s.done_len = 0;
        s.origin = origin.clone();
        s.region = 0;
    });
    mc_ins_previews_clear();

    if active {
        // One undo entry covers the lines of every cursor; when the session
        // changes nothing, `mc_ins_commit` drops it.
        //
        // Undo entries apply in reverse order of saving, so this first one
        // wins over the conflicting entries per-cursor line-shifting edits
        // may record: what Vim does for a linewise operator or a range
        // command (`op_shift`, `ex_sort`).
        let cursor = Win::current().w_cursor().lnum;
        let marks: Vec<_> = MC.with(|s| s.cursors.iter().map(|c| (c.buf, c.mark)).collect());
        let (mut lo, mut hi) = (cursor, cursor);
        for (buf, mark) in marks {
            let mut pos = Pos::NOWHERE;
            if mc_cur_resolve(buf, mark, &mut pos) {
                lo = lo.min(pos.lnum);
                hi = hi.max(pos.lnum);
            }
        }
        // A failure only matters when undo is unavailable.
        let _ = u_save(lo - 1, hi + 1);
    }
}

/// Put the primary's session aside: each span replay runs a nested
/// `edit()`, which starts clean, like a new session.
fn mc_ins_save_state() -> SavedSession {
    let ins = InsState::snapshot();
    DID_AI.set(false);
    AI_COL.set(ColNr::ZERO);
    END_COMMENT_PENDING.set(None);
    DID_SI.set(false);
    CAN_SI.set(false);
    CAN_SI_BACK.set(false);
    // The nested sessions advance these even with autocommands blocked; not
    // put back, the primary's pending TextChanged(I) would be swallowed.
    let buffer = Buf::current();
    SavedSession {
        ins,
        last_changedtick: buffer.b_last_changedtick(),
        last_changedtick_i: buffer.b_last_changedtick_i(),
    }
}

/// Put back what [`mc_ins_save_state`] set aside.
fn mc_ins_restore_state(saved: SavedSession) {
    saved.ins.restore();
    let buffer = Buf::current();
    buffer.set_b_last_changedtick(saved.last_changedtick);
    buffer.set_b_last_changedtick_i(saved.last_changedtick_i);
}

/// Push one span and cascade it at once, with any pending mapping atoms.
fn mc_ins_span_push(keys: Vec<u8>, text: Option<Vec<u8>>) {
    // All cursors gone mid-session (merged away): emitted, not cascaded.
    let cascade = mc_buf_has_cursors(Buf::current());
    let origin = span(|s| s.origin.clone());
    atom_push_raw(
        cascade,
        CmdAtom {
            kind: CmdAtomType::InsertSpan,
            keys: Some(keys),
            text,
            origin,
            ..CmdAtom::default()
        },
    );
    // A pending Visual session would have taken the span instead of the
    // queue; nothing to cascade then.
    if cascade && !atom_queue_is_empty() {
        let saved = mc_ins_save_state();
        // The span's replay would fire InsertEnter/InsertLeave on every key.
        block_autocmds();
        mc_cascade(); // Still `first` during the entry span.
        unblock_autocmds();
        mc_ins_restore_state(saved);
        // The next span decides whether its replays may join lines.
        MC.with_mut(|s| s.ins_joined = false);
    }
    span_mut(|s| s.first = false);
}

/// Delete the per-cursor preview marks.
fn mc_ins_previews_clear() {
    while let Some(p) = span_mut(|s| s.previews.pop()) {
        extmark_del_id(Buf::current(), NS_SESSION.get(), p.region);
    }
}

/// Place a paired session mark at `pos`, a left-gravity start and a
/// right-gravity end: text inserted at `pos` lands inside the pair.
fn mc_region_mark_set(mark: &mut u32, pos: Pos) {
    // No undo: an extmark op recorded in undo mid-session breaks
    // `stop_arrow`.
    let row = pos.lnum.get() - 1;
    Buf::current().set_extmark(
        NS_SESSION.get(),
        Some(mark),
        row,
        pos.col,
        row,
        pos.col,
        DECOR_INLINE_INIT,
        MarkFlags::NONE,
        false,
        true,
        true,
        false,
    );
}

/// (Re)place the primary's text mark at the cursor, and a preview at each
/// cursor: the preview text lands inside it as the primary's does.
fn mc_ins_preview_rebase() {
    let mut region = span(|s| s.region);
    mc_region_mark_set(&mut region, Win::current().w_cursor());
    span_mut(|s| s.region = region);
    mc_ins_previews_clear();
    let origin_mark = span(|s| s.origin.mcursor);
    let marks: Vec<_> = MC.with(|s| s.cursors.iter().map(|c| (c.buf, c.mark)).collect());
    for (buf, cursor) in marks {
        let mut pos = Pos::NOWHERE;
        if mc_cur_resolve(buf, cursor, &mut pos) && cursor != origin_mark {
            let mut region = 0;
            mc_region_mark_set(&mut region, pos);
            span_mut(|s| s.previews.push(Preview { region, cursor }));
        }
    }
}

/// The buffer range of session mark `mark`; `None` when it is gone
/// (deleted by a script mid-session).
fn mc_region_mark_range(mark: u32) -> Option<(Pos, Pos)> {
    let pair = extmark_from_id(Buf::current(), NS_SESSION.get(), mark);
    if pair.start.id == 0 {
        return None;
    }
    let at = |row: i32, col: i32| Pos {
        lnum: LineNr::new(row + 1),
        col: ColNr::new(col),
        coladd: 0,
    };
    Some((
        at(pair.start.pos.row, pair.start.pos.col),
        at(pair.end_pos.row, pair.end_pos.col),
    ))
}

/// The range of preview `p`; `None` when its cursor or its region is gone
/// (deleted by a script mid-session): its text persists, a half-done edit.
fn mc_ins_preview_range(p: &Preview) -> Option<(Pos, Pos)> {
    let mut pos = Pos::NOWHERE;
    if !extmark_get_pos(Buf::current(), mc_ns(), p.cursor, &mut pos) {
        return None;
    }
    mc_region_mark_range(p.region)
}

/// The range of the first preview (all hold the same text); `None` for
/// none.
fn mc_ins_preview_first() -> Option<(Pos, Pos)> {
    let mut i = 0;
    while let Some(p) = span(|s| s.previews.get(i).cloned()) {
        if let Some(range) = mc_ins_preview_range(&p) {
            return Some(range);
        }
        i += 1;
    }
    None
}

/// Replace the text from `start` to `end` (end-exclusive) with `text`
/// (multiline), keeping marks and undo.
fn mc_ins_preview_replace(start: Pos, end: Pos, text: &[u8]) {
    let row = |pos: Pos| i64::from(pos.lnum.get() - 1);
    let col = |pos: Pos| i64::from(pos.col.get());
    // An empty text deletes the range.
    let result = nvim_buf_set_text(
        LUA_INTERNAL_CALL,
        Handle::new(0), // The current buffer.
        row(start),
        col(start),
        row(end),
        col(end),
        Object::string(ApiString::from_bytes(text)),
    );
    if let Err(err) = result {
        logmsg!(
            LOGLVL_DBG,
            c"mc_ins_preview_replace",
            line!(),
            "preview replace failed: {}",
            err.message_or_empty().to_string_lossy()
        );
    }
}

/// Make `new` the preview at every cursor, replacing the previous one.
/// Nothing happens when it is unchanged.
fn mc_ins_preview_set(new: &[u8]) {
    let Some((fs, fe)) = mc_ins_preview_first() else {
        return;
    };
    if ml_region_text(Buf::current(), fs, fe) == new {
        return;
    }

    // The primary's own insert session must not notice the preview edits.
    let saved = mc_ins_save_state();
    // Track the primary's cursor across them.
    let mut primary = 0;
    mc_track_upd(Buf::current(), &mut primary, Win::current().w_cursor());
    let save_cmod_flags = CMDMOD.with(|m| m.cmod_flags);
    // Not a change of the user's: `'.` and the changelist stay.
    CMDMOD.with_mut(|m| m.cmod_flags |= CmdModFlags::KEEPJUMPS);
    // Listeners (`on_bytes`, ...) see cascade edits.
    set_cascading(true);
    let mut i = 0;
    while let Some(p) = span(|s| s.previews.get(i).cloned()) {
        i += 1;
        // Resolved again each time: an earlier replacement may have shifted
        // it.
        let Some((rs, re)) = mc_ins_preview_range(&p) else {
            continue;
        };
        // The cursor's (right-gravity) mark is pushed to the new preview's
        // end by the replacement.
        mc_ins_preview_replace(rs, re, new);
    }
    set_cascading(false);
    CMDMOD.with_mut(|m| m.cmod_flags = save_cmod_flags);
    let buffer = Buf::current();
    let mut pos = Win::current().w_cursor();
    if extmark_get_pos(buffer, NS_SESSION.get(), primary, &mut pos) {
        Win::current().set_w_cursor(pos);
    }
    extmark_del_id(buffer, NS_SESSION.get(), primary);
    mc_ins_restore_state(saved);
}

/// Whether `keys` hold a non-literal key (`KeyClass::INS_FLUSH`), which a
/// literal preview cannot show.
fn mc_ins_keys_nonliteral(keys: &[u8]) -> bool {
    let len = keys.len();
    let mut i = 0;
    while i < len {
        let mut key = Key::byte(keys[i]);
        if keys[i] == K_SPECIAL && i + 2 < len {
            key = key_unescape(keys[i + 1], keys[i + 2]);
            i += 2;
        }
        if atom_key_class(key, Key::NUL, Key::NUL).has(KeyClass::INS_FLUSH) {
            return true;
        }
        i += 1;
    }
    false
}

/// The capture restarted mid-session, after an uncaptured cursor move
/// (`stop_arrow`: the mouse, `<PageUp>`) or an opaque change. The previews
/// take the primary's text and cursor placement (a snippet placeholder,
/// before an autopaired `)`), and that text persists: only keys typed after
/// the restart replay at the commit. Rebase and go on cascading.
pub(crate) fn mc_ins_cascade_restart() {
    if !span(|s| s.active)
        || mc_replaying()
        || STATE.get() & MODE_INSERT == 0
        || !mc_buf_has_cursors(Buf::current())
        || !atom_queue_is_empty()
    {
        return;
    }
    let done_len = redo_keys(None).len();
    span_mut(|s| s.done_len = done_len);

    let region = span(|s| s.region);
    if let Some((rs, re)) = mc_region_mark_range(region) {
        // The previews take the primary's text.
        let text = ml_region_text(Buf::current(), rs, re);
        mc_ins_preview_set(&text);
    }
    let c = Win::current().w_cursor();
    // The primary inside its text: the same offset at each preview, only
    // the first line's column shifts.
    if let Some((rs, re)) = mc_region_mark_range(region)
        && !lt(c, rs)
        && lt(c, re)
    {
        let mut i = 0;
        while let Some(p) = span(|s| s.previews.get(i).cloned()) {
            i += 1;
            if let Some((ps, _)) = mc_ins_preview_range(&p) {
                let mut pos = Pos {
                    lnum: ps.lnum + (c.lnum - rs.lnum),
                    col: c.col,
                    coladd: 0,
                };
                if c.lnum == rs.lnum {
                    // The first line: shifted to the preview's column.
                    pos.col += ps.col - rs.col;
                }
                let mut cursor = p.cursor;
                mc_mark_upd(Buf::current(), &mut cursor, pos);
            }
        }
    }
    mc_ins_preview_rebase();
}

/// Copy an opaque change (`atom_ins_opaque_end`) to the previews, as
/// residual text, and restart the capture. Waits for completion to end
/// ([`mc_ins_compl_done`]): only then can redo capture the completed text
/// (restarting earlier would keep that text and replay it too).
pub(crate) fn mc_ins_opaque_change() {
    if !span(|s| s.active) || mc_replaying() {
        return;
    }
    if ins_compl_active() {
        span_mut(|s| s.restart = true);
        return;
    }
    mc_ins_cascade_restart();
}

/// Completion ended, after redo captured its text.
pub(crate) fn mc_ins_compl_done() {
    if span(|s| s.restart) {
        span_mut(|s| s.restart = false);
        mc_ins_opaque_change();
    }
}

/// During an insert span's replay: its synthetic `<Esc>` does not end the
/// primary's session, so the session's end must not run.
pub(crate) fn mc_ins_replaying() -> bool {
    mc_replaying() && mc_ins_cascading()
}

/// During an insert cascade.
#[inline]
pub(crate) fn mc_ins_cascading() -> bool {
    span(|s| s.active)
}

/// The entry span (the command that entered Insert mode) has not cascaded
/// yet.
pub(super) fn mc_ins_span_first() -> bool {
    span(|s| s.first)
}

/// Whether the insert session started by `root_frame` cascaded a span.
pub(crate) fn mc_ins_cascaded(root_frame: u64) -> bool {
    span(|s| !s.first && s.frame == root_frame)
}

/// Cascade the insert session, after each Insert-mode key: update the
/// previews, or flush a span and cascade it.
pub(crate) fn mc_ins_cascade() {
    if !mc_ins_cascading()
        || mc_replaying()
        || STATE.get() & MODE_INSERT == 0
        || !mc_buf_has_cursors(Buf::current())
    {
        return;
    }

    let ins = redo_keys(None);
    let (first, done_len) = span(|s| (s.first, s.done_len));

    if first {
        // Not with a pending autoindent (`o` with 'autoindent'): the entry
        // span's replay ends in `<Esc>`, which would delete the indent.
        if !DID_AI.get() && !ins.is_empty() {
            // The entry replay.
            let mut keys = Vec::with_capacity(ins.len() + 1);
            let mut skip = 0;
            if let Some(vsel) = span_mut(|s| s.vsel.take()) {
                debug_assert!(
                    ins.starts_with(b"1v"),
                    "a Visual insert's redo opens with 1v"
                );
                keys.extend_from_slice(&vsel); // Supplants the redo's `1v`.
                skip = 2.min(ins.len());
            }
            keys.extend_from_slice(&ins[skip..]);
            keys.push(ESC);
            span_mut(|s| s.done_len = ins.len());
            mc_ins_span_push(keys, None);
            mc_ins_preview_rebase();
        }
    } else if !ins.is_empty() && ins.len() < done_len {
        // The capture shrank with no restart: completion rewrote the pending
        // keys.
        mc_ins_cascade_restart();
    } else if ins.len() > done_len && mc_ins_keys_nonliteral(&ins[done_len..]) {
        // A non-literal key is pending (`<BS>`, `CTRL-U`): run it again
        // rather than preview it. Not during completion, where edit() would
        // fail with E565.
        if !ins_compl_active() && !pum_visible() {
            mc_ins_span_flush(&ins, false);
        }
    } else if let Some((start, end)) = mc_region_mark_range(span(|s| s.region)) {
        // The live preview: mirror the primary's text, no replay. Skipped
        // when a completion's preview could shift or overlap the primary's
        // span.
        let mut update = true;
        if ins_compl_active() || pum_visible() {
            // Completion is active: when any preview would disturb it, the
            // whole update waits (all or none: `mc_ins_preview_first` takes
            // every preview to hold the same text).
            let mut i = 0;
            while let Some(p) = span(|s| s.previews.get(i).cloned()) {
                i += 1;
                let Some((rs, re)) = mc_ins_preview_range(&p) else {
                    continue;
                };
                // A preview after `end` is safe. Else multiline old or new
                // preview text could shift the primary's rows.
                if !lt(end, rs)
                    && (re.lnum >= start.lnum || rs.lnum != re.lnum || start.lnum != end.lnum)
                {
                    update = false;
                    break;
                }
            }
        }
        if update {
            let text = ml_region_text(Buf::current(), start, end);
            mc_ins_preview_set(&text);
        }
    }
}

/// Flush a span from the capture's tail and cascade it: delete the
/// previews, then replay the pending keys (`i` + tail) at each cursor.
///
/// `commit`: the session's end, where the tail already ends with `<Esc>`;
/// the span carries the `".` text and nothing is rebased. Else a flush
/// mid-session: `<Esc>` ends the replayed session, and the previews are
/// rebased to go on.
fn mc_ins_span_flush(ins: &[u8], commit: bool) {
    mc_ins_preview_set(b""); // Delete the preview at every cursor.
    let done_len = span(|s| s.done_len);
    let tail = &ins[done_len..];
    let mut keys = Vec::with_capacity(tail.len() + 2);
    keys.push(b'i');
    keys.extend_from_slice(tail);
    if !commit {
        keys.push(ESC);
    }
    let text = (commit && tail.len() > 1).then(|| tail[..tail.len() - 1].to_vec());
    span_mut(|s| s.done_len = ins.len());
    mc_ins_span_push(keys, text);
    if !commit {
        mc_ins_preview_rebase();
    }
}

/// The insert cascade's commit, at the session's end (`atom_ins_end`):
/// the previews are replaced by a real replay. Answers whether the session
/// cascaded; nothing happens when it did not.
pub(crate) fn mc_ins_commit() -> bool {
    let (active, first) = span_mut(|s| {
        let was = (s.active, s.first);
        s.active = false;
        s.vsel = None;
        was
    });
    let ins_cascaded = active && !first;

    if ins_cascaded {
        // The commit: abbreviations, 'textwidth', ... run again per cursor.
        let ins = redo_keys(None);
        let done_len = span(|s| s.done_len);
        // Not ended by `<Esc>` (unexpected): the preview text persists, no
        // replay.
        if ins.len() > done_len && ins.last() == Some(&ESC) {
            mc_ins_span_flush(&ins, true);
        }
    }

    // The session is over: drop its marks. (No region: none, and the
    // session namespace must not be created by a plain insert, namespace
    // ids being user-observable.)
    let region = span_mut(|s| core::mem::take(&mut s.region));
    if region != 0 {
        extmark_del_id(Buf::current(), NS_SESSION.get(), region);
    }
    mc_ins_previews_clear();

    if active && buf_get_changedtick(Buf::current()) == span(|s| s.origin.tick) {
        // Nothing changed: drop the covering undo entry
        // `mc_ins_cascade_start` added.
        u_forget_unchanged(Buf::current());
    }

    if !ins_cascaded {
        return false;
    }
    // The commit's edits belong to the session (TextChangedI already told
    // of it): absorb their ticks, so TextChanged(I) fires once per action.
    let buffer = Buf::current();
    let tick = buf_get_changedtick(buffer);
    buffer.set_b_last_changedtick(tick);
    buffer.set_b_last_changedtick_i(tick);
    // The cursors were anchored at their insertion points; now the session
    // ended, move them onto the last inserted character, as `<Esc>` did the
    // primary.
    let origin_mark = span(|s| s.origin.mcursor);
    let marks: Vec<_> = MC.with(|s| s.cursors.iter().map(|c| (c.buf, c.mark)).collect());
    for (idx, (buf, mark)) in marks.into_iter().enumerate() {
        let mut pos = MC
            .with(|s| s.cursors.get(idx).map(|c| c.pos))
            .unwrap_or(Pos::NOWHERE);
        if !mc_cur_resolve(buf, mark, &mut pos) {
            continue;
        }
        if mark == origin_mark {
            // `<Esc>` moved the primary: the cursor overlapping it follows.
            pos = Win::current().w_cursor();
        } else if pos.col > ColNr::ZERO {
            // One character left, as `<Esc>` (never crossing lines).
            dec(&mut pos);
        }
        let mut mark = mark;
        mc_mark_upd(buffer, &mut mark, pos);
        MC.with_mut(|s| {
            if let Some(c) = s.cursors.get_mut(idx)
                && c.mark == mark
            {
                c.pos = pos;
            }
        });
    }
    true
}
