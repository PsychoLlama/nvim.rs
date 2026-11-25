#![forbid(unsafe_code)]

//! Rendering a key as text, for `termkey_strfkey`.
//!
//! Ported from libtermkey, Copyright (c) 2007-2011 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libtermkey-LICENSE.txt.

use crate::flags::Format;
use crate::key::{Key, Modifiers, Utf8};
use crate::keynames;
use core::fmt::{self, Write};

/// A byte buffer that `write!` can target. The rendered text is not always
/// valid UTF-8: a character key is spelled with the bytes it arrived as,
/// and codepoints past U+10FFFF have no valid spelling.
#[derive(Default, Debug)]
struct Out(Vec<u8>);

impl Write for Out {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        self.0.extend_from_slice(text.as_bytes());
        Ok(())
    }
}

/// How the three modifiers are spelled, chosen by the LONGMOD, ALTISMETA and
/// LOWERMOD format bits.
#[derive(Debug)]
struct ModNames {
    shift: &'static str,
    alt: &'static str,
    ctrl: &'static str,
}

const fn mods(shift: &'static str, alt: &'static str, ctrl: &'static str) -> ModNames {
    ModNames { shift, alt, ctrl }
}

static MOD_NAMES: [ModNames; 8] = [
    mods("S", "A", "C"),
    mods("Shift", "Alt", "Ctrl"),
    mods("S", "M", "C"),
    mods("Shift", "Meta", "Ctrl"),
    mods("s", "a", "c"),
    mods("shift", "alt", "ctrl"),
    mods("s", "m", "c"),
    mods("shift", "meta", "ctrl"),
];

/// Render `key` as `format` asks for: what upstream's `termkey_strfkey`
/// wrote, whole.
///
/// Upstream built the text with a series of `snprintf`s into `buffer + pos`
/// with a remaining size of `len - pos`, which wrapped once `pos` passed
/// `len`; rendering into a growable buffer has no such edge.
pub(crate) fn render(key: &Key<'_>, format: Format) -> Vec<u8> {
    let modifiers = key.modifiers();
    let names = &MOD_NAMES[usize::from(format.contains(Format::LONGMOD))
        + usize::from(format.contains(Format::ALTISMETA)) * 2
        + usize::from(format.contains(Format::LOWERMOD)) * 4];
    // Brackets go round anything but a bare character.
    let wrapbracket = format.contains(Format::WRAPBRACKET)
        && (!matches!(key, Key::Char { .. }) || !modifiers.is_empty());
    let separator = if format.contains(Format::SPACEMOD) {
        ' '
    } else {
        '-'
    };

    if format.contains(Format::CARETCTRL)
        && let Key::Char { codepoint, .. } = *key
        && modifiers == Modifiers::CTRL
        && let Some(caret) = caret_notation(codepoint)
    {
        // Caret notation carries the control modifier itself, so nothing else
        // is emitted — not even the other modifiers, had there been any.
        return if wrapbracket {
            format!("<^{caret}>").into_bytes()
        } else {
            format!("^{caret}").into_bytes()
        };
    }

    let mut out = Out::default();
    if wrapbracket {
        out.0.push(b'<');
    }
    for (modifier, name) in [
        (Modifiers::ALT, names.alt),
        (Modifiers::CTRL, names.ctrl),
        (Modifiers::SHIFT, names.shift),
    ] {
        if modifiers.contains(modifier) {
            let _ = write!(out, "{name}{separator}");
        }
    }
    write_body(&mut out, key, format);
    if wrapbracket {
        out.0.push(b'>');
    }
    out.0
}

/// The letter a control character is `^`-notated as, if it has one.
fn caret_notation(codepoint: i32) -> Option<char> {
    let byte = u8::try_from(codepoint).ok()?;
    match byte {
        b'a'..=b'z' => Some(char::from(byte - 0x20)),
        b'@' | b'['..=b'_' => Some(char::from(byte)),
        _ => None,
    }
}

/// The bytes a character key is spelled with: the ones it carries, or, for
/// a key built by hand that carries none, its codepoint's.
///
/// Either way they stop at the first NUL, as the C string upstream kept
/// them in did -- which only a codepoint no terminal should send (a
/// negative one whose low byte is zero) can put there.
fn spelling(codepoint: i32, utf8: Utf8) -> Utf8 {
    let utf8 = if utf8.is_empty() {
        Utf8::encode(codepoint)
    } else {
        utf8
    };
    utf8.until_nul()
}

fn write_body(out: &mut Out, key: &Key<'_>, format: Format) {
    let lowerspace = format.contains(Format::LOWERSPACE);
    match *key {
        Key::Char {
            codepoint, utf8, ..
        } => out
            .0
            .extend_from_slice(spelling(codepoint, utf8).as_bytes()),
        Key::Sym { sym, .. } => {
            let name = keynames::name(sym);
            if lowerspace {
                let _ = write!(out, "{}", keynames::spaced_lowercase(name));
            } else {
                let _ = write!(out, "{name}");
            }
        }
        Key::Function { number, .. } => {
            let prefix = if lowerspace { 'f' } else { 'F' };
            let _ = write!(out, "{prefix}{number}");
        }
        Key::Mouse {
            event,
            button,
            line,
            col,
            ..
        } => {
            let _ = write!(out, "Mouse{}({button})", event.name());
            if format.contains(Format::MOUSE_POS) {
                let _ = write!(out, " @ ({col},{line})");
            }
        }
        Key::Position { .. } => out.0.extend_from_slice(b"Position"),
        Key::ModeReport {
            initial,
            mode,
            value,
        } => {
            if initial != 0 {
                let initial = char::from(initial);
                let _ = write!(out, "Mode({initial}{mode}={value})");
            } else {
                let _ = write!(out, "Mode({mode}={value})");
            }
        }
        Key::Dcs(_) => out.0.extend_from_slice(b"DCS"),
        Key::Osc(_) => out.0.extend_from_slice(b"OSC"),
        Key::Apc(_) => out.0.extend_from_slice(b"APC"),
        Key::UnknownCsi(csi) => {
            let _ = write!(out, "CSI {}", char::from(csi.final_byte()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::key::{EventKind, MouseEvent, Sym, UnknownCsi};

    const NONE: Modifiers = Modifiers::NONE;
    const CTRL: Modifiers = Modifiers::CTRL;
    const ALT: Modifiers = Modifiers::ALT;
    const SHIFT: Modifiers = Modifiers::SHIFT;

    /// A character key carrying its own bytes.
    fn unicode(ch: char) -> impl Fn(Modifiers) -> Key<'static> {
        move |modifiers| Key::Char {
            codepoint: i32::try_from(u32::from(ch)).expect("a scalar value fits"),
            utf8: Utf8::encode(i32::try_from(u32::from(ch)).expect("a scalar value fits")),
            modifiers,
            event: EventKind::Press,
        }
    }

    fn sym(sym: Sym) -> impl Fn(Modifiers) -> Key<'static> {
        move |modifiers| Key::Sym {
            sym,
            modifiers,
            event: EventKind::Press,
        }
    }

    fn function(number: u8) -> impl Fn(Modifiers) -> Key<'static> {
        move |modifiers| Key::Function {
            number,
            modifiers,
            event: EventKind::Press,
        }
    }

    fn text(
        body: &impl Fn(Modifiers) -> Key<'static>,
        modifiers: Modifiers,
        format: Format,
    ) -> String {
        String::from_utf8(render(&body(modifiers), format)).expect("the fixtures are valid UTF-8")
    }

    fn report(key: Key<'_>, format: Format) -> String {
        String::from_utf8(render(&key, format)).expect("the fixtures are valid UTF-8")
    }

    #[test]
    fn a_plain_character_is_itself_even_in_brackets() {
        let key = unicode('A');
        assert_eq!(text(&key, NONE, Format::NONE), "A");
        assert_eq!(text(&key, NONE, Format::WRAPBRACKET), "A");
    }

    #[test]
    fn modifiers_spell_out_and_lower_case_on_request() {
        let key = unicode('b');
        assert_eq!(text(&key, CTRL, Format::NONE), "C-b");
        assert_eq!(text(&key, CTRL, Format::LONGMOD), "Ctrl-b");
        assert_eq!(
            text(&key, CTRL, Format::LONGMOD | Format::SPACEMOD),
            "Ctrl b"
        );
        assert_eq!(
            text(&key, CTRL, Format::LONGMOD | Format::LOWERMOD),
            "ctrl-b"
        );
        assert_eq!(text(&key, CTRL, Format::WRAPBRACKET), "<C-b>");
    }

    #[test]
    fn alt_becomes_meta_on_request() {
        let key = unicode('c');
        assert_eq!(text(&key, ALT, Format::NONE), "A-c");
        assert_eq!(text(&key, ALT, Format::LONGMOD), "Alt-c");
        assert_eq!(text(&key, ALT, Format::ALTISMETA), "M-c");
        assert_eq!(
            text(&key, ALT, Format::LONGMOD | Format::ALTISMETA),
            "Meta-c"
        );
    }

    #[test]
    fn modifiers_are_emitted_alt_then_ctrl_then_shift() {
        let key = unicode('x');
        assert_eq!(text(&key, ALT | CTRL | SHIFT, Format::NONE), "A-C-S-x");
    }

    #[test]
    fn caret_notation_replaces_the_control_modifier() {
        assert_eq!(text(&unicode('b'), CTRL, Format::CARETCTRL), "^B");
        assert_eq!(
            text(&unicode('b'), CTRL, Format::CARETCTRL | Format::WRAPBRACKET),
            "<^B>"
        );
        // '@' and '[' through '_' are their own caret letters.
        assert_eq!(text(&unicode('@'), CTRL, Format::CARETCTRL), "^@");
        // Anything else falls back to the modifier prefix.
        assert_eq!(text(&unicode('1'), CTRL, Format::CARETCTRL), "C-1");
        // Upstream compares the whole codepoint: U+0161 is not 'a'.
        assert_eq!(
            text(&unicode('\u{161}'), CTRL, Format::CARETCTRL),
            "C-\u{161}"
        );
        // As does a key carrying more than just control.
        assert_eq!(text(&unicode('b'), CTRL | ALT, Format::CARETCTRL), "A-C-b");
    }

    #[test]
    fn symbols_and_function_keys() {
        assert_eq!(text(&sym(Sym::Up), NONE, Format::NONE), "Up");
        assert_eq!(text(&sym(Sym::Up), NONE, Format::WRAPBRACKET), "<Up>");
        assert_eq!(text(&sym(Sym::PageUp), NONE, Format::NONE), "PageUp");
        assert_eq!(text(&sym(Sym::PageUp), NONE, Format::LOWERSPACE), "page up");
        assert_eq!(text(&function(5), NONE, Format::NONE), "F5");
        assert_eq!(text(&function(5), NONE, Format::WRAPBRACKET), "<F5>");
        assert_eq!(text(&function(5), NONE, Format::LOWERSPACE), "f5");
    }

    #[test]
    fn reports_render_their_payload() {
        let mouse = |modifiers| Key::Mouse {
            event: MouseEvent::Press,
            button: 1,
            line: 1,
            col: 1,
            modifiers,
        };
        assert_eq!(text(&mouse, NONE, Format::NONE), "MousePress(1)");
        assert_eq!(
            text(&mouse, NONE, Format::MOUSE_POS),
            "MousePress(1) @ (1,1)"
        );
        assert_eq!(text(&mouse, CTRL, Format::NONE), "C-MousePress(1)");
        assert_eq!(
            report(Key::Position { line: 1, col: 1 }, Format::NONE),
            "Position"
        );
        assert_eq!(
            report(
                Key::ModeReport {
                    initial: b'?',
                    mode: 1,
                    value: 2
                },
                Format::NONE
            ),
            "Mode(?1=2)"
        );
        assert_eq!(
            report(
                Key::ModeReport {
                    initial: 0,
                    mode: 4,
                    value: 1
                },
                Format::NONE
            ),
            "Mode(4=1)"
        );
        assert_eq!(report(Key::Dcs(b"1$r"), Format::NONE), "DCS");
        let csi = UnknownCsi::parse(b"5;25v", Modifiers::NONE, EventKind::Press)
            .expect("a whole sequence");
        assert_eq!(report(Key::UnknownCsi(csi), Format::NONE), "CSI v");
    }

    #[test]
    fn a_key_built_by_hand_is_spelled_from_its_codepoint() {
        let key = Key::Char {
            codepoint: 0xe9,
            utf8: Utf8::default(),
            modifiers: ALT,
            event: EventKind::Press,
        };
        assert_eq!(report(key, Format::NONE), "A-\u{e9}");
    }
}
