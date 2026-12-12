//! Capture: one atom per command, made from the frame's diff and routed by
//! [`atom_push_raw`] (emitted, or collected as a composite's or a Visual
//! session's subatom).

#![forbid(unsafe_code)]

use super::composite::atom_is_user_cmd;
use super::emit::atom_emit;
use super::frame::{
    VisualSnap, atom_buf_has_consumers, atom_origin_moved, atom_origin_undoseq, atom_payload_append,
};
use super::keyclass::{KeyClass, atom_key_class};
use super::visual::{
    atom_visual_end, atom_visual_end_suffix, atom_visual_frame, atom_visual_len, atom_visual_open,
    atom_visual_pending, atom_visual_promote, atom_visual_redoable, atom_visual_replayable,
    atom_visual_span, atom_visual_span_flush, atom_visual_void,
};
use super::{ATOMS, CmdAtom, CmdAtomType, atom_cmd_spec, atom_origin_changed};
use crate::ascii::{CTRL_V, ESC};
use crate::ex_docmd::state::REPEAT_CMDLINE;
use crate::input::state::{KEY_TYPED, REPEAT_LUAMAP};
use crate::input::{
    CmdSpec, KeySink, RedoPrep, prep_redo, prep_redo_visual, redo_append_lit, redo_append_spec,
    redo_append_str, redo_keys, redo_new, redo_spec, sb_add_lit, sb_add_spec, stuff_empty,
};
use crate::keycodes::SpecialKey;
use crate::mcursor::{mc_buf_has_cursors, mc_following, mc_ins_cascaded, mc_replaying};
use crate::normal::defs::CmdArg;
use crate::normal::{NvFlags, nv_is, visual_active, visual_select};
use crate::ops::{Op, OpType, get_extra_op_char, get_op_char, op_redoable, op_self_select};
use crate::option::cpo_has;
use crate::option::defs::CpoFlag;
use crate::register::reg_max_ts;
use crate::state::mode::FINISH_OP;
use crate::types::Key;
use crate::ui::state::DID_BEEP;
use crate::winlayer::Win;

/// The pending change as an atom; no keys when there is none (upstream's
/// NULL `redo_keys`), so a payload has nothing to append to.
pub(super) fn atom_from_redo(kind: CmdAtomType) -> CmdAtom {
    let keys = redo_keys(None);
    CmdAtom {
        kind,
        spec: redo_spec(),
        keys: (!keys.is_empty()).then_some(keys),
        ..CmdAtom::default()
    }
}

/// An atom from a spec.
fn atom_from_spec(kind: CmdAtomType, spec: CmdSpec) -> CmdAtom {
    debug_assert!(!mc_replaying(), "captured material is never captured again");
    let keys = redo_keys(Some(&spec));
    CmdAtom {
        kind,
        spec,
        keys: Some(keys),
        ..CmdAtom::default()
    }
}

/// A typed command line as an atom: `:cnext<CR>` is `{ Excmd,
/// keys=":cnext<NL>", text="cnext" }`. `vis`: the line was entered from
/// Visual mode.
fn atom_from_cmdline(kind: CmdAtomType, cmd_arg: &CmdArg, cmdline: &[u8], vis: bool) -> CmdAtom {
    let mut keys = Vec::new();
    let cmdchar = cmd_arg.cmdchar;
    if !cmdchar.is(':') && cmd_arg.count0 != 0 {
        // Not for `:`, whose count is already in the range (`:.,.+1`); a
        // `<Cmd>` needs it in the keys.
        keys.put_num(cmd_arg.count0);
    }
    keys.put_char(cmdchar);
    if vis && cmdchar.is(':') {
        keys.put_char(Key::CTRL_U); // Clear the `'<,'>` prefill.
    }
    if cmdchar.is_special() {
        sb_add_spec(&mut keys, cmdline); // `<Cmd>` text, a Lua mapping id.
    } else {
        sb_add_lit(&mut keys, cmdline, None); // A typed line, CTRL-V interpreted.
    }
    keys.put_char(Key::NL);
    CmdAtom {
        kind,
        spec: CmdSpec {
            count: cmd_arg.count0,
            cmd: cmdchar,
            ..CmdSpec::EMPTY
        },
        keys: Some(keys),
        text: Some(cmdline.to_vec()),
        ..CmdAtom::default()
    }
}

/// An Ex or Lua frame as an atom (`<Cmd>…`, `:…`, or a Lua mapping id),
/// plus the payload it read (`ds]`'s getchar() => `]`). No keys when the
/// command was neither.
fn atom_from_frame(cmd_arg: &CmdArg, idx: usize) -> CmdAtom {
    let (cmdline, vis) = ATOMS.with(|s| (s.root().cmdline.clone(), s.frames[idx].visual.active));
    let cmdchar = cmd_arg.cmdchar;
    let mut atom = match cmdline {
        Some(line) if cmdchar.is(':') || cmdchar == SpecialKey::Command => {
            atom_from_cmdline(CmdAtomType::Excmd, cmd_arg, &line, vis)
        }
        _ if cmdchar == SpecialKey::Lua => {
            // The last Lua mapping run: a mapping that runs another through
            // `:normal` would report the inner one (as upstream does).
            let mut id = Vec::new();
            id.put_num(REPEAT_LUAMAP.get());
            atom_from_cmdline(CmdAtomType::Normal, cmd_arg, &id, vis)
        }
        _ => CmdAtom::default(),
    };
    atom_payload_append(&mut atom, idx);
    atom
}

/// Emit an atom, or collect it as a subatom of an open scope; `cascade`
/// also queues a copy for the multicursor cascade.
///
/// Both scopes (the composite, the Visual session) can be open. Routed by
/// the scope's kind, not its depth: a collecting Visual session takes the
/// atom and its own atom then lands in the composite (`,v` + `d`). Depth
/// would invert `v@q`, where the `@q` composite opened last yet collects
/// nothing.
pub(super) fn atom_push_raw(cascade: bool, mut atom: CmdAtom) {
    debug_assert!(atom.keys.is_some(), "a pushed atom has keys");
    if atom.origin.is_set() {
        // From the atom's own baseline.
        atom.changed = atom_origin_changed(&atom.origin);
        atom.moved = atom_origin_moved(&atom.origin);
        atom.undoseq = atom_origin_undoseq(&atom.origin);
    }
    let emit = ATOMS.with_mut(|s| {
        // The command that was executing when a peek opened the composite is
        // not part of it.
        let collect = s.composite.active && s.cur().is_none_or(|f| f.id != s.composite.frame);
        // A collecting Visual session takes the atom.
        let mut atom = s.visual_take(atom, collect)?;
        s.captures += 1;
        if atom.kind == CmdAtomType::Visual
            && let Some(last) = atom.atoms.last_mut()
            && last.kind == CmdAtomType::Operator
        {
            // The completing operator is the only subatom that could have
            // edited.
            last.changed = atom.changed;
        }
        if cascade {
            // The replay reads only the kind, the keys and `remap`: not the
            // text, the label, or the decomposition.
            s.queue.push(CmdAtom {
                text: None,
                lhs: None,
                atoms: Vec::new(),
                ..atom.clone()
            });
            if collect {
                s.composite.queued = true;
            }
        }
        if collect {
            s.composite.atoms.push(atom);
            None
        } else {
            Some(atom)
        }
    });
    // A span is cascade-internal: only the whole session is emitted.
    if let Some(atom) = emit
        && atom.kind != CmdAtomType::InsertSpan
    {
        atom_emit(&atom);
    }
}

/// Atom pushes are blocked: a cascade replays, or an internal operator
/// executes.
fn atom_blocked() -> bool {
    mc_replaying() || ATOMS.with(|s| s.suppressed)
}

/// Push an atom (emitted, perhaps cascaded), or drop it while a replay or
/// an internal operator runs.
fn atom_push(cascade: bool, atom: CmdAtom) {
    if atom_blocked() {
        return;
    }
    atom_push_raw(cascade && mc_buf_has_cursors(Win::current().buffer()), atom);
}

/// Stage an atom built before its command executes (a prep-exempt operator,
/// a Visual operator) in the command's frame, pushed when the frame ends,
/// once `changed` is known.
pub(super) fn atom_stage_set(atom: CmdAtom) {
    let blocked = atom_blocked();
    ATOMS.with_mut(|s| {
        let frame = s.cur_mut().expect("a staged atom belongs to a command");
        // One per frame: a second would discard a captured command.
        debug_assert!(frame.staged.is_none(), "one staged atom per command");
        frame.staged = None;
        // Dropped now, not at the flush, for an internal operator.
        if !blocked {
            debug_assert!(atom.keys.is_some(), "a staged atom has keys");
            frame.staged = Some(Box::new(atom));
        }
    });
}

/// Whether an atom is staged for the current command.
fn atom_staged() -> bool {
    ATOMS.with(|s| s.cur().is_some_and(|f| f.staged.is_some()))
}

/// Push frame `idx`'s staged atom, if any.
pub(super) fn atom_stage_flush(idx: usize) {
    let staged = ATOMS.with_mut(|s| {
        let global_ops = s.global_ops;
        let frame = &mut s.frames[idx];
        frame.staged.take().map(|atom| {
            // A staged command is an edit: it cascades. Not without keys (a
            // void Visual session), when it already cascaded as spans, or
            // for a global operation (`zq`).
            let cascade = atom.keys.as_ref().is_some_and(|k| !k.is_empty())
                && !atom.cascaded
                && global_ops == frame.global_ops;
            (cascade, atom)
        })
    });
    if let Some((cascade, atom)) = staged {
        atom_push(cascade, *atom);
    }
}

/// Whether the command is capturable.
fn atom_capturable(consumers: bool, keytyped: bool) -> bool {
    consumers && atom_is_user_cmd() && (keytyped || super::atom_composite_active())
}

/// The frame's state at its start, as the capture reads it.
struct Before {
    origin: super::CmdOrigin,
    visual: VisualSnap,
    keytyped: bool,
    consumers: bool,
    captures: u64,
    global_ops: u64,
    beeps: u64,
    id: u64,
    reg_ts: crate::types::time::Timestamp,
    parent: bool,
}

/// Capture the command's atom: one per command, from the frame's diff.
///
/// Skipped for a command that stuffed keys (`x` stuffs `dl`: its resolution
/// is the atom) or already captured its own (an operator, an insert span).
/// Answers whether the selection preview needs a refresh.
pub(super) fn atom_capture_cmd(cmd_arg: &CmdArg, idx: usize) -> bool {
    if atom_blocked() {
        return false;
    }

    // Classify.
    let user = atom_is_user_cmd();
    let (old, root_redo_frame, root_id, root_has_cmdline, frame_id) = ATOMS.with(|s| {
        let f = &s.frames[idx];
        let root = s.root();
        (
            Before {
                origin: f.origin.clone(),
                visual: f.visual.clone(),
                keytyped: f.keytyped,
                consumers: f.consumers,
                captures: f.captures,
                global_ops: f.global_ops,
                beeps: f.beeps,
                id: f.id,
                reg_ts: f.reg_ts,
                parent: idx > 0,
            },
            root.redo_frame,
            root.id,
            root.cmdline.is_some(),
            s.frame_id,
        )
    });
    let cmdchar = cmd_arg.cmdchar;
    let keycls = atom_key_class(cmdchar, cmd_arg.nchar, cmd_arg.extra_char);
    let curwin = Win::current();
    let curbuf = curwin.buffer();
    // An opaque command that changed nothing is invisible; one that changed
    // the buffer or the selection voids the pending Visual atom.
    //
    // The diff is ad hoc: a synthetic change to unobserved state (only
    // `w_curswant`, say) counts as no change.
    let opaque = keycls.has(KeyClass::OPAQUE);
    let synthetic = keycls.has(KeyClass::SYNTHETIC);
    let visual = VisualSnap::now();
    let unchanged = old.origin.buf.is(Some(curbuf))
        && old.origin.win == Some(curwin.id())
        && !atom_origin_moved(&old.origin)
        && !atom_origin_changed(&old.origin)
        && visual.active == old.visual.active
        && (!visual.active || (old.visual.start == visual.start && old.visual.mode == visual.mode));
    if opaque
        && unchanged
        // It ran child frames (`:normal`) during a Visual session.
        && !(atom_visual_pending() && frame_id > old.id)
        // An operator's atom (a Lua or <Cmd> 'operatorfunc' that does not
        // edit).
        && root_redo_frame != old.id
    {
        return false;
    }
    let ins_cascaded = user && mc_ins_cascaded(root_id);
    // A command from a mapping's RHS (typed keys have KEY_TYPED set).
    let mapped = user && !old.keytyped && !synthetic;
    let global_ops = ATOMS.with(|s| s.global_ops);
    if mapped
        // Not a cursor-global operation: cascading it per cursor is nonsense.
        && global_ops == old.global_ops
        // Not when it ended in another buffer: a navigation mapping (`<C-w>l`)
        // entering a buffer with cursors must not cascade.
        && ((old.origin.buf.is(Some(curbuf)) && atom_origin_changed(&old.origin)) || ins_cascaded)
    {
        ATOMS.with_mut(|s| s.map_edit = true);
    }

    // The Visual session: open, continue or close it, and decide whether
    // this command is one of its subatoms.
    let child = ATOMS.with(|s| s.is_child_frame());
    let mut vis = false;
    if visual.active && !child {
        if !old.visual.active && atom_visual_frame() <= old.id {
            atom_visual_open(old.origin.clone());
        }
        if atom_visual_pending()
            && user
            && !synthetic
            && (old.keytyped || super::atom_composite_active())
        {
            atom_visual_promote();
        }
        // Decided by the session, not by `atom_capturable`, so fed
        // selections (`:normal! vjd`) still accumulate for the redo.
        // Recording and replay are meta, not part of the edit.
        vis = atom_visual_pending() && !cmdchar.is('Q') && !cmdchar.is('q');
        let viewport = keycls.has(KeyClass::SCROLL_MOVE | KeyClass::SCROLL_VIEW | KeyClass::MOUSE);
        if vis && (visual_select() || (viewport && !unchanged)) {
            // Select-mode input, or the selection moved by viewport-dependent
            // keys: not replayable.
            atom_visual_void();
        }
    } else if old.visual.active && !child {
        let own = if atom_visual_pending() {
            atom_from_frame(cmd_arg, idx)
        } else {
            CmdAtom::default()
        };
        if let Some(suffix) = own.keys {
            // This frame's children ended the session (a `:normal!` operator
            // in a Lua mapping).
            atom_visual_end_suffix(Some(suffix), None, false);
        } else if user && atom_visual_replayable() && atom_visual_len() > 0 {
            // The cursor moved to the selection's end after <Esc> or a `v`
            // toggle: always replayed.
            atom_visual_end_suffix(Some(vec![ESC]), None, false);
        } else {
            // Discards, or keeps the session for the user's frame.
            atom_visual_end_suffix(None, None, false);
        }
    }

    // Does this command own an atom?
    let op_none = cmd_arg.op().op_type() == OpType::Nop;
    let captures = ATOMS.with(|s| s.captures);
    let owns = (vis && atom_visual_frame() <= old.id && captures == old.captures && op_none)
        || (!visual.active
            && !old.visual.active
            && atom_capturable(old.consumers, old.keytyped)
            && captures == old.captures
            && !atom_staged()
            && op_none
            && stuff_empty()
            && !ins_cascaded);
    if owns {
        capture_owned(
            cmd_arg,
            idx,
            &old,
            keycls,
            vis,
            unchanged,
            mapped,
            root_redo_frame,
            root_has_cmdline,
        );
    }

    let vatom_frame = atom_visual_frame();
    if vis
        && (!old.origin.buf.is(Some(curbuf))
            || (atom_origin_changed(&old.origin) && vatom_frame != old.id))
    {
        // Edited during Visual mode, and this frame pushed no subatom that
        // describes it: not replayable.
        atom_visual_void();
    }
    atom_visual_span_flush();

    visual_active() && user && !old.parent
}

/// Route a command that owns its atom: decide the atom's kind and push it.
#[expect(
    clippy::too_many_arguments,
    reason = "the capture's classification, computed once"
)]
fn capture_owned(
    cmd_arg: &CmdArg,
    idx: usize,
    old: &Before,
    keycls: KeyClass,
    vis: bool,
    unchanged: bool,
    mapped: bool,
    root_redo_frame: u64,
    root_has_cmdline: bool,
) {
    let cmdchar = cmd_arg.cmdchar;
    let collected = atom_visual_len();
    // KEY_TYPED survives stuffing but not macro playback; mapped and macro
    // commands are covered by the composite.
    let special_motion = keycls.has(KeyClass::MOTION);
    let scroll_cmd = keycls.has(KeyClass::SCROLL_MOVE | KeyClass::SCROLL_VIEW);
    let mouse_cmd = keycls.has(KeyClass::MOUSE);
    let jump_cmd = nv_is(cmdchar, NvFlags::JUMP)
        || keycls.has(KeyClass::JUMP)
        // `[count]%` is absolute, unlike `%`.
        || (cmdchar.is('%') && cmd_arg.count0 > 0);
    // Replayable? A register prefix is captured with the command it
    // prefixes; `@x` is a translation, its resolution is the atom stream.
    let replayable = (cmdchar.raw() > 0
        && cmdchar.raw() < 0x100
        && !cmdchar.is('"')
        && !cmdchar.is('@')
        && !scroll_cmd)
        || special_motion;
    let changed = atom_origin_changed(&old.origin);
    // An operator's motion belongs to the operator.
    let motion = (nv_is(cmdchar, NvFlags::MOTION) || special_motion)
        && !changed
        && !FINISH_OP.get()
        && !jump_cmd;
    // Beeped without moving (`j` on the last line).
    let failed = DID_BEEP.get() != old.beeps && !atom_origin_moved(&old.origin);
    // A mapping's own motions are part of its recipe: queue them, the clock
    // edge decides.
    let follow = (mc_following() || mapped) && motion && !failed;
    let is_search = cmdchar.is('/') || cmdchar.is('?');

    if root_redo_frame == old.id && !mouse_cmd {
        // A redoable edit (`dw`, `p`, `rX`, `g@…`): this frame's redo
        // defines the atom.
        let mut atom = atom_from_redo(CmdAtomType::Operator);
        // The payload ('operatorfunc' getchar()) is not in the redo.
        atom_payload_append(&mut atom, idx);
        // Cascade only an observable, not global, effect: an edit, a
        // register write, or a cursor move in follow mode.
        let global_ops = ATOMS.with(|s| s.global_ops);
        let effect = (changed
            || reg_max_ts(true) > old.reg_ts
            || (mc_following() && atom_origin_moved(&old.origin)))
            && global_ops == old.global_ops;
        if atom.keys.as_ref().is_some_and(|k| !k.is_empty()) {
            atom.origin = old.origin.clone();
            atom_push(effect, atom);
        }
    } else if let Some(search) = cmd_arg
        .searchbuf
        .as_deref()
        .filter(|_| is_search && !(vis && unchanged))
    {
        // A search typed on its command line (`/pat<CR>`): emitted only.
        // Not when the pattern was not found.
        let mut atom = atom_from_cmdline(CmdAtomType::Motion, cmd_arg, search, old.visual.active);
        atom.origin = old.origin.clone();
        atom_push(false, atom);
    } else if root_has_cmdline && (cmdchar.is(':') || cmdchar == SpecialKey::Command) {
        // The same for `:cnext<CR>` or `<Cmd>cnext<CR>`.
        let mut atom = atom_from_frame(cmd_arg, idx);
        atom.origin = old.origin.clone();
        atom_push(false, atom);
    } else if vis && cmdchar == SpecialKey::Lua {
        // A Lua mapping moved the selection: the frame is the subatom, not
        // its children.
        let mut atom = atom_from_frame(cmd_arg, idx);
        atom.origin = old.origin.clone();
        atom_push(false, atom);
    } else if replayable && (!vis || (!keycls.has(KeyClass::PAYLOAD) && !failed)) {
        // A command that preps no redo (`u`, `zz`, `q=`): never cascaded as
        // an edit.
        let mut spec = atom_cmd_spec(cmd_arg);
        if vis {
            // No register: it would prefix every collected command; the
            // operator's end adds it back.
            spec.regname = crate::register::RegName::UNNAMED;
        }
        let kind = if motion {
            CmdAtomType::Motion
        } else if jump_cmd {
            CmdAtomType::Jump
        } else {
            CmdAtomType::Normal
        };
        let mut atom = atom_from_spec(kind, spec);
        atom.origin = old.origin.clone();
        atom_push(follow, atom);
        if jump_cmd && super::atom_composite_active() {
            // A mapped jump (`nnoremap <Down> ]C`) does not replay its label.
            ATOMS.with_mut(|s| s.composite.queued = true);
        }
    } else if (scroll_cmd || mouse_cmd) && !super::atom_composite_active() {
        // Emitted only: it depends on the viewport.
        let mut spec = atom_cmd_spec(cmd_arg);
        if cmdchar.is_special() {
            // A wheel or mouse count is never typed: the scroll wrote its
            // internal step there.
            spec.count = 0;
        }
        let kind = if scroll_cmd {
            CmdAtomType::Scroll
        } else {
            CmdAtomType::Mouse
        };
        let mut atom = atom_from_spec(kind, spec);
        atom.origin = old.origin.clone();
        atom_push(false, atom);
    }
    if vis && atom_visual_len() == collected && !unchanged {
        // The selection moved by keys that were not captured (the mouse), or
        // by the API: not replayable.
        atom_visual_void();
    }
}

/// Capture a pending operator's atom and prep its redo, before it executes.
/// A prep-exempt command (a yank without 'cpoptions' `y`, `D`, the folds)
/// builds no redo for the frame's end to derive its atom from, so it is
/// reconstructed here and staged.
///
/// Not captured (prep only): `c`, `I` and `A`, whose insert session is the
/// atom, and motions with an interactively typed payload (search, Ex, Lua).
/// `redo_yank` is whether a yank builds a redo (`y` in 'cpoptions', and not
/// the clipboard's own yank).
pub(crate) fn atom_capture_op(op: Op, cmd_arg: &CmdArg, redo_yank: bool) {
    let op_type = op.op_type();
    let motion_force = op.motion_force();
    let cmdchar = cmd_arg.cmdchar;
    let redoable = op_redoable(op_type, redo_yank);
    let ins_op = matches!(op_type, OpType::Change | OpType::Insert | OpType::Append);
    let payload_motion =
        cmdchar.raw() >= 0x100 || ['/', '?', ':', '!'].into_iter().any(|c| cmdchar.is(c));
    let excmd = cmdchar.is(':') || cmdchar == SpecialKey::Command;
    let op_char = Key::byte(get_op_char(op_type));
    let op_extra = Key::byte(get_extra_op_char(op_type));
    // Visual mode, unless a forced motion makes the operator an
    // Operator-pending one.
    let visual_op = visual_active() && motion_force.is_nul();

    if !ins_op && !payload_motion {
        let prep_exempt = !redoable || cmdchar.is('D');
        let mut spec = CmdSpec {
            regname: op.regname(),
            count: cmd_arg.count0,
            op: op_char,
            op_extra,
            ..CmdSpec::EMPTY
        };
        if prep_exempt && !visual_op {
            // Only user input is captured.
            if atom_capturable(atom_buf_has_consumers(), KEY_TYPED.get()) {
                // The command's second character is a typed operand (`fx`,
                // `ma`), not part of its name (`gJ`, `iw`).
                let operand = nv_is(cmdchar, NvFlags::LANG.or(NvFlags::NCH_ARG));
                spec.motion_force = motion_force;
                spec.cmd = cmdchar;
                spec.cmd2 = if operand { Key::NUL } else { cmd_arg.nchar };
                spec.cmdarg = if operand { cmd_arg.nchar } else { Key::NUL };
                let mut atom = atom_from_spec(CmdAtomType::Operator, spec);
                atom.origin = ATOMS
                    .with(|s| s.cur().map(|f| f.origin.clone()))
                    .expect("an operator runs inside a command");
                atom_stage_set(atom);
            }
        } else if !visual_op {
            // Prepped below; the frame's end derives the atom from the redo.
        } else if op_type == OpType::Replace && cmd_arg.nchar <= Key::NUL {
            // Visual `r<C-V><CR>`: the operand cannot hold the sentinel
            // (`REPLACE_CR`), so the suffix keys are composed by hand.
            let nl = if cmd_arg.nchar == Key::REPLACE_CR {
                b'\r'
            } else {
                b'\n'
            };
            atom_visual_end_suffix(Some(vec![b'r', CTRL_V, nl]), Some(&spec), redoable);
        } else {
            // A Visual-mode operator completes the session with its keys.
            if op_type == OpType::Replace {
                spec.cmdarg = cmd_arg.nchar;
            }
            if matches!(op_type, OpType::NrAdd | OpType::NrSub) && cmd_arg.arg != 0 {
                // `g CTRL-A`: the `g` variant is told apart by the argument,
                // not the operator character, so compose it back.
                spec.op_extra = spec.op;
                spec.op = Key::ascii(b'g');
            }
            atom_visual_end(&spec, redoable);
        }
    }

    // The prep decision. It runs after the capture above: the prep of an
    // operator that selects its own region overrides the equal-size
    // fallback the Visual end may have prepped (`dgn`).
    let full_spec = || CmdSpec {
        regname: op.regname(),
        count: cmd_arg.count0,
        op: op_char,
        op_extra,
        motion_force,
        cmd: cmdchar,
        cmd2: cmd_arg.nchar,
        ..CmdSpec::EMPTY
    };
    if redoable
        && !cmdchar.is('D')
        // Also redo Operator-pending Visual mode mappings.
        && (!visual_op || excmd || cmdchar == SpecialKey::Lua)
    {
        prep_redo(RedoPrep::Atom, full_spec());
        if cmdchar.is('/') || cmdchar.is('?') {
            // A search: without 'cpoptions' `r` the pattern goes in too,
            // so that the repeat really is the same command.
            if !cpo_has(CpoFlag::REDO) {
                redo_append_lit(cmd_arg.search_text());
            }
            redo_append_str(b"\n");
        } else if excmd {
            // `do_cmdline` stored the first typed line in `REPEAT_CMDLINE`.
            // When several lines were typed, repeating is not possible.
            match REPEAT_CMDLINE.take() {
                None => redo_new(CmdSpec::EMPTY),
                Some(line) => {
                    if cmdchar.is(':') {
                        redo_append_lit(line.as_cstr().to_bytes());
                    } else {
                        redo_append_spec(line.as_cstr().to_bytes());
                    }
                    redo_append_str(b"\n");
                }
            }
        } else if cmdchar == SpecialKey::Lua {
            let mut id = Vec::new();
            id.put_num(REPEAT_LUAMAP.get());
            redo_append_str(&id);
            redo_append_str(b"\n");
        }
    } else if visual_op && redoable {
        if op_self_select(cmd_arg) {
            prep_redo(RedoPrep::Atom, full_spec());
        } else if ins_op && !excmd && cmdchar != SpecialKey::Lua {
            // Insert entered from Visual mode: the redo body opens with the
            // selection's keys and the session appends the operator, the
            // text and the <Esc>. A selection that cannot redo (void, `gv`)
            // reselects the same size (`1v`). An Ex or Lua motion's
            // selection was prepped above, as the motion's keys.
            let span = atom_visual_redoable()
                .then(|| atom_visual_span().keys)
                .flatten();
            prep_redo_visual(
                span.as_deref().unwrap_or(b"1v"),
                &CmdSpec {
                    regname: op.regname(),
                    op: op_char,
                    op_extra,
                    ..CmdSpec::EMPTY
                },
            );
        }
    }
}
