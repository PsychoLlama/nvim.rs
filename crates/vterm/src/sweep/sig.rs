//! The sweep's signature formats: how a colour, a pen, the state machine, a
//! cell and a callback's arguments are spelled in a report row.
//!
//! Every format here is byte-for-byte the one the differential's first
//! implementation printed (a LuaJIT script driving the C interface), because
//! the committed digest was cut from that implementation's report. That
//! includes its accidents: see [`fnv32`].

#![forbid(unsafe_code)]

use core::ffi::c_long;
use core::fmt::Write as _;

use crate::host::{Csi, Fragment, GlyphTable, Value};
use crate::internal::VTermPen;
use crate::types::{
    VTerm_parser, VTermColor, VTermLineInfo, VTermPos, VTermRect, VTermScreen, VTermScreenCell,
    VTermScreenCellAttrs, VTermState, VTermState_mode,
};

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

pub(super) fn rect_sig(rect: VTermRect) -> String {
    format!(
        "{},{},{},{}",
        rect.start_row, rect.end_row, rect.start_col, rect.end_col
    )
}

pub(super) fn pos_sig(pos: VTermPos) -> String {
    format!("{},{}", pos.row, pos.col)
}

/// A control string's fragment: its `initial` and `last` marks, its
/// terminator and its bytes.
pub(super) fn fragment_sig(frag: Fragment<'_>) -> String {
    format!(
        "i{}f{}t{}:{}",
        u8::from(frag.initial),
        u8::from(frag.last),
        frag.terminator,
        esc(frag.bytes())
    )
}

/// An argument as the first implementation printed it: converted to a
/// double on the way, so one past 2^53 (only an overflowed parameter is)
/// reads as the nearest double. Spelled through text because that is the
/// conversion with no cast in it.
fn through_double(arg: c_long) -> String {
    let nearest: f64 = arg.to_string().parse().expect("an integer parses");
    format!("{nearest:.0}")
}

/// A control sequence: leader, raw arguments (the "more follow" bit and the
/// "missing" sentinel left in), intermediates and final byte.
pub(super) fn csi_sig(csi: &Csi<'_>) -> String {
    let args: Vec<String> = csi.args.iter().map(|&arg| through_double(arg)).collect();
    format!(
        "l={} a=[{}] i={} c={}",
        csi.leader
            .map_or_else(|| "-".to_owned(), |leader| esc(leader.to_bytes())),
        args.join(","),
        csi.intermed
            .map_or_else(|| "-".to_owned(), |intermed| esc(intermed.to_bytes())),
        esc(&[csi.command])
    )
}

/// What kind of value a property or attribute carries, by its number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ValueKind {
    Bool,
    Int,
    Text,
    Color,
}

/// A property's or attribute's value, read as the kind its number says it is
/// (not as the variant it arrived in: the C union had no tag).
pub(super) fn value_sig(kind: ValueKind, val: &Value<'_>) -> String {
    match (kind, val) {
        (ValueKind::Bool, _) => format!("b{}", val.int()),
        (ValueKind::Int, _) => format!("n{}", val.int()),
        (ValueKind::Text, Value::Str(frag)) => format!("s {}", fragment_sig(*frag)),
        (ValueKind::Text, _) => "s i0f0t0:".to_owned(),
        (ValueKind::Color, _) => format!("c{}", color_sig(&val.color())),
    }
}

/// A colour: `iN` for a palette index or `rRRGGBB`, behind `dN` when it
/// carries a default-foreground/background mark.
pub(super) fn color_sig(color: &VTermColor) -> String {
    let kind = color.type_byte();
    let base = if kind & 1 == 1 {
        format!("i{}", color.index())
    } else {
        let (red, green, blue) = color.channels();
        format!("r{red:02x}{green:02x}{blue:02x}")
    };
    match kind & 6 {
        0 => base,
        default => format!("d{default}{base}"),
    }
}

fn attr_bits(attrs: &VTermScreenCellAttrs) -> u32 {
    attrs.bold()
        + attrs.underline() * 2
        + attrs.italic() * 8
        + attrs.blink() * 16
        + attrs.reverse() * 32
        + attrs.conceal() * 64
        + attrs.strike() * 128
        + attrs.font() * 256
        + attrs.dwl() * 4096
        + attrs.dhl() * 8192
        + attrs.small() * 32768
        + attrs.baseline() * 65536
        + attrs.dim() * 262_144
        + attrs.overline() * 524_288
}

fn pen_sig(pen: &VTermPen) -> String {
    format!(
        "fg={} bg={} uri={} b{} u{} i{} k{} r{} c{} s{} f{} sm{} bl{} d{} o{}",
        color_sig(&pen.fg),
        color_sig(&pen.bg),
        pen.uri,
        pen.bold(),
        pen.underline(),
        pen.italic(),
        pen.blink(),
        pen.reverse(),
        pen.conceal(),
        pen.strike(),
        pen.font(),
        pen.small(),
        pen.baseline(),
        pen.dim(),
        pen.overline()
    )
}

fn mode_sig(mode: &VTermState_mode) -> String {
    format!(
        "kp{} cu{} aw{} in{} nl{} cv{} cb{} cs{} as{} or{} sc{} lr{} bp{} rf{} tu{} so{}",
        mode.keypad(),
        mode.cursor(),
        mode.autowrap(),
        mode.insert(),
        mode.newline(),
        mode.cursor_visible(),
        mode.cursor_blink(),
        mode.cursor_shape(),
        mode.alt_screen(),
        mode.origin(),
        mode.screen(),
        mode.leftrightmargin(),
        mode.bracketpaste(),
        mode.report_focus(),
        mode.theme_updates(),
        mode.synchronized_output()
    )
}

/// The two kitty key-encoding stacks, each as its depth and its entries'
/// five flags.
fn key_encoding_sig(state: &VTermState) -> String {
    let mut stacks = Vec::new();
    for (index, stack) in state.key_encoding_stacks.iter().enumerate() {
        let items: Vec<String> = stack.items[..usize::from(stack.size).min(stack.items.len())]
            .iter()
            .map(|flags| {
                format!(
                    "{}{}{}{}{}",
                    u8::from(flags.disambiguate()),
                    u8::from(flags.report_events()),
                    u8::from(flags.report_alternate()),
                    u8::from(flags.report_all_keys()),
                    u8::from(flags.report_associated())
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
pub(super) fn state_sig(state: &VTermState) -> String {
    let palette: Vec<String> = state.colors.iter().map(color_sig).collect();
    let selection = &state.tmp.selection;
    format!(
        "pos={},{} ph={} sr={},{},{},{} mouse={},{},{},{},{} gl={} glast={} gst={} cw={} \
         cpos={},{} set={},{},{} bh={} prot={} mode{{{}}} pen{{{}}} dfg={} dbg={} pal=[{}] \
         saved{{{},{} {} cv{} cb{} cs{}}} sel{{m{} s{} r{} w{} buflen{}}} kes{{{}}} size={}x{}",
        state.pos.row,
        state.pos.col,
        state.at_phantom,
        state.scrollregion_top,
        state.scrollregion_bottom,
        state.scrollregion_left,
        state.scrollregion_right,
        state.mouse_row,
        state.mouse_col,
        state.mouse_buttons,
        state.mouse_flags,
        state.mouse_protocol,
        state.grapheme_len,
        state.grapheme_last,
        state.grapheme_state,
        state.combine_width,
        state.combine_pos.row,
        state.combine_pos.col,
        state.gl_set,
        state.gr_set,
        state.gsingle_set,
        state.bold_is_highbright,
        state.protected_cell(),
        mode_sig(&state.mode),
        pen_sig(&state.pen),
        color_sig(&state.default_fg),
        color_sig(&state.default_bg),
        palette.join(","),
        state.saved.pos.row,
        state.saved.pos.col,
        pen_sig(&state.saved.pen),
        state.saved.mode.cursor_visible(),
        state.saved.mode.cursor_blink(),
        state.saved.mode.cursor_shape(),
        selection.mask,
        selection.state(),
        selection.recvpartial,
        selection.sendpartial,
        state.selection.buflen,
        key_encoding_sig(state),
        state.rows,
        state.cols
    )
}

/// A row's double-width, double-height and continuation marks.
pub(super) fn line_info_sig(info: Option<VTermLineInfo>) -> String {
    info.map_or_else(
        || "?".to_owned(),
        |info| {
            format!(
                "{}{}{}:",
                info.doublewidth(),
                info.doubleheight(),
                info.continuation()
            )
        },
    )
}

/// A reported cell: its text, width, attribute bits, colours and hyperlink.
pub(super) fn cell_sig(cell: &VTermScreenCell, glyphs: &GlyphTable) -> String {
    format!(
        "{}|{}|{:x}|{}|{}|{}",
        esc(&glyph_text(glyphs, cell.schar)),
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
pub(super) fn pending_sig(screen: &VTermScreen) -> String {
    format!(
        "merge={} damaged={} scrollrect={} dn={} rt={} rev={} reflow={}",
        screen.damage_merge,
        rect_sig(screen.damaged),
        rect_sig(screen.pending_scrollrect),
        screen.pending_scroll_downward,
        screen.pending_scroll_rightward,
        screen.global_reverse(),
        screen.reflow()
    )
}

/// Where the parser stopped: its state, whether an escape is open, the
/// intermediates gathered, and the two string flags.
pub(super) fn parser_sig(parser: &VTerm_parser) -> String {
    let gathered = usize::try_from(parser.intermedlen.clamp(0, 16)).expect("clamped to 0..=16");
    format!(
        "pstate={} esc={} ilen={} i={} init={} nul={}",
        parser.state,
        u8::from(parser.in_esc()),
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
