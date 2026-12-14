//! Identifying a terminal from `$TERM` and its environment, and what that
//! does to a description.

use terminfo::quirks::{self, KeyEncoding, Terminal};
use terminfo::{Builtin, Cap, Entry};

/// An environment of the given variables. An empty value is no value, as
/// the caller of `identify` promises.
fn identify(term: &str, vars: &[(&str, &str)]) -> Terminal {
    Terminal::identify(term.as_bytes(), |name| {
        let found = vars.iter().find(|(var, _)| *var == name)?;
        (!found.1.is_empty()).then(|| found.1.as_bytes().to_vec())
    })
}

fn entry(term: &str) -> Entry {
    Builtin::for_term(term.as_bytes()).entry()
}

#[test]
fn term_names_a_family() {
    let t = identify("xterm-256color", &[]);
    assert!(t.xterm && t.term_says_256);
    assert!(!t.true_xterm && !t.tmux && !t.kitty && !t.nsterm);

    assert!(identify("xterm-kitty", &[]).kitty);
    assert!(identify("xterm-ghostty", &[]).ghostty);
    assert!(identify("linux", &[]).linuxvt);
    assert!(identify("rxvt-unicode-256color", &[]).rxvt);
    assert!(identify("tmux-256color", &[]).tmux);
    // A dot separates a family too: this is a screen, not an xterm.
    let t = identify("screen.xterm-256color", &[]);
    assert!(t.screen && !t.xterm);
    // No $TERM at all is no terminal in particular.
    let t = identify("", &[]);
    assert!(!t.xterm && !t.linuxvt && t.colorterm.is_none());
}

#[test]
fn the_environment_says_what_term_does_not() {
    let t = identify("xterm-256color", &[("XTERM_VERSION", "XTerm(390)")]);
    assert!(t.true_xterm && t.has_xterm_version);

    let t = identify("xterm-256color", &[("TMUX", "/tmp/tmux-1000/default,1,0")]);
    assert!(t.tmux && t.xterm);

    let t = identify("xterm-256color", &[("VTE_VERSION", "7203")]);
    assert_eq!(t.vte_version, 7203);

    let t = identify(
        "xterm-256color",
        &[("COLORTERM", "gnome-terminal"), ("VTE_VERSION", "")],
    );
    assert!(t.gnome_pretending_xterm);
    assert_eq!(t.vte_version, 0);
}

#[test]
fn term_program_names_the_terminal_behind_an_xterm() {
    let t = identify("xterm-256color", &[("TERM_PROGRAM", "iTerm.app")]);
    assert!(t.iterm_pretending_xterm && !t.iterm);

    // Apple's Terminal is treated as an xterm whatever $TERM says.
    let t = identify("vt100", &[("TERM_PROGRAM", "Apple_Terminal")]);
    assert!(t.nsterm && t.xterm);

    let t = identify(
        "xterm-256color",
        &[
            ("TERM_PROGRAM", "WezTerm"),
            ("TERM_PROGRAM_VERSION", "20240203-110809-5046fc22"),
        ],
    );
    assert_eq!(
        t.wezterm_version.as_deref(),
        Some(&b"20240203-110809-5046fc22"[..])
    );
    // Another program's version is not WezTerm's.
    let t = identify(
        "xterm-256color",
        &[
            ("TERM_PROGRAM", "iTerm.app"),
            ("TERM_PROGRAM_VERSION", "3.5.0"),
        ],
    );
    assert_eq!(t.wezterm_version, None);
}

#[test]
fn a_konsole_with_no_version_is_version_one() {
    assert_eq!(identify("konsole-256color", &[]).konsole_version, 1);
    let t = identify("xterm-256color", &[("KONSOLE_PROFILE_NAME", "Default")]);
    assert_eq!(t.konsole_version, 1);
    let t = identify("xterm-256color", &[("KONSOLE_VERSION", "221203")]);
    assert_eq!(t.konsole_version, 221203);
    assert_eq!(identify("xterm-256color", &[]).konsole_version, 0);
}

#[test]
fn truecolor_comes_from_colorterm_or_the_description() {
    let plain = entry("xterm-256color");
    assert!(identify("xterm-256color", &[("COLORTERM", "truecolor")]).has_truecolor(&plain));
    assert!(identify("xterm-256color", &[("COLORTERM", "24bit")]).has_truecolor(&plain));

    // Any other $COLORTERM claims colours, not 24 bits of them: then it is
    // the description's to say, and after `augment` it has both setters.
    let t = identify("xterm-256color", &[("COLORTERM", "yes")]);
    let before = t.has_truecolor(&plain);
    let mut augmented = entry("xterm-256color");
    quirks::augment(&mut augmented, &t);
    assert!(t.has_truecolor(&augmented));
    assert_eq!(before, plain.truecolor());
}

#[test]
fn augment_chooses_sequences_by_terminal() {
    // A real xterm parses the colon form; a multiplexer in the way does not.
    let xterm = identify("xterm-256color", &[("XTERM_VERSION", "XTerm(390)")]);
    let mut ti = entry("xterm-256color");
    ti.clear(Cap::SetRgbForeground);
    let extra = quirks::augment(&mut ti, &xterm);
    assert_eq!(
        ti.get(Cap::SetRgbForeground),
        Some(&b"\x1b[38:2:%p1%d:%p2%d:%p3%dm"[..])
    );
    assert_eq!(extra.key_encoding, KeyEncoding::Xterm);
    assert!(extra.can_resize_screen);
    assert_eq!(
        extra.extensions.enable_focus_reporting,
        Some(c"\x1b[?1004h")
    );

    let in_tmux = identify(
        "xterm-256color",
        &[("XTERM_VERSION", "XTerm(390)"), ("TMUX", "1")],
    );
    let mut ti = entry("xterm-256color");
    ti.clear(Cap::SetRgbForeground);
    quirks::augment(&mut ti, &in_tmux);
    assert_eq!(
        ti.get(Cap::SetRgbForeground),
        Some(&b"\x1b[38;2;%p1%d;%p2%d;%p3%dm"[..])
    );

    // rxvt has a focus toggle of its own beside the standard one.
    let rxvt = identify("rxvt-unicode", &[]);
    let extra = quirks::augment(&mut entry("rxvt-unicode"), &rxvt);
    assert_eq!(
        extra.extensions.enable_focus_reporting,
        Some(c"\x1b[?1004h\x1b]777;focus;on\x07")
    );

    // kitty speaks its own keyboard protocol; an old VTE has neither.
    let kitty = identify("xterm-kitty", &[]);
    assert_eq!(
        quirks::augment(&mut entry("xterm-kitty"), &kitty).key_encoding,
        KeyEncoding::Legacy
    );
    let old_vte = identify("xterm-256color", &[("VTE_VERSION", "5200")]);
    let extra = quirks::augment(&mut entry("xterm-256color"), &old_vte);
    assert_eq!(extra.key_encoding, KeyEncoding::Legacy);
    // ... but it is new enough for the extended underlines.
    assert!(extra.extended_underline);
}

#[test]
fn iterm_by_environment_gets_iterms_cursor_colour() {
    let iterm = identify("xterm-256color", &[("TERM_PROGRAM", "iTerm.app")]);
    let mut ti = entry("xterm-256color");
    ti.clear(Cap::SetCursorColor);
    let extra = quirks::augment(&mut ti, &iterm);
    assert_eq!(
        ti.get(Cap::SetCursorColor),
        Some(&b"\x1b]Pl%p1%06x\x1b\\"[..])
    );
    assert!(!extra.set_cursor_color_as_str);

    // Without the variable it is an xterm like any other: OSC 12, by name.
    let unknown = identify("xterm-256color", &[]);
    let mut ti = entry("xterm-256color");
    ti.clear(Cap::SetCursorColor);
    let extra = quirks::augment(&mut ti, &unknown);
    assert_eq!(ti.get(Cap::SetCursorColor), Some(&b"\x1b]12;%p1%s\x07"[..]));
    assert!(extra.set_cursor_color_as_str);
}

#[test]
fn patch_leaves_a_linux_console_cursor_without_its_shape_reset() {
    let linux = identify("linux", &[]);
    let mut ti = entry("linux");
    ti.set(Cap::CursorNormal, b"\x1b[?25h\x1b[?0c".to_vec());
    quirks::patch(&mut ti, &linux);
    assert_eq!(ti.get(Cap::CursorNormal), Some(&b"\x1b[?25h"[..]));
}

/// xterm's default cursor is shape 2 and `\x1b[0 q` does not restore it
/// (#41047): a plain xterm gets DECSCUSR only where its description has
/// none, with a steady-block reset.
#[test]
fn patch_resets_an_xterm_cursor_to_a_steady_block_unless_described() {
    let xterm = identify("xterm-256color", &[]);
    let mut ti = entry("xterm-256color");
    ti.clear(Cap::SetCursorStyle);
    ti.clear(Cap::ResetCursorStyle);
    quirks::patch(&mut ti, &xterm);
    assert_eq!(ti.get(Cap::SetCursorStyle), Some(&b"\x1b[%p1%d q"[..]));
    assert_eq!(ti.get(Cap::ResetCursorStyle), Some(&b"\x1b[2 q"[..]));

    // What the description says wins.
    let mut ti = entry("xterm-256color");
    ti.set(Cap::SetCursorStyle, b"\x1b[%p1%d q".to_vec());
    ti.set(Cap::ResetCursorStyle, b"\x1b[7 q".to_vec());
    quirks::patch(&mut ti, &xterm);
    assert_eq!(ti.get(Cap::ResetCursorStyle), Some(&b"\x1b[7 q"[..]));

    // A terminal on the DECSCUSR list still resets with `\x1b[0 q`.
    let kitty = identify("xterm-kitty", &[]);
    let mut ti = entry("xterm-kitty");
    quirks::patch(&mut ti, &kitty);
    assert_eq!(ti.get(Cap::ResetCursorStyle), Some(&b"\x1b[0 q"[..]));
}
