//! Command atoms: the unit a user's command is captured as, for replay at
//! other cursors and for the `CmdAtom` event. Upstream's `input_cmdatom.c`,
//! the input engine's policy layer over the bytes layer of `input/`.
//!
//! Every user action is an atom (it emits `CmdAtom`), but not every atom is
//! replayable: that needs the whole command grammar. Mouse drags, Terminal
//! mode input and aborted operations make no atom.
//!
//! Each `normal_execute` runs inside a [`CmdFrame`](frame::CmdFrame), pushed
//! by [`atom_cmd_start`] and popped by [`atom_cmd_end`]; frames nest under
//! `:normal`, a stuffed translation and anything else that runs a command
//! inside a command, so they live in an indexed stack (`ATOMS.frames`) that
//! nothing borrows across the nested run. A command's atom comes from the
//! frame's diff (buffer, cursor, selection, captures) and whether the frame
//! prepped the redo, never from the key that was pressed.
//!
//! Several commands' atoms collect into one composite while a mapping, a
//! macro, or a command that stuffs its translation (`x` stuffs `dl`) runs:
//! see [`composite`].
//!
//! An insert session is one atom from its entry command to its `<Esc>`
//! ([`insert`]); a Visual session is one atom from the command that starts
//! the selection to the operator that consumes it ([`visual`]), and a Visual
//! `.` re-executes its selection keys.

#![forbid(unsafe_code)]

mod capture;
mod composite;
mod emit;
mod frame;
mod insert;
mod keyclass;
mod visual;

pub(crate) use self::capture::{atom_capture_op, atom_push_raw};
pub(crate) use self::composite::{
    atom_composite_abort, atom_composite_active, atom_composite_queued, atom_lhs_replay_queue,
    atom_macro_start, atom_map_start, atom_queue_clear, atom_queue_has_edit, atom_queue_is_empty,
    atom_queue_take, atom_stuff_start, atom_term_enter,
};
pub(crate) use self::frame::{
    CmdFrameToken, atom_cmd_end, atom_cmd_start, atom_cmdline_set, atom_did_global_op,
    atom_follow_changed, atom_origin, atom_origin_changed, atom_origin_pos, atom_payload_end,
    atom_payload_start, atom_redo_cancel, atom_redo_prepped, atom_typed_add, atom_typed_del,
};
pub(crate) use self::insert::{VisualIns, atom_ins_end, atom_ins_opaque_end, atom_ins_start};
pub(crate) use self::keyclass::{KeyClass, atom_key_class};
pub(crate) use self::visual::{atom_visual_end, atom_visual_redoable, atom_visual_reset};

use self::composite::Composite;
use self::frame::CmdFrame;
use self::visual::VisualSession;
use crate::buffer::BufRef;
use crate::global_cell::GlobalCell;
use crate::input::CmdSpec;
use crate::normal::defs::CmdArg;
use crate::normal::{NvFlags, nv_is};
use crate::types::Integer;
use crate::types::{Key, Pos, VarNumber};
use crate::winlayer::WinId;
use core::ffi::{CStr, c_int};

/// What kind of user action an atom is. Its `CmdAtom` event pattern is
/// [`CmdAtomType::name`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CmdAtomType {
    /// A composite: a mapping, a macro or a stuffed translation, with its
    /// subatoms.
    Comp,
    /// An Ex command line (`:cnext<CR>`, `<Cmd>…<CR>`).
    Excmd,
    /// Part of an insert session, cascaded while it runs.
    InsertSpan,
    /// A whole insert session.
    Insert,
    /// An absolute jump (`G`, `''`, `3%`).
    Jump,
    /// A relative motion (`j`, `w`, a search).
    Motion,
    /// A mouse click.
    Mouse,
    /// Any other command (`u`, `zz`, a Lua mapping).
    #[default]
    Normal,
    /// A redoable edit (`dw`, `p`, `rX`, `g@…`).
    Operator,
    /// A viewport-dependent scroll.
    Scroll,
    /// Part of a Visual session, cascaded while it runs.
    VisualSpan,
    /// A whole Visual session, with the operator that ended it.
    Visual,
}

impl CmdAtomType {
    /// The event's pattern and the `type` of its data. A span shows as the
    /// session it belongs to.
    pub(crate) const fn name(self) -> &'static CStr {
        match self {
            Self::Comp => c"mapping",
            Self::Excmd => c"excmd",
            Self::InsertSpan | Self::Insert => c"insert",
            Self::Jump => c"jump",
            Self::Motion => c"motion",
            Self::Mouse => c"mouse",
            Self::Normal => c"normal",
            Self::Operator => c"operator",
            Self::Scroll => c"scroll",
            Self::VisualSpan | Self::Visual => c"visual",
        }
    }
}

/// The buffer, window and cursor a command (or an atom) started from.
#[derive(Clone, Debug)]
pub(crate) struct CmdOrigin {
    /// The buffer, [`BufRef::NONE`] for no origin at all.
    pub(crate) buf: BufRef,
    pub(crate) win: Option<WinId>,
    pub(crate) pos: Pos,
    /// The cursor extmark at `pos`, 0 for none.
    pub(crate) mcursor: u32,
    /// The buffer's changedtick.
    pub(crate) tick: VarNumber,
    /// `MAPTICK`: moves whenever typed input is read.
    pub(crate) maptick: c_int,
}

impl CmdOrigin {
    /// No origin: the atom is not tied to a buffer.
    pub(crate) const NONE: Self = CmdOrigin {
        buf: BufRef::NONE,
        win: None,
        pos: Pos::NOWHERE,
        mcursor: 0,
        tick: 0,
        maptick: 0,
    };

    /// Whether this names a buffer (upstream's `origin.buf.br_buf != NULL`).
    pub(crate) fn is_set(&self) -> bool {
        !self.buf.record().br_buf.is_null()
    }
}

impl Default for CmdOrigin {
    fn default() -> Self {
        Self::NONE
    }
}

/// One captured user action: a key sequence in redo format, plus the
/// structured fields of the command.
#[derive(Clone, Debug, Default)]
pub(crate) struct CmdAtom {
    pub(crate) kind: CmdAtomType,
    pub(crate) spec: CmdSpec,
    pub(crate) origin: CmdOrigin,
    /// A composite's or a session's subatoms.
    pub(crate) atoms: Vec<CmdAtom>,
    /// The keys that replay it, in typeahead encoding. `None` is "no atom"
    /// (upstream's `keys == NULL`); `Some` of nothing is an atom with no
    /// keys (a mapping whose commands captured nothing).
    pub(crate) keys: Option<Vec<u8>>,
    /// The command line or inserted text.
    pub(crate) text: Option<Vec<u8>>,
    /// The label: a mapping's LHS, `@x` for a macro, the command a
    /// translation was stuffed for.
    pub(crate) lhs: Option<Vec<u8>>,
    /// The buffer's undo state after the command.
    pub(crate) undoseq: Integer,
    pub(crate) changed: bool,
    pub(crate) moved: bool,
    /// Replay the label, not the keys: the capture was lossy or empty.
    pub(crate) remap: bool,
    /// Its spans already cascaded; the atom itself must not cascade again.
    pub(crate) cascaded: bool,
}

/// The interactively typed keys of the executing command: collected while
/// a composite runs (its label's suffix) and while a frame reads a payload
/// (`getchar()`, `input()`).
#[derive(Debug, Default)]
struct Typed {
    keys: Vec<u8>,
    /// Where the composite's slice starts: `keys[map_start..]` is its
    /// label's suffix.
    map_start: usize,
}

/// All of the capture's state, behind one cell. Every access is one short
/// borrow: nothing reaches user code, or runs a command, while holding it.
#[derive(Debug)]
struct AtomState {
    /// Ticks on every capture, so a frame can tell whether anything,
    /// nested frames included, captured during it.
    captures: u64,
    /// Ticks on a cursor-global operation (undo, `g CTRL-A`), possibly in a
    /// nested frame: the command must not cascade.
    global_ops: u64,
    /// Atom pushes are suppressed, for an internal operator.
    suppressed: bool,
    /// The mapping edited the buffer, or its insert session cascaded: it
    /// cascades as one unit, motions included.
    map_edit: bool,
    /// The last frame's id.
    frame_id: u64,
    /// The executing commands' frames, outermost first.
    frames: Vec<CmdFrame>,
    composite: Composite,
    /// The pending Visual session. Not nested in the composite: the two
    /// overlap.
    visual: VisualSession,
    typed: Typed,
    /// Atoms queued for the multicursor cascade.
    queue: Vec<CmdAtom>,
}

static ATOMS: GlobalCell<AtomState> = GlobalCell::new(AtomState {
    captures: 0,
    global_ops: 0,
    suppressed: false,
    map_edit: false,
    frame_id: 0,
    frames: Vec::new(),
    composite: Composite::EMPTY,
    visual: VisualSession::EMPTY,
    typed: Typed {
        keys: Vec::new(),
        map_start: 0,
    },
    queue: Vec::new(),
});

/// Suppress atom pushes, and the Visual redo prep that goes with them, for an
/// internal operator (the delete of a Visual-mode put).
pub(crate) fn atom_suppress(suppress: bool) {
    ATOMS.with_mut(|s| s.suppressed = suppress);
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
