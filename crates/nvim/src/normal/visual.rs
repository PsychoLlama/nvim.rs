//! Visual mode: entering and leaving it, and the area two corners describe.
//!
//! The off-by-one rules live here. 'selection' decides whether the character
//! under the far end is part of the selection; `adjust_for_sel` moves the
//! cursor one on so an exclusive selection covers what it looks like it
//! covers, and `unadjust_for_sel` puts that back before anything reads the
//! area again.

#![forbid(unsafe_code)]

use crate::mbyte::Codepoint;
use crate::r#move::WinValid;
use crate::ops::{Op, OpType, adjust_cursor_eol};
use crate::strings::has_key;
use crate::types::Key;
use crate::winlayer::{Buf, Win};
use core::ffi::CStr;

use crate::cursor::{adjust_cursor_col, check_cursor, coladvance, gchar_cursor, inc_cursor};
use crate::drawscreen::state::REDRAW_CMDLINE;
use crate::drawscreen::{
    UPD_INVERTED, UPD_VALID, conceal_check_cursor_line, redraw_curbuf_later, showmode,
};
use crate::fold::fold_adjust_visual;
use crate::global_cell::{field, state_record};
use crate::input::{beep_flush, stuff_empty, typeahead};
use crate::mark::mark_mb_adjustpos;
use crate::mbyte::cluster_len;
use crate::message::state::MSG_SILENT;
use crate::mouse::setmouse;
use crate::mouse::state::MOUSE_DRAGGING;
use crate::normal::defs::{CmdArg, Outcome};
use crate::normal::{
    TAB, V_ISUAL_MODE_ORIG, clear_op_beep, may_clear_cmdline, nv_down, nv_g_cmd, nv_operator,
    nv_right,
};
use crate::option::get_ve_flags;
use crate::option::vars::{P_SEL, p_slm, p_smd};
use crate::options::OPT_VE_FLAG_BLOCK;
use crate::plines::{getvcol, getvcols};
use crate::pos::{equalpos, lt};
use crate::state::mode::{FINISH_OP, MOTION_FORCE};
use crate::state::{may_trigger_modechanged, virtual_active};
use crate::textobject::{
    current_block, current_par, current_quote, current_sent, current_tagblock, current_word,
};
use crate::types::{ColNr, LineNr, Pos};
use core::ffi::c_int;

use crate::memory::XString;
use crate::r#move::{update_curswant_force, update_topline, validate_virtcol};
use crate::register::RegName;

/// Whether 'selection' is "exclusive": the character under the far end of the
/// selection is not part of it.
#[inline(always)]
pub(crate) fn sel_exclusive() -> bool {
    P_SEL.first_byte() == b'e'
}

// ---------------------------------------------------------------------------
// The selection itself

/// The kind of area a selection covers: `v` charwise, `V` linewise, CTRL-V
/// blockwise.
///
/// A newtype over the character rather than an enum, because the value space
/// is not closed. `b_visual.vi_mode` is read back verbatim from an undo file
/// (`undo/file.rs`, `undo_read_4c`) and `gv` copies it into the live mode, so
/// any `c_int` is representable; upstream's chain of equality tests falls
/// through to charwise for anything else, and so does this.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct VisualMode(c_int);

impl VisualMode {
    /// Charwise, entered with `v`.
    pub(crate) const CHAR: Self = Self(Key::ascii(b'v').raw());
    /// Linewise, entered with `V`.
    pub(crate) const LINE: Self = Self(Key::ascii(b'V').raw());
    /// Blockwise, entered with CTRL-V.
    pub(crate) const BLOCK: Self = Self(Key::CTRL_V.raw());
    /// The `NUL` that `VISUAL_RESEL_MODE` and `V_ISUAL_MODE_ORIG` use to mean
    /// "nothing remembered".
    pub(crate) const NONE: Self = Self(0);

    /// The mode a stored character names.
    pub(crate) const fn from_raw(mode: c_int) -> Self {
        Self(mode)
    }

    /// The character `b_visual.vi_mode`, `v:` variables and the undo file
    /// store.
    pub(crate) const fn raw(self) -> c_int {
        self.0
    }

    pub(crate) fn is_char(self) -> bool {
        self == Self::CHAR
    }

    pub(crate) fn is_line(self) -> bool {
        self == Self::LINE
    }

    pub(crate) fn is_block(self) -> bool {
        self == Self::BLOCK
    }
}

/// A Visual or Select selection: one of its two ends, and what kind of area
/// the pair covers.
///
/// The other end is the cursor, which belongs to the window. Holding one of
/// these is what it takes to read the anchor, and [`visual_selection`] is the
/// only thing that makes one -- which is the whole point: upstream leaves
/// `Visual.start` set after a selection ends and guards every read of it with
/// a separate `Visual.active`, an invariant no reader is obliged to honour.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VisualSelection {
    /// Upstream's `Visual.start`: where the selection was started.
    pub(crate) anchor: Pos,
    pub(crate) mode: VisualMode,
}

/// A selection's kind and size without its place: as many lines and
/// columns from wherever the cursor is, which is what `{count}v` and `gv`'s
/// reselect apply again. Upstream's `VisualExtent`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct VisualExtent {
    /// `v`, `V` or CTRL-V; [`VisualMode::NONE`] when nothing is remembered.
    pub(crate) mode: VisualMode,
    /// How many lines.
    pub(crate) line_count: i32,
    /// How many columns, or the end column (`MAXCOL`: to the end of the line).
    pub(crate) vcol: ColNr,
}

state_record! {
    /// Visual and Select mode: the live (or last) selection and what its
    /// commands leave for the next one. Upstream's `VisualState Visual`,
    /// which upstream keeps as one record so that a nested command can put
    /// the whole of it aside and back ([`VisualState::snapshot`]).
    ///
    /// The anchor, the flag, the kind and the Select bit are private: read
    /// them through [`visual_selection`] and its siblings. The anchor
    /// outlives the flag on purpose, because upstream's does: ending a
    /// selection only lowers the flag, and a dozen places lower it and put
    /// it back around code that must not see a selection (a `:normal`
    /// inside a statusline expression, the autocommand window, a scroll)
    /// and expect the anchor to still be there afterwards. Only
    /// [`visual_selection`] hands the anchor and the kind out together, and only while
    /// the flag is up.
    #[derive(Clone)]
    pub(crate) struct VisualState in VISUAL as VisualField;

    /// Where the selection was started (upstream's `Visual.start`).
    VISUAL_START: Pos = Pos::NOWHERE;
    /// A Visual or Select selection is up (`Visual.active`).
    VISUAL_ACTIVE: bool = false;
    /// It is a Select-mode one (`Visual.select`).
    VISUAL_SELECT: bool = false;
    /// The register Select mode puts replaced text in.
    pub(crate) VISUAL_SELECT_REG: RegName = RegName::UNNAMED;
    /// An exclusive Select-mode selection was adjusted by one.
    pub(crate) VISUAL_SELECT_EXCLU_ADJ: bool = false;
    /// Go back to Select mode when the CTRL-O command is done.
    pub(crate) VISUAL_RESTART_SELECT: c_int = 0;
    /// Restart the selection after a Select-mode mapping or menu.
    pub(crate) VISUAL_RESELECT: c_int = 0;
    /// The kind of area it covers (`Visual.mode`).
    VISUAL_MODE: VisualMode = VisualMode::CHAR;
    /// A flush discarded the keys of a `.` that was replaying a Visual
    /// operator, with the selection up: end Visual mode when the command
    /// ends (not inside the flush, where its autocommands would run inside a
    /// message or the typeahead read).
    pub(crate) VISUAL_NEED_END: bool = false;
    /// The previous Visual area, for `gv`, `{count}v` and `.`.
    pub(crate) VISUAL_RESEL: VisualExtent = VisualExtent {
        mode: VisualMode::NONE,
        line_count: 0,
        vcol: ColNr::ZERO,
    };
}

/// [`VISUAL_RESEL`]'s kind, as a selector of its own.
pub(crate) const VISUAL_RESEL_MODE: VisualField<VisualMode> =
    field!(VisualState, VISUAL_RESEL.mode);
/// [`VISUAL_RESEL`]'s line count.
pub(crate) const VISUAL_RESEL_LINE_COUNT: VisualField<i32> =
    field!(VisualState, VISUAL_RESEL.line_count);
/// [`VISUAL_RESEL`]'s column count or end column.
pub(crate) const VISUAL_RESEL_VCOL: VisualField<ColNr> = field!(VisualState, VISUAL_RESEL.vcol);

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the save and restore around a nested command")
)]
impl VisualState {
    /// The whole state, to put back with [`restore`](Self::restore).
    pub(crate) fn snapshot() -> Self {
        VISUAL.with(Self::clone)
    }

    /// Make `self` the state again.
    pub(crate) fn restore(self) {
        VISUAL.set(self);
    }
}

/// The selection, or `None` when there is none.
///
/// This is the read to prefer: it cannot answer an anchor that no selection
/// is using.
pub(crate) fn visual_selection() -> Option<VisualSelection> {
    VISUAL_ACTIVE.get().then(|| VisualSelection {
        anchor: VISUAL_START.get(),
        mode: VISUAL_MODE.get(),
    })
}

/// Whether a Visual or Select selection is up (upstream's `Visual.active`).
pub(crate) fn visual_active() -> bool {
    VISUAL_ACTIVE.get()
}

/// Raise or lower the flag without disturbing the selection under it.
///
/// The savers -- `CtxSwitch`, the statusline, `:normal`,
/// paste, a page scroll -- restore the flag alone, so this deliberately does
/// not take a whole selection.
pub(crate) fn set_visual_active(active: bool) {
    VISUAL_ACTIVE.set(active);
}

/// The kind of the selection, live or last (upstream's `Visual.mode`).
pub(crate) fn visual_mode() -> VisualMode {
    VISUAL_MODE.get()
}

pub(crate) fn set_visual_mode(mode: VisualMode) {
    VISUAL_MODE.set(mode);
}

/// Whether the selection is a Select-mode one (upstream's `Visual.select`).
pub(crate) fn visual_select() -> bool {
    VISUAL_SELECT.get()
}

pub(crate) fn set_visual_select(select: bool) {
    VISUAL_SELECT.set(select);
}

/// The stored anchor, whether or not a selection is up.
///
/// Upstream's bare `Visual.start`. Prefer [`visual_selection`], which cannot
/// hand back an anchor nothing is selecting; this is for the callers that
/// reach the anchor with the flag tested somewhere further up the call
/// stack.
pub(crate) fn visual_anchor() -> Pos {
    VISUAL_START.get()
}

pub(crate) fn set_visual_anchor(anchor: Pos) {
    VISUAL_START.set(anchor);
}

/// Whether any selection has been made since startup.
///
/// `reg_match_visual` (`\%V`) asks this as `VIsual.lnum == 0`, and asks it of
/// the *global* anchor rather than of the current buffer's remembered area --
/// so `\%V` in a buffer that has never been in Visual mode still matches
/// nothing until some buffer has.
pub(crate) fn visual_ever_started() -> bool {
    VISUAL_START.get().lnum != LineNr::ZERO
}

/// Read-modify-write of the anchor.
///
/// The anchor is handed to `f` as a *copy* and put back afterwards, rather
/// than borrowed out of the cell: the callers run buffer code and, through
/// `has_folding`, 'foldexpr' -- user code that reads the same state -- so a
/// borrow held across them would be reentrant.
pub(crate) fn with_visual_anchor<R>(f: impl FnOnce(&mut Pos) -> R) -> R {
    let mut anchor = visual_anchor();
    let r = f(&mut anchor);
    set_visual_anchor(anchor);
    r
}

// ---------------------------------------------------------------------------
// Entering and leaving

/// Leave Visual mode, remembering the selection for `gv` and `'<`/`'>`.
pub(crate) fn end_visual_mode() {
    VISUAL_SELECT_EXCLU_ADJ.set(false);
    set_visual_active(false);
    setmouse();
    MOUSE_DRAGGING.set(0);
    Buf::current().edit().b_visual.vi_mode = visual_mode().raw();
    Buf::current().edit().b_visual.vi_start = visual_anchor();
    Buf::current().edit().b_visual.vi_end = Win::current().w_cursor();
    Buf::current().edit().b_visual.vi_curswant = Win::current().w_curswant();
    Buf::current().set_b_visual_mode_eval(visual_mode().raw());
    if !virtual_active(Win::current()) {
        Win::current().cursor().set_coladd(0);
    }
    may_clear_cmdline();
    adjust_cursor_eol();
    may_trigger_modechanged();
}

/// Leave Visual mode and forget the selection, so `gv` will not bring it back.
pub(crate) fn reset_visual_and_resel() {
    if visual_active() {
        end_visual_mode();
        redraw_curbuf_later(UPD_INVERTED);
    }
    VISUAL_RESELECT.set(0);
}

/// As [`reset_visual_and_resel`], but only when there was a selection.
pub(crate) fn reset_visual() {
    if visual_active() {
        end_visual_mode();
        redraw_curbuf_later(UPD_INVERTED);
        VISUAL_RESELECT.set(0);
    }
}

/// Put back the Visual mode `v_visop` forced to linewise for an uppercase
/// operator.
pub(crate) fn restore_visual_mode() {
    if V_ISUAL_MODE_ORIG.get() != VisualMode::NONE {
        Buf::current().edit().b_visual.vi_mode = V_ISUAL_MODE_ORIG.get().raw();
        V_ISUAL_MODE_ORIG.set(VisualMode::NONE);
    }
}

/// The text a Visual selection covers, for a command that wants it as a
/// string rather than as an operator target.
///
/// The rest of the selection's line is carried, not just the selected bytes:
/// `grab_file_name` looks at the two bytes *after* the selection to find a
/// `:123` line number, which is what upstream's pointer into the buffer's own
/// line let it do. It is a copy, because every caller goes on to run a
/// command with it.
#[derive(Debug)]
pub(crate) struct VisualText {
    /// The line from the selection's first byte on.
    line: XString,
    /// How many of those bytes the selection covers.
    len: usize,
}

impl VisualText {
    /// The selected bytes.
    ///
    /// Clamped to the line: a blockwise selection over a short line names
    /// more columns than the line has, and upstream read the buffer's own
    /// bytes past its terminator to answer that.
    pub(crate) fn selected(&self) -> &[u8] {
        &self.line[..self.len.min(self.line.len())]
    }

    /// The selection and everything after it on its line, NUL-terminated.
    pub(crate) fn to_end_of_line(&self) -> &CStr {
        self.line.as_cstr()
    }

    /// How many bytes the selection covers.
    pub(crate) fn len(&self) -> usize {
        self.len
    }
}

/// The text the Visual selection covers, or `None` for a selection spanning
/// more than one line -- which is not a name, and which beeps when this was
/// given an operator to clear. Leaves Visual mode either way it succeeds.
pub(crate) fn get_visual_text(cmd_arg: Option<&mut CmdArg>) -> Option<VisualText> {
    if !visual_mode().is_line() {
        unadjust_for_sel();
    }
    let anchor = visual_anchor();
    let cursor = Win::current().w_cursor();
    if anchor.lnum != cursor.lnum {
        if let Some(command) = cmd_arg {
            clear_op_beep(command.op());
        }
        return None;
    }

    let mut lines = Buf::current().lines();
    let line = lines.line(cursor.lnum);
    // The earlier of the two ends is the start; the length is the column
    // difference, inclusive.
    let (at, mut len) = if visual_mode().is_line() {
        (ColNr::ZERO, line.len())
    } else if lt(cursor, anchor) {
        (
            cursor.col,
            usize::try_from(anchor.col - cursor.col + 1).unwrap_or(usize::MAX),
        )
    } else {
        (
            anchor.col,
            usize::try_from(cursor.col - anchor.col + 1).unwrap_or(usize::MAX),
        )
    };
    let from = usize::try_from(at).unwrap_or(0).min(line.len());
    let tail = &line[from..];

    if !visual_mode().is_line() {
        if tail.is_empty() {
            len = 0;
        }
        // The last character may be multibyte; take the rest of it.
        //
        // A cluster length of 0 -- the selection ending on the line's own
        // terminator, which a blockwise selection over a short line does --
        // takes one *off* the length, upstream adding `0 - 1` as a `size_t`.
        // Kept wrapping, deliberately.
        if len > 0 {
            let last = if len - 1 < tail.len() {
                cluster_len(&tail[len - 1..])
            } else {
                0
            };
            len = len.wrapping_add(last.wrapping_sub(1));
        }
    }
    let text = VisualText {
        line: XString::from_bytes(tail),
        len,
    };
    drop(line);
    reset_visual_and_resel();
    Some(text)
}

/// Swap the two ends of the selection.
///
/// `o` swaps them outright. `O` in blockwise mode swaps only the *columns*,
/// which means moving both ends -- and the second half of this only runs when
/// the first attempt left the cursor where it started, which happens when the
/// two columns are the same width.
pub(crate) fn v_swap_corners(cmdchar: Key) {
    // Only the blockwise `O` path below reads this; the charwise path returns
    // first, having set the anchor itself.
    let mut anchor = visual_anchor();
    if !cmdchar.is('O') || !visual_mode().is_block() {
        let old_cursor = Win::current().w_cursor();
        Win::current().set_w_cursor(visual_anchor());
        set_visual_anchor(old_cursor);
        Win::current().set_w_set_curswant(true);
        return;
    }

    let mut old_cursor = Win::current().w_cursor();
    let (left, mut right) = getvcols(Win::current(), &mut old_cursor, &mut anchor);
    Win::current().cursor().set_lnum(visual_anchor().lnum);
    coladvance(Win::current(), left);
    set_visual_anchor(Win::current().w_cursor());
    Win::current().cursor().set_lnum(old_cursor.lnum);
    Win::current().set_w_curswant(right);
    // An exclusive selection ends one past the last column it covers.
    if old_cursor.lnum >= visual_anchor().lnum && sel_exclusive() {
        Win::current().set_w_curswant(Win::current().w_curswant() + 1);
    }
    coladvance(Win::current(), Win::current().w_curswant());

    // Nothing moved: the block's two columns are the same width, so swap
    // them the other way round instead.
    if Win::current().cursor().col() == old_cursor.col
        && (!virtual_active(Win::current())
            || Win::current().cursor().coladd() == old_cursor.coladd)
    {
        Win::current().cursor().set_lnum(visual_anchor().lnum);
        if old_cursor.lnum <= visual_anchor().lnum && sel_exclusive() {
            right += 1;
        }
        coladvance(Win::current(), right);
        set_visual_anchor(Win::current().w_cursor());
        Win::current().cursor().set_lnum(old_cursor.lnum);
        coladvance(Win::current(), left);
        Win::current().set_w_curswant(left);
    }
}

/// An operator typed in Visual mode, as the pairs of "what was typed" and
/// "what it means".
///
/// Upstream spells this as the string `"YyDdCcxdXdAAIIrr"` and finds the
/// character with `strchr`, taking the byte after it.
const VISUAL_OPS: [(u8, u8); 8] = [
    (b'Y', b'y'),
    (b'D', b'd'),
    (b'C', b'c'),
    (b'x', b'd'),
    (b'X', b'd'),
    (b'A', b'A'),
    (b'I', b'I'),
    (b'r', b'r'),
];

/// Run an operator typed in Visual mode.
///
/// An uppercase one forces the selection linewise -- except in blockwise
/// mode, where `C` and `D` instead extend every line to its end.
pub(crate) fn v_visop(cmd_arg: &mut CmdArg) {
    if cmd_arg
        .cmdchar
        .as_byte()
        .is_some_and(|b| b.is_ascii_uppercase())
    {
        if !visual_mode().is_block() {
            V_ISUAL_MODE_ORIG.set(visual_mode());
            set_visual_mode(VisualMode::LINE);
        } else if cmd_arg.cmdchar.is('C') || cmd_arg.cmdchar.is('D') {
            Win::current().set_w_curswant(ColNr::MAX);
        }
    }
    let typed = cmd_arg.cmdchar.as_byte().unwrap_or(0);
    cmd_arg.cmdchar = Key::byte(
        VISUAL_OPS
            .iter()
            .find(|(from, _)| *from == typed)
            .expect("v_visop is only reached for a character in VISUAL_OPS")
            .1,
    );
    nv_operator(cmd_arg);
}

/// Reselect the previous selection, `count` times as large.
///
/// Only reached with a count: `3v` means "three times whatever was selected
/// last". The line count and the column count multiply separately, which is
/// why the charwise and blockwise cases are spelled out.
fn reselect_scaled(cmd_arg: &mut CmdArg) {
    set_visual_anchor(Win::current().w_cursor());
    set_visual_active(true);
    VISUAL_RESELECT.set(1);
    if cmd_arg.arg == 0 {
        may_start_select(Key::ascii(b'c'));
    }
    setmouse();
    if p_smd() && MSG_SILENT.get() == 0 {
        REDRAW_CMDLINE.set(true);
    }
    // The count multiplies the size of the remembered selection, and it
    // is user input: `999999999v` after a three-column selection
    // overflows. Upstream does this arithmetic in C, where it wraps, and
    // `check_cursor`/`coladvance` clamp whatever comes out -- so wrapping
    // is both what the C produces and safe. The transpile used Rust's
    // checked operators here and aborted the debug build instead.
    if !VISUAL_RESEL_MODE.get().is_char() || VISUAL_RESEL_LINE_COUNT.get() > 1 {
        Win::current().cursor().set_lnum(LineNr::new(
            Win::current().cursor().lnum().get().wrapping_add(
                VISUAL_RESEL_LINE_COUNT
                    .get()
                    .wrapping_mul(cmd_arg.count0)
                    .wrapping_sub(1),
            ),
        ));
        check_cursor(Win::current());
    }
    set_visual_mode(VISUAL_RESEL_MODE.get());

    if visual_mode().is_char() {
        if VISUAL_RESEL_LINE_COUNT.get() <= 1 {
            update_curswant_force();
            let count0 = cmd_arg.count0;
            let extra = VISUAL_RESEL_VCOL.get().get().wrapping_mul(count0);
            Win::current().set_w_curswant(ColNr::new(
                Win::current().w_curswant().get().wrapping_add(extra),
            ));
            if !sel_exclusive() {
                Win::current().set_w_curswant(Win::current().w_curswant() - 1);
            }
        } else {
            Win::current().set_w_curswant(VISUAL_RESEL_VCOL.get());
        }
        coladvance(Win::current(), Win::current().w_curswant());
    }

    if VISUAL_RESEL_VCOL.get() == ColNr::MAX {
        Win::current().set_w_curswant(ColNr::MAX);
        coladvance(Win::current(), ColNr::MAX);
    } else if visual_mode().is_block() {
        // The width is measured from the *start* line, so the cursor goes
        // there while 'curswant' is recomputed and comes back after.
        let lnum = Win::current().cursor().lnum();
        Win::current().cursor().set_lnum(visual_anchor().lnum);
        // Measured with Visual on: a Tab under the anchor counts from its
        // first column then, not its last as the cached column (taken in
        // Normal mode, at this very position) says. Upstream reuses the
        // cached one and selects a Tab's width too much.
        Win::current().set_w_valid(Win::current().w_valid().without(WinValid::VIRTCOL));
        update_curswant_force();
        Win::current().set_w_curswant(ColNr::new(
            Win::current().w_curswant().get().wrapping_add(
                VISUAL_RESEL_VCOL
                    .get()
                    .get()
                    .wrapping_mul(cmd_arg.count0)
                    .wrapping_sub(1),
            ),
        ));
        Win::current().cursor().set_lnum(lnum);
        if sel_exclusive() {
            Win::current().set_w_curswant(Win::current().w_curswant() + 1);
        }
        coladvance(Win::current(), Win::current().w_curswant());
    } else {
        Win::current().set_w_set_curswant(true);
    }
    redraw_curbuf_later(UPD_INVERTED);
}

/// `v`, `V`, `CTRL-V` and their Select-mode twins.
///
/// Keeps the raw signature: this is an `NV_CMD_TABLE` row's handler, so `NvFunc`
/// fixes it.
pub(crate) fn nv_visual(cmd_arg: &mut CmdArg) {
    if cmd_arg.cmdchar == Key::CTRL_Q {
        cmd_arg.cmdchar = Key::CTRL_V;
    }
    // After an operator these are not commands but a forced motion kind:
    // `dv`, `dV`, `d CTRL-V`.
    if cmd_arg.op().op_type() != OpType::Nop {
        cmd_arg.op().edit().motion_force = cmd_arg.cmdchar;
        MOTION_FORCE.set(cmd_arg.op().motion_force());
        FINISH_OP.set(false);
        return;
    }

    set_visual_select(cmd_arg.arg != 0);
    if visual_active() {
        // The same key again leaves Visual mode; a different one switches
        // to that kind of selection.
        if visual_mode() == VisualMode::from_raw(cmd_arg.cmdchar.raw()) {
            end_visual_mode();
        } else {
            set_visual_mode(VisualMode::from_raw(cmd_arg.cmdchar.raw()));
            showmode();
            may_trigger_modechanged();
        }
        redraw_curbuf_later(UPD_INVERTED);
    } else if cmd_arg.count0 > 0 && VISUAL_RESEL_MODE.get() != VisualMode::NONE {
        reselect_scaled(cmd_arg);
    } else {
        if cmd_arg.arg == 0 {
            may_start_select(Key::ascii(b'c'));
        }
        n_start_visual_mode(cmd_arg.cmdchar);
        // An exclusive selection needs one more character to cover the
        // same text, so the count is raised before it is spent.
        if !visual_mode().is_line() && sel_exclusive() {
            cmd_arg.count1 += 1;
        } else {
            VISUAL_SELECT_EXCLU_ADJ.set(false);
        }
        // A count means "select this many characters or lines".
        if cmd_arg.count0 > 0 && {
            cmd_arg.count1 -= 1;
            cmd_arg.count1 > 0
        } {
            if visual_mode().is_char() || visual_mode().is_block() {
                nv_right(cmd_arg);
            } else if visual_mode().is_line() {
                nv_down(cmd_arg);
            }
        }
    }
}

/// Start a charwise selection because a shifted key was pressed.
pub(crate) fn start_selection() {
    may_start_select(Key::ascii(b'k'));
    n_start_visual_mode(Key::ascii(b'v'));
}

/// Decide between Visual and Select mode for a selection about to start.
///
/// `c` says how it is starting -- 'k'ey, 'm'ouse or 'c'ommand -- and
/// 'selectmode' says which of those mean Select. A command-started selection
/// only counts as typed when nothing is being replayed.
pub(crate) fn may_start_select(c: Key) {
    let by_selectmode = p_slm(|value| has_key(value, c));
    let typed = c.is('o') || (stuff_empty() && typeahead().maplen() == 0);
    set_visual_select(typed && by_selectmode);
}

/// Enter Visual mode of kind `c` at the cursor.
pub(crate) fn n_start_visual_mode(c: Key) {
    set_visual_mode(VisualMode::from_raw(c.raw()));
    set_visual_active(true);
    VISUAL_RESELECT.set(1);
    // A block selection starting inside a TAB starts at the column the
    // cursor is displayed at, not at the TAB's first column.
    if c == Key::CTRL_V
        && get_ve_flags(Win::current()) & OPT_VE_FLAG_BLOCK != 0
        && gchar_cursor() == TAB
    {
        validate_virtcol(Win::current());
        coladvance(Win::current(), Win::current().w_virtcol());
    }
    set_visual_anchor(Win::current().w_cursor());
    fold_adjust_visual();
    may_trigger_modechanged();
    setmouse();
    conceal_check_cursor_line();
    if p_smd() && MSG_SILENT.get() == 0 {
        REDRAW_CMDLINE.set(true);
    }
    // Seed the "what was highlighted last time" pair so the first redraw
    // has something to compare against.
    if Win::current().w_redr_type() < UPD_INVERTED {
        Win::current().set_w_old_cursor_lnum(Win::current().cursor().lnum());
        Win::current().set_w_old_visual_lnum(Win::current().cursor().lnum());
    }
    redraw_curbuf_later(UPD_VALID);
}

/// `gv`: select what was selected last.
///
/// Doing it while a selection is up *swaps* the two, so `gv` twice comes back
/// where it started.
pub(crate) fn nv_gv_cmd(cmd_arg: &mut CmdArg) {
    let buf = Buf::current();
    let last = buf.b_visual();
    if last.vi_start.lnum == LineNr::ZERO
        || last.vi_start.lnum > buf.line_count()
        || last.vi_end.lnum == LineNr::ZERO
    {
        beep_flush();
        return;
    }

    let tpos = last.vi_end;
    if visual_active() {
        // The selection that is up becomes the one `gv` comes back to.
        let mode = visual_mode();
        set_visual_mode(VisualMode::from_raw(last.vi_mode));
        buf.edit().b_visual.vi_mode = mode.raw();
        buf.set_b_visual_mode_eval(mode.raw());
        let curswant = Win::current().w_curswant();
        Win::current().set_w_curswant(last.vi_curswant);
        buf.edit().b_visual.vi_curswant = curswant;
        buf.edit().b_visual.vi_end = Win::current().w_cursor();
        Win::current().set_w_cursor(last.vi_start);
        buf.edit().b_visual.vi_start = visual_anchor();
    } else {
        set_visual_mode(VisualMode::from_raw(last.vi_mode));
        Win::current().set_w_curswant(last.vi_curswant);
        Win::current().set_w_cursor(last.vi_start);
    }

    set_visual_active(true);
    VISUAL_RESELECT.set(1);
    // Both ends are checked against the buffer: it may have shrunk since.
    check_cursor(Win::current());
    set_visual_anchor(Win::current().w_cursor());
    Win::current().set_w_cursor(tpos);
    check_cursor(Win::current());
    update_topline(Win::current());
    if cmd_arg.arg != 0 {
        set_visual_select(true);
        VISUAL_SELECT_REG.set(RegName::UNNAMED);
    } else {
        may_start_select(Key::ascii(b'c'));
    }
    setmouse();
    redraw_curbuf_later(UPD_INVERTED);
    showmode();
}

/// Make an exclusive selection cover the character the cursor is on, so the
/// operator about to run sees what the highlight showed.
pub(crate) fn adjust_for_sel(cmd_arg: &mut CmdArg) {
    if visual_active()
        && cmd_arg.op().inclusive()
        && sel_exclusive()
        && gchar_cursor() != Codepoint::NUL
        && lt(visual_anchor(), Win::current().w_cursor())
    {
        inc_cursor();
        cmd_arg.op().edit().inclusive = false;
        VISUAL_SELECT_EXCLU_ADJ.set(true);
    }
}

/// Undo [`adjust_for_sel`] on whichever end is the later one.
///
/// Answers whether the position moved to the previous line.
pub(crate) fn unadjust_for_sel() -> bool {
    if sel_exclusive() && !equalpos(visual_anchor(), Win::current().w_cursor()) {
        if lt(visual_anchor(), Win::current().w_cursor()) {
            return Win::current().cursor().modify(unadjust_for_sel_inner);
        }
        return with_visual_anchor(unadjust_for_sel_inner);
    }
    false
}

/// Move one position back, across a line break if there is nothing else left.
///
/// Answers whether it crossed one.
pub(crate) fn unadjust_for_sel_inner(pos: &mut Pos) -> bool {
    VISUAL_SELECT_EXCLU_ADJ.set(false);
    if pos.coladd > 0 {
        pos.coladd -= 1;
    } else if pos.col > ColNr::ZERO {
        pos.col -= 1;
        mark_mb_adjustpos(Buf::current(), pos);
        // Inside a TAB, stepping back a byte means stepping to the last
        // screen column the TAB covers.
        if virtual_active(Win::current()) {
            let (cs, _, ce) = getvcol(Win::current(), pos);
            pos.coladd = ce - cs;
        }
    } else if pos.lnum > LineNr::ONE {
        pos.lnum -= 1;
        pos.col = Buf::current().lines().line_len(pos.lnum);
        return true;
    }
    false
}

/// `gh`, `gH`, `g CTRL-H`: Select mode, either fresh or from a reselection.
pub(crate) fn nv_select(cmd_arg: &mut CmdArg) {
    if visual_active() {
        set_visual_select(true);
        VISUAL_SELECT_REG.set(RegName::UNNAMED);
    } else if VISUAL_RESELECT.get() != 0 {
        // Re-enter through `gv`, which is where the reselection lives.
        cmd_arg.nchar = Key::ascii(b'v');
        cmd_arg.arg = 1;
        nv_g_cmd(cmd_arg);
    }
}

/// A text object: `iw`, `a(`, `it` and the rest.
///
/// 'matchpairs' is forced to the four bracket pairs for the duration, because
/// a text object's idea of a block is fixed and must not follow the option.
pub(crate) fn nv_object(cmd_arg: &mut CmdArg) {
    let include = !cmd_arg.cmdchar.is('i');
    let mps_save = Buf::current()
        .edit()
        .b_p_mps
        .replace(XString::from_cstr(c"(:),{:},[:],<:>"));

    let op = cmd_arg.op();
    let n = cmd_arg.count1;
    let found = match cmd_arg.nchar.as_byte().unwrap_or(0) {
        b'w' => op.on_copy(|op| current_word(op, n, include, false).is_ok()),
        b'W' => op.on_copy(|op| current_word(op, n, include, true).is_ok()),
        b'b' | b'(' | b')' => block(op, n, include, '(', ')'),
        b'B' | b'{' | b'}' => block(op, n, include, '{', '}'),
        b'[' | b']' => block(op, n, include, '[', ']'),
        b'<' | b'>' => block(op, n, include, '<', '>'),
        b't' => {
            // A tag block's end is already where it should be; the
            // operator must not push it back over the closing tag.
            cmd_arg.outcome |= Outcome::NO_ADJ_OP_END;
            op.on_copy(|op| current_tagblock(op, n, include).is_ok())
        }
        b'p' => op.on_copy(|op| current_par(op, n, include, b'p').is_ok()),
        b's' => op.on_copy(|op| current_sent(op, n, include).is_ok()),
        b'"' | b'\'' | b'`' => {
            let quote = cmd_arg.nchar;
            op.on_copy(|op| current_quote(op, n, include, quote.raw()).is_ok())
        }
        _ => false,
    };

    Buf::current().edit().b_p_mps = mps_save;
    if !found {
        clear_op_beep(op);
    }
    adjust_cursor_col();
    Win::current().set_w_set_curswant(true);
}

/// The `i(`/`a{`-family text object: the block `open`..`close` around the
/// cursor, `n` levels out.
fn block(op: Op, n: c_int, include: bool, open: char, close: char) -> bool {
    op.on_copy(|op| {
        current_block(
            op,
            n,
            include,
            Codepoint::from(open),
            Codepoint::from(close),
        )
        .is_ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_cell::editor_state_lock;

    #[test]
    fn a_snapshot_puts_the_whole_visual_state_back() {
        let _lock = editor_state_lock();
        let outer = VisualState::snapshot();
        set_visual_active(!outer.VISUAL_ACTIVE);
        set_visual_mode(VisualMode::BLOCK);
        VISUAL_RESEL_LINE_COUNT.set(outer.VISUAL_RESEL.line_count + 2);
        let inner = VisualState::snapshot();

        outer.clone().restore();
        assert_eq!(visual_active(), outer.VISUAL_ACTIVE);
        assert_eq!(visual_mode(), outer.VISUAL_MODE);
        assert_eq!(VISUAL_RESEL.get().line_count, outer.VISUAL_RESEL.line_count);

        inner.restore();
        assert_eq!(visual_active(), !outer.VISUAL_ACTIVE);
        assert!(visual_mode().is_block());
        assert_eq!(
            VISUAL_RESEL_LINE_COUNT.get(),
            outer.VISUAL_RESEL.line_count + 2
        );
        outer.restore();
    }
}
