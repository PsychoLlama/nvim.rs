//! `zq{motion}`: the operator that places a cursor at each step of a
//! repeated motion (`zqw`: each word; `zq*`: each match; `{Visual}zqj`:
//! each selected line). `{Visual}Q` is `zqj` plus follow mode.
//!
//! The steps run the motion as `:normal!` would, silenced, with
//! autocommands and `vim.on_key()` blocked and the capture suppressed: they
//! are internal, not user actions. A step that beeps (counted even when
//! silenced) failed.

#![forbid(unsafe_code)]

use std::ffi::CString;

use super::{mc_add, mc_mark_at, mc_replaying};
use crate::ascii::CTRL_V;
use crate::autocmd::{block_autocmds, unblock_autocmds};
use crate::context::{CTX_VISUAL, ctx_save};
use crate::cursor::{check_cursor_col, getvpos};
use crate::drawscreen::{UPD_SOME_VALID, redraw_all_later};
use crate::ex_docmd::state::{CMDMOD, SaveState};
use crate::ex_docmd::{
    exec_normal_cmd, restore_current_state, save_current_state, set_no_hlsearch,
};
use crate::ex_getln::{restore_viewstate, save_viewstate};
use crate::input::cmdatom::{atom_cmd_spec, atom_did_global_op, atom_suppress, atom_visual_reset};
use crate::input::state::GOT_INT;
use crate::input::{Remap, beep_flush, block_on_key, redo_keys, unblock_on_key};
use crate::keycodes::SpecialKey;
use crate::mark::mark_get_visual;
use crate::memline::{Moved, dec, inc, ml_get_len};
use crate::memory::XString;
use crate::message::state::{EMSG_SILENT, MSG_SILENT};
use crate::r#move::update_curswant;
use crate::normal::defs::{CmdArg, MotionType, OpArg};
use crate::normal::{end_visual_mode, visual_active};
use crate::options::vars::P_WW;
use crate::plines::{VcolEnd, getvcols};
use crate::pos::{equalpos, ltoreq};
use crate::register::RegName;
use crate::search::{restore_search_patterns, save_search_patterns};
use crate::strings::has_key;
use crate::types::ex_cmds::CmdModFlags;
use crate::types::{ColNr, LineNr, Pos};
use crate::ui::state::DID_BEEP_SILENT;
use crate::undo::node::VisualInfo;
use crate::winlayer::{Buf, Win};

/// No step: a failed motion (upstream's `lnum == 0`).
const NO_STEP: Pos = Pos::NOWHERE;

/// Run motion `keys` at `pos`: where it moved the cursor; [`NO_STEP`] when
/// it failed (beeped).
fn mc_zq_step(keys: &[u8], pos: Pos) -> Pos {
    let win = Win::current();
    win.set_w_cursor(pos);
    win.set_w_set_curswant(false); // Keep the primary's curswant.
    // A search must not say "search hit BOTTOM" or wrap noisily, and a failed
    // motion must not beep.
    MSG_SILENT.set(MSG_SILENT.get() + 1);
    EMSG_SILENT.set(EMSG_SILENT.get() + 1);
    let save_cmod_flags = CMDMOD.with(|m| m.cmod_flags);
    CMDMOD.with_mut(|m| m.cmod_flags |= CmdModFlags::KEEPJUMPS);
    // Internal steps, not user actions: not captured or cascaded, no
    // autocommands. Like `:normal`: not fed the mapping's pending keys
    // (`xmap I Q0i`), and `finish_op` is kept.
    atom_suppress(true);
    block_autocmds();
    block_on_key();
    let mut sst = SaveState::default();
    save_current_state(&mut sst);
    let beeps = DID_BEEP_SILENT.get();
    // Keys from `redo_keys` or a literal: never a NUL inside.
    if let Ok(keys) = CString::new(keys) {
        exec_normal_cmd(&keys, Remap::No, true);
    }
    let failed = DID_BEEP_SILENT.get() != beeps;
    restore_current_state(&mut sst);
    unblock_on_key();
    unblock_autocmds();
    atom_suppress(false);
    CMDMOD.with_mut(|m| m.cmod_flags = save_cmod_flags);
    EMSG_SILENT.set(EMSG_SILENT.get() - 1);
    MSG_SILENT.set(MSG_SILENT.get() - 1);
    if failed {
        NO_STEP
    } else {
        Win::current().w_cursor()
    }
}

/// The Visual area (`'<`, `'>`) of the target at `step`: its search match,
/// else the character (or the line). `cursor`: the mark of the cursor that
/// saves the target as its own Visual area, if any.
fn mc_zq_target(
    step: Pos,
    search: bool,
    motion_type: MotionType,
    cursor: Option<u32>,
) -> VisualInfo {
    let buffer = Buf::current();
    let save = buffer.b_visual();
    let save_mode_eval = buffer.b_visual_mode_eval();
    if !search {
        let mode = if motion_type == MotionType::LineWise {
            b'V'
        } else {
            b'v'
        };
        buffer.edit().b_visual = VisualInfo {
            vi_start: step,
            vi_end: step,
            vi_curswant: step.col,
            vi_mode: mode.into(),
        };
    } else if mc_zq_step(b"gn\x1b", step).lnum == LineNr::ZERO {
        // `gn` selects at `step`, `<Esc>` stores it as `'<`/`'>`. Until then
        // the area is the user's, for `\%V`.
        buffer.edit().b_visual = VisualInfo::default(); // No match.
    }
    let mode = buffer.b_visual().vi_mode;
    buffer.set_b_visual_mode_eval(mode);
    if let Some(mark) = cursor {
        Win::current().set_w_cursor(step);
        save_cursor_visual(buffer, mark);
    }
    let target = buffer.b_visual();
    buffer.edit().b_visual = save;
    buffer.set_b_visual_mode_eval(save_mode_eval);
    target
}

/// Save the current Visual area into the cursor with mark `mark` (its
/// `CTX_VISUAL` section, tracked by extmarks).
fn save_cursor_visual(buffer: Buf, mark: u32) {
    let idx = super::MC.with(|s| {
        s.cursors
            .iter()
            .position(|c| c.buf == Some(buffer.id()) && c.mark == mark)
    });
    let Some(idx) = idx else {
        return;
    };
    let Some(mut ctx) = super::cascade::peek_cursor(idx) else {
        return;
    };
    // Out of the cell: saving sets extmarks.
    ctx_save(&mut ctx, CTX_VISUAL);
    super::MC.with_mut(|s| {
        if let Some(c) = s.cursors.get_mut(idx)
            && c.mark == mark
        {
            c.buf = ctx.buf;
            c.pos = ctx.pos;
            c.visual = ctx.visual;
            c.visual_mode_eval = ctx.visual_mode_eval;
            c.pos_marks[..2].copy_from_slice(&ctx.pos_marks[..2]);
        }
    });
}

/// Run `keys` with 'whichwrap' at `s,l,>`: just before a start at column 0
/// is the line above, and `l` (`<Space>`, `<Right>`) must cross the line
/// break to land on the start.
fn step_wrapping(keys: &[u8], pos: Pos) -> Pos {
    let saved = P_WW.swap(Some(XString::from_cstr(c"s,l,>")));
    let s = mc_zq_step(keys, pos);
    P_WW.restore(saved);
    s
}

/// The first step of motion `keys` in `bounds`: where it lands from just
/// before the start (`w`, `l`), or on the start's line at its kept column
/// (`j`), else where it lands from the start itself. `None`: no step in
/// `bounds`.
///
/// Given `  aa bb`: `w` => `aa`, `^` => `aa`, `0` => column 0.
fn mc_zq_first(
    keys: &[u8],
    search: bool,
    motion_type: MotionType,
    bounds: [Pos; 2],
) -> Option<Pos> {
    let win = Win::current();
    let start = bounds[0];
    // The primary's curswant: restored after each step below (`gj`
    // advances it).
    let curswant = win.w_curswant();
    let mut before = start;
    let bof = dec(&mut before) == Moved::Stuck; // Beginning of the file.
    let mut step = NO_STEP;
    if !bof {
        let s = step_wrapping(keys, before);
        win.set_w_curswant(curswant);
        if ltoreq(start, s) && ltoreq(s, bounds[1]) {
            step = s;
        }
    }
    win.set_w_cursor(start);
    check_cursor_col(win); // Not past a short line's end.
    let from = win.w_cursor();
    let s = mc_zq_step(keys, from);
    if s.lnum > from.lnum && !win.w_set_curswant() {
        // A motion keeping its column (`j`, `2$`) has a step on the start's
        // line too, at that column.
        let mut c = from;
        getvpos(win, &mut c, win.w_curswant());
        if ltoreq(start, c)
            && ltoreq(c, bounds[1])
            && (step.lnum == LineNr::ZERO || c.is_before(step))
        {
            step = c;
        }
    }
    win.set_w_curswant(curswant);
    if step.lnum != LineNr::ZERO {
        return Some(step);
    }
    let failed = s.lnum == LineNr::ZERO;
    if failed && motion_type != MotionType::LineWise && equalpos(from, start) {
        return None; // Fails from the start (`fx` without an `x`): no step.
    }
    if bof && (!search || equalpos(mc_zq_target(start, true, motion_type, None).vi_start, start)) {
        // The buffer's start, nothing before it: a step (for a search, if a
        // match starts there).
        return Some(start);
    }
    if failed || equalpos(s, from) {
        // It stays: the start is a step (`0`, `j` on the last line, a short
        // line's end).
        return Some(start);
    }
    (ltoreq(start, s) && ltoreq(s, bounds[1])).then_some(s)
}

/// Run the steps: a cursor at `first`, then at each repetition of the
/// motion `keys`, up to `end` (`end.lnum == LineNr::MAX`: the whole buffer,
/// wrapping around once). Answers how many cursors were placed.
fn mc_zq_run(keys: &[u8], search: bool, motion_type: MotionType, end: Pos, first: Pos) -> usize {
    let wrap = end.lnum == LineNr::MAX;
    let mut wrapped = false;
    let mut placed = 0;
    let mut step = first;
    // Flows between the steps, like typed `gj gj`.
    let curswant = Win::current().w_curswant();
    while !GOT_INT.get() {
        let cursor = mc_add(Buf::current(), step);
        mc_zq_target(step, search, motion_type, cursor);
        placed += 1;
        let prev = step;
        let mut from = prev;
        step = mc_zq_step(keys, from);
        if equalpos(step, from) && inc(&mut from) != Moved::Stuck {
            // Again from the next character: the motion neither failed nor
            // advanced (`ti` before an `i`).
            step = mc_zq_step(keys, from);
        }
        if step.lnum == LineNr::ZERO || equalpos(step, prev) || equalpos(step, from) {
            break; // Failed, or did not advance (after the retry).
        }
        if step.is_before(prev) {
            // Wrapped around the end of the buffer ('wrapscan'), or went
            // backward.
            if !wrap || wrapped {
                break;
            }
            wrapped = true;
        }
        if if wrapped {
            ltoreq(first, step)
        } else {
            end.is_before(step)
        } {
            break; // Back at the first step, or out of bounds.
        }
    }
    // The next run (a blockwise line) starts from the primary's.
    Win::current().set_w_curswant(curswant);
    placed
}

/// Start `zq`, before its motion. Ends Visual mode.
pub(crate) fn mc_zq_start(cmd_arg: &CmdArg) {
    let op = cmd_arg.op();
    let from_visual = visual_active();
    {
        let mut arg = op.edit();
        arg.from_visual = from_visual;
        // Set by a motion; else the command was not a motion (`zqx`).
        arg.motion_type = MotionType::Unknown;
    }
    if from_visual {
        // `zq` consumes the selection: its keys (`Vj`) must not cascade.
        atom_visual_reset();
        end_visual_mode();
        // Past the end of the line (`vj` onto a shorter one) is Visual-only.
        check_cursor_col(Win::current());
    }
}

/// `zq{motion}`: a cursor at each repetition of {motion} (`zqw`: each
/// word). A search motion (`*`, `gn`, `?pat<CR>`, ...) steps through its
/// matches like `/<CR>`.
///
/// Each cursor gets its target as its Visual area (`'<`, `'>`), so `zq*`
/// then `gv` selects every match.
///
/// A forward motion stops when it fails, does not advance, or passes the
/// first step again after wrapping ('wrapscan'). `{Visual}zq` steps from
/// the selection's start to its end; blockwise, each line of the block,
/// from its left column (or the end of a short line, like `v_b_A`).
///
/// The motion decides the steps; it is not cancelled by failing at the
/// cursor (`j` on the last line). `origin`: where the operator started.
pub(crate) fn mc_zq(op: &OpArg, cmd_arg: &CmdArg, origin: Pos) {
    atom_did_global_op();
    let win = Win::current();
    let cmdchar = cmd_arg.cmdchar;
    if mc_replaying()
        || op.motion_type == MotionType::Unknown
        || cmdchar.is('i')
        || cmdchar.is('a')
        || cmdchar == SpecialKey::Lua
        || cmdchar == SpecialKey::Command
        || cmdchar.is(':')
    {
        beep_flush(); // Not a motion, or not supported.
        win.set_w_cursor(origin);
        return;
    }
    let mut primary = origin;
    let buffer = Buf::current();

    // `zq`: from the primary to the end of the buffer. `{Visual}zq`: the
    // selection (`'<`, `'>`); linewise and blockwise: whole lines
    // (blockwise: `vcols`).
    let mut v = buffer.b_visual();
    let mut bounds = [
        primary,
        Pos {
            lnum: LineNr::MAX,
            ..Pos::NOWHERE
        },
    ];
    if op.from_visual {
        let mark = |name| mark_get_visual(buffer, name).map_or(Pos::NOWHERE, |m| m.mark);
        bounds = [mark(b'<'), mark(b'>')];
    }

    // A linewise motion (`j`) steps by lines.
    let lines = op.motion_type == MotionType::LineWise;
    if lines {
        bounds[0].col = ColNr::ZERO;
        bounds[1].col = ColNr::MAX;
    }
    let mut vcols = [ColNr::ZERO, ColNr::MAX];
    let blockwise = op.from_visual && v.vi_mode == CTRL_V.into() && !lines;
    if blockwise {
        let (left, right) = getvcols(win, &mut v.vi_start, &mut v.vi_end, VcolEnd::InclLinebreak);
        // `$`: to the end of every line.
        vcols = [
            left,
            if v.vi_curswant == ColNr::MAX {
                ColNr::MAX
            } else {
                right
            },
        ];
    }
    // The steps use the primary's column, not the one they start from.
    win.set_w_cursor(primary);
    update_curswant();
    let view = save_viewstate(win);
    save_search_patterns();

    let search = (!cmdchar.is_nul() && has_key(c"*#/?nN", cmdchar))
        || (cmdchar.is('g') && !cmd_arg.nchar.is_nul() && has_key(c"*#nN", cmd_arg.nchar));
    let mut placed = 0;
    let mut first = NO_STEP;
    let mut spec = atom_cmd_spec(cmd_arg);
    spec.regname = RegName::UNNAMED; // The operator's (`"azq`).
    // The search motion already set the pattern: each step is `/<CR>`.
    let keys = if search {
        b"/\n".to_vec()
    } else {
        redo_keys(Some(&spec))
    };
    let motion_type = op.motion_type;
    if !op.from_visual && search {
        // The match at or after the primary.
        first = mc_zq_target(primary, true, motion_type, None).vi_start;
        if first.lnum != LineNr::ZERO {
            placed = mc_zq_run(&keys, search, motion_type, bounds[1], first);
        }
    } else if !blockwise {
        if let Some(step) = mc_zq_first(&keys, search, motion_type, bounds) {
            first = step;
            placed = mc_zq_run(&keys, search, motion_type, bounds[1], first);
        }
    } else {
        // Blockwise: each line's part of the block is a charwise selection
        // of its own.
        for lnum in bounds[0].lnum.through(bounds[1].lnum) {
            let mut line = [
                Pos {
                    lnum,
                    ..Pos::NOWHERE
                },
                Pos {
                    lnum,
                    col: ColNr::MAX,
                    coladd: 0,
                },
            ];
            if !getvpos(win, &mut line[0], vcols[0]) {
                // A short line: its end, like `v_b_A`.
                line[0].col = ml_get_len(lnum);
            } else if vcols[1] != ColNr::MAX {
                getvpos(win, &mut line[1], vcols[1]);
            }
            if let Some(step) = mc_zq_first(&keys, search, motion_type, line) {
                if first.lnum == LineNr::ZERO {
                    first = step;
                }
                placed += mc_zq_run(&keys, search, motion_type, line[1], step);
            }
        }
    }

    restore_search_patterns();
    restore_viewstate(win, &view);

    if placed > 0 {
        if mc_mark_at(buffer, primary, 0) == 0 {
            // Not on a step: the primary moves to the first placement.
            primary = first;
            win.set_w_set_curswant(true);
        }
        // Its own target.
        let target = mc_zq_target(primary, search, motion_type, None);
        buffer.edit().b_visual = target;
        buffer.set_b_visual_mode_eval(target.vi_mode);
        // `:nohlsearch`, so the cursors are visible (upstream #41629).
        set_no_hlsearch(true);
        redraw_all_later(UPD_SOME_VALID);
    }
    win.set_w_cursor(primary);
}
