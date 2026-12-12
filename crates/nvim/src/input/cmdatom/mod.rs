//! Command atoms: the unit a user's command is captured as, for replay at
//! other cursors and for the `CmdAtom` event.
//!
//! Only the redo half lives here so far. A command's redo prep and its atom
//! are decided together (`atom_capture_op` preps the redo of an operator and
//! would stage its atom in the same breath), so the entry points the redo
//! engine calls are already in place, each with the body it has while no
//! command frame exists: the frame-keyed bookkeeping (`atom_redo_prepped`,
//! `atom_stuff_start`, ...) has nothing to record into and does nothing.
//!
//! The Visual session is the one piece whose absence the redo can see:
//! without collected selection keys every Visual operator takes upstream's
//! own fallback, a `1v` reselect of the same size.

#![forbid(unsafe_code)]

use crate::ex_docmd::state::REPEAT_CMDLINE;
use crate::global_cell::GlobalCell;
use crate::input::state::REPEAT_LUAREF;
use crate::input::{
    CmdSpec, RedoPrep, prep_redo, prep_redo_visual, redo_append_lit, redo_append_spec,
    redo_append_str, redo_keys, redo_new,
};
use crate::keycodes::SpecialKey;
use crate::normal::defs::CmdArg;
use crate::normal::{NvFlags, nv_is, visual_active};
use crate::ops::{Op, OpType, get_extra_op_char, get_op_char, op_redoable, op_self_select};
use crate::option::cpo_has;
use crate::option::defs::CpoFlag;
use crate::types::Key;
use core::ffi::c_int;

/// Set while an internal operator runs inside another command (the delete of
/// a Visual-mode put): its Visual end must not prep a redo of its own.
static ATOM_SUPPRESSED: GlobalCell<bool> = GlobalCell::new(false);

/// Suppress atom pushes, and the Visual redo prep that goes with them, for an
/// internal operator.
pub(crate) fn atom_suppress(suppress: bool) {
    ATOM_SUPPRESSED.set(suppress);
}

/// The current command frame prepped the redo.
pub(crate) fn atom_redo_prepped() {
    // BRINGUP-STUB(i): no command frames yet, so no `redo_frame` to mark.
}

/// The redo prep was cancelled (an aborted operator).
pub(crate) fn atom_redo_cancel() {
    // BRINGUP-STUB(i): no command frames yet, so no `redo_frame` to clear.
}

/// A command stuffed its translation (`x` => `dl`, `.` => the redo): its
/// keys would open a composite labelled with the command.
pub(crate) fn atom_stuff_start(cmd_arg: &CmdArg) {
    // BRINGUP-STUB(i): no composites yet; the label is all this would build.
    let _ = cmd_arg;
}

/// A key that was read is being re-queued into the typeahead: the typed
/// keys collected for the atom give back its last `len` bytes.
pub(crate) fn atom_typed_del(len: usize) {
    // BRINGUP-STUB(i): no typed-key collection yet.
    let _ = len;
}

/// A mapping's unconsumed keys are being discarded: the composite it opened
/// will never complete.
pub(crate) fn atom_composite_abort() {
    // BRINGUP-STUB(i): no composites yet.
}

/// Discard the pending Visual session.
pub(crate) fn atom_visual_reset() {
    // BRINGUP-STUB(i): no Visual session is collected yet.
}

/// Whether the pending Visual session's keys can be replayed.
fn atom_visual_replayable() -> bool {
    // BRINGUP-STUB(i): no Visual session is collected yet, so none is
    // replayable and every Visual redo takes the fixed-size `1v` fallback.
    false
}

/// Whether the pending Visual session's keys can redo: replayable, and no
/// `gv` among them. Otherwise a Visual redo reselects with `1v`.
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

/// The structured spec of a Normal-mode command.
pub(crate) fn atom_cmd_spec(cmd_arg: &CmdArg) -> CmdSpec {
    // The command's second character is a typed operand (`fx`, `ma`), not
    // part of its name (`gJ`, `iw`).
    let operand = nv_is(cmd_arg.cmdchar, NvFlags::LANG.or(NvFlags::NCH_ARG));
    CmdSpec {
        regname: cmd_arg.op().regname(),
        count: cmd_arg.count0,
        cmd: cmd_arg.cmdchar,
        cmd2: if operand { Key::NUL } else { cmd_arg.nchar },
        // `g``a` => `a`.
        cmdarg: if operand {
            cmd_arg.nchar
        } else {
            cmd_arg.extra_char
        },
        ..CmdSpec::EMPTY
    }
}

/// End the pending Visual session with `suffix`, the completing command's
/// keys, and prep its redo when `redoable`: the session's keys, or `1v` when
/// it cannot redo, then `suffix`. `spec` is the completing operator.
/// Answers whether the redo was prepped.
fn atom_visual_end_suffix(suffix: &[u8], spec: &CmdSpec, redoable: bool) -> bool {
    if ATOM_SUPPRESSED.get() {
        // An internal operator applied during another command.
        return false;
    }
    let replayable = atom_visual_replayable();
    // The tail (register, count, operator) comes from the suffix, so the
    // prep and the atom cannot diverge, and a suffix a spec cannot express
    // (`r<C-V><CR>`) is still replayable.
    let prepped = redoable && (replayable || !spec.op.is_nul());
    if prepped {
        prep_redo_visual(visual_redo_keys(), &CmdSpec::EMPTY);
        redo_append_str(suffix);
    }
    // BRINGUP-STUB(i): a replayable session would be staged as the
    // command's Visual atom here.
    atom_visual_reset();
    prepped
}

/// End the pending Visual session with the operator `spec` (`viwee` + `x`).
/// Answers whether the redo was prepped.
pub(crate) fn atom_visual_end(spec: &CmdSpec, redoable: bool) -> bool {
    atom_visual_end_suffix(&redo_keys(Some(spec)), spec, redoable)
}

/// Capture a pending operator's atom and prep its redo, before it executes.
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
            // BRINGUP-STUB(i): a prep-exempt operator (a yank without
            // 'cpoptions' `y`, `D`, the folds) would stage the atom
            // reconstructed from its fields here.
        } else if !visual_op {
            // Prepped below; the atom would be derived from the redo.
        } else if op_type == OpType::Replace && cmd_arg.nchar <= Key::NUL {
            // Visual `r<C-V><CR>`: the operand cannot hold the sentinel
            // (`REPLACE_CR`), so the suffix keys are composed by hand.
            let nl = if cmd_arg.nchar == Key::REPLACE_CR {
                b'\r'
            } else {
                b'\n'
            };
            atom_visual_end_suffix(&[b'r', 0x16, nl], &spec, redoable);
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
            crate::input::KeySink::put_num(&mut id, c_int::from(REPEAT_LUAREF.get()));
            redo_append_str(&id);
            redo_append_str(b"\n");
        }
    } else if visual_op && redoable {
        if op_self_select(cmd_arg) {
            prep_redo(RedoPrep::Atom, full_spec());
        } else if ins_op && !excmd && cmdchar != SpecialKey::Lua {
            // Insert entered from Visual mode: the redo body opens with the
            // selection's keys and the session appends the operator, the
            // text and the <Esc>.
            prep_redo_visual(
                visual_redo_keys(),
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
