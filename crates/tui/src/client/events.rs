//! What each `redraw` event does.
//!
//! An event's arguments arrive as the untyped [`Array`] the channel's
//! decoder produced. Each function here checks them against the event's
//! declared shape and calls the terminal's side with typed ones: the same
//! shape upstream generates from `ui_events.in.h`, spelled as a table so
//! that both names of every event are greppable.

#![forbid(unsafe_code)]

use super::{grid, session};
use crate::attrs::{tui_add_url, tui_default_colors_set, tui_hl_attr_define};
use crate::events::{
    tui_bell, tui_busy_start, tui_busy_stop, tui_chdir, tui_mode_change, tui_mode_info_set,
    tui_mouse_off, tui_mouse_on, tui_option_set, tui_set_icon, tui_set_title, tui_ui_send,
    tui_update_menu, tui_visual_bell,
};
use crate::host::host;
use crate::lifecycle::{tui_suspend, with_tui};
use crate::paint::{tui_flush, tui_screenshot};
use apivalue::{ApiDict, Array, Object};
use apivalue::{
    OBJECT_TYPE_ARRAY, OBJECT_TYPE_BOOLEAN, OBJECT_TYPE_DICT, OBJECT_TYPE_INTEGER,
    OBJECT_TYPE_STRING, ObjectType,
};
use cells::HlAttrs;
use core::ffi::CStr;
use logmsg::arg::msg_cstr;
use logmsg::{LOGLVL_ERR, logmsg};

/// The largest attribute id there is: a server keeps at most this many.
pub const MAX_ATTR_ID: usize = 65535;

/// What becomes of an event.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Handler {
    /// It is a `grid_line`, which the decoder takes apart itself.
    Line,
    /// Its arguments are an array, for this.
    Call(fn(Array)),
}

/// What becomes of the event called `name`, if the client knows it.
///
/// Asked for every event in a batch. The comparison is of the length before
/// the bytes, so a wrong name costs next to nothing.
pub(crate) fn handler(name: &[u8]) -> Option<Handler> {
    HANDLERS
        .iter()
        .find(|(event, _)| event.to_bytes() == name)
        .map(|&(_, handler)| handler)
}

/// Every `redraw` event this client understands.
///
/// Ordered by name length and then by name, which keeps the table diffable
/// against upstream's generated one.
static HANDLERS: [(&CStr, Handler); 28] = [
    (c"bell", Handler::Call(bell)),
    (c"chdir", Handler::Call(chdir)),
    (c"flush", Handler::Call(flush)),
    (c"connect", Handler::Call(session::connect)),
    (c"restart", Handler::Call(session::restart)),
    (c"suspend", Handler::Call(suspend)),
    (c"ui_send", Handler::Call(ui_send)),
    (c"mouse_on", Handler::Call(mouse_on)),
    (c"set_icon", Handler::Call(set_icon)),
    (c"busy_stop", Handler::Call(busy_stop)),
    (c"grid_line", Handler::Line),
    (c"mouse_off", Handler::Call(mouse_off)),
    (c"set_title", Handler::Call(set_title)),
    (c"busy_start", Handler::Call(busy_start)),
    (c"error_exit", Handler::Call(session::error_exit)),
    (c"grid_clear", Handler::Call(grid::grid_clear)),
    (c"option_set", Handler::Call(option_set)),
    (c"screenshot", Handler::Call(screenshot)),
    (c"mode_change", Handler::Call(mode_change)),
    (c"update_menu", Handler::Call(update_menu)),
    (c"visual_bell", Handler::Call(visual_bell)),
    (c"grid_resize", Handler::Call(grid::grid_resize)),
    (c"grid_scroll", Handler::Call(grid::grid_scroll)),
    (c"mode_info_set", Handler::Call(mode_info_set)),
    (c"hl_attr_define", Handler::Call(hl_attr_define)),
    (c"grid_cursor_goto", Handler::Call(grid::grid_cursor_goto)),
    (c"default_colors_set", Handler::Call(default_colors_set)),
    (
        c"_set_restart_on_crash_exit",
        Handler::Call(session::set_restart_on_crash_exit),
    ),
];

/// The `index`th argument of `args`, if it is there and has type `want`.
///
/// `want` of `None` accepts anything, for the one event whose argument is
/// declared as an untyped `Object`.
///
/// The value is **taken** out of the array: an event's arguments are handed
/// on to the sink, which owns what it is given.
pub(super) fn take_arg(
    args: &mut [Object],
    index: usize,
    want: Option<ObjectType>,
) -> Option<Object> {
    let value = args.get_mut(index)?;
    match want {
        Some(ty) if value.kind() != ty => None,
        _ => Some(value.take()),
    }
}

/// Notes that an event arrived with arguments it could not have.
///
/// A server of this build never sends one, so this is a corrupt stream or
/// a `--remote-ui` server that is not this build; there is nothing to do
/// about it but skip the event.
pub(super) fn bad_event(event: &'static CStr, wrapper: &'static CStr) {
    let name = msg_cstr(event);
    logmsg!(
        LOGLVL_ERR,
        wrapper,
        line!(),
        "Error handling ui event '{name}'"
    );
}

/// [`bad_event`] for arguments of the right type with a value out of
/// range.
pub(super) fn out_of_range(event: &'static CStr, wrapper: &'static CStr) {
    invalid_event(event, wrapper, "out of range");
}

/// [`bad_event`], naming the `problem`.
pub(super) fn invalid_event(event: &'static CStr, wrapper: &'static CStr, problem: &str) {
    let name = msg_cstr(event);
    logmsg!(
        LOGLVL_ERR,
        wrapper,
        line!(),
        "Invalid UI event: '{name}' {problem}"
    );
}

/// A `&'static CStr` from a name the macros have as a `&str`.
macro_rules! cstr {
    ($text:expr) => {
        match CStr::from_bytes_with_nul(concat!($text, "\0").as_bytes()) {
            Ok(name) => name,
            Err(_) => panic!("a Rust identifier holds no NUL"),
        }
    };
}

/// The [`ObjectType`] an argument declared as `$ty` must arrive as.
macro_rules! tag {
    (Boolean) => {
        Some(OBJECT_TYPE_BOOLEAN)
    };
    (Integer) => {
        Some(OBJECT_TYPE_INTEGER)
    };
    (ApiString) => {
        Some(OBJECT_TYPE_STRING)
    };
    (Array) => {
        Some(OBJECT_TYPE_ARRAY)
    };
    (Dict) => {
        Some(OBJECT_TYPE_DICT)
    };
    (Object) => {
        None
    };
}

/// The payload of a checked argument, as the declared type. [`arg`] has
/// already compared the tag against [`tag`], so the variant is the one the
/// declaration names.
macro_rules! payload {
    (Boolean, $v:expr) => {
        $v.as_boolean().expect("`take_arg` checked the tag")
    };
    (Integer, $v:expr) => {
        $v.as_integer().expect("`take_arg` checked the tag")
    };
    (ApiString, $v:expr) => {
        $v.into_string().expect("`take_arg` checked the tag")
    };
    (Array, $v:expr) => {
        $v.into_array().expect("`take_arg` checked the tag")
    };
    (Dict, $v:expr) => {
        $v.into_dict().expect("`arg` checked the tag")
    };
    (Object, $v:expr) => {
        $v
    };
}

/// Defines a wrapper that checks an event's arguments and forwards them.
///
/// Both names are spelled out: the event as it arrives on the wire, and
/// the TUI function it ends at. Anything that needs to do more than
/// forward is written out below instead.
macro_rules! forward {
    ($(
        $(#[$attr:meta])*
        fn $wrapper:ident($($arg:ident: $ty:ident),* $(,)?) => $sink:ident, $event:expr;
    )*) => {$(
        $(#[$attr])*
        fn $wrapper(mut args: Array) {
            // An event may take no arguments, in which case neither of
            // these is read; borrowing them keeps that case warning-free
            // without an allow on every wrapper.
            let mut index = 0usize;
            let _ = (&mut args, &mut index);
            $(
                let Some($arg) = take_arg(&mut args, index, tag!($ty)) else {
                    return bad_event($event, cstr!(stringify!($wrapper)));
                };
                index += 1;
            )*
            // The last repetition's `index += 1` has no reader; this is it,
            // rather than an `unused_assignments` allow per wrapper.
            let _ = index;
            let () = with_tui(|t| $sink(t $(, payload!($ty, $arg))*));
        }
    )*};
}

forward! {
    fn update_menu() => tui_update_menu, c"update_menu";
    fn busy_start() => tui_busy_start, c"busy_start";
    fn busy_stop() => tui_busy_stop, c"busy_stop";
    fn mouse_on() => tui_mouse_on, c"mouse_on";
    fn mouse_off() => tui_mouse_off, c"mouse_off";
    fn bell() => tui_bell, c"bell";
    fn visual_bell() => tui_visual_bell, c"visual_bell";
    /// Everything since the last flush may now be shown.
    fn flush() => tui_flush, c"flush";
    fn suspend() => tui_suspend, c"suspend";
    fn set_title(title: ApiString) => tui_set_title, c"set_title";
    fn set_icon(icon: ApiString) => tui_set_icon, c"set_icon";
    /// Write the screen to a file, for the screen tests.
    fn screenshot(path: ApiString) => tui_screenshot, c"screenshot";
    /// A UI option changed. Its value keeps whatever type the option has,
    /// so it is the one argument that is not type-checked here.
    fn option_set(name: ApiString, value: Object) => tui_option_set, c"option_set";
    /// The server's working directory changed.
    fn chdir(path: ApiString) => tui_chdir, c"chdir";
    /// A control sequence the server produced, to be written through.
    fn ui_send(content: ApiString) => tui_ui_send, c"ui_send";
    /// The colours `Normal` resolves to.
    fn default_colors_set(
        rgb_fg: Integer,
        rgb_bg: Integer,
        rgb_sp: Integer,
        cterm_fg: Integer,
        cterm_bg: Integer,
    ) => tui_default_colors_set, c"default_colors_set";
}

// The events below carry an index the TUI uses as one. The server is not
// necessarily this build (`--remote-ui` connects to whatever listens), so
// an index out of range is skipped (or a bad event), not a panic in the TUI.

/// The cursor shapes and blink timings for each mode: one dict per mode.
/// The TUI skips an entry that is not a dict and modes past those it keeps
/// shapes for.
fn mode_info_set(mut args: Array) {
    let (Some(enabled), Some(styles)) = (
        take_arg(&mut args, 0, tag!(Boolean)),
        take_arg(&mut args, 1, tag!(Array)),
    ) else {
        return bad_event(c"mode_info_set", c"mode_info_set");
    };
    let (enabled, styles) = (payload!(Boolean, enabled), payload!(Array, styles));
    with_tui(|t| tui_mode_info_set(t, enabled, styles));
}

/// The editor changed mode, which it names by its index into the shapes
/// `mode_info_set` sent; the TUI shows no shape for one out of range.
fn mode_change(mut args: Array) {
    let (Some(mode), Some(mode_idx)) = (
        take_arg(&mut args, 0, tag!(ApiString)),
        take_arg(&mut args, 1, tag!(Integer)),
    ) else {
        return bad_event(c"mode_change", c"mode_change");
    };
    let (mode, mode_idx) = (payload!(ApiString, mode), payload!(Integer, mode_idx));
    with_tui(|t| tui_mode_change(t, mode, mode_idx));
}

/// Announces a highlight attribute id, converting both dicts back into the
/// attribute entry the TUI keeps. The TUI's table is indexed by id, so an
/// id past any the server's attribute table reaches is refused rather
/// than grown to.
fn hl_attr_define(mut args: Array) {
    let (Some(id), Some(rgb), Some(cterm), Some(info)) = (
        take_arg(&mut args, 0, Some(OBJECT_TYPE_INTEGER)),
        take_arg(&mut args, 1, Some(OBJECT_TYPE_DICT)),
        take_arg(&mut args, 2, Some(OBJECT_TYPE_DICT)),
        take_arg(&mut args, 3, Some(OBJECT_TYPE_ARRAY)),
    ) else {
        return bad_event(c"hl_attr_define", c"hl_attr_define");
    };
    let expect = "`arg` checked the tag";
    let (id, rgb, cterm, info) = (
        id.as_integer().expect(expect),
        rgb.into_dict().expect(expect),
        cterm.into_dict().expect(expect),
        info.into_array().expect(expect),
    );
    if !usize::try_from(id).is_ok_and(|id| id <= MAX_ATTR_ID) {
        return out_of_range(c"hl_attr_define", c"hl_attr_define");
    }
    // Both conversions intern URLs in the TUI, so they run before the
    // state is lent to the definition.
    let (rgb, cterm) = (highlight(rgb, true), highlight(cterm, false));
    with_tui(|t| tui_hl_attr_define(t, id, rgb, cterm, info));
}

/// The attributes `dict` describes, as the server's `hl_attr_define` spelled
/// them.
fn highlight(dict: ApiDict, rgb: bool) -> HlAttrs {
    let (mut attrs, url) = (host().highlight)(dict, rgb);
    // A link is not an attribute the terminal understands; the TUI interns
    // it and the attributes keep the index.
    if let Some(url) = url {
        let url = (!url.is_null()).then(|| url.as_cstr());
        attrs.url = with_tui(|t| tui_add_url(t, url));
    }
    attrs
}

#[cfg(test)]
mod tests {
    use super::*;
    use apivalue::Integer;
    use core::mem::ManuallyDrop;

    fn array(items: Vec<Object>) -> Object {
        Object::Array(ManuallyDrop::new(Array::from(items)))
    }

    fn dict() -> Object {
        Object::Dict(ManuallyDrop::new(ApiDict::new()))
    }

    /// An attribute id from the server the TUI would grow its table to is
    /// range-checked before it gets there. No TUI is started here, so an
    /// event that got past its check would panic in `with_tui`. (Mode
    /// indexes and shape lists reach the TUI, which skips what is out of
    /// range.)
    #[test]
    fn an_attribute_id_out_of_range_is_a_bad_event() {
        let too_big = Integer::try_from(MAX_ATTR_ID).expect("a small table") + 1;
        for id in [-1, too_big, Integer::MIN] {
            hl_attr_define(Array::from(vec![
                Object::Integer(id),
                dict(),
                dict(),
                array(vec![]),
            ]));
        }
    }
}
