//! The Visual session: an atom whose lifetime is not one command's. It
//! accumulates the whole Visual key sequence -- the selection keys and the
//! operator that ends them -- so a Visual `.` re-executes the selection
//! (`viwd` then `.` on a longer word deletes that whole word). Only a
//! selection the keys cannot describe (voided, or reselected with `gv`)
//! takes the fixed-size `1v` fallback.
//!
//! Modelled apart from the composite because the two overlap rather than
//! nest: a mapping can open before `v` and end mid-selection (`nmap X vjj`,
//! then `d`).
//!
//! The session can also overlap frames: a `:normal!` child is not captured,
//! the command that ran it is the subatom, re-executed per cursor.
//! `<Cmd>normal! e<CR>` during a session is the subatom `<Cmd>normal!
//! e<CR>`, not `e`, and `:norm! viw` typed on the command line is
//! `:norm! viw<CR>`: the enclosing frame resolves a session its children
//! opened, ended (`:norm! d`) or moved through the API.

#![forbid(unsafe_code)]

use super::capture::atom_stage_set;
use super::composite::atom_is_user_cmd;
use super::{ATOMS, AtomState, CmdAtom, CmdAtomType, CmdOrigin};
use crate::input::state::MAPTICK;
use crate::input::{CmdSpec, prep_redo_visual, redo_append_str, redo_keys};
use crate::mcursor::{mc_buf_has_cursors, mc_replaying, mc_vsel_clear};
use crate::winlayer::Win;

/// What the pending session is (upstream's `VatomState` bits).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct VatomState(u8);

impl VatomState {
    /// No pending session.
    const NONE: Self = Self(0);
    /// User input (typed, or a mapping or macro): emitted and cascaded.
    const TYPED: Self = Self(1);
    /// Not user input (programmatic): see [`atom_visual_typed`].
    const FED: Self = Self(2);
    /// Not replayable (the mouse, Select mode, ...), though it may still be
    /// emitted.
    const VOID: Self = Self(4);

    const fn has(self, flag: Self) -> bool {
        self.0 & flag.0 != 0
    }
}

/// The accumulating Visual session.
#[derive(Debug)]
pub(super) struct VisualSession {
    /// The subatoms. A void session still collects them, for its label.
    atoms: Vec<CmdAtom>,
    state: VatomState,
    /// The state when the session started (before the `v`).
    origin: CmdOrigin,
    /// The frame that pushed the last subatom: an enclosing frame must not
    /// capture its keys again, restart the session, or void it (this is
    /// past its own id).
    frame: u64,
    /// Subatoms already cascaded as spans: `atoms[done..]` is the pending
    /// tail.
    done: usize,
}

impl VisualSession {
    pub(super) const EMPTY: Self = VisualSession {
        atoms: Vec::new(),
        state: VatomState::NONE,
        origin: CmdOrigin::NONE,
        frame: 0,
        done: 0,
    };

    fn pending(&self) -> bool {
        self.state != VatomState::NONE
    }

    fn replayable(&self) -> bool {
        self.pending() && !self.state.has(VatomState::VOID)
    }

    fn typed(&self, maptick: core::ffi::c_int) -> bool {
        self.pending() && (self.state.has(VatomState::TYPED) || maptick != self.origin.maptick)
    }

    /// Replayable, and no `gv` among the subatoms.
    fn redoable(&self) -> bool {
        self.replayable()
            && !self
                .atoms
                .iter()
                .any(|a| a.spec.cmd.is('g') && a.spec.cmd2.is('v'))
    }

    /// The subatoms' keys from `from` on, concatenated.
    fn concat_keys(&self, from: usize) -> Vec<u8> {
        let mut keys = Vec::new();
        for atom in self.atoms.iter().skip(from) {
            keys.extend_from_slice(atom.keys.as_deref().unwrap_or_default());
        }
        keys
    }

    /// The uncascaded tail as a span; no keys when the session is not
    /// replayable. Prefixed with `gv` once a span cascaded.
    fn span(&self) -> CmdAtom {
        let mut span = CmdAtom {
            kind: CmdAtomType::VisualSpan,
            origin: self.origin.clone(),
            ..CmdAtom::default()
        };
        if self.replayable() {
            let tail = self.concat_keys(self.done);
            span.keys = Some(if self.done == 0 {
                tail
            } else {
                [b"gv".as_slice(), &tail].concat()
            });
        }
        span
    }

    /// Discard the session.
    fn clear(&mut self) {
        *self = Self::EMPTY;
    }
}

/// Discard the pending Visual session. Not a lifecycle end: also runs
/// before a session starts, and when a selection is consumed by a
/// non-operator.
pub(crate) fn atom_visual_reset() {
    ATOMS.with_mut(|s| s.visual.clear());
    mc_vsel_clear();
}

/// Whether a Visual atom is pending. A void session still accumulates, for
/// its label.
pub(super) fn atom_visual_pending() -> bool {
    ATOMS.with(|s| s.visual.pending())
}

/// Whether the session started as user input, or received typed input
/// since (`MAPTICK`).
pub(super) fn atom_visual_typed() -> bool {
    let maptick = MAPTICK.get();
    ATOMS.with(|s| s.visual.typed(maptick))
}

/// Whether the pending Visual atom can be replayed (not voided).
pub(super) fn atom_visual_replayable() -> bool {
    ATOMS.with(|s| s.visual.replayable())
}

/// Whether the pending Visual atom's keys can redo: replayable, and no `gv`
/// among them. Otherwise a Visual redo reselects with `1v`.
pub(crate) fn atom_visual_redoable() -> bool {
    ATOMS.with(|s| s.visual.redoable())
}

/// The pending Visual atom's uncascaded tail; no keys when the session is
/// absent or void. Replaying it makes the selection at each cursor.
pub(super) fn atom_visual_span() -> CmdAtom {
    ATOMS.with(|s| s.visual.span())
}

/// Cascade the session's uncascaded subatoms as a span, when one of them
/// edited the buffer.
///
/// The session's own atom must not cascade again (`CmdAtom::cascaded`).
/// Pure selection keys stay pending; the selection preview dry-runs them.
pub(super) fn atom_visual_span_flush() {
    let maptick = MAPTICK.get();
    let ready = ATOMS.with(|s| {
        let v = &s.visual;
        v.done < v.atoms.len() && v.replayable() && v.typed(maptick)
    });
    if !ready || !mc_buf_has_cursors(Win::current().buffer()) {
        return;
    }
    ATOMS.with_mut(|s| {
        let AtomState { visual, queue, .. } = s;
        let tail = &visual.atoms[visual.done..];
        debug_assert!(
            tail.iter().all(|a| a.kind != CmdAtomType::Operator),
            "only a pushed atom has its change computed"
        );
        if !tail.iter().any(|a| a.changed) {
            return;
        }
        let span = visual.span();
        visual.done = visual.atoms.len();
        queue.push(span);
    });
}

/// A frame that started without a selection ends with one: open the
/// session from the frame's `origin` as fed input; the frame promotes it
/// when it is user input.
pub(super) fn atom_visual_open(origin: CmdOrigin) {
    atom_visual_reset();
    ATOMS.with_mut(|s| {
        s.visual.state = VatomState::FED;
        s.visual.origin = origin;
    });
}

/// Where the pending session started.
pub(super) fn atom_visual_origin() -> CmdOrigin {
    ATOMS.with(|s| s.visual.origin.clone())
}

/// Mark the pending session user input (`TYPED`); recomputed on every
/// frame, keeping a void.
pub(super) fn atom_visual_promote() {
    ATOMS.with_mut(|s| {
        let void = VatomState(s.visual.state.0 & VatomState::VOID.0);
        s.visual.state = VatomState(void.0 | VatomState::TYPED.0);
    });
}

/// Void the pending session: it can no longer be replayed.
pub(super) fn atom_visual_void() {
    ATOMS.with_mut(|s| s.visual.state = VatomState(s.visual.state.0 | VatomState::VOID.0));
}

/// The frame that pushed the session's last subatom; 0 for none.
pub(super) fn atom_visual_frame() -> u64 {
    ATOMS.with(|s| s.visual.frame)
}

/// How many subatoms the session collected.
pub(super) fn atom_visual_len() -> usize {
    ATOMS.with(|s| s.visual.atoms.len())
}

impl AtomState {
    /// Collect `atom` into the pending session, if there is one; gives it
    /// back when there is none. `collect`: the composite is collecting, and
    /// the session's own atom will land in it.
    pub(super) fn visual_take(&mut self, atom: CmdAtom, collect: bool) -> Option<CmdAtom> {
        if !self.visual.pending() {
            return Some(atom);
        }
        if self.visual.state.has(VatomState::TYPED) {
            // Not for a fed session: its redo prep must not mark the
            // enclosing span as captured.
            self.captures += 1;
        }
        if collect {
            self.composite.queued = true;
        }
        self.visual.atoms.push(atom);
        self.visual.frame = self.cur().map_or(0, |f| f.id);
        None
    }
}

/// End the pending Visual session with `suffix`, the completing command's
/// keys (`None`: the session was left without one), and stage it. `spec`
/// is the completing operator, if any. When `redoable`, prep the redo: the
/// session's keys, or the fixed-size `1v` for a selection that cannot redo
/// (void, `gv`), then `suffix`. Answers whether the redo was prepped.
pub(super) fn atom_visual_end_suffix(
    suffix: Option<Vec<u8>>,
    spec: Option<&CmdSpec>,
    redoable: bool,
) -> bool {
    if mc_replaying() || ATOMS.with(|s| s.suppressed) {
        // A replay, or an internal operator applied during another command.
        return false;
    }
    let (origin, replayable, redo_keys_ok, collected) = ATOMS.with(|s| {
        let v = &s.visual;
        let replayable = suffix.is_some() && v.replayable();
        (
            v.origin.clone(),
            replayable,
            v.redoable(),
            replayable.then(|| v.concat_keys(0)),
        )
    });
    // The redo: the collected keys, else the `1v` fallback. The tail
    // (register, count, operator) comes from the suffix, so the prep and
    // the atom cannot diverge, and a suffix a spec cannot express
    // (`r<C-V><CR>`) is still replayable.
    let prepped = match (&suffix, spec) {
        (Some(suffix), Some(spec)) if redoable && (replayable || !spec.op.is_nul()) => {
            let keys = match &collected {
                Some(keys) if redo_keys_ok => keys.as_slice(),
                _ => b"1v",
            };
            prep_redo_visual(keys, &CmdSpec::EMPTY);
            redo_append_str(suffix);
            true
        }
        _ => false,
    };

    if ATOMS.with(AtomState::is_child_frame) {
        // Keep the session pending: the enclosing frame resolves it.
        return prepped;
    }

    let suffix = match suffix {
        Some(suffix) if replayable => suffix,
        suffix => {
            // A void selection is still a user action: it is emitted with
            // its label and no keys, like a mapping whose commands captured
            // nothing.
            let emit = ATOMS.with(|s| s.visual.state.has(VatomState::VOID))
                && atom_visual_typed()
                && spec.is_some()
                && suffix.is_some()
                && atom_is_user_cmd();
            let label = emit.then(|| {
                let mut label = ATOMS.with(|s| s.visual.concat_keys(0));
                label.extend_from_slice(suffix.as_deref().unwrap_or_default());
                label
            });
            atom_visual_reset(); // End the session before staging.
            if let (Some(label), Some(spec)) = (label, spec) {
                atom_stage_set(CmdAtom {
                    kind: CmdAtomType::Visual,
                    spec: spec.clone(),
                    keys: Some(Vec::new()),
                    lhs: Some(label),
                    origin,
                    ..CmdAtom::default()
                });
            }
            return prepped;
        }
    };

    if !atom_is_user_cmd() || !atom_visual_typed() {
        // Internal input (`:norm! vjd`, fed keys): the redo prep is the only
        // effect, nothing is emitted.
        atom_visual_reset();
        return prepped;
    }

    // A typed, replayable session: stage its Visual atom, which ends it.
    let mut keys = collected.unwrap_or_default();
    keys.extend_from_slice(&suffix);
    let frame_origin = ATOMS
        .with(|s| s.cur().map(|f| f.origin.clone()))
        .unwrap_or_default();
    let (atoms, cascade_tail) = ATOMS.with_mut(|s| {
        let v = &mut s.visual;
        if let Some(spec) = spec {
            v.atoms.push(CmdAtom {
                kind: CmdAtomType::Operator,
                spec: spec.clone(),
                keys: Some(suffix),
                origin: frame_origin,
                ..CmdAtom::default()
            });
        }
        let cascaded = v.done > 0;
        // Spans cascaded the selection's edits; this last one completes it
        // (the operator).
        let tail = (cascaded && v.done < v.atoms.len()).then(|| v.span());
        if let Some(span) = &tail {
            s.queue.push(span.clone());
        }
        (core::mem::take(&mut s.visual.atoms), cascaded)
    });
    let atom = CmdAtom {
        kind: CmdAtomType::Visual,
        // The completing operator's fields; each command's count and
        // register are in the keys (and decomposed in the subatoms).
        spec: spec.map_or(CmdSpec::EMPTY, CmdSpec::clone),
        keys: Some(keys),
        origin,
        atoms,
        cascaded: cascade_tail,
        ..CmdAtom::default()
    };
    atom_visual_reset();
    atom_stage_set(atom);
    prepped
}

/// End the pending Visual session with the operator `spec` (`viwee` + `x`).
/// Answers whether the redo was prepped.
pub(crate) fn atom_visual_end(spec: &CmdSpec, redoable: bool) -> bool {
    if mc_replaying() {
        return false;
    }
    atom_visual_end_suffix(Some(redo_keys(Some(spec))), Some(spec), redoable)
}
