#![forbid(unsafe_code)]
use crate::ops::OpType;
use crate::types::{ColNr, Key, LineNr, Pos};

/// The shape of the text a motion or a register covers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MotionType {
    /// Not known yet: a register type that has still to be worked out.
    Unknown = -1,
    /// From one character to another.
    #[default]
    CharWise = 0,
    /// Whole lines.
    LineWise = 1,
    /// A rectangle of columns over a range of lines.
    BlockWise = 2,
}

impl MotionType {
    /// The type ShaDa's `rt` byte names; `None` for any other byte.
    pub(crate) const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::CharWise),
            1 => Some(Self::LineWise),
            2 => Some(Self::BlockWise),
            _ => None,
        }
    }

    /// The byte ShaDa stores for this type: C's `int` held in a `char`.
    pub(crate) const fn byte(self) -> u8 {
        match self {
            Self::Unknown => 0xff,
            Self::CharWise => 0,
            Self::LineWise => 1,
            Self::BlockWise => 2,
        }
    }
}

crate::flag_set! {
    /// What a handler tells the dispatcher about what it did, in the
    /// command's own [`CmdArg::outcome`].
    pub struct Outcome;

    /// The command is not finished: it left insert mode or a command line
    /// running, so nothing that would start one may run after it.
    const COMMAND_BUSY = 1;
    /// Leave the operator's end where the handler put it.
    const NO_ADJ_OP_END = 2;
}
/// One normal-mode command as the dispatcher hands it to its handler.
#[derive(Debug)]
pub struct CmdArg {
    /// The operator the command is pending on: the normal-mode frame's own,
    /// held in the frame table so `op_pending` can read it from inside
    /// whatever the handler re-enters.
    pub(crate) oap: crate::ops::Op,
    pub cmdchar: Key,
    pub nchar: Key,
    /// `nchar` and its combining characters, encoded, NUL-terminated
    /// (`nchar_len` bytes); empty when `nchar` has none.
    pub nchar_composing: [u8; 32],
    pub nchar_len: usize,
    pub extra_char: Key,
    pub opcount: ::core::ffi::c_int,
    pub count0: ::core::ffi::c_int,
    pub count1: ::core::ffi::c_int,
    pub arg: ::core::ffi::c_int,
    pub outcome: Outcome,
    /// The pattern `/` or `?` read, kept for the redo.
    pub searchbuf: Option<crate::memory::XString>,
}

impl CmdArg {
    /// Back to [`CmdArg::new`]'s state, still pending on the same operator.
    /// Field by field: the dispatcher does this once per command, and
    /// building a whole new value to move over this one costs a copy and a
    /// drop.
    pub(crate) fn reset(&mut self) {
        self.cmdchar = Key::NUL;
        self.nchar = Key::NUL;
        self.nchar_composing = [0; 32];
        self.nchar_len = 0;
        self.extra_char = Key::NUL;
        self.opcount = 0;
        self.count0 = 0;
        self.count1 = 0;
        self.arg = 0;
        self.outcome = Outcome::NONE;
        self.searchbuf = None;
    }

    /// A command with nothing read yet, pending on `op`.
    pub(crate) fn new(op: crate::ops::Op) -> Self {
        CmdArg {
            oap: op,
            cmdchar: Key::NUL,
            nchar: Key::NUL,
            nchar_composing: [0; 32],
            nchar_len: 0,
            extra_char: Key::NUL,
            opcount: 0,
            count0: 0,
            count1: 0,
            arg: 0,
            outcome: Outcome::NONE,
            searchbuf: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct OpArg {
    pub op_type: OpType,
    /// The register the operator reads or writes, unnamed for the default.
    pub regname: crate::register::RegName,
    pub motion_type: MotionType,
    /// The `v`/`V`/CTRL-V typed between the operator and its motion, or NUL.
    pub motion_force: Key,
    pub use_reg_one: bool,
    pub inclusive: bool,
    pub end_adjusted: bool,
    pub start: Pos,
    pub end: Pos,
    pub cursor_start: Pos,
    /// Put the cursor back at `cursor_start` before a yank (`yal`).
    pub restore_cursor: bool,
    pub line_count: i32,
    pub empty: bool,
    pub is_visual: bool,
    /// Started in Visual mode: for `zq`, which ends Visual mode to accept a
    /// motion.
    pub from_visual: bool,
    pub start_vcol: ColNr,
    pub end_vcol: ColNr,
    pub prev_opcount: ::core::ffi::c_int,
    pub prev_count0: ::core::ffi::c_int,
    pub excl_tr_ws: bool,
}

impl OpArg {
    /// All zeros — no pending operator, an empty charwise region.
    ///
    /// This is what `clear_oparg` writes, and what a caller that only wants
    /// `block_prep`'s geometry (`cursor_pos_info`, the register API) starts
    /// from before filling in the two vcols.
    pub const ZERO: Self = OpArg {
        op_type: OpType::Nop,
        regname: crate::register::RegName::UNNAMED,
        motion_type: MotionType::CharWise,
        motion_force: Key::NUL,
        use_reg_one: false,
        inclusive: false,
        end_adjusted: false,
        start: Pos {
            lnum: LineNr::ZERO,
            col: ColNr::ZERO,
            coladd: 0,
        },
        end: Pos {
            lnum: LineNr::ZERO,
            col: ColNr::ZERO,
            coladd: 0,
        },
        cursor_start: Pos {
            lnum: LineNr::ZERO,
            col: ColNr::ZERO,
            coladd: 0,
        },
        restore_cursor: false,
        line_count: 0,
        empty: false,
        is_visual: false,
        from_visual: false,
        start_vcol: ColNr::ZERO,
        end_vcol: ColNr::ZERO,
        prev_opcount: 0,
        prev_count0: 0,
        excl_tr_ws: false,
    };
}

impl Default for OpArg {
    fn default() -> Self {
        Self::ZERO
    }
}
