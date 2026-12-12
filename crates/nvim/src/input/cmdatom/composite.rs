//! The composite: one atom accumulated across the commands of a mapping, a
//! macro, a stuffed translation (`x` => `dl`) or an `:omap`. It may span
//! several toplevel commands (`,Dw` with `:nnoremap ,D d`), and it always
//! collects, because a mapping may itself create the consumer.
//!
//! Undo reads its origin too, to put the cursor back where the action
//! started.

#![forbid(unsafe_code)]

use super::emit::atom_emit;
use super::frame::{atom_origin_moved, atom_origin_undoseq};
use super::{ATOMS, CmdAtom, CmdAtomType, CmdOrigin, atom_cmd_spec, atom_origin_changed};
use crate::eval::vars::with_vim_var_str;
use crate::ex_docmd::state::EX_NORMAL_BUSY;
use crate::input::state::{KEY_TYPED, PENDING_END_REG_EXECUTING, REG_EXECUTING};
use crate::input::{MAXMAPLEN, redo_keys};
use crate::mcursor::mc_replaying;
use crate::normal::defs::CmdArg;
use crate::state::mode::STATE;
use crate::state::{MODE_NORMAL, MODE_OP_PENDING, get_real_state};
use crate::types::Key;
use crate::types::eval::Vv;

/// The longest label kept: upstream's `char lhs[MAXMAPLEN + 4]`.
const LHS_MAX: usize = MAXMAPLEN + 3;

/// The composite being accumulated.
#[derive(Debug)]
pub(super) struct Composite {
    /// Collecting subatoms. Off with a label set: collecting was deferred.
    pub(super) active: bool,
    /// A user action is in progress: set by its first toplevel command.
    pub(super) open: bool,
    /// The state at the action's start.
    pub(super) origin: CmdOrigin,
    /// The follow mode at the action's first motion; `None` before one.
    pub(super) follow: Option<bool>,
    /// The subatoms.
    pub(super) atoms: Vec<CmdAtom>,
    /// The label: a mapping's LHS, `@x` for a macro, an `:omap`'s operator
    /// and LHS. Empty for none.
    pub(super) lhs: Vec<u8>,
    /// A subatom was queued for the cascade, a global operation ran, or a
    /// jump: no replay of the label is needed.
    pub(super) queued: bool,
    /// The capture is partial (an incomplete insert, a payload with no atom
    /// to capture it): the keys cannot replay it, the label can.
    pub(super) lossy: bool,
    /// A macro executes: it is captured as an `@x` atom.
    pub(super) macro_: bool,
    /// The frame that was already executing when a look-ahead resolved this
    /// mapping (`f(` and a mapped key in one batch); 0 for none.
    pub(super) frame: u64,
}

impl Composite {
    pub(super) const EMPTY: Self = Composite {
        active: false,
        open: false,
        origin: CmdOrigin::NONE,
        follow: None,
        atoms: Vec::new(),
        lhs: Vec::new(),
        queued: false,
        lossy: false,
        macro_: false,
        frame: 0,
    };

    /// Label the composite without necessarily collecting.
    fn label(&mut self, lhs: &[u8]) {
        self.lhs.clear();
        self.lhs.extend_from_slice(&lhs[..lhs.len().min(LHS_MAX)]);
    }
}

/// Start collecting subatoms, labelled `lhs` (`None` keeps a deferred
/// label).
pub(super) fn atom_composite_start(composite: &mut Composite, lhs: Option<&[u8]>) {
    if let Some(lhs) = lhs {
        composite.label(lhs);
    }
    composite.active = true;
    composite.queued = false;
    composite.lossy = false;
    composite.frame = 0;
}

/// The composite's trigger: its label and the keys typed while it ran, the
/// user's intention.
fn composite_lhs(s: &super::AtomState) -> Vec<u8> {
    let mut keys = s.composite.lhs.clone();
    keys.extend_from_slice(&s.typed.keys[s.typed.map_start.min(s.typed.keys.len())..]);
    keys
}

/// Queue an atom that replays the label, for the cascade only (no event).
pub(crate) fn atom_lhs_replay_queue() {
    ATOMS.with_mut(|s| {
        let atom = CmdAtom {
            kind: CmdAtomType::Comp,
            keys: Some(composite_lhs(s)),
            remap: true,
            origin: s.composite.origin.clone(),
            ..CmdAtom::default()
        };
        s.queue.push(atom);
    });
}

/// Whether no atom is queued for the cascade.
pub(crate) fn atom_queue_is_empty() -> bool {
    ATOMS.with(|s| s.queue.is_empty())
}

/// Whether a queued atom is more than a pure motion.
pub(crate) fn atom_queue_has_edit() -> bool {
    ATOMS.with(|s| s.queue.iter().any(|a| a.kind != CmdAtomType::Motion))
}

/// Take the atoms queued for the cascade, leaving none.
pub(crate) fn atom_queue_take() -> Vec<CmdAtom> {
    ATOMS.with_mut(|s| core::mem::take(&mut s.queue))
}

/// Drop the atoms queued for the cascade.
pub(crate) fn atom_queue_clear() {
    drop(atom_queue_take());
}

/// Whether the composite must not replay its label.
pub(crate) fn atom_composite_queued() -> bool {
    ATOMS.with(|s| s.composite.queued)
}

/// Whether a composite is collecting subatoms.
pub(crate) fn atom_composite_active() -> bool {
    ATOMS.with(|s| s.composite.active)
}

/// Emit the composite with its subatoms.
///
/// ```text
/// :nnoremap gj i<C-J><Esc>k$
/// "gj" => CmdAtom{ lhs="gj", keys="1i<NL><Esc>k$", Comp }
/// ```
pub(super) fn atom_composite_end() {
    let taken = ATOMS.with_mut(|s| {
        s.composite.macro_ = false; // An `@x` capture ends with its composite.
        if !s.composite.active {
            return None;
        }
        let lhs = composite_lhs(s);
        s.composite.lhs.clear();
        s.composite.active = false;
        // Replay the label when the capture is lossy, or captured nothing
        // (Ex or Lua edits).
        let remap = s.composite.lossy || s.composite.atoms.is_empty();
        Some((
            core::mem::take(&mut s.composite.atoms),
            lhs,
            remap,
            s.composite.origin.clone(),
        ))
    });
    let Some((mut atoms, lhs, remap, origin)) = taken else {
        return;
    };
    let atom = if atoms.len() == 1 {
        // A single subatom (a simple mapping): unwrap it, so a motion
        // mapping reports a motion.
        let mut atom = atoms.pop().expect("one subatom");
        atom.lhs = Some(lhs);
        atom.remap = remap;
        atom
    } else {
        // No subatom (it captured nothing: Ex or Lua, or a no-op; still a
        // user action, named by its label), or several.
        CmdAtom {
            kind: CmdAtomType::Comp,
            keys: Some(
                atoms
                    .iter()
                    .flat_map(|a| a.keys.iter().flatten().copied())
                    .collect(),
            ),
            lhs: Some(lhs),
            remap,
            changed: atom_origin_changed(&origin),
            moved: atom_origin_moved(&origin),
            undoseq: atom_origin_undoseq(&origin),
            origin,
            atoms,
            ..CmdAtom::default()
        }
    };
    atom_emit(&atom);
}

/// Discard the pending atom and its subatoms: an error or an interrupt
/// voided it (the typeahead and stuff buffers were flushed).
pub(crate) fn atom_composite_abort() {
    ATOMS.with_mut(|s| {
        let c = &mut s.composite;
        c.macro_ = false;
        c.lhs.clear();
        c.active = false;
        c.atoms.clear();
        c.open = false;
    });
}

/// Entering Terminal mode ends the pending atom. Terminal keys are never
/// captured.
pub(crate) fn atom_term_enter() {
    if !mc_replaying() {
        atom_composite_end();
        ATOMS.with_mut(|s| s.composite.open = false);
    }
}

/// Whether the command that just ran is user input. Not a re-execution of
/// captured material: `@r` (unless it is being captured), `:normal`, a
/// cascade replay.
pub(crate) fn atom_is_user_cmd() -> bool {
    // `REG_EXECUTING` is already reset for a macro's last command (its
    // trailing `x` stuffs `dl`).
    !mc_replaying()
        && ((REG_EXECUTING.get().is_unnamed() && !PENDING_END_REG_EXECUTING.get())
            || ATOMS.with(|s| s.composite.macro_))
        && EX_NORMAL_BUSY.get() == 0
}

/// [`atom_is_user_cmd`], sampled before a command consumes its keys: a
/// typed `i` or a mapped `gj` are, a stuffed `.`, `@r` and `feedkeys()`
/// without `t` are not.
pub(super) fn atom_is_user_input() -> bool {
    // An open composite is user input even after its keys were consumed
    // (`:nnoremap ,i i`).
    KEY_TYPED.get() || (atom_is_user_cmd() && atom_composite_active())
}

/// Start a composite for a macro's commands, labelled `@x`.
pub(crate) fn atom_macro_start(regname: Key) {
    if atom_is_user_input() {
        ATOMS.with_mut(|s| {
            s.composite.macro_ = true;
            if !s.composite.active {
                // The macro's commands collapse into one `@x` atom.
                atom_composite_start(
                    &mut s.composite,
                    Some(&[b'@', regname.raw().to_le_bytes()[0]]),
                );
            }
        });
    }
}

/// Start a composite for a command that stuffs its translation (`x` =>
/// `dl`, `.` => the redo), labelled with the command.
pub(crate) fn atom_stuff_start(cmd_arg: &CmdArg) {
    // Not while another composite collects: a mapping's own label wins
    // (`nnoremap <F6> xw`).
    if mc_replaying() || atom_composite_active() || !atom_is_user_input() {
        return;
    }
    let lhs = redo_keys(Some(&atom_cmd_spec(cmd_arg)));
    ATOMS.with_mut(|s| atom_composite_start(&mut s.composite, Some(&lhs)));
}

/// Start a composite for a mapping resolved from typed keys. `peeked`: the
/// executing command did not consume the mapping's keys.
pub(crate) fn atom_map_start(lhs: &[u8], peeked: bool) {
    if mc_replaying() || !REG_EXECUTING.get().is_unnamed() || EX_NORMAL_BUSY.get() != 0 {
        return;
    }
    if STATE.get() & MODE_NORMAL == 0 {
        // Label the potential, deferred, composite but do not collect.
        ATOMS.with_mut(|s| s.composite.label(lhs));
        return;
    }
    let op_pending = get_real_state() == MODE_OP_PENDING;
    if atom_composite_active() {
        if op_pending {
            // The pending operator's own composite (`gr` <expr> mapping =>
            // `g@`) absorbs its operand.
            return;
        }
        // A mapping resolved from another's trailing prefix (`nmap x j,` +
        // `nnoremap ,w w`): end the pending composite, so each label owns
        // only the keys it produced.
        ATOMS.with_mut(|s| s.typed.map_start = s.typed.keys.len());
        atom_composite_end();
    }
    let operator = with_vim_var_str(Vv::Operator, |op| op.to_bytes().to_vec());
    let frame = ATOMS.with(|s| s.cur().map(|f| f.id));
    ATOMS.with_mut(|s| {
        if op_pending && !operator.is_empty() {
            // An Operator-pending mapping (`:omap`) continues the operator
            // (vim-sneak `dz(b`).
            let full = [operator.as_slice(), lhs].concat();
            atom_composite_start(&mut s.composite, Some(&full));
        } else {
            atom_composite_start(&mut s.composite, Some(lhs));
            if peeked && let Some(frame) = frame {
                s.composite.frame = frame;
            }
        }
        s.typed.map_start = s.typed.keys.len();
    });
}
