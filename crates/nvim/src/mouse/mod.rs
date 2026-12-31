//! The mouse: which window and character a screen position names, and what a
//! button does there.
//!
//! Carved by the stage:
//!
//! | child | what |
//! | --- | --- |
//! | [`geom`] | the position a event names, and the family's pure arithmetic |
//! | [`click`] | `%@Func@` click definitions and the popup menu |
//! | [`domouse`] | `do_mouse()`, the Normal/Visual-mode mouse command |
//! | [`scroll`] | the wheel, and the mouse in Insert mode |
//! | [`jump`] | `jump_to_mouse()`, screen position to buffer position |
//! | [`find`] | which window, line and column a screen position names |
//! | [`visual`] | what a click does to the Visual selection |
//!
//! What stays here is the flag alphabet the six share ([`MouseHit`], [`MouseJump`],
//! `MOD_MASK_*`), the word-boundary helpers a double click uses, the tab-page
//! click actions, `setmouse()`, `getmousepos()` and the "longest line" scan
//! `'mousescroll'` needs -- plus the [`Win`] and [`ClickDefs`] wrappers, which
//! are where the family's raw pointers are dereferenced.  Everything below
//! them is safe code.
//!
//! Original: `src/nvim/mouse.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

pub(crate) mod state;
use crate::mbyte::Codepoint;
use crate::strings::has_char;
use crate::types::Handle;
use crate::window::tab_index;
use crate::winlayer::{TabPage, WinId};
use core::ffi::{CStr, c_int};
use std::ffi::CString;

use crate::charset::vim_iswordc;
use crate::cursor::set_leftcol;
use crate::eval::funcs::builtin::EvalFuncData;
use crate::eval::typval::tv_dict_alloc_ret;
use crate::ex_docmd::{tabpage_close, tabpage_close_other};
use crate::global_cell::GlobalCell;
use crate::grid::grid_adjust;
use crate::mbyte::{UTF8LEN_TAB, c_cluster_len, char_at, class_of, cluster_len};
use crate::mouse::state::{MOUSE_COL, MOUSE_ROW};
use crate::narrow::len_as_int;
use crate::normal::defs::CmdArg;
use crate::normal::sel_exclusive;
use crate::optionstr::OptString;
use crate::plines::{VcolEnd, disp_vcol2vcol, getvcols, win_chartabsize};
use crate::search::BACKWARD;
use crate::state::virtual_active;
use crate::statusline::defs::{CellClick, ClickLine};
use crate::statusline::state::TAB_PAGE_CLICK_DEFS;
use crate::statusline::stl_connected;
use crate::types::{ColNr, LineNr, Pos, TypVal, VarNumber};
use crate::ui::state::COLUMNS;
use crate::ui::{ui_check_mouse, ui_cursor_shape};
use crate::window::{
    find_tabpage, tabpage_move, win_drag_status_line, win_drag_vsep_line, win_enter, win_valid,
};
use crate::winlayer::{Buf, Win, first_tab};

// The carve of the transpiled module; see each child's docs.
mod click;
mod domouse;
mod find;
mod geom;
mod jump;
mod scroll;
mod visual;

pub(crate) use self::click::*;
pub(crate) use self::domouse::*;
pub(crate) use self::find::*;
pub(crate) use self::geom::*;
pub(crate) use self::jump::*;
pub(crate) use self::scroll::*;
pub(crate) use self::visual::*;

// ---------------------------------------------------------------------------
// The flag alphabet

crate::flag_set! {
    /// Where a click landed, as [`jump_to_mouse`] and `get_fpos_of_mouse()` report
    /// it; [`NONE`](Self::NONE) when it is nowhere they know.
    pub(crate) struct MouseHit;

    /// In the text of a buffer.
    const BUFFER = 1;
    /// On, or below, a status line.
    const STATUS_LINE = 2;
    /// On a vertical separator.
    const SEP_LINE = 4;
    /// In another part of a window, which another bit names.
    const OTHER_WIN = 8;
    /// The cursor moved.
    const MOVED = 256;
    /// On the `-` in the fold column.
    const FOLD_CLOSE = 512;
    /// On the `+` in the fold column.
    const FOLD_OPEN = 1024;
    /// On the window bar.
    const WINBAR = 2048;
    /// In the 'statuscolumn'.
    const STATUSCOL = 4096;
}

crate::flag_set! {
    /// What [`jump_to_mouse`] may do about the event.
    pub(crate) struct MouseJump;

    /// Stay in the current window.
    const FOCUS = 1;
    /// Start Visual mode before the cursor moves.
    const MAY_VIS = 2;
    /// Do nothing unless the mouse moved.
    const DID_MOVE = 4;
    /// Only record the mouse position.
    const SETPOS = 8;
    /// Stop Visual mode, unless the click is on a status line.
    const MAY_STOP_VIS = 16;
    /// The button was released.
    const RELEASED = 32;
}

/// Which button the event carries, as [`mouse_button`](crate::keycodes::mouse_button)
/// decodes it from the key.
pub(crate) use crate::keycodes::{MOUSE_LEFT, MOUSE_MIDDLE, MOUSE_RIGHT, MOUSE_X1, MOUSE_X2};

/// A wheel event's direction, as `CmdArg::arg` carries it: the one home of
/// these, which Normal mode's command table, Insert mode and the terminal
/// all name.
pub(crate) const MSCR_DOWN: c_int = 0;
pub(crate) const MSCR_UP: c_int = 1;
pub(crate) const MSCR_LEFT: c_int = -1;
pub(crate) const MSCR_RIGHT: c_int = -2;

/// Which of the window's decorations [`jump_to_mouse`] says the click landed
/// on.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Landed {
    pub winbar: bool,
    pub statuscol: bool,
    pub status_line: bool,
    pub global_status_line: bool,
    pub sep_line: bool,
}

impl Landed {
    pub(crate) fn of(hit: MouseHit) -> Self {
        let status_line = hit.has(MouseHit::STATUS_LINE);
        Self {
            winbar: hit.has(MouseHit::WINBAR),
            statuscol: hit.has(MouseHit::STATUSCOL),
            status_line,
            global_status_line: status_line && mouse_in_global_stl(),
            sep_line: hit.has(MouseHit::SEP_LINE),
        }
    }
}

// ---------------------------------------------------------------------------
// The mouse's own state

/// The top line of the window a click moved focus to, remembered so that the
/// double click that follows still counts as one.
static ORIG_TOPLINE: GlobalCell<LineNr> = GlobalCell::new(LineNr::ZERO);
static ORIG_TOPFILL: GlobalCell<c_int> = GlobalCell::new(0);

/// Whether a press was seen; drags and releases without one are ignored.
static GOT_CLICK: GlobalCell<bool> = GlobalCell::new(false);

/// The window a drag started in, whose status line or separator the drag
/// moves.
static DRAGWIN: GlobalCell<Option<WinId>> = GlobalCell::new(None);

/// Reset the window being dragged.  To be called when switching tab page.
pub(crate) fn reset_dragwin() {
    DRAGWIN.set(None);
}

/// Remember the window's top line, so a later double click can tell whether
/// the text moved under the pointer.
fn set_mouse_topline(win: Win) {
    ORIG_TOPLINE.set(win.w_topline());
    ORIG_TOPFILL.set(win.w_topfill());
}

// ---------------------------------------------------------------------------
// The window, as this family reads it
//
// One method per projection off the window pointer or call into a neighbouring
// module, each resting on the promise `Win`'s constructor took.

/// The leftmost and rightmost virtual column two positions span.
fn vcols_between(win: Win, mut first: Pos, mut second: Pos) -> (ColNr, ColNr) {
    getvcols(win, &mut first, &mut second, VcolEnd::InclLinebreak)
}

impl Win {
    /// Whether screen column `col` is inside this window's `'statuscolumn'`,
    /// which sits on the right in a 'rightleft' window.
    fn in_statuscolumn(self, col: c_int) -> bool {
        if self.wo_rl() {
            col >= self.w_view_width() - self.col_off()
        } else {
            col < self.col_off()
        }
    }

    /// Whether `'statuscolumn'` is unset for this window.
    fn statuscolumn_empty(self) -> bool {
        self.read().w_onebuf_opt.wo_stc.first_byte() == 0
    }

    /// Whether the window's status line runs into a window to its right, so
    /// that its last cell is not a vertical separator.
    fn status_line_connected(self) -> bool {
        stl_connected(self)
    }

    /// Make this the current window.  Can make the pointer invalid!
    fn enter(self) {
        win_enter(self, true);
    }

    /// Whether the window is still in the current tab page's list.
    ///
    /// Asked about a window `enter` may already have closed, and by identity
    /// — the handle was taken while it was live, so a window freed and
    /// replaced at the same address answers `false`.
    fn is_valid(self) -> bool {
        win_valid(self.id())
    }

    /// Move this window's status line down by `count` rows.
    fn drag_status_line(self, count: c_int) {
        win_drag_status_line(self, count);
    }

    /// Move this window's vertical separator right by `count` columns.
    fn drag_sep_line(self, count: c_int) {
        win_drag_vsep_line(self, count);
    }
}

/// Which `%@Func@` click definitions a click is read from: one entry per
/// screen column of the line they describe. Named rather than borrowed, and
/// read a definition at a time: the handler a definition names can redraw
/// the line and replace them all.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ClickDefs {
    Tabline,
    Status(Win),
    Winbar(Win),
    /// The `'statuscolumn'` row drawn with this `v:lnum` and `v:virtnum`.
    Statuscol(Win, c_int, c_int),
}

impl ClickDefs {
    /// The tab page line's click definitions, once the tabline has been drawn.
    fn tabline() -> Option<Self> {
        (!TAB_PAGE_CLICK_DEFS.with(|line| line.cells.is_empty())).then_some(Self::Tabline)
    }

    /// Run `f` over the line these definitions are.
    fn with_line<R>(self, f: impl FnOnce(&ClickLine) -> R) -> R {
        match self {
            Self::Tabline => TAB_PAGE_CLICK_DEFS.with(f),
            Self::Status(win) => f(&win.read().w_click_defs.status),
            Self::Winbar(win) => f(&win.read().w_click_defs.winbar),
            Self::Statuscol(win, lnum, virtnum) => {
                let none = ClickLine::default();
                let read = win.read();
                let line = read.w_click_defs.statuscol.get(&(lnum, virtnum));
                let out = f(line.unwrap_or(&none));
                drop(read);
                out
            }
        }
    }

    /// Whether the definitions cover screen column `col`.
    fn covers(self, col: c_int) -> bool {
        usize::try_from(col).is_ok_and(|col| self.with_line(|line| col < line.cells.len()))
    }

    /// The definition recorded for screen column `col`. A column past the
    /// line's end has none: upstream reads past the array there.
    fn at(self, col: c_int) -> CellClick {
        let Ok(col) = usize::try_from(col) else {
            return CellClick::Nothing;
        };
        self.with_line(|line| line.cells.get(col).copied())
            .unwrap_or_default()
    }

    /// A copy of the handler name the definition at `col` names: the
    /// handler may redraw the line and replace the definitions.
    fn func_at(self, col: c_int) -> Option<CString> {
        let CellClick::Call { function, .. } = self.at(col) else {
            return None;
        };
        self.with_line(|line| line.func(function).map(CStr::to_owned))
    }
}

// ---------------------------------------------------------------------------
// Words, for the double click

/// Run `f` over line `lnum` of the current buffer, the terminating NUL
/// included: a click may land on the position just past the last character,
/// and [`mouse_class`] answers for the NUL there.
fn with_line<R>(lnum: LineNr, f: impl FnOnce(&[u8]) -> R) -> R {
    let mut line = Buf::current().lines().line(lnum).to_vec();
    line.push(0);
    f(&line)
}

/// Class of the character at `idx` for the purpose of selection: same class
/// means same word.  0 is blank, 1 a punctuation group, 2 a word character and
/// anything above that a multi-byte word character.
fn mouse_class(line: &[u8], idx: usize) -> c_int {
    let rest = &line[idx..];
    let byte = rest[0];
    if UTF8LEN_TAB[usize::from(byte)] > 1 {
        return class_of(byte, || char_at(rest), &Buf::current().b_chartab());
    }

    if byte == b' ' || byte == b'\t' {
        return 0;
    }
    let c = c_int::from(byte);
    if vim_iswordc(Codepoint::new(c)) {
        return 2;
    }

    // There are a few special cases where we want certain combinations of
    // characters to be considered as a single word.  These are things like
    // "->", "/ *", "*=", "+=", "&=", "<=", ">=", "!=" etc.  Otherwise, each
    // character is in its own class.
    if c != 0 && has_char(c"-+*/%<>&|^!=", Codepoint::new(c)) {
        return 1;
    }
    c
}

/// Bytes the character at `idx` takes, composing characters included.
fn char_len(line: &[u8], idx: usize) -> c_int {
    len_as_int(c_cluster_len(&line[idx..]))
}

/// Bytes `idx` sits past the start of the character it is inside.
fn head_off(line: &[u8], idx: usize) -> c_int {
    len_as_int(crate::mbyte::head_off(line, idx))
}

/// Move `pos` back to the start of the word it is in.
fn find_start_of_word(pos: &mut Pos) {
    with_line(pos.lnum, |line| start_of_word(pos, line));
}

fn start_of_word(pos: &mut Pos, line: &[u8]) {
    let cclass = mouse_class(line, pos.col.as_usize());
    while pos.col > ColNr::ZERO {
        let col = pos.col - 1 - head_off(line, pos.col.as_usize() - 1);
        if mouse_class(line, col.as_usize()) != cclass {
            break;
        }
        pos.col = col;
    }
}

/// Move `pos` forward to the end of the word it is in.  When `'selection'` is
/// "exclusive", to just after the word.
fn find_end_of_word(pos: &mut Pos) {
    with_line(pos.lnum, |line| end_of_word(pos, line));
}

fn end_of_word(pos: &mut Pos, line: &[u8]) {
    let exclusive = sel_exclusive();
    if exclusive && pos.col > ColNr::ZERO {
        pos.col = pos.col - 1 - head_off(line, pos.col.as_usize() - 1);
    }
    let cclass = mouse_class(line, pos.col.as_usize());
    while line[pos.col.as_usize()] != 0 {
        let col = pos.col + char_len(line, pos.col.as_usize());
        if mouse_class(line, col.as_usize()) != cclass {
            if exclusive {
                pos.col = col;
            }
            break;
        }
        pos.col = col;
    }
}

// ---------------------------------------------------------------------------
// The tab page line

/// Move the current tab to the tab in the same column as the mouse, or to the
/// end of the tabline if there is no tab there.
fn move_tab_to_mouse(defs: ClickDefs) {
    // A drag may leave the screen.
    let col = MOUSE_COL.get().min(COLUMNS.get() - 1).max(0);
    // A function's argument counts too: a tab line that calls a function for
    // a label gives it the label's number.
    let tabnr = match defs.at(col) {
        CellClick::Nothing => 0,
        CellClick::SwitchTab(number) | CellClick::CloseTab(number) => number,
        CellClick::Call { argument, .. } => argument,
    };
    // The index is read even where the C would not ask for it, which is a
    // pure walk of the tab page list.
    let current = tab_index(TabPage::current());
    let target = if tabnr <= 0 {
        9999
    } else if tabnr < current {
        tabnr - 1
    } else {
        tabnr
    };
    tabpage_move(target);
}

/// Close tab page `c1`, or the current one when it is 999.
fn mouse_tab_close(c1: c_int) {
    let tp = if c1 == 999 {
        TabPage::current_or_none()
    } else {
        find_tabpage(c1)
    };
    match tp {
        Some(tp) if tp.is_current() => {
            if first_tab().is_some_and(|tp| tp.next().is_some()) {
                tabpage_close(c_int::from(false));
            }
        }
        Some(tp) => tabpage_close_other(tp, c_int::from(false)),
        None => {}
    }
}

// ---------------------------------------------------------------------------
// Horizontal scrolling

/// Length of line `lnum` in screen cells, for horizontal scrolling.  The last
/// character is deliberately not counted.
fn scroll_line_len(win: Win, lnum: LineNr) -> ColNr {
    let mut lines = win.buffer().lines();
    let line = lines.line(lnum);
    let mut at = 0;
    let mut col: ColNr = ColNr::ZERO;
    while at < line.len() {
        let numchar = win_chartabsize(win, &line[at..], col);
        at += cluster_len(&line[at..]);
        if at >= line.len() {
            break; // don't count the last character
        }
        col += numchar;
    }
    drop(line);
    col
}

/// The longest line on screen, closest to the cursor line when several tie.
///
/// Topline and botline can be invalid when displaying is postponed, which is
/// what the range check is for; then only the cursor line is considered.
fn find_longest_lnum(win: Win) -> LineNr {
    let cursor = win.cursor().lnum();
    if !(win.w_topline() <= cursor
        && win.w_botline() > cursor
        && win.w_botline() <= win.buffer().line_count() + 1)
    {
        return cursor;
    }

    let mut ret: LineNr = LineNr::ZERO;
    let mut max: ColNr = ColNr::ZERO;
    for lnum in win.w_topline().up_to(win.w_botline()) {
        let len = scroll_line_len(win, lnum);
        if len > max {
            max = len;
            ret = lnum;
        } else if len == max && (lnum - cursor).abs() < (ret - cursor).abs() {
            ret = lnum;
        }
    }
    ret
}

/// Make a horizontal scroll to `leftcol`.  Answers whether the cursor moved.
fn do_mousescroll_horiz(win: Win, leftcol: ColNr) -> bool {
    if win.wo_wrap() {
        return false; // no horizontal scrolling when wrapping
    }
    if win.w_leftcol() == leftcol {
        return false; // already there
    }

    // When the line of the cursor is too short, move the cursor to the
    // longest visible line.
    if !virtual_active(win) && leftcol > scroll_line_len(win, win.cursor().lnum()) {
        win.cursor().set_lnum(find_longest_lnum(win));
        win.cursor().set_col(ColNr::ZERO);
    }

    set_leftcol(leftcol)
}

// ---------------------------------------------------------------------------
// The drawn screen

/// The virtual column the *drawn screen* records for the clicked cell, and the
/// fold flags it carries.
///
/// `vcols[]` is only meaningful after the window was redrawn -- mainly matters
/// for tests, a user would not click before redrawing -- so the answer is
/// `None` whenever the click is not on a drawn cell of `win`.
fn mouse_check_grid(win: Win) -> (Option<ColNr>, MouseHit) {
    let mut pos = MousePos::current();
    // XXX: this doesn't change `pos.grid` if it is 1, even with multigrid.
    match find_win_inner(&mut pos) {
        Some(found) if found == win && win.w_redr_type() == 0 => {}
        _ => return (None, MouseHit::NONE),
    }

    let (mut start_row, mut start_col) = (0, 0);
    let gp = grid_adjust(win.w_grid(), &mut start_row, &mut start_col);
    let (handle, drawn, rows, cols) = (gp.handle(), gp.is_allocated(), gp.rows(), gp.cols());
    let (row, col) = (pos.row + start_row, pos.col + start_col);
    if handle != Handle::new(pos.grid) || !drawn || row < 0 || row >= rows || col < 0 || col >= cols
    {
        return (None, MouseHit::NONE);
    }
    let vcol = gp.vcol(row, col);
    // Use the virtual column from vcols[], it is accurate also after
    // concealed characters.  -2 and -3 are the fold column's markers.
    const FOLD_OPEN: ColNr = ColNr::new(-2);
    const FOLD_CLOSE: ColNr = ColNr::new(-3);
    let flags = match vcol {
        FOLD_OPEN => MouseHit::FOLD_OPEN,
        FOLD_CLOSE => MouseHit::FOLD_CLOSE,
        _ => MouseHit::NONE,
    };
    ((vcol >= ColNr::ZERO).then_some(vcol), flags)
}

/// A click resolved to a buffer position, as its window is drawn.
#[derive(Debug)]
pub(crate) struct MouseResolved {
    /// The window the click was resolved in.
    pub(crate) win: Win,
    pub(crate) lnum: LineNr,
    /// The raw virtual column.
    pub(crate) vcol: ColNr,
    /// The fold flags the drawn cell carries.
    pub(crate) fold_flags: MouseHit,
    /// The click is below the last line.
    pub(crate) past_bottom: bool,
}

/// Resolves a click at `row`/`col` of `win` to a buffer line and virtual
/// column, as `win` is drawn: the drawn screen's record of the cell when it
/// has one, which is accurate also after concealed characters.
pub(crate) fn mouse_resolve(win: Win, mut row: c_int, mut col: c_int) -> MouseResolved {
    let (col_from_screen, fold_flags) = mouse_check_grid(win);
    let (lnum, past_bottom) = comp_pos(win, &mut row, &mut col);
    let vcol = match col_from_screen {
        Some(disp) => disp_vcol2vcol(win, lnum, disp),
        None => ColNr::new(col),
    };
    MouseResolved {
        win,
        lnum,
        vcol,
        fold_flags,
        past_bottom,
    }
}

// ---------------------------------------------------------------------------
// Entry points

/// Normal and Visual modes implementation for scrolling in direction
/// `cmd_arg.arg`, which is one of the `MSCR_` values.
pub(crate) fn nv_mousescroll(cmd_arg: &mut CmdArg) {
    let old_curwin = Win::current();

    if MOUSE_ROW.get() >= 0 && MOUSE_COL.get() >= 0 {
        // Find the window at the mouse pointer coordinates.
        // NOTE: Must restore "curwin" to "old_curwin" before returning!
        let mut pos = MousePos::current();
        let Some(win) = find_win_inner(&mut pos) else {
            return;
        };
        win.make_current();
        win.buffer().make_current();
    }

    do_mousescroll(cmd_arg);
    Win::current().set_w_redr_status(true);
    // `old_curwin` was live when it was taken and nothing above closes a
    // window, so it is still the window to go back to.
    old_curwin.make_current();
    old_curwin.buffer().make_current();
}

/// Mouse clicks and drags.
pub(crate) fn nv_mouse(cmd_arg: &mut CmdArg) {
    let (op, cmdchar, count1) = (cmd_arg.op(), cmd_arg.cmdchar, cmd_arg.count1);
    do_mouse(Some(op), cmdchar, BACKWARD, count1, false);
}

/// Set UI mouse depending on current mode and `'mouse'`.
///
/// Emits mouse_on/mouse_off UI events (unless `'mouse'` is empty).
pub(crate) fn setmouse() {
    ui_cursor_shape();
    ui_check_mouse();
}

/// `getmousepos()` -- where the pointer last was, in every coordinate system
/// the editor knows.
pub(crate) fn f_getmousepos(_args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    tv_dict_alloc_ret(result);
    let mut d = result.dict_mut().expect("just allocated");
    let mut add = |key: &CStr, value: VarNumber| {
        let _ = d.add_number(key.to_bytes(), value);
    };
    add(c"screenrow", VarNumber::from(MOUSE_ROW.get()) + 1);
    add(c"screencol", VarNumber::from(MOUSE_COL.get()) + 1);

    let mut pos = MousePos::current();
    let mut winid: VarNumber = 0;
    let mut winrow: VarNumber = 0;
    let mut wincol: VarNumber = 0;
    let mut lnum: LineNr = LineNr::ZERO;
    let mut column: VarNumber = 0;
    let mut coladd: i32 = 0;

    if let Some(win) = find_win_inner(&mut pos) {
        // `w_height` / `w_width` here, where the rest of the family reads
        // `w_view_height` / `w_view_width`: upstream's own mixture, kept.
        let height = win.w_height() + win.w_hsep_height() + win.w_status_height();
        // The height is adjusted by 1 when there is a bottom border. This is
        // not necessary for a top border since `row` starts at -1 in that
        // case.
        if pos.row < height + win.w_border_adj()[2] {
            winid = VarNumber::from(win.handle().get());
            // Adjust by 1 for a top/left border.  Summed in the answer's own
            // width rather than in the C's `int`: `nvim_input_mouse` accepts
            // a column up to INT_MAX, and the C's sum then overflows -- which
            // the C wraps on and a checked build of this port traps on.  Both
            // fields are `VarNumber` at the end of it either way.
            winrow = VarNumber::from(pos.row) + 1 + VarNumber::from(win.w_winrow_off());
            wincol = VarNumber::from(pos.col) + 1 + VarNumber::from(win.w_wincol_off());
            if pos.row >= 0 && pos.row < win.w_height() && pos.col >= 0 && pos.col < win.w_width() {
                (lnum, _) = comp_pos(win, &mut pos.row, &mut pos.col);
                let col;
                (col, coladd) = vcol_to_col(win, lnum, ColNr::new(pos.col));
                column = i64::from(col) + 1;
            }
        }
    }

    add(c"winid", winid);
    add(c"winrow", winrow);
    add(c"wincol", wincol);
    add(c"line", i64::from(lnum));
    add(c"column", column);
    add(c"coladd", VarNumber::from(coladd));
}
