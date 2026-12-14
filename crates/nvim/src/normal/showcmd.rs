//! The 'showcmd' area: the partial command echoed while it is still being
//! typed, and the size of the Visual selection while there is one.
//!
//! `add_to_showcmd` runs once per keystroke, so everything here follows the
//! per-key rules: no iterator adaptors on a path a character takes. The text
//! itself is a [`ShowCmd`] value -- the C `[char; SHOWCMD_BUFLEN]` with its
//! length beside it -- which the cell hands out by copy, so no caller holds
//! a borrow of it across the redraw the display functions run.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::charset::transchar_key;
use crate::input::state::VGETC_BUSY;
use crate::keycodes::SpecialKey;
use crate::mcursor::{mc_replaying, mc_showcmd};
use crate::types::Key;
use crate::winlayer::{Buf, Win};

use crate::charset::vim_isprintc;
use crate::cstr;
use crate::drawscreen::setcursor;
use crate::drawscreen::state::{REDRAW_TABLINE, SC_COL};
use crate::ex_docmd::state::EX_NORMAL_BUSY;
use crate::global_cell::GlobalCell;
use crate::grid::{grid_line_flush, grid_line_puts, grid_line_start};
use crate::input::char_avail;
use crate::input::state::KEY_STUFFED;
use crate::mbyte::{cluster_len, encode_char};
use crate::message::state::MSG_SILENT;
use crate::message::{msg_grid_validate, msg_grid_view};
use crate::normal::{
    SHOWCMD_BUFLEN, SHOWCMD_COLS, SHOWCMD_IS_CLEAR, SHOWCMD_VISUAL, VisualSelection,
    visual_selection,
};
use crate::option::vars::{P_SBR, P_SEL, p_ch, p_sc, p_sloc};
use crate::plines::{VcolEnd, getvcols};
use crate::pos::lt;
use crate::statusline::{draw_tabline, hl_attr, win_redr_status};
use crate::types::{ApiString, LineNr, Object, OptInt};
use crate::ui::state::ROWS;
use crate::ui::{ui_call_msg_showcmd, ui_has};
use core::ffi::{CStr, c_int};

use crate::highlight_group::HLF_MSG;
use crate::ui::state::UI_MESSAGES;

/// The 'showcmd' text: at most `SHOWCMD_BUFLEN - 1` bytes and the
/// terminator C consumers still expect, carried by value.
///
/// The C buffer was a shared global with no length, so every reader had to
/// walk it for one and any writer reached from a redraw could move the text
/// under a reader. Owning it as a `Copy` value retires both.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ShowCmd {
    /// `len` bytes of text, then a NUL, then whatever the last longer text
    /// left behind.
    chars: [u8; SHOWCMD_BUFLEN as usize],
    len: usize,
}

impl ShowCmd {
    /// The longest text that fits, terminator excluded.
    const CAP: usize = SHOWCMD_BUFLEN as usize - 1;

    const fn new() -> Self {
        Self {
            chars: [0; SHOWCMD_BUFLEN as usize],
            len: 0,
        }
    }

    fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The text as the NUL-terminated string a C consumer takes.
    pub(crate) fn as_cstr(&self) -> &CStr {
        cstr::in_bytes(&self.chars)
    }

    /// The whole array, for a caller that wants a fixed number of cells and
    /// lets the terminator stop it early.
    pub(crate) fn cells(&self, n: usize) -> &[u8] {
        &self.chars[..n.min(SHOWCMD_BUFLEN as usize)]
    }

    /// Drop everything past `at` bytes.
    fn truncate(&mut self, at: usize) {
        if at < self.len {
            self.len = at;
            self.chars[at] = 0;
        }
    }

    /// Replace the text with `text`, cut at the tail to what fits -- which
    /// is what the `snprintf` upstream formats it with does.
    fn set_text(&mut self, text: &[u8]) {
        self.len = text.len().min(Self::CAP);
        for (at, &b) in text[..self.len].iter().enumerate() {
            self.chars[at] = b;
        }
        self.chars[self.len] = 0;
    }

    /// Append `text`, shifting the oldest bytes out rather than refusing to
    /// grow once the total passes `limit`.
    fn append(&mut self, text: &[u8], limit: usize) {
        let limit = limit.min(Self::CAP);
        let text = &text[text.len().saturating_sub(limit)..];
        let overflow = (self.len + text.len()).saturating_sub(limit);
        self.chars.copy_within(overflow..self.len, 0);
        self.len -= overflow;
        for &b in text {
            self.chars[self.len] = b;
            self.len += 1;
        }
        self.chars[self.len] = 0;
    }
}

/// The 'showcmd' area's text.
pub(crate) static SHOWCMD_BUF: GlobalCell<ShowCmd> = GlobalCell::new(ShowCmd::new());

/// What [`push_showcmd`] parked, for [`pop_showcmd`] to put back.
static OLD_SHOWCMD_BUF: GlobalCell<ShowCmd> = GlobalCell::new(ShowCmd::new());

/// How many bytes of command may be shown. The message UI gets the whole
/// buffer; the last screen line gets the ten columns reserved for it.
#[inline(always)]
fn showcmd_limit() -> usize {
    if ui_has(UI_MESSAGES) {
        SHOWCMD_BUFLEN as usize - 1
    } else {
        SHOWCMD_COLS as usize
    }
}

/// Keys that never appear in the 'showcmd' area: the mouse events, the two
/// internal no-ops, and the `<Cmd>` and Lua mapping keys (b2570e6852). Upstream spells this as a NUL-terminated array and
/// walks it; the terminator is not a member, so it is not here either.
const IGNORED: [SpecialKey; 24] = [
    SpecialKey::Ignore,
    SpecialKey::Leftmouse,
    SpecialKey::Leftdrag,
    SpecialKey::Leftrelease,
    SpecialKey::Mousemove,
    SpecialKey::Middlemouse,
    SpecialKey::Middledrag,
    SpecialKey::Middlerelease,
    SpecialKey::Rightmouse,
    SpecialKey::Rightdrag,
    SpecialKey::Rightrelease,
    SpecialKey::Mousedown,
    SpecialKey::Mouseup,
    SpecialKey::Mouseleft,
    SpecialKey::Mouseright,
    SpecialKey::X1mouse,
    SpecialKey::X1drag,
    SpecialKey::X1release,
    SpecialKey::X2mouse,
    SpecialKey::X2drag,
    SpecialKey::X2release,
    SpecialKey::Event,
    SpecialKey::Command,
    SpecialKey::Lua,
];

/// The two lines the Visual selection spans, with any fold at either end
/// opened out to its whole range.
fn visual_line_range(sel: VisualSelection, cursor_bot: bool) -> (LineNr, LineNr) {
    let (mut top, mut bot) = if cursor_bot {
        (sel.anchor.lnum, Win::current().cursor().lnum())
    } else {
        (Win::current().cursor().lnum(), sel.anchor.lnum)
    };
    Win::current().has_folding(top, Some(&mut top), None);
    Win::current().has_folding(bot, None, Some(&mut bot));
    (top, bot)
}

/// The width of a blockwise selection, measured with 'showbreak' suppressed
/// so a wrapped line does not add the leader to the column count.
fn blockwise_width(sel: VisualSelection) -> c_int {
    // Copies of the anchor and the cursor: the walk reads the window. The
    // cursor is written back, which keeps the clamp of its column.
    let mut anchor = sel.anchor;
    // Both positions are in the current buffer, and the two 'showbreak'
    // values are put back before returning.
    let saved_sbr = P_SBR.clear();
    let saved_w_sbr = Win::current().edit().w_onebuf_opt.wo_sbr.take();
    let win = Win::current();
    let mut cursor = win.w_cursor();
    let (leftcol, rightcol) = getvcols(win, &mut cursor, &mut anchor, VcolEnd::ExclLinebreak);
    win.set_w_cursor(cursor);
    P_SBR.restore(saved_sbr);
    Win::current().edit().w_onebuf_opt.wo_sbr = saved_w_sbr;
    rightcol - leftcol + 1
}

/// Characters and bytes between the two ends of a charwise selection that
/// lies within one line.
///
/// 'selection' decides whether the far end is included. A character the
/// decoder rejects counts as one byte and one character and ends the walk,
/// which is what stops an invalid byte looping.
fn charwise_extent(sel: VisualSelection, cursor_bot: bool) -> (c_int, c_int) {
    let (mut bytes, mut chars) = (0, 0);
    let anchor = sel.anchor;
    let cursor = Win::current().w_cursor();
    // The selection is within one line, so both ends are columns of it.
    let (start, end) = if cursor_bot {
        (anchor.col, cursor.col)
    } else {
        (cursor.col, anchor.col)
    };
    let mut lines = Buf::current().lines();
    let line = lines.line(cursor.lnum);
    let end = usize::try_from(end).unwrap_or(0);
    let mut at = usize::try_from(start).unwrap_or(0);
    let exclusive = P_SEL.first_byte() == b'e';
    while if exclusive { at < end } else { at <= end } {
        // A character the decoder rejects, and the line's own end, both
        // count as one byte and one character and end the walk.
        let l = if at < line.len() {
            cluster_len(&line[at..])
        } else {
            0
        };
        if l == 0 {
            bytes += 1;
            chars += 1;
            break;
        }
        bytes += l;
        chars += 1;
        at += l;
    }
    (
        c_int::try_from(chars).unwrap_or(0),
        c_int::try_from(bytes).unwrap_or(0),
    )
}

/// Describe the Visual selection into the 'showcmd' buffer.
fn show_visual_size(sel: VisualSelection) {
    let cursor_bot = lt(sel.anchor, Win::current().w_cursor());
    let (top, bot) = visual_line_range(sel, cursor_bot);
    let lines = (bot - top + 1) as c_int;

    let same_line = sel.anchor.lnum == Win::current().cursor().lnum();
    let text = if sel.mode.is_block() {
        format!("{lines}x{}", blockwise_width(sel))
    } else if sel.mode.is_line() || !same_line {
        format!("{lines}")
    } else {
        let (chars, bytes) = charwise_extent(sel, cursor_bot);
        if bytes == chars {
            format!("{chars}")
        } else {
            format!("{chars}-{bytes}")
        }
    };

    let mut sc = SHOWCMD_BUF.get();
    sc.set_text(text.as_bytes());
    sc.truncate(showcmd_limit());
    SHOWCMD_BUF.set(sc);
    SHOWCMD_VISUAL.set(true);
}

/// Throw away the partial command, or replace it with the size of the
/// Visual selection while there is one and nothing is waiting to be typed.
pub(crate) fn clear_showcmd() {
    if !p_sc() {
        return;
    }
    if let Some(sel) = visual_selection().filter(|_| !char_avail()) {
        show_visual_size(sel);
    } else {
        SHOWCMD_BUF.set(ShowCmd::new());
        SHOWCMD_VISUAL.set(false);
        if SHOWCMD_IS_CLEAR.get() {
            return;
        }
    }
    display_showcmd();
}

/// Append one typed key to the 'showcmd' area.
///
/// Answers whether the area was redrawn: the caller uses that to decide
/// whether it must put the cursor back.
pub(crate) fn add_to_showcmd(c: Key) -> bool {
    // Not for stuffed keys: `.` executes as one unit, and showing its keys
    // would churn the area mid-replay, redrawing transient states (the
    // selection of a replayed Visual operator).
    if !p_sc() || MSG_SILENT.get() != 0 || EX_NORMAL_BUSY.get() != 0 || KEY_STUFFED.get() {
        return false;
    }
    // A Visual size sitting in the area is replaced, not appended to.
    if SHOWCMD_VISUAL.get() {
        SHOWCMD_BUF.set(ShowCmd::new());
        SHOWCMD_VISUAL.set(false);
    }
    if c.special().is_some_and(|key| IGNORED.contains(&key)) {
        return false;
    }

    let mut mbyte_buf = [0u8; 7];
    let display;
    let wide = c
        .codepoint()
        .filter(|&code| code > 0x7f_u8 && vim_isprintc(code));
    let extra: &[u8] = if let Some(code) = wide {
        let n = encode_char(code, &mut mbyte_buf);
        &mbyte_buf[..n]
    } else {
        display = transchar_key(c);
        // A space is shown as its byte value, so it is not lost in the
        // padding the area is drawn with.
        if display[0] == b' ' {
            b"<20>"
        } else {
            cstr::in_bytes(&display).to_bytes()
        }
    };

    let mut sc = SHOWCMD_BUF.get();
    sc.append(extra, showcmd_limit());
    SHOWCMD_BUF.set(sc);

    if char_avail() {
        return false;
    }
    display_showcmd();
    true
}

/// `add_to_showcmd`, for a caller that always wants the cursor put back.
pub(crate) fn add_to_showcmd_c(c: Key) {
    add_to_showcmd(c);
    setcursor();
}

/// Drop the last `len` bytes of the partial command.
pub(crate) fn del_from_showcmd(len: usize) {
    if !p_sc() {
        return;
    }
    let mut sc = SHOWCMD_BUF.get();
    sc.truncate(sc.len.saturating_sub(len));
    SHOWCMD_BUF.set(sc);
    if !char_avail() {
        display_showcmd();
    }
}

/// Save the partial command across something that shows its own.
pub(crate) fn push_showcmd() {
    if p_sc() {
        OLD_SHOWCMD_BUF.set(SHOWCMD_BUF.get());
    }
}

/// Put back what `push_showcmd` saved.
pub(crate) fn pop_showcmd() {
    if !p_sc() {
        return;
    }
    SHOWCMD_BUF.set(OLD_SHOWCMD_BUF.get());
    display_showcmd();
}

/// Record whether the area is empty, which is what decides whether the next
/// `clear_showcmd()` has anything to clear. Called wherever the area is
/// shown, the status line and the tab line included (b2570e6852).
pub(crate) fn showcmd_update_clear_state() -> bool {
    let clear = SHOWCMD_BUF.get().is_empty();
    SHOWCMD_IS_CLEAR.set(clear);
    clear
}

/// Hand the area's current contents to whichever of the four places
/// 'showcmdloc' names is showing it.
pub(crate) fn display_showcmd() {
    if mc_replaying() {
        // No redraws (one per cursor, and broken) during a cascade.
        return;
    }
    let clear = showcmd_update_clear_state();
    // Inside `vgetorpeek()` (a mapping that timed out to nothing) a
    // postponed redraw would not happen before the next key: draw now
    // (7ee1bf91ad).
    let postpone = clear && VGETC_BUSY.get() == 0;

    let loc = p_sloc(cstr::first);
    if loc == b's' {
        if postpone {
            Win::current().set_w_redr_status(true);
        } else {
            win_redr_status(Win::current());
            setcursor();
        }
        return;
    }
    if loc == b't' {
        if postpone {
            REDRAW_TABLINE.set(true);
        } else {
            draw_tabline();
            setcursor();
        }
        return;
    }

    if ui_has(UI_MESSAGES) {
        show_through_ui(clear);
        return;
    }
    if p_ch() == 0 as OptInt {
        return;
    }
    draw_on_last_line(clear);
}

/// The message-UI form: one chunk of `[attr, text, hl_id]` inside a
/// one-element content array.
///
/// The event carries one `[attr, text, hl_id]` chunk, or nothing at all.
fn show_through_ui(clear: bool) {
    // The multicursor count prefixes the pending command: `2× ciw`.
    let mut text = mc_showcmd();
    if !clear {
        text.extend_from_slice(SHOWCMD_BUF.get().as_cstr().to_bytes());
    }
    let mut content = Vec::with_capacity(usize::from(!text.is_empty()));
    if !text.is_empty() {
        let chunk = vec![
            Object::integer(0),
            Object::string(ApiString::from(text.as_slice())),
            Object::integer(0),
        ];
        content.push(Object::array(chunk));
    }
    ui_call_msg_showcmd(content.into());
}

/// The built-in form: write the text into the reserved columns of the last
/// screen line, then blank the rest of them.
fn draw_on_last_line(clear: bool) {
    let sc = SHOWCMD_BUF.get();
    msg_grid_validate();
    let showcmd_row = ROWS.get() - 1;
    grid_line_start(msg_grid_view(), showcmd_row);
    let attr = hl_attr(HLF_MSG as c_int);
    // The multicursor count prefixes the pending command: `2× ciw`.
    let prefix = mc_showcmd();
    let mut len = if prefix.is_empty() {
        0
    } else {
        grid_line_puts(SC_COL.get(), &prefix, 0)
    };
    if !clear {
        len += grid_line_puts(SC_COL.get() + len, sc.as_cstr().to_bytes(), attr);
    }
    // Clamped, so the padding below stays in bounds.
    let len = len.min(10);
    // The padding is the same ten spaces every time; only the tail past
    // what was written is drawn.
    let pad = b"          ";
    // `len` is at most ten: the shown command is cut to that.
    let tail = &pad[usize::try_from(len).unwrap_or(0).min(pad.len())..];
    grid_line_puts(SC_COL.get() + len, tail, attr);
    grid_line_flush();
}
