//! The shape, blink and colour of the terminal cursor.
//!
//! The editor describes the cursor it wants per mode -- one [`Cursor`] for
//! each -- and the TUI turns whichever is current into escape sequences. Two
//! of those are terminfo capabilities (`set_cursor_style`,
//! `set_cursor_color`); [`decscusr_code`] is the number they know a shape
//! by.

#![forbid(unsafe_code)]

use crate::num::{as_index, low_int};
use crate::output::{terminfo_out, terminfo_print_nums, terminfo_print_str};
use crate::state::TUIData;
use apivalue::{ApiDict, ApiString, Object};
use cells::HlAttrFlags;
use core::ffi::c_int;
use globalcell::GlobalCell;
use logmsg::arg::msg_cstr_opt;
use logmsg::{LOGLVL_WRN, logmsg};
use terminfo::Cap;

/// Does the editor want the TUI driving cursor style at all? `'guicursor'`
/// being empty switches the whole mechanism off, and then the TUI must put
/// the cursor back the way it found it.
pub(crate) static CURSOR_STYLE_ENABLED: GlobalCell<bool> = GlobalCell::new(false);

/// The blend value `'guicursor'` uses to mean "no cursor at all".
const BLEND_INVISIBLE: i32 = 100;

/// How many modes the editor describes a cursor for.
pub(crate) const MODES: usize = 18;

/// What the cursor looks like.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shape {
    Block,
    Horizontal,
    Vertical,
}

/// The cursor one mode asks for.
#[derive(Clone, Debug)]
pub(crate) struct Cursor {
    shape: Shape,
    /// Milliseconds lit and dark; zero for either does not blink.
    blink_on: c_int,
    blink_off: c_int,
    /// The highlight it is coloured with; 0 is none.
    attr_id: c_int,
}

impl Cursor {
    /// A steady block in the terminal's own colour: a mode the server has
    /// not described.
    pub(crate) const PLAIN: Self = Self {
        shape: Shape::Block,
        blink_on: 0,
        blink_off: 0,
        attr_id: 0,
    };
}

/// The DECSCUSR parameter for a shape, in its steady form.
///
/// DECSCUSR numbers the shapes 1/3/5 for block/underline/bar and uses the
/// odd number for blinking, the even one above it for steady -- the inverse
/// of the editor's `blinkon`/`blinkoff` pair, where zero means "do not
/// blink". Hence the `+ 1` rather than a second table.
fn decscusr_code(entry: &Cursor) -> c_int {
    let base = match entry.shape {
        Shape::Block => 1,
        Shape::Horizontal => 3,
        Shape::Vertical => 5,
    };
    let steady = entry.blink_on == 0 || entry.blink_off == 0;
    base + c_int::from(steady)
}

/// The shape `'guicursor'` names, falling back to a block.
fn decode_shape(shape: &ApiString) -> Shape {
    match shape.as_bytes() {
        b"block" => Shape::Block,
        b"vertical" => Shape::Vertical,
        b"horizontal" => Shape::Horizontal,
        _ => {
            let shown = msg_cstr_opt((!shape.is_null()).then(|| shape.as_cstr()));
            logmsg!(
                LOGLVL_WRN,
                c"tui_cursor_decode_shape",
                0,
                "Unknown shape value '{}'",
                shown
            );
            Shape::Block
        }
    }
}

/// Read one mode's cursor description out of the API dict the editor sent.
///
/// Unrecognised keys are ignored and missing ones stay plain.
pub(crate) fn decode_cursor(args: &ApiDict) -> Cursor {
    let mut entry = Cursor::PLAIN;
    for item in args {
        // A value of the wrong kind keeps the default, the same as a
        // key nobody recognised; the transpile read the union arm the
        // *key* named and would have dereferenced whatever was there.
        match (item.key.bytes(), &item.value) {
            (b"cursor_shape", Object::String(name)) => entry.shape = decode_shape(name),
            (b"blinkon", Object::Integer(ms)) => entry.blink_on = low_int(*ms),
            (b"blinkoff", Object::Integer(ms)) => entry.blink_off = low_int(*ms),
            (b"attr_id", Object::Integer(id)) => entry.attr_id = low_int(*id),
            _ => {}
        }
    }
    entry
}

/// Put the cursor style back to the terminal's default.
pub(crate) fn reset_style(tui: &mut TUIData) {
    terminfo_out(tui, Cap::ResetCursorStyle);
}

/// Emit the cursor the editor wants for `mode`.
pub(crate) fn set_mode(tui: &mut TUIData, mode: usize) {
    if !CURSOR_STYLE_ENABLED.get() {
        reset_style(tui);
        return;
    }
    // A mode the server sent out of range has no shape to show.
    let Some(entry) = tui.cursor_shapes.get(mode).cloned() else {
        return;
    };
    apply_color(tui, &entry);
    terminfo_print_nums(tui, Cap::SetCursorStyle, &[decscusr_code(&entry)]);
}

/// Colour the cursor to match the highlight group its mode names, or undo a
/// colour a previous mode set.
///
/// Only meaningful with an attribute id in range and a truecolour terminal:
/// the cursor colour capability takes an RGB value, and there is nothing
/// sensible to send it from a palette index.
///
fn apply_color(tui: &mut TUIData, entry: &Cursor) {
    let in_range = entry.attr_id > 0 && as_index(entry.attr_id) < tui.attrs.len() && tui.rgb;
    if !in_range {
        // Attribute 0 means "no special cursor". Only bother resetting if a
        // previous mode actually changed something.
        if entry.attr_id == 0 && (tui.want_invisible || tui.cursor_has_color) {
            tui.want_invisible = false;
            tui.cursor_has_color = false;
            terminfo_out(tui, Cap::ResetCursorColor);
        }
        return;
    }

    let aep = &tui.attrs[as_index(entry.attr_id)];
    let (blend, ae_attr, bg_color) = (aep.hl_blend, aep.rgb_ae_attr, aep.rgb_bg_color);
    tui.want_invisible = blend == BLEND_INVISIBLE;
    if tui.want_invisible {
        return;
    }
    if ae_attr.has(HlAttrFlags::INVERSE) {
        // The terminal's own inverse video is the cursor; any colour we set
        // would fight it.
        terminfo_out(tui, Cap::ResetCursorColor);
    } else if bg_color >= 0 {
        // Some terminals want `#rrggbb`, the rest a bare number; which one
        // was settled when the description was augmented.
        if tui.set_cursor_color_as_str {
            // 24 bits is all the capability can carry.
            let color = bg_color & 0xff_ffff;
            let text = format!("#{color:06x}");
            terminfo_print_str(tui, Cap::SetCursorColor, text.as_bytes());
        } else {
            terminfo_print_nums(tui, Cap::SetCursorColor, &[bg_color]);
        }
        tui.cursor_has_color = true;
    }
}
