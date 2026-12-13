//! The UI events that are not painting.
//!
//! Everything the editor can tell the TUI that does not change what is on
//! the screen: whether it is busy, what the cursor should look like, whether
//! the mouse is being watched, the window title, and the handful of options
//! the TUI itself acts on.
//!
//! These are the sinks the UI client dispatches to; the painting ones live
//! in [`paint`](super::paint).

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `tui/{tui,input,output,events}.rs` row in docs/perimeter.md.
#![allow(unsafe_code)]

use crate::log::{LOGLVL_ERR, logmsg};
use crate::message_fmt::msg_cstr;
use crate::msgpack_rpc::channel::rpc_send_event;
use crate::os::fs::os_strerror;
use crate::startup::{STDIN_ISATTY, UI_CLIENT_CHANNEL_ID};
use crate::tui::cursor::{
    CURSOR_STYLE_ENABLED, decode_cursor_entry, reset_style as cursor_reset_style,
    set_mode as cursor_set_mode,
};
use crate::tui::negotiate::{
    MOUSE_ANY_EVENT, MOUSE_BUTTON_EVENT, MOUSE_SGR_EXT, tui_set_term_mode,
};
use crate::tui::output::{TERMINFO_SEQ_LIMIT, flush, out, terminfo_out};
use crate::tui::paint::invalidate;
use crate::tui::state::TUIData;
use crate::tui::terminfo::terminfo_info_msg;
use crate::types::{ApiString, Array, ArrayBuf, DictBuf, Integer, Object};
use ::terminfo::Cap;
use uv::{UV_RUN_DEFAULT, UV_TTY_MODE_IO, UV_TTY_MODE_NORMAL};
use uv::{uv_buf_t, uv_write_t};
use uv::{uv_chdir, uv_run, uv_sleep, uv_tty_set_mode, uv_write};

/// The longest title worth sending. Terminals truncate long ones anyway, and
/// a title that does not fit the staging buffer would be cut mid-sequence.
const MAX_TITLE: usize = 4096;

/// The menu the TUI does not draw.
pub fn tui_update_menu(_tui: &mut TUIData) {}

/// The editor is busy: hide the cursor until it says otherwise.
pub fn tui_busy_start(tui: &mut TUIData) {
    tui.busy = true;
}

/// The editor is idle again.
pub fn tui_busy_stop(tui: &mut TUIData) {
    tui.busy = false;
}

/// Start reporting mouse events.
pub fn tui_mouse_on(tui: &mut TUIData) {
    if tui.mouse_enabled {
        return;
    }
    tui_set_term_mode(tui, MOUSE_BUTTON_EVENT, true);
    // SGR coordinates, so columns past 223 are reportable at all.
    tui_set_term_mode(tui, MOUSE_SGR_EXT, true);
    if tui.mouse_move_enabled {
        tui_set_term_mode(tui, MOUSE_ANY_EVENT, true);
    }
    tui.mouse_enabled = true;
}

/// Stop reporting mouse events, in the reverse order they were turned on.
pub fn tui_mouse_off(tui: &mut TUIData) {
    if !tui.mouse_enabled {
        return;
    }
    if tui.mouse_move_enabled {
        tui_set_term_mode(tui, MOUSE_ANY_EVENT, false);
    }
    tui_set_term_mode(tui, MOUSE_BUTTON_EVENT, false);
    tui_set_term_mode(tui, MOUSE_SGR_EXT, false);
    tui.mouse_enabled = false;
}

/// The editor's `'guicursor'` was (re)parsed: take the cursor description
/// for every mode. `args` is an array of mode dictionaries.
pub fn tui_mode_info_set(tui: &mut TUIData, guicursor_enabled: bool, args: Array) {
    CURSOR_STYLE_ENABLED.set(guicursor_enabled);
    if !guicursor_enabled {
        cursor_reset_style(tui);
        return;
    }
    // Shapes past the modes the TUI knows, and entries that are not a
    // dict, are the server's mistake: skipped.
    for (shape, entry) in tui.cursor_shapes.iter_mut().zip(args.iter()) {
        if let Some(entry) = entry.as_dict() {
            *shape = decode_cursor_entry(entry);
        }
    }
    let showing = tui.showing_mode;
    cursor_set_mode(tui, showing);
}

/// The editor changed mode: dress the cursor for it.
///
/// This is also where startup ends, because it is the first event that
/// arrives after the editor has finished reading its configuration.
///
pub fn tui_mode_change(tui: &mut TUIData, _mode: ApiString, mode_idx: Integer) {
    // Reading from a pipe while writing to a tty leaves libuv's idea of the
    // terminal mode stale; setting it twice re-applies it.
    if let Some(tty) = tui.handles.output_tty()
        && tui.is_starting
        && !STDIN_ISATTY.get()
    {
        for mode in [UV_TTY_MODE_NORMAL, UV_TTY_MODE_IO] {
            // SAFETY: the TUI's open tty handle; libuv owns its state.
            let ret = unsafe { uv_tty_set_mode(tty, mode) };
            if ret != 0 {
                logmsg!(
                    LOGLVL_ERR,
                    c"tui_mode_change",
                    0,
                    "uv_tty_set_mode failed: {}",
                    msg_cstr(os_strerror(ret))
                );
            }
        }
    }
    // A mode out of range (from a server that is not this build) shows no
    // shape: `cursor_set_mode` skips it.
    let mode_idx = usize::try_from(mode_idx).unwrap_or(usize::MAX);
    cursor_set_mode(tui, mode_idx);
    if tui.is_starting && tui.verbose >= 3 {
        show_verbose_terminfo(tui);
    }
    tui.is_starting = false;
    tui.showing_mode = mode_idx;
}

/// Ring the terminal's bell.
///
pub fn tui_bell(tui: &mut TUIData) {
    out(tui, b"\x07");
}

/// Flash the screen instead of ringing.
///
pub fn tui_visual_bell(tui: &mut TUIData) {
    if tui.screen_or_tmux {
        // screen and tmux have a visual bell of their own; reverse video
        // would be applied to their own status line as well.
        out(tui, b"\x1bg");
    } else {
        // Reverse the screen, hold it long enough to be seen, undo it.
        out(tui, b"\x1b[?5h");
        flush(tui);
        uv_sleep(VISUAL_BELL_MS);
        out(tui, b"\x1b[?5l");
    }
    flush(tui);
}

/// How long the screen stays reversed for a visual bell.
const VISUAL_BELL_MS: core::ffi::c_uint = 100;

/// Send `content` to the terminal verbatim.
///
/// This is `ui_send`: whatever the editor wrote goes out as it stands,
/// without the TUI interpreting any of it -- staged with the frame being
/// assembled, if one is (regions to repaint, or output already staged), so
/// it does not tear from the frame it was computed for; and otherwise
/// written at once, outside the staging buffer.
pub fn tui_ui_send(tui: &mut TUIData, content: ApiString) {
    if !tui.invalid_regions.is_empty() || !tui.staging.is_empty() {
        out(tui, content.as_bytes());
        return;
    }
    let Some(output) = tui.handles.output_stream() else {
        return;
    };
    // SAFETY: an API string owns `len()` readable bytes; `uv_write` fills in
    // the request, which lives until the loop below has run it.
    unsafe {
        let mut req: uv_write_t = core::mem::zeroed();
        let buf = uv_buf_t {
            base: content.data(),
            len: content.len(),
        };
        let ret = uv_write(&raw mut req, output, &raw const buf, 1, None);
        if ret != 0 {
            logmsg!(
                LOGLVL_ERR,
                c"tui_ui_send",
                0,
                "uv_write failed: {}",
                msg_cstr(os_strerror(ret))
            );
        }
        uv_run(tui.handles.write_loop(), UV_RUN_DEFAULT);
    }
}

/// Set the terminal's window title, or put back the one it had.
///
/// The title is saved on the terminal's own stack the first time one is set,
/// and restored when the editor asks for an empty one — which is what stops
/// a terminal being left titled `nvim` after the editor exits.
///
pub fn tui_set_title(tui: &mut TUIData, title: ApiString) {
    if !tui.can_set_title {
        return;
    }
    let too_long = title.len() > MAX_TITLE;
    if too_long {
        logmsg!(
            LOGLVL_ERR,
            c"tui_set_title",
            0,
            "set_title: title string too long!"
        );
    }
    if !title.is_empty() && !too_long {
        if !tui.title_enabled {
            out(tui, b"\x1b[22;0t");
            tui.title_enabled = true;
        }
        // The title and its brackets have to reach the terminal in one
        // piece, so make room for all of it before starting.
        if tui.staging.room() < title.len() + 2 * TERMINFO_SEQ_LIMIT {
            flush(tui);
        }
        terminfo_out(tui, Cap::ToStatusLine);
        out(tui, title.as_bytes());
        terminfo_out(tui, Cap::FromStatusLine);
    } else if tui.title_enabled {
        out(tui, b"\x1b[23;0t");
        tui.title_enabled = false;
    }
}

/// The icon name, which no terminal this runs on distinguishes from the
/// title.
///
pub fn tui_set_icon(_tui: &mut TUIData, _icon: ApiString) {}

/// An option the TUI acts on changed.
///
/// `value` should hold the type that option's name implies; a value that
/// arrives as something else leaves the option alone rather than
/// reinterpreting its bytes, which is what the transpiled union read did.
pub fn tui_option_set(tui: &mut TUIData, name: ApiString, value: Object) {
    let is = |option: &core::ffi::CStr| name.as_cstr() == option;
    let boolean = || value.as_boolean().unwrap_or_default();
    let integer = || value.as_integer().unwrap_or_default();

    if is(c"mousemoveevent") {
        let wanted = boolean();
        if tui.mouse_move_enabled != wanted {
            // The mode is part of what mouse reporting turns on, so it can
            // only change while reporting is off.
            if tui.mouse_enabled {
                tui_mouse_off(tui);
                tui.mouse_move_enabled = wanted;
                tui_mouse_on(tui);
            } else {
                tui.mouse_move_enabled = wanted;
            }
        }
    } else if is(c"termguicolors") {
        tui.rgb = boolean();
        tui.print_attr_id = -1;
        let (height, width) = (tui.grid.height, tui.grid.width);
        invalidate(tui, 0, height, 0, width);
        // The editor decides what colours to send by what the UI says it
        // wants, so tell it this changed.
        if UI_CLIENT_CHANNEL_ID.get() != 0 {
            let mut args = ArrayBuf::<2>::new();
            args.push(Object::literal("rgb"));
            args.push(Object::boolean(boolean()));
            rpc_send_event(
                UI_CLIENT_CHANNEL_ID.get(),
                c"nvim_ui_set_option",
                args.array(),
            );
        }
    } else if is(c"ttimeout") {
        tui.input.ttimeout = boolean();
    } else if is(c"ttimeoutlen") {
        tui.input.ttimeoutlen = integer();
    } else if is(c"verbose") {
        tui.verbose = integer();
    } else if is(c"termsync") {
        tui.sync_output = boolean();
    }
}

/// Follow the editor into its new working directory, so that relative paths
/// in what the terminal is told mean the same thing.
pub fn tui_chdir(_tui: &mut TUIData, path: ApiString) {
    // SAFETY: an API string is NUL-terminated (null only for the null
    // string, which `uv_chdir` refuses), and `uv_strerror` answers a static
    // string.
    unsafe {
        let err = uv_chdir(path.data());
        if err != 0 {
            logmsg!(
                LOGLVL_ERR,
                c"tui_chdir",
                0,
                "Failed to chdir to {}: {}",
                msg_cstr(path.as_cstr()),
                msg_cstr(os_strerror(err))
            );
        }
    }
}

/// Echo what was resolved about this terminal, for `nvim -V3`.
///
/// `tui`'s terminfo must be resolved; an unresolved one is reported under
/// an empty name.
fn show_verbose_terminfo(tui: &TUIData) {
    let term = tui.term.as_deref().unwrap_or_default();
    let info = terminfo_info_msg(&tui.ti, term, tui.terminfo_found_in_db);

    // Each chunk is [text] or [text, highlight group], as `nvim_echo` takes.
    let mut title = ArrayBuf::<2>::new();
    title.push(Object::literal("\n\n--- Terminal info --- {{{\n"));
    title.push(Object::literal("Title"));
    let mut body = ArrayBuf::<1>::new();
    body.push(Object::string(info));
    let mut end_fold = ArrayBuf::<2>::new();
    end_fold.push(Object::literal("}}}\n"));
    end_fold.push(Object::literal("Title"));
    let mut chunks = ArrayBuf::<3>::new();
    chunks.push(title.object());
    chunks.push(body.object());
    chunks.push(end_fold.object());

    let mut opts = DictBuf::<1>::new();
    opts.insert(c"verbose", Object::boolean(true));
    let mut args = ArrayBuf::<3>::new();
    args.push(chunks.object());
    args.push(Object::boolean(true));
    args.push(opts.object());

    rpc_send_event(UI_CLIENT_CHANNEL_ID.get(), c"nvim_echo", args.array());
}
