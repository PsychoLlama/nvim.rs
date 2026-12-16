//! `:terminal` buffers.
//!
//! Each one pairs a libvterm emulator with a buffer whose lines mirror what
//! that emulator holds. Bytes the child program writes go into vterm
//! ([`terminal_receive`]); vterm reports what changed
//! ([`callbacks`](self::callbacks)); a timer mirrors the changes into the
//! buffer's lines ([`refresh`](self::refresh)). Keys go the other way, from
//! the editor's terminal mode ([`mode`](self::mode)) through the key
//! translation in [`input`](self::input) and out of vterm's output
//! callback.
//!
//! What lives where: the scrollback and its buffer mirroring in
//! [`scrollback`](self::scrollback), unrecognised escape sequences in
//! [`termrequest`](self::termrequest). This module keeps the lifecycle —
//! allocating, opening, closing and destroying a terminal — and the one
//! thing the editor asks a terminal for while drawing:
//! [`terminal_get_line_attributes`], which turns a row of vterm cells into
//! the highlight ids the screen painter wants.
//!
//! A `Terminal` and its buffer can outlive each other in both directions.
//! The buffer can be wiped while the child is still running, and the child
//! can exit while the buffer is still on screen, so nothing here holds a
//! `Buffer` across anything that might run autocommands — `buf_handle` plus
//! [`buf_for_handle`] is the pattern throughout. `refcount` is the other
//! half: it is raised around anything that can run Vimscript, and
//! [`terminal_destroy`] only frees at zero. The terminal itself is reached
//! through [`Term`], the handle `winlayer` keeps beside `Win` and `Buf`,
//! which hands out one short-lived borrow per use; the emulator is a
//! [`vterm::Terminal`] the terminal owns and drives through its methods.

#![forbid(unsafe_code)]

pub(crate) mod callbacks;
pub(crate) mod input;
pub(crate) mod mode;
pub(crate) mod refresh;
pub(crate) mod scrollback;
pub(crate) mod state;
pub(crate) mod termrequest;

use crate::api::private::helpers::{dict_get_value, scope_vars};
use crate::autocmd::AUGROUP_ALL;
use crate::autocmd::defs::AutoEvent;
use crate::autocmd::{
    apply_autocmds, apply_autocmds_group, block_autocmds, is_autocmd_blocked, unblock_autocmds,
};
use crate::change::deleted_lines_buf;
use crate::context::{CtxSwitch, CtxSwitchFlags, is_ctx_win};
use crate::cursor_shape::{SHAPE_IDX_TERM, shape_entry};
use crate::drawscreen::redraw_buf_line_later;
use crate::eval::typval::DictRef;
use crate::eval::vars::globvar_dict;
use crate::eval::{get_v_event, restore_v_event};
use crate::fileio::state::{DID_CHECK_TIMESTAMPS, NEED_CHECK_TIMESTAMPS};
use crate::highlight::color_by_name;
use crate::highlight::{HlAttrFlags, hl_combine_attr, hl_get_term_attr};
use crate::highlight::{HlAttrs, RgbValue};
use crate::memline::{MlFlags, ml_delete_buf};
use crate::narrow::{as_index, count_as_int};
use crate::option::defs::{OptVal, OptionSetFlags};
use crate::option::set_option_value;
use crate::options::OPT_BUFTYPE;
use crate::os::libc::int16_t;
use crate::startup::EXITING;
use crate::state::mode::STATE;
use crate::terminal::state::{SELECTIONBUF_SIZE, Terminal, TerminalOptions};
use crate::types::ApiString;
use crate::types::builders::DictBuf;
use crate::types::{
    BufferHandle, ColNr, Handle, LineNr, Object, Pos, RefcountSize, SaveVEvent, VarNumber,
};
use crate::winlayer::{self, Buf, Win, tab_windows, windows};
use core::ffi::{CStr, c_int};
use eventloop::Event;
use eventloop::queue::{self as event_queue, ParkingQueue, put_id_event_on_main_loop};
use vterm::{ColorKind, CursorShape, Damage, Prop, Underline};

use scrollback::{fetch_cell, fetch_row, refresh_scrollback, term_may_alloc_scrollback};

use crate::state::MODE_TERMINAL;
pub(crate) use crate::winlayer::Term;
pub(crate) use input::{buf_terminal_set_streamed_paste, terminal_paste};
pub(crate) use mode::{TerminalState, terminal_check, terminal_enter, terminal_execute};
pub(crate) use refresh::{
    on_scrollback_changed_in, terminal_check_refresh, terminal_init, terminal_teardown,
};

/// The most columns [`terminal_get_line_attributes`] will resolve;
/// `drawline` sizes its array to match.
pub(crate) const TERM_ATTRS_MAX: c_int = 1024;

// ---------------------------------------------------------------------------
// The emulator, through the handle

impl Terminal {
    /// The emulator's size, rows first.
    fn size(&self) -> (c_int, c_int) {
        self.vt.borrow().size()
    }

    /// `color` as a packed 24-bit RGB value, resolving the palette.
    fn rgb(&self, color: vterm::Color) -> c_int {
        // A palette slot that is itself indexed stays so; its number then
        // stands in the red channel, as it did in vterm's colour union.
        let (red, green, blue) = match self.vt.borrow_mut().resolve_color(color).kind() {
            ColorKind::Rgb(red, green, blue) => (red, green, blue),
            ColorKind::Indexed(index) => (index, 0, 0),
        };
        (c_int::from(red) << 16) | (c_int::from(green) << 8) | c_int::from(blue)
    }
}

/// Run `f` on the emulator, then send the child what it wrote meanwhile.
///
/// vterm writes its output (a key's encoding, a reply to a query) from
/// inside the call; the sink only collects it (`Terminal::output`), and it
/// is sent here, after `vt` is let go: sending runs the driver's write
/// callback, which may be Lua that feeds this terminal again
/// (`nvim_chan_send` from `nvim_open_term`'s `on_input`).
pub(super) fn with_vt<R>(term: Term, f: impl FnOnce(&mut vterm::Terminal) -> R) -> R {
    let answer = f(&mut term.read().vt.borrow_mut());
    flush_output(term);
    answer
}

/// The emulator's output sink: hold `bytes` with an in-flight `TermRequest`'s
/// replies if there is one (no user code runs for that, and the order
/// against the request is kept), else collect them for [`with_vt`] to send.
fn collect_output(term: Term, bytes: &[u8]) {
    if term.read().closed.get() {
        return;
    }
    if let Some(held) = &*term.read().pending.send.borrow() {
        held.borrow_mut().extend_from_slice(bytes);
        return;
    }
    term.read().output.borrow_mut().extend_from_slice(bytes);
}

/// Send the child what vterm has written for it since the last flush.
fn flush_output(term: Term) {
    let bytes = term.read().output.take();
    if !bytes.is_empty() {
        terminal_send(term, &bytes);
    }
}

/// Feed bytes of the child's output to the emulator. Re-entrant: vterm
/// reports what changed through the screen callbacks, which reach this
/// terminal again through their own copy of the handle.
fn write_to_emulator(term: Term, bytes: &[u8]) {
    with_vt(term, |vt| vt.write(bytes));
}

/// The buffer this terminal draws into, `None` once it has been wiped.
fn term_buf(term: Term) -> Option<Buf> {
    buf_for_handle(term.read().buf_handle.get())
}

/// The buffer a handle names, `None` once it has been wiped.
fn buf_for_handle(handle: Handle) -> Option<Buf> {
    winlayer::buffer(handle)
}

/// Create a terminal for `buffer` and wire it to vterm.
///
/// The buffer is emptied: its lines are about to become a mirror of the
/// emulator's screen, and anything already there would be taken for
/// scrollback.
///
/// The buffer owns the terminal from here; whoever drives it frees it with
/// [`terminal_destroy`].
pub(crate) fn terminal_alloc(buffer: Buf, mut opts: TerminalOptions) -> Term {
    // A zero-size window (hidden float, 'cmdheight' taking every row) gets
    // the pty's default 80x24: libvterm aborts resizing from zero rows.
    if opts.width == 0 {
        opts.width = 80;
    }
    if opts.height == 0 {
        opts.height = 24;
    }
    // Owned by the buffer from here; every other reference reaches it
    // through `Buffer::terminal`, and `terminal_destroy` frees it.
    let term = Term::alloc(Terminal::new(opts, buffer.handle()));
    buffer.set_terminal(Some(term));

    // None of the consumers being installed can run before this returns.
    term.read().vt.borrow_mut().set_utf8(true);
    term.read().vt.borrow_mut().obtain_screen();
    term.read().vt.borrow_mut().screen_enable_altscreen();
    term.read().vt.borrow_mut().set_reflow(true);
    // The DA1 answer is the editor's, which a spec may have replaced.
    let (attr, len) = crate::harness::primary_device_attr();
    term.read()
        .vt
        .borrow_mut()
        .set_primary_device_attr(&attr[..len]);
    let handle = term;
    term.read()
        .vt
        .borrow_mut()
        .set_screen_host(Box::new(callbacks::ScreenReports(handle)));
    term.read()
        .vt
        .borrow_mut()
        .set_fallbacks(Some(Box::new(termrequest::Requests(handle))));
    // Merge damage reports up to a whole scrolled region before they are
    // delivered; the refresh works in row ranges anyway.
    term.read().vt.borrow_mut().set_damage_merge(Damage::Scroll);
    term.read().vt.borrow_mut().screen_reset(true);
    term.read().vt.borrow_mut().set_output(move |bytes: &[u8]| {
        collect_output(handle, bytes);
    });
    term.read()
        .vt
        .borrow_mut()
        .set_selection_host(Box::new(callbacks::Clipboard(handle)), SELECTIONBUF_SIZE);

    // Start the child off with the cursor the user configured for terminal
    // mode; it is free to change it.
    let shape = shape_entry(SHAPE_IDX_TERM);
    // vterm's shapes are DECSCUSR's rather than the editor's.
    let cursor_shape = match shape.shape {
        0 => CursorShape::Block,
        1 => CursorShape::Underline,
        2 => CursorShape::BarLeft,
        // Not a shape vterm knows.
        _ => CursorShape::Unset,
    };
    let cursor_blink = shape.blinkon != 0 && shape.blinkoff != 0;
    let _ = term
        .read()
        .vt
        .borrow_mut()
        .set_termprop(Prop::CursorShape(cursor_shape));
    let _ = term
        .read()
        .vt
        .borrow_mut()
        .set_termprop(Prop::CursorBlink(cursor_blink));
    // Anything the setup made vterm write goes out now, as it did when the
    // sink sent directly.
    flush_output(term);

    term.read().invalid_start.set(0);
    term.read()
        .invalid_end
        .set(c_int::from(term.read().opts.height));
    term.read()
        .pending
        .events
        .replace(Some(ParkingQueue::detached()));

    if !buffer.ml_flags().has(MlFlags::EMPTY) {
        let line_count = buffer.line_count();
        // Not immutable: ml_delete_buf() mutates b_ml behind the pointer.
        #[allow(clippy::while_immutable_condition)]
        while !buffer.ml_flags().has(MlFlags::EMPTY) {
            let _ = ml_delete_buf(buffer, LineNr::ONE, false);
        }
        deleted_lines_buf(buffer, LineNr::ONE, line_count.get());
    }
    term.read().old_height.set(1);
    term
}

/// Make `buffer` look and behave like a terminal buffer, and announce it.
///
/// Runs `TermOpen`, which can wipe the buffer or close the terminal
/// outright — hence the re-check before touching either again: `attached`
/// answers whether the terminal's driver still holds it, and only then is
/// it reached.
pub(crate) fn terminal_open(term: Term, buffer: Buf, attached: &dyn Fn() -> bool) {
    let switch = CtxSwitch::to_buf(buffer, CtxSwitchFlags::NONE);
    if term.read().sb.borrow().is_sized() {
        refresh_scrollback(term, buffer);
    } else {
        debug_assert!(term.read().invalid_start.get() >= 0);
    }
    refresh::refresh_screen(term, buffer);

    // Locked because setting 'buftype' can run OptionSet, and the buffer's
    // lines are the emulator's to write.
    buffer.set_b_locked(buffer.b_locked() + 1);
    let _ = set_option_value(
        OPT_BUFTYPE,
        OptVal::static_string(c"terminal"),
        OptionSetFlags::LOCAL,
    );
    buffer.set_b_locked(buffer.b_locked() - 1);

    // A copy: the title is set on the buffer whose name it is.
    let title = buffer
        .read()
        .name
        .full()
        .map(|name| name.to_bytes().to_vec());
    if let Some(title) = title {
        callbacks::buf_set_term_title(Some(buffer), &title);
    }
    // Both would tie the terminal window's scroll position to another
    // window's, which fights the emulator for the topline.
    let win = Win::current();
    win.set_wo_scb(0);
    win.set_wo_crb(0);
    win.set_w_cursor(Pos {
        lnum: LineNr::ONE,
        col: ColNr::ZERO,
        coladd: 0,
    });
    // SAFETY: TermOpen against a live buffer. It may wipe the buffer or
    // close the terminal, which is what the re-check below is for, and
    // nothing of either is borrowed across it.
    apply_autocmds(AutoEvent::TermOpen, None, None, false, Some(buffer));
    switch.restore();
    // TermOpen may have closed and freed the terminal; it is only reached
    // again once its driver says it still holds it.
    if !attached() || term.read().buf_handle.get() == Handle::NONE {
        return;
    }
    if !term_may_alloc_scrollback(term, Some(buffer)) {
        // There is nothing to unwind; the scrollback could not be sized and
        // the buffer can no longer mirror the screen.
        std::process::abort();
    }

    // `g:terminal_color_0` .. `_15`, or a buffer-local override, set the
    // emulator's palette. Only the ones actually configured are taken: the
    // rest stay at vterm's defaults, and `color_set` records which, so that
    // the attribute code knows to leave them indexed for the UI to resolve.
    for i in 0..16 {
        let key = format!("terminal_color_{i}\0");
        let key = CStr::from_bytes_with_nul(key.as_bytes()).expect("one NUL, at the end");
        let Some(name) = get_config_string(buffer, key) else {
            continue;
        };
        let color = color_by_name(name.as_bytes()).map(|(color, _)| color);
        let Some(rgb) = color.filter(|&color| color != -1) else {
            continue;
        };
        let [blue, green, red, _] = rgb.to_le_bytes();
        let color = vterm::Color::rgb(red, green, blue);
        with_vt(term, |vt| vt.set_palette_color(i, color));
        let mut color_set = term.read().color_set.get();
        color_set[as_index(i)] = true;
        term.read().color_set.set(color_set);
    }
}

/// The child exited, or the terminal is being torn down.
///
/// `status` is the child's exit status, or -1 when there was no child to
/// wait for. Runs `TermClose` unless autocommands are blocked; the buffer
/// stays, showing whatever the child left on screen, until something wipes
/// it.
///
pub(crate) fn terminal_close(term: Term, status: c_int) {
    if term.read().destroy.get() {
        return;
    }
    let buf = term_buf(term);

    // Closing an already-closed terminal leaves only the freeing half.
    let only_destroy = term.read().closed.get();
    if !only_destroy {
        if !EXITING.get() {
            // A child that left the cursor on a written last row: start a new
            // line, else "[Process exited]" (the line after the cursor) hides
            // it (326d764e3e).
            let (height, width) = term.read().size();
            if status != -1 && term.read().cursor.row.get() == height - 1 {
                fetch_row(term, term.read().cursor.row.get(), width);
                if term
                    .read()
                    .textbuf
                    .borrow()
                    .first()
                    .is_some_and(|&b| b != 0)
                {
                    terminal_receive(term, b"\r\n");
                }
            }
            // Show the child's last output before announcing its death.
            block_autocmds();
            refresh::refresh_terminal(term);
            unblock_autocmds();
        }
        term.read().closed.set(true);
    }

    // Where the child left off, reported to `TermClose` as `v:event`-adjacent
    // data.
    let mut pos = buf.map_or(0, |buf| buf.line_count().get() - 1);
    if status == -1 || EXITING.get() {
        // Nothing to report on: detach from the buffer straight away.
        term.read().buf_handle.set(Handle::NONE);
        if let Some(buf) = buf {
            buf.set_terminal(None);
        }
        if term.read().refcount.get() == RefcountSize::ZERO {
            term.read().destroy.set(true);
            // Read out before the call: the channel's close callback is free
            // to free the terminal.
            let (close_cb, owner) = (term.read().opts.close_cb, term.read().opts.owner);
            close_cb.expect("every terminal's channel sets a close callback")(owner);
        }
    } else if !only_destroy {
        // The status line says "running"; it no longer is.
        for wp in windows() {
            if Some(wp.w_buffer()) == buf {
                wp.set_w_redr_status(true);
            }
        }
        pos = pos.min(row_to_linenr(term, term.read().cursor.row.get()));
    }

    if only_destroy {
        return;
    }
    // The job may have changed files on disk, as `:!cmd` may (ac167f943a).
    if status >= 0 {
        DID_CHECK_TIMESTAMPS.set(false);
        NEED_CHECK_TIMESTAMPS.set(true);
    }
    let Some(buf) = buf else { return };
    if is_autocmd_blocked() {
        return;
    }
    // A plain save area `get_v_event` fills in, restored below.
    let mut save_v_event = SaveVEvent::default();
    let dict = get_v_event(&mut save_v_event);
    let _ = dict.edit().add_number(b"status", VarNumber::from(status));
    dict.edit().set_keys_readonly();
    let mut payload = DictBuf::<1>::new();
    payload.insert(c"pos", Object::integer(i64::from(pos)));
    let data = payload.object();
    let exited = status >= 0;
    let (group, buf) = (AUGROUP_ALL, Some(buf));
    // TermClose against a live buffer; nothing of the terminal is borrowed
    // across it.
    let event = AutoEvent::TermClose;
    apply_autocmds_group(
        event,
        None,
        None,
        exited,
        group,
        buf,
        None,
        None,
        Some(&data),
        false,
    );
    restore_v_event(dict, &mut save_v_event);
}

/// Redraw the last line of a terminal's buffer, where the "running" /
/// "suspended" marker is drawn.
///
/// A buffer handle as an id event's word.
fn handle_word(handle: Handle) -> u64 {
    u64::from(handle.get().cast_unsigned())
}

/// The buffer handle [`handle_word`] packed.
fn handle_of(word: u64) -> Handle {
    Handle::new(
        u32::try_from(word)
            .expect("`handle_word` packs a handle")
            .cast_signed(),
    )
}

/// The child behind buffer `handle`'s terminal was stopped or resumed:
/// redraw its last line, once the refresh queue gets here.
fn terminal_state_change_event(handle: u64, _: u64) {
    let buf = buf_for_handle(handle_of(handle));
    if let Some(buf) = buf
        && buf.terminal().is_some()
    {
        let last = buf.line_count();
        redraw_buf_line_later(buf, last, false);
    }
}

/// Record that the child was stopped or resumed.
///
/// The redraw is deferred: this is reached from a process-status callback,
/// which is no place to touch the screen.
pub(crate) fn terminal_set_state(term: Term, suspended: bool) {
    if term.read().suspended.get() != suspended
        && let Some(queue) = refresh::refresh_queue()
    {
        let event = Event::Ids(
            terminal_state_change_event,
            handle_word(term.read().buf_handle.get()),
            0,
        );
        event_queue::put(queue, event);
    }
    term.read().suspended.set(suspended);
}

/// [`terminal_check_size`] for the terminal `buffer` holds, if it holds one.
pub(crate) fn buf_terminal_check_size(buffer: Buf) {
    if let Some(term) = buffer.terminal_handle() {
        terminal_check_size(term);
    }
}

/// Whether `buffer` holds a terminal whose job is still running.
pub(crate) fn buf_terminal_running(buffer: Buf) -> bool {
    buffer.terminal_handle().is_some_and(terminal_running)
}

/// Resize the emulator to fit the windows showing it.
///
/// The largest of them, not the smallest: a narrower window scrolls
/// sideways rather than making the child reflow for everyone else.
pub(crate) fn terminal_check_size(term: Term) {
    if term.read().closed.get() {
        return;
    }
    let (curheight, curwidth) = term.read().size();

    let (mut width, mut height) = (0, 0);
    for wp in tab_windows() {
        // The autocommand window is a fiction with a nominal size.
        // SAFETY: a window of the current tab page's own list.
        if is_ctx_win(wp) {
            continue;
        }
        if wp
            .buffer_or_none()
            .is_none_or(|buf| buf.terminal() != Some(term))
        {
            continue;
        }
        let text_width = wp.w_view_width() - wp.col_off();
        width = width.max(text_width.max(0));
        height = height.max(wp.w_view_height());
    }

    // Zero means no window is showing it; keep whatever size it had.
    if (curheight == height && curwidth == width) || height == 0 || width == 0 {
        return;
    }
    // The resize reaches the screen's consumer, which comes back to the
    // terminal through its own handle.
    with_vt(term, |vt| {
        vt.set_size(height, width);
        vt.flush_damage();
    });
    term.read().pending.resize.set(true);
    refresh::invalidate_terminal(term, None);
}

/// Free the terminal, if nothing is still standing on it.
///
/// Reached repeatedly — from the close callback, from the buffer being
/// wiped — and does nothing until `refcount` reaches zero. Answers whether
/// it freed the terminal, after which the caller drops its handle.
pub(crate) fn terminal_destroy(term: Term) -> bool {
    if let Some(buf) = term_buf(term) {
        term.read().buf_handle.set(Handle::NONE);
        buf.set_terminal(None);
    }
    if term.read().refcount.get() != RefcountSize::ZERO {
        return false;
    }
    let events = term.read().pending.events.borrow_mut().take();
    refresh::refresh_before_destroy(term);
    drop(events);
    // Everything the terminal owns goes with it, the emulator included, and
    // the caller drops its handle so that nothing reaches it again.
    term.free();
    true
}

/// Write `data` to the child, or hold it if a `TermRequest` handler is
/// running.
///
/// See [`TerminalPending::send`](crate::terminal::state::TerminalPending).
fn terminal_send(term: Term, data: &[u8]) {
    if term.read().closed.get() {
        return;
    }
    if let Some(held) = &*term.read().pending.send.borrow() {
        if !data.is_empty() {
            held.borrow_mut().extend_from_slice(data);
        }
        return;
    }
    // Read out before the call: the channel's write callback may re-enter.
    let (write_cb, owner) = (term.read().opts.write_cb, term.read().opts.owner);
    write_cb.expect("every terminal's channel sets a write callback")(data, owner);
}

/// Redraw after the child closed a synchronized-output frame.
///
/// The child finished a synchronized frame in buffer `handle`'s terminal:
/// redraw it, from the main loop.
fn on_sync_flush(handle: u64, _: u64) {
    if EXITING.get() {
        return;
    }
    let Some(term) = buf_for_handle(handle_of(handle)).and_then(Buf::terminal_handle) else {
        return;
    };
    block_autocmds();
    refresh::refresh_terminal(term);
    unblock_autocmds();
}

/// Feed `len` bytes of the child's output to the emulator.
///
/// `force_crlf` is for channels that are not a pty: a bare newline from
/// those means "next line, column zero", which to a terminal is CR LF.
///
pub(crate) fn terminal_receive(term: Term, bytes: &[u8]) {
    if term.read().opts.force_crlf {
        let mut crlf = Vec::with_capacity(bytes.len());
        for (i, &byte) in bytes.iter().enumerate() {
            if byte == b'\n' && (i == 0 || bytes[i - 1] != b'\r') {
                crlf.push(b'\r');
            }
            crlf.push(byte);
        }
        write_to_emulator(term, &crlf);
    } else {
        write_to_emulator(term, bytes);
    }
    with_vt(term, |vt| vt.flush_damage());

    if term.read().sync_flush_pending.get() {
        // The frame the child was assembling is complete: invalidate all of
        // it and redraw once, from the main loop rather than from the middle
        // of parsing its output.
        term.read().sync_flush_pending.set(false);
        let (height, _) = term.read().size();
        term.read().invalid_start.set(0);
        term.read().invalid_end.set(height);
        put_id_event_on_main_loop(on_sync_flush, handle_word(term.read().buf_handle.get()), 0);
    }
}

/// The palette entry an indexed colour names.
fn color_index(color: vterm::Color) -> Option<int16_t> {
    color.as_indexed().map(int16_t::from)
}

/// The highlight bit for a cell's underline style. vterm names more styles
/// than the editor draws, so anything else becomes a plain underline.
fn get_underline_hl_flag(attrs: vterm::CellAttrs) -> HlAttrFlags {
    match attrs.underline() {
        Underline::Off => HlAttrFlags::NONE,
        Underline::Double => HlAttrFlags::UNDERDOUBLE,
        Underline::Curly => HlAttrFlags::UNDERCURL,
        Underline::Single => HlAttrFlags::UNDERLINE,
    }
}

/// Resolve one buffer line of a terminal into per-column highlight ids.
///
/// The screen painter calls this for every visible line of a terminal
/// buffer; `term_attrs` is its scratch array, `TERM_ATTRS_MAX` wide. Lines
/// that are scrollback rather than screen resolve through the scrollback,
/// and lines below the screen are left alone.
///
/// `buffer` must hold a terminal.
pub(crate) fn terminal_get_line_attributes(
    buffer: Buf,
    linenr: c_int,
    term_attrs: &mut [c_int; TERM_ATTRS_MAX as usize],
) {
    let term = buffer
        .terminal_handle()
        .expect("the caller passes a terminal buffer");
    let (height, width) = term.read().size();
    debug_assert!(linenr != 0, "buffer line numbers are one-based");

    let row = linenr_to_row(term, linenr);
    if row >= height {
        return;
    }
    let width = width.min(TERM_ATTRS_MAX);

    for col in 0..width {
        // False for a scrollback cell past the end of a row stored while
        // the terminal was narrower; such a cell has no colours at all.
        //
        // `fetch_cell` fills it in whole either way.
        let mut cell = vterm::Cell::BLANK;
        let color_valid = fetch_cell(term, row, col, &mut cell);
        let fg_default = !color_valid || cell.fg.is_default_fg();
        let bg_default = !color_valid || cell.bg.is_default_bg();
        let (fg_index, bg_index) = (color_index(cell.fg), color_index(cell.bg));
        let (fg_indexed, bg_indexed) = (fg_index.is_some(), bg_index.is_some());

        // The cterm colour is one-based so that zero can mean "unset".
        let one_based = |default: bool, index: Option<int16_t>| match index {
            Some(index) if !default => index + 1,
            _ => 0,
        };
        let vt_fg_idx = one_based(fg_default, fg_index);
        let vt_bg_idx = one_based(bg_default, bg_index);
        // A palette entry the user configured resolves to a real RGB value
        // here; one they did not stays indexed, so that the UI's own palette
        // applies instead.
        let user_set = |idx: int16_t| {
            (1..=16).contains(&idx) && term.read().color_set.get()[as_index(c_int::from(idx) - 1)]
        };
        let (fg_set, bg_set) = (user_set(vt_fg_idx), user_set(vt_bg_idx));

        let attrs = cell.attrs;
        let mut hl_attrs = get_underline_hl_flag(attrs);
        for (set, bit) in [
            (attrs.bold(), HlAttrFlags::BOLD),
            (attrs.dim(), HlAttrFlags::DIM),
            (attrs.blink(), HlAttrFlags::BLINK),
            (attrs.conceal(), HlAttrFlags::CONCEALED),
            (attrs.overline(), HlAttrFlags::OVERLINE),
            (attrs.italic(), HlAttrFlags::ITALIC),
            (attrs.reverse(), HlAttrFlags::INVERSE),
            (attrs.strike(), HlAttrFlags::STRIKETHROUGH),
            (fg_indexed && !fg_set, HlAttrFlags::FG_INDEXED),
            (bg_indexed && !bg_set, HlAttrFlags::BG_INDEXED),
        ] {
            if set {
                hl_attrs |= bit;
            }
        }

        let mut attr_id = 0;
        if !hl_attrs.is_empty() || !fg_default || !bg_default {
            let resolved = HlAttrs {
                rgb_ae_attr: hl_attrs,
                cterm_ae_attr: hl_attrs,
                rgb_fg_color: if fg_default {
                    -1
                } else {
                    term.read().rgb(cell.fg)
                },
                rgb_bg_color: if bg_default {
                    -1
                } else {
                    term.read().rgb(cell.bg)
                },
                rgb_sp_color: -1 as RgbValue,
                cterm_fg_color: vt_fg_idx,
                cterm_bg_color: vt_bg_idx,
                hl_blend: -1,
                url: -1,
                font: -1,
            };
            attr_id = hl_get_term_attr(resolved);
        }
        // A hyperlink is its own attribute, layered over the colours.
        if cell.uri > 0 {
            attr_id = hl_combine_attr(attr_id, cell.uri);
        }
        // `width` was clamped to the array.
        term_attrs[as_index(col)] = attr_id;
    }
}

/// The buffer `term` draws into, 0 once it has been detached.
pub(crate) fn terminal_buf(term: Term) -> BufferHandle {
    term.read().buf_handle.get() as BufferHandle
}

/// [`terminal_close`] of `buffer`'s terminal, which must be set.
pub(crate) fn close_buf_terminal(buffer: Buf) {
    terminal_close(
        buffer
            .terminal_handle()
            .expect("the caller passes a terminal buffer"),
        -1,
    );
}

/// [`terminal_check_size`] of `buffer`'s terminal, when it has one.
pub(crate) fn check_buf_terminal_size(buffer: Buf) {
    if let Some(term) = buffer.terminal_handle() {
        terminal_check_size(term);
    }
}

/// Whether `term`'s child is still running.
pub(crate) fn terminal_running(term: Term) -> bool {
    !term.read().closed.get()
}

/// Whether `buffer` holds a terminal whose job is suspended.
pub(crate) fn buf_terminal_suspended(buffer: Buf) -> bool {
    buffer
        .terminal_handle()
        .is_some_and(|term| term.read().suspended.get())
}

/// Tell the child of `buffer`'s terminal, if it has one and asked for theme
/// updates, that `'background'` changed.
pub(crate) fn terminal_notify_theme(buffer: Buf, dark: bool) {
    let Some(term) = buffer.terminal_handle() else {
        return;
    };
    if !term.read().theme_updates.get() {
        return;
    }
    let report: &[u8] = if dark {
        b"\x1b[?997;1n"
    } else {
        b"\x1b[?997;2n"
    };
    terminal_send(term, report);
}

/// The buffer line an emulator row appears on, counting the scrollback
/// above it. The "nothing invalid" sentinel passes through unchanged.
fn row_to_linenr(term: Term, row: c_int) -> c_int {
    if row == c_int::MAX {
        return c_int::MAX;
    }
    row + count_as_int(term.read().sb.borrow().len()) + 1
}

/// The inverse of [`row_to_linenr`]. Negative for a scrollback line.
fn linenr_to_row(term: Term, linenr: c_int) -> c_int {
    linenr - count_as_int(term.read().sb.borrow().len()) - 1
}

/// Whether the user is typing at this terminal right now.
fn is_focused(term: Term) -> bool {
    STATE.get() & MODE_TERMINAL != 0 && Buf::current().terminal() == Some(term)
}

/// What `dict` holds under `key`, or nil.
///
/// The lookup cannot fail in a way this module's caller could act on, so the
/// error is cleared and dropped. **The answer BORROWS `dict`**:
/// The answer is a copy of the variable's value.
///
/// A key that is not there answers nil rather than a refusal.
fn dict_lookup(dict: &DictRef, key: &CStr) -> Object {
    dict_get_value(dict, &ApiString::from_cstr(key)).unwrap_or(Object::Nil)
}

/// `b:<key>`, falling back to `g:<key>`, if it is a string.
fn get_config_string(buffer: Buf, key: &CStr) -> Option<ApiString> {
    let mut obj = dict_lookup(&scope_vars(&buffer.read().b_bufvar), key);
    if obj.is_nil() {
        obj = dict_lookup(&globvar_dict(), key);
    }
    obj.into_string()
}
