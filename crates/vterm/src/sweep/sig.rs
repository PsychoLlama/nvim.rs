//! The sweep's signature formats: how a colour, a pen, the state machine, a
//! cell and a callback's arguments are spelled in a report row.
//!
//! Every format here is byte-for-byte the one the differential's first
//! implementation printed (a LuaJIT script driving the C interface), because
//! the committed digest was cut from that implementation's report. That
//! includes its accidents: see [`fnv32`].

#![forbid(unsafe_code)]

use core::fmt::Write as _;

use crate::host::{Csi, Fragment, GlyphTable};
use crate::internal::{MouseProtocol, ParserBlock, StateMode};
use crate::parser::ParserState;
use crate::screen::Screen;
use crate::state::State;
use crate::types::{
    Attr, Baseline, Cell, CellAttrs, Color, ColorKind, CursorShape, Damage, DoubleHeight, LineInfo,
    MouseMode, Pen, Pos, Prop, Rect, Terminator, Underline,
};

// The numbers libvterm gave what is an enum here. The digest was cut over
// those numbers, so the signatures keep printing them.

fn flag(on: bool) -> u32 {
    u32::from(on)
}

fn underline_number(underline: Underline) -> u32 {
    match underline {
        Underline::Off => 0,
        Underline::Single => 1,
        Underline::Double => 2,
        Underline::Curly => 3,
    }
}

fn baseline_number(baseline: Baseline) -> u32 {
    match baseline {
        Baseline::Normal => 0,
        Baseline::Raise => 1,
        Baseline::Lower => 2,
    }
}

pub(super) fn double_height_number(half: DoubleHeight) -> u32 {
    match half {
        DoubleHeight::Off => 0,
        DoubleHeight::Top => 1,
        DoubleHeight::Bottom => 2,
    }
}

fn cursor_shape_number(shape: CursorShape) -> u32 {
    match shape {
        CursorShape::Unset => 0,
        CursorShape::Block => 1,
        CursorShape::Underline => 2,
        CursorShape::BarLeft => 3,
    }
}

/// The value the mouse property carried.
fn mouse_mode_number(mode: MouseMode) -> u32 {
    match mode {
        MouseMode::None => 0,
        MouseMode::Click => 1,
        MouseMode::Drag => 2,
        MouseMode::Move => 3,
    }
}

/// The want-flags the state kept for it: click 1, drag 2, move 4.
fn mouse_flags(mode: MouseMode) -> u32 {
    match mode {
        MouseMode::None => 0,
        MouseMode::Click => 1,
        MouseMode::Drag => 3,
        MouseMode::Move => 5,
    }
}

fn mouse_protocol_number(protocol: MouseProtocol) -> u32 {
    match protocol {
        MouseProtocol::X10 => 0,
        MouseProtocol::Utf8 => 1,
        MouseProtocol::Sgr => 2,
        MouseProtocol::Rxvt => 3,
    }
}

fn damage_number(size: Damage) -> u32 {
    match size {
        Damage::Cell => 0,
        Damage::Row => 1,
        Damage::Screen => 2,
        Damage::Scroll => 3,
    }
}

fn terminator_number(terminator: Terminator) -> u32 {
    match terminator {
        Terminator::Bel => 0,
        Terminator::St => 1,
    }
}

fn parser_state_number(state: ParserState) -> u32 {
    match state {
        ParserState::Normal => 0,
        ParserState::CsiLeader => 1,
        ParserState::CsiArgs => 2,
        ParserState::CsiIntermed => 3,
        ParserState::DcsCommand => 4,
        ParserState::OscCommand => 5,
        ParserState::Osc => 6,
        ParserState::Dcs => 7,
        ParserState::Apc => 8,
        ParserState::Pm => 9,
        ParserState::Sos => 10,
    }
}

/// A byte string with everything outside printable ASCII, and the backslash,
/// spelled `\xNN`. The result is ASCII, which is why a report row is a
/// `String` although nothing the terminal handles is text.
pub(super) fn esc(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        if byte < 0x20 || byte == b'\\' || byte >= 0x7f {
            let _ = write!(out, "\\x{byte:02x}");
        } else {
            out.push(char::from(byte));
        }
    }
    out
}

/// A byte string as the canonical JSON quotes it: control characters, the
/// quote, the backslash and every high byte spelled `\xNN`.
fn quote(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() + 2);
    out.push('"');
    for &byte in bytes {
        if byte < 0x20 || byte == 0x7f || byte == b'"' || byte == b'\\' || byte >= 0x80 {
            let _ = write!(out, "\\x{byte:02x}");
        } else {
            out.push(char::from(byte));
        }
    }
    out.push('"');
    out
}

/// LuaJIT's number-to-bit-operand conversion: add 2^52 + 2^51 and keep the
/// low word of the sum's bit pattern. Exact for an integer below 2^51, and
/// not a conversion at all above it.
fn to_bit(number: f64) -> i32 {
    let low_word = (number + 6_755_399_441_055_744.0).to_bits() & 0xffff_ffff;
    u32::try_from(low_word)
        .expect("masked to a word")
        .cast_signed()
}

/// The hash a capped string is suffixed with, so that a capped answer still
/// differs when its tail moves.
///
/// Written as FNV-1a, but it is not: the first implementation multiplied in
/// LuaJIT's doubles, where the product passes 2^53 and loses its low bits
/// before the bit operation reads it. The digest holds that function's
/// answers, so this reproduces the arithmetic rather than the intent.
fn fnv32(bytes: &[u8]) -> i32 {
    let mut hash: f64 = 2_166_136_261.0;
    for &byte in bytes {
        hash = f64::from(to_bit(hash) ^ i32::from(byte));
        hash = f64::from(to_bit(hash * 16_777_619.0));
    }
    to_bit(hash)
}

/// `text` cut to `limit` bytes, with how much was cut and a hash of the
/// whole. A negative hash prints sign-extended to sixteen digits, as the
/// first implementation's `%08x` did.
pub(super) fn cap(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let hash = fnv32(text.as_bytes());
    let digits = if hash < 0 {
        format!("{:016x}", i64::from(hash))
    } else {
        format!("{hash:08x}")
    };
    format!("{}...<+{},h={digits}>", &text[..limit], text.len() - limit)
}

/// How long a whole report row may be before it is capped.
pub(super) const ROW_LIMIT: usize = 1400;

/// 64-bit FNV-1a, in hex: what the committed digest keeps of a row.
pub(super) fn digest(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Each non-alphanumeric byte of a sequence as two hex digits: how a case
/// names the escape sequence it is about.
pub(super) fn hex_label(bytes: impl AsRef<[u8]>) -> String {
    let mut out = String::new();
    for &byte in bytes.as_ref() {
        if byte.is_ascii_alphanumeric() {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "{byte:02x}");
        }
    }
    out
}

/// One member of a row's canonical JSON.
#[derive(Debug)]
pub(super) enum Json<'a> {
    Text(&'a [u8]),
    List(&'a [String]),
}

/// A row's structured answer: an object with its keys sorted, every string
/// quoted by [`quote`], and a list of strings for the events.
pub(super) fn canon(mut members: Vec<(&str, Json<'_>)>) -> String {
    members.sort_by_key(|&(key, _)| key);
    let mut out = String::from("{");
    for (at, (key, value)) in members.iter().enumerate() {
        if at > 0 {
            out.push(',');
        }
        out.push_str(&quote(key.as_bytes()));
        out.push(':');
        match value {
            Json::Text(text) => out.push_str(&quote(text)),
            Json::List(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&quote(item.as_bytes()));
                }
                out.push(']');
            }
        }
    }
    out.push('}');
    out
}

pub(super) fn rect_sig(rect: Rect) -> String {
    format!(
        "{},{},{},{}",
        rect.start_row, rect.end_row, rect.start_col, rect.end_col
    )
}

pub(super) fn pos_sig(pos: Pos) -> String {
    format!("{},{}", pos.row, pos.col)
}

/// A control string's fragment: its `initial` and `last` marks, its
/// terminator and its bytes.
pub(super) fn fragment_sig(frag: Fragment<'_>) -> String {
    format!(
        "i{}f{}t{}:{}",
        u8::from(frag.initial),
        u8::from(frag.last),
        terminator_number(frag.terminator),
        esc(frag.bytes())
    )
}

/// An argument as the first implementation printed it: converted to a
/// double on the way, so one past 2^53 (only an overflowed parameter is)
/// reads as the nearest double. Spelled through text because that is the
/// conversion with no cast in it.
fn through_double(arg: i64) -> String {
    let nearest: f64 = arg.to_string().parse().expect("an integer parses");
    format!("{nearest:.0}")
}

/// A control sequence: leader, raw arguments (the "more follow" bit and the
/// "missing" sentinel left in), intermediates and final byte.
pub(super) fn csi_sig(csi: &Csi<'_>) -> String {
    let args: Vec<String> = csi.args.iter().map(|&arg| through_double(arg)).collect();
    format!(
        "l={} a=[{}] i={} c={}",
        marker_sig(csi.leader),
        args.join(","),
        marker_sig(csi.intermed),
        esc(&[csi.command])
    )
}

/// A control sequence's marker bytes; `-` when it has none.
fn marker_sig(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        "-".to_owned()
    } else {
        esc(bytes)
    }
}

/// A property as a host heard it: libvterm's name for it, then its value
/// -- `b` a flag, `n` a number, `s` a string fragment.
pub(super) fn prop_sig(prop: Prop<'_>) -> String {
    match prop {
        Prop::CursorVisible(on) => format!("CURSORVISIBLE b{}", flag(on)),
        Prop::CursorBlink(on) => format!("CURSORBLINK b{}", flag(on)),
        Prop::AltScreen(on) => format!("ALTSCREEN b{}", flag(on)),
        Prop::Title(frag) => format!("TITLE s {}", fragment_sig(frag)),
        Prop::IconName(frag) => format!("ICONNAME s {}", fragment_sig(frag)),
        Prop::Reverse(on) => format!("REVERSE b{}", flag(on)),
        Prop::CursorShape(shape) => format!("CURSORSHAPE n{}", cursor_shape_number(shape)),
        Prop::Mouse(mode) => format!("MOUSE n{}", mouse_mode_number(mode)),
        Prop::FocusReport(on) => format!("FOCUSREPORT b{}", flag(on)),
        Prop::ThemeUpdates(on) => format!("THEMEUPDATES b{}", flag(on)),
        Prop::SyncOutput(on) => format!("SYNCOUTPUT b{}", flag(on)),
    }
}

/// A pen attribute as a host heard it, likewise; `c` a colour.
pub(super) fn attr_sig(attr: Attr) -> String {
    match attr {
        Attr::Bold(on) => format!("BOLD b{}", flag(on)),
        Attr::Underline(underline) => format!("UNDERLINE n{}", underline_number(underline)),
        Attr::Italic(on) => format!("ITALIC b{}", flag(on)),
        Attr::Blink(on) => format!("BLINK b{}", flag(on)),
        Attr::Reverse(on) => format!("REVERSE b{}", flag(on)),
        Attr::Conceal(on) => format!("CONCEAL b{}", flag(on)),
        Attr::Strike(on) => format!("STRIKE b{}", flag(on)),
        Attr::Font(font) => format!("FONT n{font}"),
        Attr::Foreground(color) => format!("FOREGROUND c{}", color_sig(&color)),
        Attr::Background(color) => format!("BACKGROUND c{}", color_sig(&color)),
        Attr::Small(on) => format!("SMALL b{}", flag(on)),
        Attr::Baseline(baseline) => format!("BASELINE n{}", baseline_number(baseline)),
        Attr::Uri(uri) => format!("URI n{uri}"),
        Attr::Dim(on) => format!("DIM b{}", flag(on)),
        Attr::Overline(on) => format!("OVERLINE b{}", flag(on)),
    }
}

/// A colour: `i` and a palette index or `r` and six hex digits, behind
/// `d2`/`d4` when it is the default foreground/background.
pub(super) fn color_sig(color: &Color) -> String {
    let base = match color.kind() {
        ColorKind::Indexed(index) => format!("i{index}"),
        ColorKind::Rgb(red, green, blue) => format!("r{red:02x}{green:02x}{blue:02x}"),
    };
    let default = u8::from(color.is_default_fg()) * 2 + u8::from(color.is_default_bg()) * 4;
    match default {
        0 => base,
        default => format!("d{default}{base}"),
    }
}

/// A cell's attributes as libvterm packed them.
fn attr_bits(attrs: &CellAttrs) -> u32 {
    flag(attrs.bold())
        + underline_number(attrs.underline()) * 2
        + flag(attrs.italic()) * 8
        + flag(attrs.blink()) * 16
        + flag(attrs.reverse()) * 32
        + flag(attrs.conceal()) * 64
        + flag(attrs.strike()) * 128
        + u32::from(attrs.font()) * 256
        + flag(attrs.double_width()) * 4096
        + double_height_number(attrs.double_height()) * 8192
        + flag(attrs.small()) * 32768
        + baseline_number(attrs.baseline()) * 65536
        + flag(attrs.dim()) * 262_144
        + flag(attrs.overline()) * 524_288
}

fn pen_sig(pen: &Pen) -> String {
    let attrs = pen.attrs;
    format!(
        "fg={} bg={} uri={} b{} u{} i{} k{} r{} c{} s{} f{} sm{} bl{} d{} o{}",
        color_sig(&pen.fg),
        color_sig(&pen.bg),
        pen.uri,
        flag(attrs.bold()),
        underline_number(attrs.underline()),
        flag(attrs.italic()),
        flag(attrs.blink()),
        flag(attrs.reverse()),
        flag(attrs.conceal()),
        flag(attrs.strike()),
        attrs.font(),
        flag(attrs.small()),
        baseline_number(attrs.baseline()),
        flag(attrs.dim()),
        flag(attrs.overline())
    )
}

fn mode_sig(mode: &StateMode) -> String {
    format!(
        "kp{} cu{} aw{} in{} nl{} cv{} cb{} cs{} as{} or{} sc{} lr{} bp{} rf{} tu{} so{}",
        flag(mode.keypad),
        flag(mode.cursor),
        flag(mode.autowrap),
        flag(mode.insert),
        flag(mode.newline),
        flag(mode.cursor_visible),
        flag(mode.cursor_blink),
        cursor_shape_number(mode.cursor_shape),
        flag(mode.alt_screen),
        flag(mode.origin),
        flag(mode.screen),
        flag(mode.leftrightmargin),
        flag(mode.bracketpaste),
        flag(mode.report_focus),
        flag(mode.theme_updates),
        flag(mode.synchronized_output)
    )
}

/// The two kitty key-encoding stacks, each as its depth and its entries'
/// five flags.
fn key_encoding_sig(state: &State) -> String {
    let mut stacks = Vec::new();
    for (index, stack) in state.key_encoding_stacks.iter().enumerate() {
        let items: Vec<String> = stack.items[..usize::from(stack.size).min(stack.items.len())]
            .iter()
            .map(|flags| {
                format!(
                    "{}{}{}{}{}",
                    u8::from(flags.disambiguate),
                    u8::from(flags.report_events),
                    u8::from(flags.report_alternate),
                    u8::from(flags.report_all_keys),
                    u8::from(flags.report_associated)
                )
            })
            .collect();
        stacks.push(format!("s{index}={}[{}]", stack.size, items.join(",")));
    }
    stacks.join(" ")
}

/// Every scalar the state machine keeps: the cursor, the margins, the mouse,
/// the cluster in progress, the charsets, the modes, the pen, the palette,
/// the saved cursor, the selection decoder and the key-encoding stacks.
pub(super) fn state_sig(state: &State) -> String {
    let palette: Vec<String> = state.colors.iter().map(color_sig).collect();
    let (selection_mask, selection_state) = state.tmp.raw_selection();
    format!(
        "pos={},{} ph={} sr={},{},{},{} mouse={},{},{},{},{} gl={} glast={} gst={} cw={} \
         cpos={},{} set={},{},{} bh={} prot={} mode{{{}}} pen{{{}}} dfg={} dbg={} pal=[{}] \
         saved{{{},{} {} cv{} cb{} cs{}}} sel{{m{} s{} r{} w{} buflen{}}} kes{{{}}} size={}x{}",
        state.pos.row,
        state.pos.col,
        flag(state.at_phantom),
        state.scrollregion_top,
        state.scrollregion_bottom,
        state.scrollregion_left,
        state.scrollregion_right,
        state.mouse_row,
        state.mouse_col,
        state.mouse_buttons,
        mouse_flags(state.mouse_mode),
        mouse_protocol_number(state.mouse_protocol),
        state.grapheme_len,
        state.grapheme_last,
        state.grapheme_state,
        state.combine_width,
        state.combine_pos.row,
        state.combine_pos.col,
        state.gl_set,
        state.gr_set,
        state.gsingle_set,
        flag(state.bold_is_highbright),
        flag(state.protected_cell),
        mode_sig(&state.mode),
        pen_sig(&state.pen),
        color_sig(&state.default_fg),
        color_sig(&state.default_bg),
        palette.join(","),
        state.saved.pos.row,
        state.saved.pos.col,
        pen_sig(&state.saved.pen),
        flag(state.saved.cursor_visible),
        flag(state.saved.cursor_blink),
        cursor_shape_number(state.saved.cursor_shape),
        selection_mask,
        selection_state,
        state.tmp.recvpartial,
        // libvterm's `sendpartial`, which nothing ever wrote.
        0,
        state.selection_buflen,
        key_encoding_sig(state),
        state.rows,
        state.cols
    )
}

/// A row's double-width, double-height and continuation marks.
pub(super) fn line_info_sig(info: Option<LineInfo>) -> String {
    info.map_or_else(
        || "?".to_owned(),
        |info| {
            format!(
                "{}{}{}:",
                flag(info.double_width),
                double_height_number(info.double_height),
                flag(info.continuation)
            )
        },
    )
}

/// A reported cell: its text, width, attribute bits, colours and hyperlink.
pub(super) fn cell_sig(cell: &Cell, glyphs: &GlyphTable) -> String {
    format!(
        "{}|{}|{:x}|{}|{}|{}",
        esc(&glyph_text(glyphs, cell.glyph)),
        cell.width,
        attr_bits(&cell.attrs),
        color_sig(&cell.fg),
        color_sig(&cell.bg),
        cell.uri
    )
}

/// The text a glyph handle stands for; nothing for a blank cell.
pub(super) fn glyph_text(glyphs: &GlyphTable, glyph: u32) -> Vec<u8> {
    if glyph == 0 {
        Vec::new()
    } else {
        glyphs.text(glyph)
    }
}

/// The screen's residual damage bookkeeping. Above the per-cell merge level
/// the damage not yet handed over lives here, so this *is* the answer for the
/// merged part.
pub(super) fn pending_sig(screen: &Screen) -> String {
    format!(
        "merge={} damaged={} scrollrect={} dn={} rt={} rev={} reflow={}",
        damage_number(screen.damage_merge),
        rect_sig(screen.damaged),
        rect_sig(screen.pending_scrollrect),
        screen.pending_scroll_downward,
        screen.pending_scroll_rightward,
        flag(screen.global_reverse),
        flag(screen.reflow)
    )
}

/// Where the parser stopped: its state, whether an escape is open, the
/// intermediates gathered, and the two string flags.
pub(super) fn parser_sig(parser: &ParserBlock) -> String {
    let gathered = usize::try_from(parser.intermedlen.clamp(0, 16)).expect("clamped to 0..=16");
    format!(
        "pstate={} esc={} ilen={} i={} init={} nul={}",
        parser_state_number(parser.state),
        u8::from(parser.in_esc),
        parser.intermedlen,
        esc(&parser.intermed[..gathered]),
        u8::from(parser.string_initial),
        u8::from(parser.emit_nul)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaping_spares_only_printable_ascii_without_the_backslash() {
        assert_eq!(esc(b"a\x1b[\\\x7f\xe4~ "), "a\\x1b[\\x5c\\x7f\\xe4~ ");
        assert_eq!(quote(b"a\"\\\x7f\x80 "), "\"a\\x22\\x5c\\x7f\\x80 \"");
    }

    #[test]
    fn a_short_string_is_not_capped() {
        assert_eq!(cap("abc", 3), "abc");
        assert!(cap("abcd", 3).starts_with("abc...<+1,h="));
    }

    #[test]
    fn canonical_json_sorts_its_keys() {
        let events = ["x".to_owned()];
        let json = canon(vec![
            ("out", Json::Text(b"\x07")),
            ("ev", Json::List(&events)),
        ]);
        assert_eq!(json, "{\"ev\":[\"x\"],\"out\":\"\\x07\"}");
    }
}
