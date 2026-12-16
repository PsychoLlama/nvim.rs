//! The cascade: at the clock edge (the end of a toplevel typed command),
//! the queued command atoms replay at every cursor, in creation order, as
//! one batch inside the command that triggered them (one undo state).
//!
//! A replay feeds the atom's resolved keys (`"nix"`; `"ix"` for a label that
//! must remap) inside a sandbox that sets the primary's state aside. Each
//! cursor's Context is swapped in before its replay and saved back after;
//! extmarks do all the position tracking.
//!
//! Re-entrancy: a replay runs user code (mappings, autocommands, Lua), which
//! can reach every `mc_*` hook. Neither [`MC`] nor the capture's cell is
//! borrowed across a replay, an extmark operation, or a Lua call.

#![forbid(unsafe_code)]

use core::ffi::c_int;
use core::mem;

use super::{
    MC, NS_SESSION, mark_at, mc_count, mc_cur_resolve, mc_lua_enable, mc_mark_upd, mc_ns,
    mc_track_upd, set_cascading,
};
use crate::api::vim::nvim_feedkeys;
use crate::buffer::buf_get_changedtick;
use crate::context::{
    CTX_COUNT, CTX_CURSOR, CTX_MARKS, CTX_MERGE_REG, CTX_REGS, CTX_VISUAL, Context, ctx_free,
    ctx_load, ctx_save,
};
use crate::cursor::{check_cursor, check_pos};
use crate::ex_docmd::state::SaveState;
use crate::ex_docmd::{restore_current_state, save_current_state};
use crate::ex_getln::ViewState;
use crate::ex_getln::{restore_viewstate, save_viewstate};
use crate::extmark::{extmark_del_id, extmark_get_pos};
use crate::input::cmdatom::{
    CmdAtom, CmdAtomType, atom_composite_active, atom_composite_queued, atom_lhs_replay_queue,
    atom_queue_clear, atom_queue_has_edit, atom_queue_is_empty, atom_queue_take,
};
use crate::input::state::GOT_INT;
use crate::input::{RedoState, restore_redobuff, save_redobuff};
use crate::r#move::{set_topline, update_topline};
use crate::normal::{
    VisualState, set_visual_active, set_visual_select, visual_active, visual_anchor, visual_mode,
};
use crate::os::input::line_breakcheck;
use crate::register::reg_max_ts;
use crate::search::{restore_search_patterns, save_search_patterns};
use crate::shada::shada_encode_regs;
use crate::state::MODE_INSERT;
use crate::state::mode::STATE;
use crate::types::{ApiString, LineNr, Pos};
use crate::ui::state::DID_BEEP;
use crate::undo::node::VisualInfo;
use crate::winlayer::{Buf, Win};

/// The primary's state, set aside across the replays.
pub(super) struct Sandbox {
    /// Its editor state (and its registers, when saved).
    primary: Context,
    /// The registers were saved.
    saved_regs: bool,
    /// Tracks the primary's cursor across the replays' edits.
    cursor_mark: u32,
    /// Tracks the view's topline across the replays' edits.
    topline_mark: u32,
    view: ViewState,
    /// The primary's in-flight input machinery: mode, typeahead,
    /// `reg_executing`, ...
    sst: SaveState,
    redo: RedoState,
    /// The live selection (not the `'<,'>` area).
    visual: VisualState,
}

/// Enter a replay sandbox: keys fed at each cursor touch neither the pending
/// typeahead nor the primary's state. `save_regs`: the registers too (not
/// for pure motions).
pub(super) fn mc_sandbox_enter(save_regs: bool) -> Sandbox {
    debug_assert!(!super::mc_replaying(), "sandboxes do not nest");
    set_cascading(true); // The capture ignores keys fed in the sandbox.
    // The change and Visual marks and the counts belong to the primary's
    // (already executed) command; the jumplist and changelist are the
    // primary's alone.
    let mut primary = Context::default();
    let regs = if save_regs { CTX_REGS } else { 0 };
    ctx_save(
        &mut primary,
        CTX_CURSOR | CTX_VISUAL | CTX_MARKS | CTX_COUNT | regs,
    );
    let (win, buffer) = (Win::current(), Buf::current());
    let mut cursor_mark = 0;
    mc_track_upd(buffer, &mut cursor_mark, primary.pos);
    let view = save_viewstate(win);
    let mut topline_mark = 0;
    let topline = Pos {
        lnum: view.vs_topline,
        ..Pos::NOWHERE
    };
    mc_track_upd(buffer, &mut topline_mark, topline);
    let visual = VisualState::snapshot();
    let mut sst = SaveState::default();
    save_current_state(&mut sst); // As a user function call does.
    save_search_patterns();
    let mut redo = RedoState::default();
    save_redobuff(&mut redo);
    Sandbox {
        primary,
        saved_regs: save_regs,
        cursor_mark,
        topline_mark,
        view,
        sst,
        redo,
        visual,
    }
}

/// Leave the sandbox: put the primary's state back, its cursor and topline
/// where the replays' edits moved them.
pub(super) fn mc_sandbox_leave(mut sb: Sandbox) {
    if sb.saved_regs {
        ctx_load(&mut sb.primary, CTX_REGS, 0);
    }
    ctx_load(&mut sb.primary, CTX_COUNT, 0);
    restore_redobuff(&mut sb.redo);
    restore_search_patterns();
    // The selection first: restoring the state updates the cursor shape, and
    // `check_cursor` below keeps a blockwise 'virtualedit' selection's
    // coladd.
    sb.visual.restore();
    restore_current_state(&mut sb.sst);
    let buffer = sb.primary.buf.and_then(|b| b.get());
    let mut topline = Pos::NOWHERE;
    let mut topline_valid = false;
    if let Some(buffer) = buffer {
        // Shifted by the replays; an unshifted position keeps its coladd.
        let session = NS_SESSION.get();
        extmark_get_pos(buffer, session, sb.cursor_mark, &mut sb.primary.pos);
        extmark_del_id(buffer, session, sb.cursor_mark);
        topline_valid = extmark_get_pos(buffer, session, sb.topline_mark, &mut topline);
        extmark_del_id(buffer, session, sb.topline_mark);
    }
    if buffer == Some(Buf::current()) {
        let win = Win::current();
        // Before the cursor's load, which decides curswant.
        restore_viewstate(win, &sb.view);
        ctx_load(&mut sb.primary, CTX_CURSOR | CTX_VISUAL | CTX_MARKS, 0);
        check_cursor(win);
        if topline_valid {
            set_topline(win, topline.lnum.min(Buf::current().line_count()));
            // Scroll (minimally) if an edit moved the primary off the view.
            update_topline(win);
        }
    }
    ctx_free(&mut sb.primary);
    set_cascading(false);
}

/// Whether `keys`, after a count, start with `gv`.
fn is_gv(keys: &[u8]) -> bool {
    let start = keys
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(keys.len());
    keys[start..].starts_with(b"gv")
}

/// Load cursor `ctx` to replay (or dry-run) `atom` there. A cursor that cannot replay it
/// is skipped (another buffer's, the primary-overlapping one `overlap`) or
/// dropped (`gv` with no Visual area). Answers the sections loaded, to save
/// back after the replay; `None` when the cursor does not replay.
pub(super) fn mc_ctx_load(ctx: &mut Context, atom: &CmdAtom, overlap: u32) -> Option<c_int> {
    // Another buffer's cursor, or its mark disappeared; or the cursor
    // overlapping the primary.
    if !mc_cur_resolve(ctx.buf, ctx.mark, &mut ctx.pos) || (overlap != 0 && ctx.mark == overlap) {
        return None;
    }
    let keys = atom.keys.as_deref().unwrap_or_default();
    if ctx.visual.vi_start.lnum == LineNr::ZERO && !atom.remap && is_gv(keys) {
        // A `[count]gv` cascades, but this cursor has no Visual area to
        // reselect: drop it (`mc_cleanup` sweeps it).
        extmark_del_id(Buf::current(), mc_ns(), ctx.mark);
        return None;
    }

    // A motion sets no cursor-local marks: no swap. Except a motion that
    // reads them (`` `. ``), and a label replay.
    let spec = &atom.spec;
    let mark_cmd = if spec.cmd.is('g') {
        spec.cmd2
    } else {
        spec.cmd
    };
    let swap_marks =
        atom.kind != CmdAtomType::Motion || atom.remap || mark_cmd.is('\'') || mark_cmd.is('`');
    let flags = if swap_marks {
        CTX_VISUAL | CTX_MARKS | CTX_CURSOR
    } else {
        CTX_CURSOR
    };
    ctx_load(ctx, flags, 0);

    // Other cursors' edits may have invalidated this position.
    let win = Win::current();
    if atom.kind == CmdAtomType::InsertSpan {
        // The anchor may be one past the end of the line, the insertion
        // point, which edit() accepts; `check_cursor` would clamp it.
        let mut cursor = win.w_cursor();
        check_pos(Buf::current(), &mut cursor);
        win.set_w_cursor(cursor);
    } else {
        check_cursor(win);
    }
    // The live selection is global: a context does not swap it.
    if atom.kind == CmdAtomType::VisualSpan {
        set_visual_active(false); // A leading `v` would toggle it off.
        set_visual_select(false);
    }
    if atom.kind == CmdAtomType::InsertSpan {
        // A previous span's replay may have left Normal mode, where
        // exec_normal clamps a past-the-end cursor.
        STATE.set(MODE_INSERT);
    }
    Some(flags)
}

/// Take cursor `idx`'s Context out for a replay: a copy, whose registers
/// are moved out of the list until [`give_back_regs`] or the final store
/// (every return of [`mc_execute`] puts them back). Nothing reads a cursor's
/// registers during a replay: their readers (`mc_reg_gather` through
/// `mc_ns_cleared`, `mc_cleanup` through `mc_toggle`/`mc_buf_free`/
/// `mc_ns_cleared`) all return early while `v:cascading` is set. `None`
/// when there is no such cursor.
fn take_cursor(idx: usize) -> Option<Context> {
    MC.with_mut(|s| {
        let c = s.cursors.get_mut(idx)?;
        let regs = mem::take(&mut c.regs);
        Some(Context {
            regs,
            ..cursor_copy(c)
        })
    })
}

/// A copy of cursor `c`'s in-memory sections, without its registers.
fn cursor_copy(c: &Context) -> Context {
    Context {
        pos: c.pos,
        mark: c.mark,
        curswant: c.curswant,
        visual_mode_eval: c.visual_mode_eval,
        visual: c.visual,
        op_start: c.op_start,
        op_end: c.op_end,
        last_change: c.last_change.clone(),
        last_insert: c.last_insert.clone(),
        pos_marks: c.pos_marks,
        count: c.count,
        count1: c.count1,
        prevcount: c.prevcount,
        buf: c.buf,
        ..Context::default()
    }
}

/// A copy of cursor `idx` without its registers, for a dry run (which
/// loads no registers and saves nothing back but the positions,
/// [`store_positions`]). `None` when there is no such cursor.
pub(super) fn peek_cursor(idx: usize) -> Option<Context> {
    MC.with(|s| s.cursors.get(idx).map(cursor_copy))
}

/// Write back the positions a load of `ctx` (a [`peek_cursor`] copy of
/// cursor `idx`) refreshed from their extmarks.
pub(super) fn store_positions(idx: usize, ctx: &Context) {
    MC.with_mut(|s| {
        if let Some(c) = s.cursors.get_mut(idx)
            && c.mark == ctx.mark
        {
            c.pos = ctx.pos;
            c.visual = ctx.visual;
            c.op_start = ctx.op_start;
            c.op_end = ctx.op_end;
            c.last_change.mark = ctx.last_change.mark;
            c.last_insert.mark = ctx.last_insert.mark;
        }
    });
}

/// Hand the registers [`take_cursor`] moved out back to cursor `idx`, which
/// did not replay.
fn give_back_regs(idx: usize, ctx: Context) {
    MC.with_mut(|s| {
        if let Some(c) = s.cursors.get_mut(idx)
            && c.mark == ctx.mark
        {
            c.regs = ctx.regs;
        }
    });
}

/// One cascade step: replay `atom` at cursor `idx`, then save its Context.
fn mc_execute(idx: usize, atom: &CmdAtom, overlap: u32) {
    let Some(mut ctx) = take_cursor(idx) else {
        return;
    };
    let Some(loaded) = mc_ctx_load(&mut ctx, atom, overlap) else {
        give_back_regs(idx, ctx);
        return;
    };

    // No register swap for a motion, so `l` in follow mode is fast.
    let swap_regs = atom.kind != CmdAtomType::Motion;
    let mut regs_ts = 0;
    if swap_regs {
        let (start_time, start) = MC.with_mut(|s| (s.start_time, s.start_ctx.take()));
        if let Some(mut start) = start {
            if reg_max_ts(false) >= start_time {
                // What was written globally is the previous cursor's: back to
                // the session's baseline.
                ctx_load(&mut start, CTX_REGS, 0);
            }
            MC.with_mut(|s| s.start_ctx = Some(start));
        }
        if !ctx.regs.is_null() {
            // This cursor's own writes, merged over the baseline.
            ctx_load(&mut ctx, CTX_REGS, CTX_MERGE_REG);
        }
        regs_ts = reg_max_ts(false);
    }

    // Replay the atom with wholesome, tasty feedkeys: no remapping, unless
    // the label must replay (re-run the mapping at the cursor, as for
    // vim-surround's `ds'`).
    let beeps = DID_BEEP.get();
    let tick = buf_get_changedtick(Buf::current());
    let keys = atom.keys.as_deref().unwrap_or_default();
    let mode: &[u8] = if atom.remap { b"ix" } else { b"nix" };
    nvim_feedkeys(
        ApiString::from_bytes(keys),
        ApiString::from_bytes(mode),
        false,
    );

    if atom.kind == CmdAtomType::InsertSpan
        && super::insert::mc_ins_span_first()
        && DID_BEEP.get() != beeps
        && buf_get_changedtick(Buf::current()) == tick
    {
        // The insert-entering command failed (`ct;` found no `;`): drop the
        // cursor (`mc_cleanup` sweeps it, its registers with it, ungathered,
        // as upstream's).
        extmark_del_id(Buf::current(), mc_ns(), ctx.mark);
        give_back_regs(idx, ctx);
        return;
    }

    // An error may flush the rest of the keys, eating a terminating Esc or
    // operator: do not leak the selection.
    if visual_active() {
        if atom.kind == CmdAtomType::VisualSpan {
            // Keep this cursor's selection; the next span reselects it with
            // `gv`.
            let win = Win::current();
            let info = VisualInfo {
                vi_start: visual_anchor(),
                vi_end: win.w_cursor(),
                vi_mode: visual_mode().raw(),
                vi_curswant: win.w_curswant(),
            };
            let buffer = Buf::current();
            buffer.edit().b_visual = info;
            buffer.set_b_visual_mode_eval(visual_mode().raw());
        }
        set_visual_active(false);
        set_visual_select(false);
    }

    let wrote_regs = swap_regs && reg_max_ts(false) != regs_ts;

    if idx >= mc_count() {
        // Cursors were removed during the replay; already freed.
        give_back_regs(idx, ctx);
        return;
    }
    let mut pos = ctx.pos;
    if !extmark_get_pos(Buf::current(), mc_ns(), ctx.mark, &mut pos) {
        // The extmark was deleted during the replay: `mc_cleanup` sweeps
        // the cursor.
        give_back_regs(idx, ctx);
        return;
    }
    ctx.pos = pos;

    if wrote_regs {
        // This cursor's registers again, as a delta on the session's start.
        let since = MC.with(|s| s.start_time);
        ctx.regs = shada_encode_regs(false, since);
    }
    ctx_save(&mut ctx, loaded);

    if atom.kind == CmdAtomType::InsertSpan {
        let last_insert = Buf::current().read().b_last_insert.mark;
        if last_insert.lnum > LineNr::ZERO {
            // At the insertion point (`'^`): where the primary, still in
            // Insert mode, shows its cursor, and where the next span goes on.
            ctx.pos = last_insert;
        }
    }
    // The extmark's decoration redraws the old and the new line.
    mc_mark_upd(Buf::current(), &mut ctx.mark, ctx.pos);
    MC.with_mut(|s| {
        if let Some(c) = s.cursors.get_mut(idx) {
            *c = ctx;
        }
    });
}

/// Run the cascade: replay the queued atoms at every cursor, as one batch.
pub(super) fn mc_cascade() {
    let atoms = atom_queue_take();
    let origin = atoms.first().expect("a cascade has an atom").origin.clone();
    debug_assert!(mc_count() > 0, "a cascade has cursors");
    debug_assert!(!super::mc_replaying(), "cascades do not nest");

    // CTRL-C already did its job: it must not also abort the replays. A new
    // one still aborts the cascade. Before the dedupe below.
    GOT_INT.set(false);

    // Merge overlapping cursors before an edit replays. Not for pure-motion
    // cascades (follow mode): an overlap with the primary is transient, that
    // cursor is about to make the same move.
    let edits = atoms.iter().any(|a| a.kind != CmdAtomType::Motion);
    if edits {
        mc_cleanup(true, None, 0);
        if mc_count() == 0 {
            return;
        }
    }

    // The primary-overlapping cursor, if any: it does not replay.
    let origin_buf = origin.buf.get().map(|b| b.id());
    let mut scratch = Pos::NOWHERE;
    let overlap = if mc_cur_resolve(origin_buf, origin.mcursor, &mut scratch) {
        origin.mcursor
    } else {
        0
    };
    if overlap != 0 {
        // Synced to the primary: an edit may have displaced it.
        let mut mark = overlap;
        mc_mark_upd(Buf::current(), &mut mark, Win::current().w_cursor());
    }

    let sb = mc_sandbox_enter(edits);
    // Each atom at each cursor (a composite queues its subatoms: `xx`).
    'atoms: for atom in &atoms {
        if atom.origin.is_set() && atom.origin.buf.get() != Some(Buf::current()) {
            // Only in the atom's own buffer: a mapping may switch buffers.
            // No origin: the current buffer.
            continue;
        }
        let mut idx = 0;
        while idx < mc_count() {
            // A replay reads the typeahead only: look for CTRL-C in OS and
            // RPC input here.
            line_breakcheck();
            if GOT_INT.get() {
                // Interrupted: keep the partial edit; one `u` undoes it.
                break 'atoms;
            }
            mc_execute(idx, atom, overlap);
            idx += 1;
        }
    }
    drop(atoms);
    let primary_buf = sb.primary.buf;
    mc_sandbox_leave(sb);

    let cursor = Win::current().w_cursor();
    mc_cleanup(true, Some(cursor), overlap);
    let buffer = Buf::current();
    if primary_buf == Some(buffer.id()) && !buffer.undo().is_closed() {
        // The primary's position after the cascade, in the still open undo
        // block: redo puts it back.
        let mut undo = buffer.undo_mut();
        let newest = undo.newest();
        if let Some(change) = undo.change_mut(newest) {
            change.data.cursor_after = Win::current().w_cursor();
        }
    }
}

/// The clock edge: cascade the composite and the queued atoms at every
/// cursor, at the end of a toplevel typed command. `map_edit`: the
/// composite edited the buffer (or insert-cascaded); `map_moved`: it moved
/// the cursor; `follow`: follow mode (`q=`) when the queued motions ran.
pub(crate) fn mc_clock_edge(map_edit: bool, map_moved: bool, follow: bool) {
    if (map_edit || (follow && map_moved && !visual_active()))
        && !atom_composite_queued()
        && atom_queue_is_empty()
        && atom_composite_active()
        && super::mc_buf_has_cursors(Buf::current())
    {
        // The mapping edited the buffer, or moved the cursor in follow mode,
        // through `:normal`, Lua, ... so no atom was captured: replay its
        // label.
        atom_lhs_replay_queue();
    }
    if super::mc_buf_has_cursors(Buf::current()) && !atom_queue_is_empty() {
        let has_edit = map_edit || atom_queue_has_edit();
        // A mapping that left a selection open cascades too
        // (`nn x w<Cmd>norm! viw<CR>`).
        if has_edit || follow || visual_active() {
            mc_cascade();
        } else {
            // A pure-motion mapping without follow mode does not cascade
            // (its atoms are still emitted as one composite).
            atom_queue_clear();
        }
    }
}

/// Prune dead cursors (freed buffer, deleted extmark) and end an empty
/// session. `dedupe` also merges overlapping cursors, at cascade
/// boundaries: one on the primary at `primary` goes (the primary always
/// wins, except over its own overlap mark `keep_mark`), and of several at
/// one position the first mark there stays.
pub(super) fn mc_cleanup(dedupe: bool, primary: Option<Pos>, keep_mark: u32) {
    // Out of the cell while extmarks are read and deleted.
    let mut cursors = MC.with_mut(|s| mem::take(&mut s.cursors));
    let had_cursors = !cursors.is_empty();
    let curbuf = Buf::current_or_none();
    let mut kept = Vec::with_capacity(cursors.len());
    for mut ctx in cursors.drain(..) {
        let Some(buffer) = ctx.buf.and_then(|b| b.get()) else {
            // The buffer was freed (its marks with it).
            ctx_free(&mut ctx);
            continue;
        };
        if ctx.mark != 0 {
            let mut pos = ctx.pos;
            if !extmark_get_pos(buffer, mc_ns(), ctx.mark, &mut pos) {
                // The cursor's extmark was deleted.
                ctx_free(&mut ctx);
                continue;
            }
            ctx.pos = pos;
        }
        let dup = dedupe
            && ctx.mark != 0
            && ((Some(buffer) == curbuf && primary == Some(ctx.pos) && ctx.mark != keep_mark)
                || mark_at(buffer, ctx.pos, 0) != ctx.mark);
        if dup {
            extmark_del_id(buffer, mc_ns(), ctx.mark);
            ctx_free(&mut ctx);
        } else {
            kept.push(ctx);
        }
    }
    let empty = kept.is_empty();
    MC.with_mut(|s| {
        // Nothing adds a cursor meanwhile; keep any that did, after these.
        kept.append(&mut s.cursors);
        s.cursors = kept;
    });
    if empty && had_cursors && mc_count() == 0 {
        MC.with_mut(|s| {
            s.start_ctx = None;
            s.start_time = 0;
        });
        mc_lua_enable(false);
    }
}

#[cfg(test)]
mod tests {
    use super::is_gv;

    #[test]
    fn gv_after_a_count() {
        assert!(is_gv(b"gv"));
        assert!(is_gv(b"12gvd"));
        assert!(!is_gv(b"g~"));
        assert!(!is_gv(b"1v"));
        assert!(!is_gv(b""));
    }
}
