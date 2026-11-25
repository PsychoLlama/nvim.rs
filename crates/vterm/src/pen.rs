//! The terminal's pen: the graphic rendition every glyph is stamped with.
//!
//! Three jobs live here. Applying an SGR control sequence to the pen
//! ([`apply_sgr`]), reporting the pen back as SGR parameters
//! ([`pen_sgr_params`]) for a DECRQSS query, and resolving a pen colour
//! against the terminal's palette ([`resolve_color`]).
//!
//! Every change is echoed to the state's consumer as it is made.
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]

use crate::narrow::as_index;
use crate::narrow::len_as_integer;
use crate::parser::{CSI_ARG_FLAG_MORE, CSI_ARG_MASK, CSI_ARG_MISSING};

use crate::color::{ansi_default, fixed_palette};
use crate::state::{State, StateCx};
use crate::types::{Attr, Baseline, CellAttrs, Color, ColorKind, Pen, Underline};

// ---------------------------------------------------------------- colours

/// The colour palette slot `index` holds: the state's repaintable ANSI
/// slots below 16, the fixed cube and grey ramp above.
fn palette_color(state: &State, index: u8) -> Option<Color> {
    match state.colors.get(usize::from(index)) {
        Some(color) => Some(*color),
        None => fixed_palette(i64::from(index)),
    }
}

/// `col` resolved against the palette, with neither default mark: a
/// literal colour afterwards.
///
/// A repainted ANSI slot that itself holds an indexed colour stays indexed:
/// upstream resolves one step, not the whole chain, and so does this.
pub(crate) fn resolve_color(state: &State, col: Color) -> Color {
    let resolved = match col.kind() {
        ColorKind::Indexed(index) => palette_color(state, index).unwrap_or(col),
        ColorKind::Rgb(..) => col,
    };
    resolved.unmarked()
}

/// Repaints one of the sixteen ANSI palette slots. Indices outside them are
/// ignored.
pub(crate) fn set_palette_color(state: &mut State, index: i32, col: Color) {
    if (0..16).contains(&index) {
        state.colors[as_index(index)] = col;
    }
}

/// Gives a fresh terminal its default colours: a 90% grey foreground, so
/// that a pure white still reads as brighter, on black, plus the built-in
/// ANSI palette.
pub(crate) fn init_pen(state: &mut State) {
    state.default_fg = Color::rgb(240, 240, 240).as_default_fg();
    state.default_bg = Color::rgb(0, 0, 0).as_default_bg();
    for slot in 0..state.colors.len() {
        if let Some(color) = ansi_default(len_as_integer(slot)) {
            state.colors[slot] = color;
        }
    }
}

// ------------------------------------------------------------ pen changes

/// Every attribute of `pen` as the consumer is told about it, in the order
/// libvterm reports them.
fn pen_attrs(pen: &Pen) -> [Attr; 15] {
    let attrs = pen.attrs;
    [
        Attr::Bold(attrs.bold()),
        Attr::Underline(attrs.underline()),
        Attr::Italic(attrs.italic()),
        Attr::Blink(attrs.blink()),
        Attr::Reverse(attrs.reverse()),
        Attr::Conceal(attrs.conceal()),
        Attr::Strike(attrs.strike()),
        Attr::Font(attrs.font()),
        Attr::Small(attrs.small()),
        Attr::Baseline(attrs.baseline()),
        Attr::Dim(attrs.dim()),
        Attr::Overline(attrs.overline()),
        Attr::Foreground(pen.fg),
        Attr::Background(pen.bg),
        Attr::Uri(pen.uri),
    ]
}

/// Writes one attribute into `pen`.
fn apply_attr(pen: &mut Pen, attr: Attr) {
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

/// Sets one attribute of the pen and tells the consumer.
pub(crate) fn set_pen_attr(state: &mut StateCx<'_>, attr: Attr) {
    apply_attr(&mut state.pen, attr);
    state.report_pen(attr);
}

/// Returns the pen to its defaults, as SGR 0 does.
pub(crate) fn reset_pen(state: &mut StateCx<'_>) {
    let blank = Pen {
        fg: state.default_fg,
        bg: state.default_bg,
        uri: 0,
        attrs: CellAttrs::NONE,
    };
    for attr in pen_attrs(&blank) {
        set_pen_attr(state, attr);
    }
}

/// Stashes the pen for a later [`restore_pen`], as DECSC does.
pub(crate) fn save_pen(state: &mut State) {
    state.saved.pen = state.pen;
}

/// Brings back the pen [`save_pen`] stashed, reporting every attribute of it,
/// as DECRC does.
pub(crate) fn restore_pen(state: &mut StateCx<'_>) {
    state.pen = state.saved.pen;
    for attr in pen_attrs(&state.saved.pen) {
        state.report_pen(attr);
    }
}

/// Points the pen's foreground or background at an ANSI palette slot.
fn set_pen_col_ansi(state: &mut StateCx<'_>, foreground: bool, index: i64) {
    let col = Color::indexed(index.to_le_bytes()[0]);
    set_pen_attr(
        state,
        if foreground {
            Attr::Foreground(col)
        } else {
            Attr::Background(col)
        },
    );
}

// -------------------------------------------------------- SGR parameters

/// Parameter `i`, or the "omitted" value past the end of the list.
///
/// Upstream indexed one past the parameter list in two places and got
/// whatever its fixed-size array still held from an earlier sequence; an
/// omitted parameter is the well-defined stand-in.
fn arg_at(args: &[i64], i: usize) -> i64 {
    args.get(i).copied().unwrap_or(CSI_ARG_MISSING)
}

/// [`arg_at`] without the sub-parameter flag.
fn arg_value(args: &[i64], i: usize) -> i64 {
    arg_at(args, i) & i64::from(CSI_ARG_MASK)
}

/// Decodes the colour selector that follows SGR 38 or 48, returning the
/// colour it names and how many parameters it spans.
///
/// A malformed selector still reports the span upstream would have skipped,
/// so that the caller stays in step with the rest of the sequence.
fn parse_sgr_color(palette: i64, args: &[i64]) -> (Option<Color>, usize) {
    match palette {
        // Three parameters holding the channels directly. ITU-T T.416 puts a
        // colour space id before them, as in `38:2::R:G:B`; it is skipped when
        // the colon-separated group holds more than three parameters. The
        // group ends at the first parameter without the sub-parameter flag,
        // so a `;`-separated parameter after it is never taken for a channel.
        2 => {
            let group_len = args
                .iter()
                .position(|&arg| arg & CSI_ARG_FLAG_MORE == 0)
                .map_or(args.len(), |last| last + 1);
            let skip = usize::from(group_len > 3);
            let Some(channels) = args.get(skip..skip + 3) else {
                return (None, args.len());
            };
            let channel = |i: usize| channels[i].to_le_bytes()[0];
            let value = Color::rgb(channel(0), channel(1), channel(2));
            (Some(value), skip + 3)
        }
        // One parameter holding a palette index.
        5 => {
            let Some(&index) = args.first() else {
                return (None, 0);
            };
            if index & i64::from(CSI_ARG_MASK) == CSI_ARG_MISSING {
                return (None, 1);
            }
            (Some(Color::indexed(index.to_le_bytes()[0])), 1)
        }
        _ => (None, 0),
    }
}

/// Applies an SGR (Select Graphic Rendition) control sequence to the pen,
/// reporting each attribute it touches.
pub(crate) fn apply_sgr(state: &mut StateCx<'_>, args: &[i64]) {
    let mut argi = 0;
    while argi < args.len() {
        let raw = arg_at(args, argi);
        let arg = raw & i64::from(CSI_ARG_MASK);
        match arg {
            CSI_ARG_MISSING | 0 => reset_pen(state),
            1 => {
                // Bold. On a terminal that conflates bold with brightness,
                // it also promotes one of the low eight palette colours.
                let fg = state.pen.fg;
                set_pen_attr(state, Attr::Bold(true));
                if !fg.is_default_fg()
                    && state.bold_is_highbright
                    && let ColorKind::Indexed(idx) = fg.kind()
                    && idx < 8
                {
                    set_pen_col_ansi(state, true, i64::from(idx) + 8);
                }
            }
            2 => set_pen_attr(state, Attr::Dim(true)),
            3 => set_pen_attr(state, Attr::Italic(true)),
            4 => {
                // A sub-parameter picks the underline style.
                let mut underline = Underline::Single;
                if raw & CSI_ARG_FLAG_MORE != 0 {
                    argi += 1;
                    match arg_value(args, argi) {
                        0 => underline = Underline::Off,
                        1 => underline = Underline::Single,
                        2 => underline = Underline::Double,
                        3 => underline = Underline::Curly,
                        _ => {}
                    }
                }
                set_pen_attr(state, Attr::Underline(underline));
            }
            5 => set_pen_attr(state, Attr::Blink(true)),
            7 => set_pen_attr(state, Attr::Reverse(true)),
            8 => set_pen_attr(state, Attr::Conceal(true)),
            9 => set_pen_attr(state, Attr::Strike(true)),
            10..=19 => set_pen_attr(state, Attr::Font((arg - 10).to_le_bytes()[0])),
            21 => set_pen_attr(state, Attr::Underline(Underline::Double)),
            22 => {
                set_pen_attr(state, Attr::Bold(false));
                set_pen_attr(state, Attr::Dim(false));
            }
            23 => set_pen_attr(state, Attr::Italic(false)),
            24 => set_pen_attr(state, Attr::Underline(Underline::Off)),
            25 => set_pen_attr(state, Attr::Blink(false)),
            27 => set_pen_attr(state, Attr::Reverse(false)),
            28 => set_pen_attr(state, Attr::Conceal(false)),
            29 => set_pen_attr(state, Attr::Strike(false)),
            30..=37 => {
                let mut slot = arg - 30;
                if state.pen.attrs.bold() && state.bold_is_highbright {
                    slot += 8;
                }
                set_pen_col_ansi(state, true, slot);
            }
            38 | 48 => {
                let foreground = arg == 38;
                let palette = arg_value(args, argi + 1);
                let rest = args.get(argi + 2..).unwrap_or(&[]);
                let (found, consumed) = parse_sgr_color(palette, rest);
                argi += 1 + consumed;
                // A selector that named nothing still reports the colour
                // the pen already has.
                let current = if foreground {
                    state.pen.fg
                } else {
                    state.pen.bg
                };
                let col = found.unwrap_or(current);
                set_pen_attr(
                    state,
                    if foreground {
                        Attr::Foreground(col)
                    } else {
                        Attr::Background(col)
                    },
                );
            }
            39 => set_pen_attr(state, Attr::Foreground(state.default_fg)),
            40..=47 => set_pen_col_ansi(state, false, arg - 40),
            49 => set_pen_attr(state, Attr::Background(state.default_bg)),
            53 => set_pen_attr(state, Attr::Overline(true)),
            55 => set_pen_attr(state, Attr::Overline(false)),
            // Superscript, subscript, and off. All three share a body.
            73..=75 => {
                set_pen_attr(state, Attr::Small(arg != 75));
                set_pen_attr(
                    state,
                    Attr::Baseline(match arg {
                        73 => Baseline::Raise,
                        74 => Baseline::Lower,
                        _ => Baseline::Normal,
                    }),
                );
            }
            90..=97 => set_pen_col_ansi(state, true, arg - 90 + 8),
            100..=107 => set_pen_col_ansi(state, false, arg - 100 + 8),
            _ => {}
        }
        // Step past this parameter and any sub-parameters it carried.
        while arg_at(args, argi) & CSI_ARG_FLAG_MORE != 0 {
            argi += 1;
        }
        argi += 1;
    }
}

/// Appends the SGR parameters that name `col` as a foreground or background.
/// A colour that *is* the terminal default contributes nothing: the report
/// leaves it out and the receiver falls back to its own default.
fn push_color_params(col: Color, foreground: bool, out: &mut Vec<i64>) {
    let is_default = if foreground {
        col.is_default_fg()
    } else {
        col.is_default_bg()
    };
    if is_default {
        return;
    }
    let more = CSI_ARG_FLAG_MORE;
    let selector = if foreground { 38 } else { 48 };
    match col.kind() {
        ColorKind::Indexed(idx) if idx < 8 => {
            out.push(i64::from(idx) + if foreground { 30 } else { 40 });
        }
        ColorKind::Indexed(idx) if idx < 16 => {
            out.push(i64::from(idx) - 8 + if foreground { 90 } else { 100 });
        }
        ColorKind::Indexed(idx) => {
            out.push(more | selector);
            out.push(more | 5);
            out.push(i64::from(idx));
        }
        ColorKind::Rgb(red, green, blue) => {
            out.push(more | selector);
            out.push(more | 2);
            out.push(more | i64::from(red));
            out.push(more | i64::from(green));
            out.push(i64::from(blue));
        }
    }
}

/// The SGR parameters that would reproduce `pen`, for a DECRQSS report.
pub(crate) fn pen_sgr_params(pen: &Pen) -> Vec<i64> {
    let attrs = pen.attrs;
    let mut out = Vec::new();
    if attrs.bold() {
        out.push(1);
    }
    if attrs.dim() {
        out.push(2);
    }
    if attrs.italic() {
        out.push(3);
    }
    if attrs.underline() == Underline::Single {
        out.push(4);
    }
    if attrs.underline() == Underline::Curly {
        out.push(4 | CSI_ARG_FLAG_MORE);
        out.push(3);
    }
    if attrs.blink() {
        out.push(5);
    }
    if attrs.reverse() {
        out.push(7);
    }
    if attrs.conceal() {
        out.push(8);
    }
    if attrs.strike() {
        out.push(9);
    }
    if attrs.font() != 0 {
        out.push(10 + i64::from(attrs.font()));
    }
    if attrs.underline() == Underline::Double {
        out.push(21);
    }
    push_color_params(pen.fg, true, &mut out);
    push_color_params(pen.bg, false, &mut out);
    if attrs.overline() {
        out.push(53);
    }
    if attrs.small() {
        if attrs.baseline() == Baseline::Raise {
            out.push(73);
        } else if attrs.baseline() == Baseline::Lower {
            out.push(74);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank_pen() -> Pen {
        Pen {
            fg: Color::rgb(0, 0, 0),
            bg: Color::rgb(0, 0, 0),
            uri: 0,
            attrs: CellAttrs::NONE,
        }
    }

    #[test]
    fn rgb_selector_wants_three_channels() {
        assert_eq!(
            parse_sgr_color(2, &[10, 20, 30, 40]),
            (Some(Color::rgb(10, 20, 30)), 3)
        );
        // Too few: nothing is set, but the whole remainder is skipped.
        assert_eq!(parse_sgr_color(2, &[10, 20]), (None, 2));
        assert_eq!(parse_sgr_color(2, &[]), (None, 0));
    }

    #[test]
    fn rgb_selector_skips_a_colour_space_id() {
        // `38:2::10:20:30`: the empty colour space id comes first.
        assert_eq!(
            parse_sgr_color(
                2,
                &[
                    CSI_ARG_MISSING | CSI_ARG_FLAG_MORE,
                    10 | CSI_ARG_FLAG_MORE,
                    20 | CSI_ARG_FLAG_MORE,
                    30
                ]
            ),
            (Some(Color::rgb(10, 20, 30)), 4)
        );
        // `38:2:10:20:30;40`: three in the group, so nothing is skipped.
        assert_eq!(
            parse_sgr_color(2, &[10 | CSI_ARG_FLAG_MORE, 20 | CSI_ARG_FLAG_MORE, 30, 40]),
            (Some(Color::rgb(10, 20, 30)), 3)
        );
    }

    #[test]
    fn indexed_selector_takes_one_parameter() {
        assert_eq!(
            parse_sgr_color(5, &[123, 99]),
            (Some(Color::indexed(123)), 1)
        );
        // An omitted index is skipped without setting anything.
        assert_eq!(parse_sgr_color(5, &[CSI_ARG_MISSING]), (None, 1));
        assert_eq!(parse_sgr_color(5, &[]), (None, 0));
    }

    #[test]
    fn an_unknown_selector_consumes_nothing() {
        assert_eq!(parse_sgr_color(3, &[1, 2, 3]), (None, 0));
        assert_eq!(parse_sgr_color(CSI_ARG_MISSING, &[]), (None, 0));
    }

    #[test]
    fn a_blank_pen_reports_no_parameters_but_its_colours() {
        // Neither colour is marked as the terminal default, so both report,
        // as literal black.
        assert_eq!(
            pen_sgr_params(&blank_pen()),
            vec![
                CSI_ARG_FLAG_MORE | 38,
                CSI_ARG_FLAG_MORE | 2,
                CSI_ARG_FLAG_MORE,
                CSI_ARG_FLAG_MORE,
                0,
                CSI_ARG_FLAG_MORE | 48,
                CSI_ARG_FLAG_MORE | 2,
                CSI_ARG_FLAG_MORE,
                CSI_ARG_FLAG_MORE,
                0
            ]
        );
    }

    #[test]
    fn default_colours_stay_out_of_the_report() {
        let mut pen = blank_pen();
        pen.fg = pen.fg.as_default_fg();
        pen.bg = pen.bg.as_default_bg();
        assert!(pen_sgr_params(&pen).is_empty());
    }

    #[test]
    fn palette_colours_pick_the_shortest_form() {
        let mut pen = blank_pen();
        pen.bg = pen.bg.as_default_bg();

        pen.fg = Color::indexed(3);
        assert_eq!(pen_sgr_params(&pen), vec![33]);

        pen.fg = Color::indexed(11);
        assert_eq!(pen_sgr_params(&pen), vec![93]);

        pen.fg = Color::indexed(200);
        assert_eq!(
            pen_sgr_params(&pen),
            vec![CSI_ARG_FLAG_MORE | 38, CSI_ARG_FLAG_MORE | 5, 200]
        );

        pen.fg = Color::rgb(1, 2, 3);
        assert_eq!(
            pen_sgr_params(&pen),
            vec![
                CSI_ARG_FLAG_MORE | 38,
                CSI_ARG_FLAG_MORE | 2,
                CSI_ARG_FLAG_MORE | 1,
                CSI_ARG_FLAG_MORE | 2,
                3
            ]
        );
    }

    #[test]
    fn every_attribute_at_once_stays_within_the_reply_buffer() {
        let mut pen = blank_pen();
        pen.attrs.set_bold(true);
        pen.attrs.set_dim(true);
        pen.attrs.set_italic(true);
        pen.attrs.set_underline(Underline::Curly);
        pen.attrs.set_blink(true);
        pen.attrs.set_reverse(true);
        pen.attrs.set_conceal(true);
        pen.attrs.set_strike(true);
        pen.attrs.set_font(3);
        pen.attrs.set_overline(true);
        pen.attrs.set_small(true);
        pen.attrs.set_baseline(Baseline::Raise);
        pen.fg = Color::rgb(1, 2, 3);
        pen.bg = Color::rgb(4, 5, 6);
        let params = pen_sgr_params(&pen);
        assert_eq!(params.len(), 22);
        assert_eq!(params[0], 1);
        assert_eq!(*params.last().unwrap(), 73);
    }

    #[test]
    fn underline_styles_are_mutually_exclusive() {
        let mut pen = blank_pen();
        pen.bg = pen.bg.as_default_bg();
        pen.fg = pen.fg.as_default_fg();

        pen.attrs.set_underline(Underline::Single);
        assert_eq!(pen_sgr_params(&pen), vec![4]);
        pen.attrs.set_underline(Underline::Curly);
        assert_eq!(pen_sgr_params(&pen), vec![CSI_ARG_FLAG_MORE | 4, 3]);
        pen.attrs.set_underline(Underline::Double);
        assert_eq!(pen_sgr_params(&pen), vec![21]);
    }

    #[test]
    fn reading_past_the_parameter_list_yields_an_omitted_parameter() {
        assert_eq!(arg_at(&[1, 2], 5), CSI_ARG_MISSING);
        assert_eq!(arg_value(&[CSI_ARG_FLAG_MORE | 7], 0), 7);
    }
}
