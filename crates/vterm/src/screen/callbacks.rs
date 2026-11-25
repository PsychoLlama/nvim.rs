//! What the state machine reports to the screen it paints on.
//!
//! Split out of [`super`] for the file-size cap. Each of these is one slot of
//! libvterm's `VTermStateCallbacks` as the screen fills it: the state calls
//! them with the line marks they need, and the ones the host also wants to
//! see are passed on to it.
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]

use crate::cell::SCHAR_CONTINUATION;
use crate::types::{Attr, GlyphInfo, LineInfo, Pos, Prop, Rect};

use super::Screen;

impl Screen {
    /// Paints one glyph, marking the cells a wide one covers.
    pub(crate) fn put_glyph(&mut self, info: &GlyphInfo, pos: Pos) {
        let pen = self.pen;
        let Some(cell) = self.cell_mut(pos.row, pos.col) else {
            return;
        };
        cell.schar = info.glyph;
        // An erasing glyph keeps the cell's existing pen.
        if info.glyph != 0 {
            cell.pen = pen;
        }
        cell.pen.attrs.set_protected(info.protected);
        cell.pen.attrs.set_double_width(info.double_width);
        cell.pen.attrs.set_double_height(info.double_height);
        // A wide glyph can reach the last column with no cell to continue
        // into: on a one-column grid there is no next column for the state to
        // wrap it away into first, so it is placed and its continuation runs
        // off the end. Truncate the glyph to the cells that exist, which is
        // what the caller's clipped damage rect already claims.
        for col in 1..info.width {
            let Some(continuation) = self.cell_mut(pos.row, pos.col + col) else {
                break;
            };
            continuation.schar = SCHAR_CONTINUATION;
        }
        self.damage(Rect {
            start_row: pos.row,
            end_row: pos.row + 1,
            start_col: pos.col,
            end_col: pos.col + info.width,
        });
    }

    /// The cursor moved; the host is told, the screen keeps nothing of it.
    pub(crate) fn move_cursor(&mut self, pos: Pos, oldpos: Pos, visible: bool) {
        if let Some(host) = self.host() {
            let _ = host.move_cursor(pos, oldpos, visible);
        }
    }

    /// Applies one SGR attribute to the pen the screen paints with.
    pub(crate) fn set_pen_attr(&mut self, attr: Attr) {
        let pen = &mut self.pen;
        match attr {
            Attr::Bold(on) => pen.attrs.set_bold(on),
            Attr::Underline(underline) => pen.attrs.set_underline(underline),
            Attr::Italic(on) => pen.attrs.set_italic(on),
            Attr::Blink(on) => pen.attrs.set_blink(on),
            Attr::Reverse(on) => pen.attrs.set_reverse(on),
            Attr::Conceal(on) => pen.attrs.set_conceal(on),
            Attr::Strike(on) => pen.attrs.set_strike(on),
            Attr::Font(font) => pen.attrs.set_font(font),
            Attr::Foreground(color) => pen.fg = color,
            Attr::Background(color) => pen.bg = color,
            Attr::Small(on) => pen.attrs.set_small(on),
            Attr::Baseline(baseline) => pen.attrs.set_baseline(baseline),
            Attr::Uri(uri) => pen.uri = uri,
            Attr::Dim(on) => pen.attrs.set_dim(on),
            Attr::Overline(on) => pen.attrs.set_overline(on),
        }
    }

    /// Acts on the two terminal properties the screen itself keeps, then
    /// passes every property on to the host.
    pub(crate) fn set_termprop(&mut self, prop: Prop<'_>) -> bool {
        match prop {
            Prop::AltScreen(want_altscreen) => {
                if want_altscreen && !self.owned.has_altscreen {
                    return false;
                }
                self.owned.active = if want_altscreen {
                    super::BUFIDX_ALTSCREEN
                } else {
                    super::BUFIDX_PRIMARY
                };
                if !want_altscreen {
                    self.damage_screen();
                }
            }
            Prop::Reverse(on) => {
                self.global_reverse = on;
                self.damage_screen();
            }
            _ => {}
        }
        self.host().and_then(|host| host.set_termprop(prop)) != Some(false)
    }

    /// A line's double-width or double-height mark changed: restamp the row's
    /// cells and report the damage. Going double-width halves the usable row,
    /// so the right half is erased outright. `lines` are the state's marks,
    /// still the old ones.
    pub(crate) fn set_lineinfo(
        &mut self,
        row: i32,
        new: &LineInfo,
        old: &LineInfo,
        state_rows: i32,
        lines: &[LineInfo],
    ) -> bool {
        if new.double_width == old.double_width && new.double_height == old.double_height {
            return true;
        }
        let (dwl, dhl) = (new.double_width, new.double_height);
        for col in 0..self.cols {
            let Some(cell) = self.cell_mut(row, col) else {
                continue;
            };
            cell.pen.attrs.set_double_width(dwl);
            cell.pen.attrs.set_double_height(dhl);
        }
        let doublewidth = dwl;
        let mut rect = Rect {
            start_row: row,
            end_row: row + 1,
            start_col: 0,
            end_col: if doublewidth {
                self.cols / 2
            } else {
                self.cols
            },
        };
        self.damage(rect);
        if doublewidth {
            rect.start_col = self.cols / 2;
            rect.end_col = self.cols;
            self.erase_cells(rect, false, state_rows, lines);
        }
        true
    }

    /// Blanks a rectangle and reports it.
    pub(crate) fn erase(
        &mut self,
        rect: Rect,
        selective: bool,
        state_rows: i32,
        lines: &[LineInfo],
    ) {
        self.erase_cells(rect, selective, state_rows, lines);
        self.damage(rect);
    }

    pub(crate) fn bell(&mut self) {
        if let Some(host) = self.host() {
            let _ = host.bell();
        }
    }

    /// Whether the host is showing a dark colour scheme, `None` when it
    /// does not know. A screen with no host, or one that is not listening,
    /// answers light.
    pub(crate) fn theme(&mut self) -> Option<bool> {
        match self.host().and_then(|host| host.theme()) {
            Some(answer) => answer,
            None => Some(false),
        }
    }

    /// Drops the host's scrollback; whether it took the request.
    pub(crate) fn sb_clear(&mut self) -> bool {
        self.host().and_then(|host| host.sb_clear()) == Some(true)
    }

    /// Which buffer a resize treats as the one holding the cursor.
    pub(super) fn altscreen_active(&self) -> bool {
        self.owned.has_altscreen && self.owned.active == super::BUFIDX_ALTSCREEN
    }
}
