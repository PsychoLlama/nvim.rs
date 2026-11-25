//! What the emulator tells the editor.
//!
//! vterm reports through the hosts installed when the terminal is allocated:
//! [`ScreenReports`] for everything about the screen, and [`Clipboard`] for
//! clipboard writes. Each holds the [`Term`] the reports belong to.
//!
//! Almost all of these do one of two things: record something on the
//! `Terminal` and mark rows invalid, or hand work to the main loop. Nothing
//! here draws — the refresh does that, later, in
//! [`refresh`](super::refresh)-land. The exceptions are the two that reach
//! the editor directly: `b:term_title` is a buffer variable, and a clipboard
//! write has to run the clipboard provider, so it is queued rather than done
//! here.

#![forbid(unsafe_code)]
use crate::drawscreen::status_redraw_buf;
use crate::eval::eval_call_provider;

use crate::api::private::helpers::{dict_set_var, scope_vars};
use crate::eval::typval::tv_list_alloc;
use crate::event_queue::put_job_on_main_loop;
use crate::option::vars::p_bg;
use crate::options::OPT_BO_FLAG_TERM;
use crate::os::libc::ptrdiff_t;
use crate::types::{ApiString, Error, LIST_LEN_MAY_KNOW, Object};
use crate::ui::vim_beep;
use vterm::host::{Fragment, ScreenHost, SelectionHost};
use vterm::{MouseMode, Prop, SelectionMask};

use crate::winlayer::Buf;

use super::refresh::invalidate_terminal;
use super::{Term, scrollback, term_buf};

/// What the screen reports, for the terminal it belongs to.
#[derive(Debug)]
pub(crate) struct ScreenReports(pub(crate) Term);

impl ScreenHost for ScreenReports {
    fn takes_moves(&self) -> bool {
        true
    }

    fn takes_scrollback(&self) -> bool {
        true
    }

    fn damage(&mut self, rect: vterm::Rect) -> Option<bool> {
        invalidate_terminal(self.0, Some((rect.start_row, rect.end_row)));
        Some(true)
    }

    fn move_rect(&mut self, dest: vterm::Rect, src: vterm::Rect) -> Option<bool> {
        let rows = (
            dest.start_row.min(src.start_row),
            dest.end_row.max(src.end_row),
        );
        invalidate_terminal(self.0, Some(rows));
        Some(true)
    }

    fn move_cursor(
        &mut self,
        new_pos: vterm::Pos,
        _old_pos: vterm::Pos,
        _visible: bool,
    ) -> Option<bool> {
        let term = self.0;
        term.read().cursor.row.set(new_pos.row);
        term.read().cursor.col.set(new_pos.col);
        invalidate_terminal(term, None);
        Some(true)
    }

    fn set_termprop(&mut self, prop: Prop<'_>) -> Option<bool> {
        Some(apply_termprop(self.0, prop))
    }

    fn bell(&mut self) -> Option<bool> {
        vim_beep(OPT_BO_FLAG_TERM as ::core::ffi::c_uint);
        Some(true)
    }

    /// Answer vterm's "is the background dark?" query from `'background'`.
    fn theme(&mut self) -> Option<Option<bool>> {
        Some(Some(p_bg(|value| value.to_bytes().first() == Some(&b'd'))))
    }

    fn sb_push_line(&mut self, cells: &[vterm::Cell]) -> Option<bool> {
        Some(scrollback::scrollback_push(self.0, cells))
    }

    fn sb_pop_line(&mut self, cells: &mut [vterm::Cell]) -> Option<bool> {
        Some(scrollback::scrollback_pop(self.0, cells))
    }

    fn sb_clear(&mut self) -> Option<bool> {
        Some(scrollback::scrollback_clear(self.0))
    }
}

/// Publish `title` as the buffer's `b:term_title`.
///
/// Does nothing when the buffer is gone, which happens if the child sets a
/// title after its terminal buffer was wiped.
pub(crate) fn buf_set_term_title(buffer: Option<Buf>, title: &[u8]) {
    let Some(buf) = buffer else {
        return;
    };
    let mut err = Error::none();
    let title = Object::string(ApiString::from_bytes(title));
    let (vars, key) = (
        scope_vars(&buf.read().b_bufvar),
        ApiString::from_cstr(c"term_title"),
    );
    // Setting a variable can run `BufModified`-ish machinery; the lock
    // keeps that from touching the buffer's lines mid-update.
    buf.set_b_locked(buf.b_locked() + 1);
    drop(dict_set_var(&vars, &key, title, false, false));
    buf.set_b_locked(buf.b_locked() - 1);
    err.clear();
    status_redraw_buf(buf);
}

/// Accumulate a fragmented title, publishing it once the last fragment
/// arrives.
fn accumulate_title(term: Term, frag: &Fragment<'_>) {
    let bytes = frag.bytes();
    let buf = term_buf(term);
    if frag.initial && frag.last {
        buf_set_term_title(buf, bytes);
        return;
    }
    if frag.initial {
        term.read().title.borrow_mut().clear();
    }
    term.read().title.borrow_mut().extend_from_slice(bytes);
    if frag.last {
        // Taken rather than borrowed: publishing reaches the editor, and
        // the accumulator is done with either way.
        let title = term.read().title.take();
        buf_set_term_title(buf, &title);
    }
}

/// Acts on a property the emulator changed; false for one the editor has
/// no use for.
fn apply_termprop(term: Term, prop: Prop<'_>) -> bool {
    match prop {
        Prop::Title(frag) => accumulate_title(term, &frag),
        Prop::AltScreen(on) => term.read().in_altscreen.set(on),
        Prop::CursorVisible(visible) => {
            term.read().cursor.visible.set(visible);
            invalidate_terminal(term, None);
        }
        Prop::Mouse(mode) => term.read().forward_mouse.set(mode != MouseMode::None),
        Prop::CursorBlink(blink) => {
            term.read().cursor.blink.set(blink);
            term.read().pending.cursor.set(true);
            invalidate_terminal(term, None);
        }
        Prop::CursorShape(shape) => {
            term.read().cursor.shape.set(shape);
            term.read().pending.cursor.set(true);
            invalidate_terminal(term, None);
        }
        Prop::ThemeUpdates(on) => term.read().theme_updates.set(on),
        Prop::SyncOutput(on) => {
            // While synchronized output is on, damage is recorded but not
            // refreshed; leaving it owes the screen one flush.
            term.read().synchronized_output.set(on);
            if !on {
                term.read().sync_flush_pending.set(true);
            }
        }
        Prop::IconName(_) | Prop::Reverse(_) | Prop::FocusReport(_) => return false,
    }
    true
}

/// Hand a finished OSC 52 write to the clipboard provider: `payload` (up
/// to its first NUL, as the C string it was) into the register `mask`
/// names.
fn term_clipboard_set(mask: SelectionMask, payload: &[u8]) {
    let regname = if mask == SelectionMask::PRIMARY {
        b'*'
    } else {
        b'+'
    };
    let payload = payload.split(|&byte| byte == 0).next().unwrap_or_default();
    // A readfile()-style list of lines (`:h chansend()`), the last one kept
    // even when empty so that a trailing newline survives: a newline inside
    // one item would reach a command-line provider as a NUL.
    let lines = tv_list_alloc(LIST_LEN_MAY_KNOW as ptrdiff_t);
    for line in payload.split(|&byte| byte == b'\n') {
        lines.edit().push_bytes(Some(line));
    }
    let held = tv_list_alloc(3 as ptrdiff_t);
    let mut args = held.edit();
    args.push_list(Some(lines));
    args.push_bytes(Some(b"v"));
    args.push_bytes(Some(&[regname]));
    // The provider is Vimscript, which is why this runs on the main loop.
    drop(args);
    eval_call_provider(c"clipboard", c"set", Some(held), true);
}

/// OSC 52 writes, for the terminal they arrive at.
#[derive(Debug)]
pub(crate) struct Clipboard(pub(crate) Term);

impl SelectionHost for Clipboard {
    fn takes_set(&self) -> bool {
        true
    }

    /// Accumulate a clipboard write, queueing it once complete.
    fn set(&mut self, mask: SelectionMask, frag: Fragment<'_>) -> Option<bool> {
        let term = self.0;
        if frag.initial {
            term.read().selection.borrow_mut().clear();
        }
        term.read()
            .selection
            .borrow_mut()
            .extend_from_slice(frag.bytes());
        if frag.last {
            let payload = term.read().selection.borrow().clone();
            put_job_on_main_loop(move || term_clipboard_set(mask, &payload));
        }
        Some(true)
    }

    fn query(&mut self, _mask: SelectionMask) -> Option<bool> {
        None
    }
}
