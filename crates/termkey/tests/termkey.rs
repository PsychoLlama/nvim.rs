//! The reader, driven the way a terminal UI drives it: bytes in one end,
//! keys out the other.
//!
//! This is a port of Neovim's `test/unit/termkey_spec.lua`, which was itself
//! a port of libtermkey's own C test suite. The crate's leaf pieces — UTF-8
//! decoding, the CSI grammar, the key-name tables, the report widths, the
//! formatter — all have tests beside them; what none of them covers, and what
//! the Lua spec was the only oracle for, is the pipeline that joins them: the
//! reader and its two drivers.
//!
//! Several assertions the Lua spec carried as comments are made properly here.
//! They were commented out during the C-to-Lua translation because reading a
//! union arm through LuaJIT's FFI needed a cast the translator did not write;
//! they all hold.

use termkey::{
    Canon, EventKind, Flags, Format, Key, Modifiers, MouseEvent, Read, Reader as TermKey, Sym,
};

/// The default buffer, in bytes. Not a literal in the assertions below: what
/// the cases are about is that pushing N bytes costs N of whatever it is.
const DEFAULT_BUFFER: usize = 256;

/// What a read answered, without the key: the cases that are about the
/// protocol and not about the key compare this.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Res {
    None,
    Key,
    Again,
}

/// A key reader, driven the way the TUI drives one, with the case-level
/// helpers that make the cases read as the protocol they are about.
struct Reader(TermKey);

impl Reader {
    fn new(flags: Flags) -> Self {
        // No terminfo entry: the "nothing is known about this terminal" case.
        Reader(TermKey::new(flags))
    }

    /// The reader itself, for the assertions about its state.
    fn state(&self) -> &TermKey {
        &self.0
    }

    fn canon(&self) -> Canon {
        self.0.canon()
    }

    fn set_canon(&mut self, canon: Canon) {
        self.0.set_canon(canon);
    }

    fn buffer_size(&self) -> usize {
        self.0.buffer_size()
    }

    fn set_buffer_size(&mut self, size: usize) {
        self.0.set_buffer_size(size);
    }

    fn free(&self) -> usize {
        self.0.buffer_remaining()
    }

    /// Hand the reader input; answers how much of it was taken.
    fn push(&mut self, bytes: &[u8]) -> usize {
        self.0.push_bytes(bytes)
    }

    fn getkey(&mut self) -> (Res, Option<Key<'_>>) {
        match self.0.read() {
            Read::Key(key) => (Res::Key, Some(key)),
            Read::Again => (Res::Again, None),
            Read::None => (Res::None, None),
        }
    }

    /// Read whatever is buffered as a key even if more input could still change
    /// the answer — what the TUI does when the escape timeout expires.
    fn getkey_force(&mut self) -> (Res, Option<Key<'_>>) {
        match self.0.read_forced() {
            Some(key) => (Res::Key, Some(key)),
            None => (Res::None, None),
        }
    }

    /// Push `bytes` and read exactly one key out, insisting that one is there.
    #[track_caller]
    fn key_from(&mut self, bytes: &[u8]) -> Key<'_> {
        assert_eq!(self.push(bytes), bytes.len(), "the buffer was too small");
        match self.0.read() {
            Read::Key(key) => key,
            other => panic!("no key from {bytes:?}: {other:?}"),
        }
    }
}

/// (the parameters, the packed command) of an unrecognised control
/// sequence.
#[track_caller]
fn csi(key: &Key<'_>) -> (usize, u32) {
    let Key::UnknownCsi(csi) = key else {
        panic!("not an unrecognised CSI: {key:?}");
    };
    (csi.params().count(), csi.command())
}

/// The payload of a DCS, OSC or APC key.
fn string(key: &Key<'_>) -> Option<String> {
    match key {
        Key::Dcs(text) | Key::Osc(text) | Key::Apc(text) => {
            Some(String::from_utf8_lossy(text).into_owned())
        }
        _ => None,
    }
}

/// Render `key` whole.
fn render(key: &Key<'_>, format: Format) -> String {
    String::from_utf8(key.format(format)).expect("the fixtures are ASCII")
}

/// (event, button, line, column) of a mouse key.
#[track_caller]
fn mouse(key: &Key<'_>) -> (MouseEvent, u8, u16, u16) {
    let Key::Mouse {
        event,
        button,
        line,
        col,
        ..
    } = *key
    else {
        panic!("not a mouse key: {key:?}");
    };
    (event, button, line, col)
}

/// (introducer, mode, value) of a DECRPM mode report.
#[track_caller]
fn modereport(key: &Key<'_>) -> (u8, u16, u8) {
    let Key::ModeReport {
        initial,
        mode,
        value,
    } = *key
    else {
        panic!("not a mode report: {key:?}");
    };
    (initial, mode, value)
}

/// The character of a character key, as its codepoint.
#[track_caller]
fn codepoint(key: &Key<'_>) -> i32 {
    let Key::Char { codepoint, .. } = *key else {
        panic!("not a character key: {key:?}");
    };
    codepoint
}

/// The symbol of a symbolic key.
#[track_caller]
fn sym(key: &Key<'_>) -> Sym {
    let Key::Sym { sym, .. } = *key else {
        panic!("not a symbolic key: {key:?}");
    };
    sym
}

fn utf8(key: &Key<'_>) -> String {
    let Key::Char { utf8, .. } = key else {
        panic!("not a character key: {key:?}");
    };
    String::from_utf8(utf8.as_bytes().to_vec()).expect("the reader only writes valid UTF-8 here")
}

/// A reader reads from the moment it is made: libtermkey's separate start --
/// and with it the reader that is made but not started, which answered every
/// read with an error -- has no counterpart.
#[test]
fn a_reader_is_started_when_it_is_made() {
    let mut tk = Reader::new(Flags::NONE);
    assert_eq!(tk.buffer_size(), DEFAULT_BUFFER);
    assert_eq!(tk.getkey().0, Res::None);
}

#[test]
fn bytes_turn_into_keys_and_give_their_buffer_space_back() {
    let mut tk = Reader::new(Flags::NONE);
    assert_eq!(tk.free(), DEFAULT_BUFFER);
    assert_eq!(tk.getkey().0, Res::None, "nothing has been pushed");

    assert_eq!(tk.push(b"h"), 1);
    assert_eq!(tk.free(), DEFAULT_BUFFER - 1);
    let (res, key) = tk.getkey();
    assert_eq!(res, Res::Key);
    let key = key.expect("a key");
    assert_eq!(codepoint(&key), i32::from(b'h'));
    assert_eq!(key.modifiers(), Modifiers::NONE);
    assert_eq!(utf8(&key), "h");
    assert_eq!(tk.free(), DEFAULT_BUFFER, "the byte was consumed");
    assert_eq!(tk.getkey().0, Res::None);

    // A C0 byte with no symbol of its own is the Ctrl of its letter.
    let key = tk.key_from(b"\x01");
    assert_eq!(codepoint(&key), i32::from(b'a'));
    assert_eq!(key.modifiers(), Modifiers::CTRL);

    // SS3, from the CSI driver's key table.
    let key = tk.key_from(b"\x1bOA");
    assert_eq!(sym(&key), Sym::Up);
    assert_eq!(key.modifiers(), Modifiers::NONE);

    // Split across two writes: the first half is not yet a key.
    assert_eq!(tk.push(b"\x1bO"), 2);
    assert_eq!(tk.free(), DEFAULT_BUFFER - 2);
    assert_eq!(tk.getkey().0, Res::Again);
    let key = tk.key_from(b"C");
    assert_eq!(sym(&key), Sym::Right);
    assert_eq!(key.modifiers(), Modifiers::NONE);
    assert_eq!(tk.free(), DEFAULT_BUFFER);

    // The modifyOtherKeys encoding of a modified control key.
    let key = tk.key_from(b"\x1b[27;5u");
    assert_eq!(sym(&key), Sym::Escape);
    assert_eq!(key.modifiers(), Modifiers::CTRL);

    // NUL is Ctrl-Space, whose codepoint is the space it modifies.
    let key = tk.key_from(b"\0");
    assert_eq!(codepoint(&key), i32::from(b' '));
    assert_eq!(key.modifiers(), Modifiers::CTRL);
}

#[test]
fn utf8_sequences_decode_at_every_width() {
    let mut tk = Reader::new(Flags::UTF8);
    let mut one = |bytes: &[u8], want: i32| {
        let key = tk.key_from(bytes);
        assert_eq!(codepoint(&key), want, "{bytes:?}");
    };

    one(b"a", i32::from(b'a'));
    // The two-byte range, starting past the C1 block.
    one(b"\xC2\xA0", 0x00A0);
    one(b"\xDF\xBF", 0x07FF);
    // The three-byte range.
    one(b"\xE0\xA0\x80", 0x0800);
    one(b"\xEF\xBF\xBD", 0xFFFD);
    // The four-byte range.
    one(b"\xF0\x90\x80\x80", 0x10000);
    one(b"\xF4\x8F\xBF\xBF", 0x10FFFF);
}

/// A byte that cannot continue the sequence in progress ends it as U+FFFD and
/// is then read on its own — the reader never swallows the byte that broke it.
#[test]
fn a_broken_utf8_sequence_yields_the_replacement_and_keeps_the_byte_after_it() {
    let mut tk = Reader::new(Flags::UTF8);
    for broken in [
        &b"\xC2!"[..],
        &b"\xE0!"[..],
        &b"\xE0\xA0!"[..],
        &b"\xF0!"[..],
        &b"\xF0\x90!"[..],
        &b"\xF0\x90\x80!"[..],
    ] {
        let key = tk.key_from(broken);
        assert_eq!(codepoint(&key), 0xFFFD, "{broken:?}");
        let (res, key) = tk.getkey();
        assert_eq!(res, Res::Key, "{broken:?}");
        assert_eq!(
            codepoint(&key.expect("a key")),
            i32::from(b'!'),
            "{broken:?}"
        );
    }
}

/// The partial-feed protocol: a sequence arriving one byte at a time asks for
/// more (`Read::Again`) until its last byte, and only then is it a key. This
/// is the contract the TUI's read loop is written against, and it is what the
/// escape-timeout path distinguishes from "nothing is coming".
#[test]
fn a_utf8_sequence_fed_one_byte_at_a_time_asks_for_more_until_it_is_whole() {
    let mut tk = Reader::new(Flags::UTF8);
    let mut drip = |bytes: &[u8], want: i32| {
        let (last, rest) = bytes.split_last().expect("a sequence has a last byte");
        for byte in rest {
            assert_eq!(tk.push(&[*byte]), 1);
            assert_eq!(tk.getkey().0, Res::Again, "{bytes:?} after {byte:#x}");
        }
        let key = tk.key_from(&[*last]);
        assert_eq!(codepoint(&key), want, "{bytes:?}");
    };

    drip(b"\xC2\xA0", 0x00A0);
    drip(b"\xE0\xA0\x80", 0x0800);
    drip(b"\xF0\x90\x80\x80", 0x10000);
}

/// Canonicalisation is what makes two spellings of one keypress into one key,
/// and it is reached only on the way out of the decoder — so the way to see it
/// is to decode the same byte under each setting of the flag that governs it.
#[test]
fn the_space_symbol_flag_decides_whether_a_space_is_a_character() {
    let mut tk = Reader::new(Flags::NONE);
    let key = tk.key_from(b" ");
    assert_eq!(codepoint(&key), i32::from(b' '));
    assert_eq!(key.modifiers(), Modifiers::NONE);

    // Asking for it at construction is the direction the TUI uses.
    let mut symbolic = Reader::new(Flags::SPACESYMBOL);
    let key = symbolic.key_from(b" ");
    assert_eq!(sym(&key), Sym::Space);
    assert_eq!(key.modifiers(), Modifiers::NONE);

    // The flag and the canonicalisation flag are two spellings of one thing and
    // are kept in step in both directions.
    assert!(symbolic.canon().contains(Canon::SPACESYMBOL));
    tk.set_canon(Canon::SPACESYMBOL);
    assert!(tk.state().flags().contains(Flags::SPACESYMBOL));
    let key = tk.key_from(b" ");
    assert_eq!(sym(&key), Sym::Space);

    // And back: clearing it puts the character spelling back.
    tk.set_canon(Canon::NONE);
    assert!(!tk.state().flags().contains(Flags::SPACESYMBOL));
    assert!(matches!(tk.key_from(b" "), Key::Char { .. }));
}

/// The other canonicalisation, and the one the TUI actually turns on
/// (`tui/input.rs` adds `Canon::DELBS` at startup): DEL is delivered as
/// Backspace.
#[test]
fn the_delbs_flag_delivers_del_as_backspace() {
    let mut tk = Reader::new(Flags::NONE);
    let key = tk.key_from(b"\x7f");
    assert_eq!(sym(&key), Sym::Del);

    tk.set_canon(tk.canon() | Canon::DELBS);
    let key = tk.key_from(b"\x7f");
    assert_eq!(sym(&key), Sym::Backspace);
}

#[test]
fn resizing_the_buffer_keeps_what_is_already_in_it() {
    let mut tk = Reader::new(Flags::NONE);
    assert_eq!(tk.free(), DEFAULT_BUFFER);
    assert_eq!(tk.buffer_size(), DEFAULT_BUFFER);

    assert_eq!(tk.push(b"h"), 1);
    assert_eq!(tk.free(), DEFAULT_BUFFER - 1);

    tk.set_buffer_size(2 * DEFAULT_BUFFER);
    assert_eq!(tk.buffer_size(), 2 * DEFAULT_BUFFER);
    assert_eq!(tk.free(), 2 * DEFAULT_BUFFER - 1);

    let (res, key) = tk.getkey();
    assert_eq!(res, Res::Key, "the buffered byte survived the resize");
    assert_eq!(codepoint(&key.expect("a key")), i32::from(b'h'));
}

/// A key renders as its name, its modifiers and, for a mouse key asked for
/// it, the position. Upstream rendered into the caller's buffer with a
/// running `len - pos` that wrapped once the modifiers alone overflowed it;
/// the rendering is whole now, and this is the case that pins its text.
#[test]
fn a_key_renders_whole() {
    // Keys built by hand, the way a consumer formatting one it invented does.
    let pageup = Key::Sym {
        sym: Sym::PageUp,
        modifiers: Modifiers::NONE,
        event: EventKind::Press,
    };
    assert_eq!(render(&pageup, Format::NONE), "PageUp");
    assert_eq!(render(&pageup, Format::LOWERSPACE), "page up");

    // The modifiers are part of the rendering, and a mouse position makes it
    // long enough that upstream's running `len - pos` wrapped.
    let mouse = Key::Mouse {
        event: MouseEvent::Press,
        button: 1,
        line: 40,
        col: 40,
        modifiers: Modifiers::CTRL,
    };
    assert_eq!(
        render(&mouse, Format::MOUSE_POS),
        "C-MousePress(1) @ (40,40)"
    );
}

/// The three mouse wire protocols a terminal may speak.
#[test]
fn mouse_reports_parse_in_all_three_protocols() {
    let mut tk = Reader::new(Flags::NONE);

    // X10: a CSI M and three bytes biased by 0x20.
    let key = tk.key_from(b"\x1b[M !!");
    assert_eq!(mouse(&key), (MouseEvent::Press, 1, 1, 1));
    assert_eq!(key.modifiers(), Modifiers::NONE);
    assert_eq!(render(&key, Format::NONE), "MousePress(1)");
    assert_eq!(render(&key, Format::MOUSE_POS), "MousePress(1) @ (1,1)");

    let key = tk.key_from(b"\x1b[M@\"!");
    assert_eq!(mouse(&key), (MouseEvent::Drag, 1, 1, 2));

    let key = tk.key_from(b"\x1b[M##!");
    assert_eq!(mouse(&key), (MouseEvent::Release, 0, 1, 3));

    // The modifier bits ride in the button byte.
    let key = tk.key_from(b"\x1b[M0++");
    assert_eq!(mouse(&key), (MouseEvent::Press, 1, 11, 11));
    assert_eq!(key.modifiers(), Modifiers::CTRL);
    assert_eq!(render(&key, Format::NONE), "C-MousePress(1)");

    // The wheel is buttons 4 through 7.
    let key = tk.key_from(b"\x1b[M`!!");
    assert_eq!(mouse(&key).1, 4);
    let key = tk.key_from(b"\x1b[Mb!!");
    assert_eq!(mouse(&key).1, 6);

    // rxvt: CSI with three decimal parameters and an M.
    let key = tk.key_from(b"\x1b[0;20;20M");
    assert_eq!(mouse(&key), (MouseEvent::Press, 1, 20, 20));
    assert_eq!(key.modifiers(), Modifiers::NONE);

    let key = tk.key_from(b"\x1b[3;20;20M");
    assert_eq!(mouse(&key), (MouseEvent::Release, 0, 20, 20));

    // SGR: the release is a lowercase final byte rather than a button code, so
    // press and release share a button number.
    let key = tk.key_from(b"\x1b[<0;30;30M");
    assert_eq!(mouse(&key), (MouseEvent::Press, 1, 30, 30));
    assert_eq!(key.modifiers(), Modifiers::NONE);

    let key = tk.key_from(b"\x1b[<0;30;30m");
    assert_eq!(mouse(&key).0, MouseEvent::Release);

    // Past a byte's worth of either coordinate.
    let key = tk.key_from(b"\x1b[<0;500;300M");
    let (_, _, line, col) = mouse(&key);
    assert_eq!((line, col), (300, 500));
}

#[test]
fn a_cursor_position_report_parses_and_a_bare_csi_r_is_still_f3() {
    let mut tk = Reader::new(Flags::NONE);
    let key = tk.key_from(b"\x1b[?15;7R");
    assert!(matches!(key, Key::Position { .. }));

    // Without the private-mode introducer the same final byte is a function
    // key, which is why the reports the TUI asks for use `CSI ?`.
    let key = tk.key_from(b"\x1b[R");
    assert!(matches!(key, Key::Function { number: 3, .. }));
}

#[test]
fn a_mode_report_parses_its_introducer_mode_and_value() {
    let mut tk = Reader::new(Flags::NONE);
    let key = tk.key_from(b"\x1b[?1;2$y");
    assert_eq!(modereport(&key), (b'?', 1, 2));

    // An ANSI mode has no introducer, which is reported as zero rather than as
    // a missing field.
    let key = tk.key_from(b"\x1b[4;1$y");
    assert_eq!(modereport(&key), (0, 4, 1));
}

/// An unrecognised control sequence is handed back whole: the parameters are
/// still in the buffer and the command packs the private-mode introducer and
/// any intermediate byte alongside the final one.
#[test]
fn an_unrecognised_control_sequence_can_be_re_read() {
    let mut tk = Reader::new(Flags::NONE);
    let key = tk.key_from(b"\x1b[5;25v");
    assert_eq!(csi(&key), (2, u32::from(b'v')));

    let key = tk.key_from(b"\x1b[?w");
    assert_eq!(csi(&key).1, (u32::from(b'?') << 8) | u32::from(b'w'));

    let key = tk.key_from(b"\x1b[?$x");
    assert_eq!(
        csi(&key).1,
        (u32::from(b'$') << 16) | (u32::from(b'?') << 8) | u32::from(b'x')
    );
}

/// Control strings — DCS and OSC — in both their seven-bit and eight-bit
/// framings, and the false alarm: an ESC that turns out not to introduce one.
#[test]
fn control_strings_come_back_whole_in_both_framings() {
    let mut tk = Reader::new(Flags::NONE);

    // DCS, 7-bit: ESC P ... ESC \.
    let key = tk.key_from(b"\x1bP1$r1 q\x1b\\");
    assert!(matches!(key, Key::Dcs(_)));
    assert_eq!(key.modifiers(), Modifiers::NONE);
    assert_eq!(string(&key).as_deref(), Some("1$r1 q"));
    assert_eq!(tk.getkey().0, Res::None, "the whole string was eaten");

    // DCS, 8-bit: the single bytes 0x90 and 0x9c.
    let key = tk.key_from(b"\x901$r2 q\x9c");
    assert!(matches!(key, Key::Dcs(_)));
    assert_eq!(key.modifiers(), Modifiers::NONE);
    assert_eq!(string(&key).as_deref(), Some("1$r2 q"));
    assert_eq!(tk.getkey().0, Res::None);

    // OSC, 7-bit.
    let key = tk.key_from(b"\x1b]15;abc\x1b\\");
    assert!(matches!(key, Key::Osc(_)));
    assert_eq!(key.modifiers(), Modifiers::NONE);
    assert_eq!(string(&key).as_deref(), Some("15;abc"));
    assert_eq!(tk.getkey().0, Res::None);

    // A key held past the next control string cannot read a payload that is no
    // longer its own. Upstream gave each string a serial number and answered a
    // stale key with nothing; here the key borrows the reader, so holding the
    // OSC key above across this read does not compile. What is left to check
    // is that the new key reads the new payload.
    let fresh = tk.key_from(b"\x1b]9;xyz\x1b\\");
    assert_eq!(string(&fresh).as_deref(), Some("9;xyz"));

    // False alarm: an ESC P with nothing after it. Waiting says "more may be
    // coming"; forcing says it was Alt-P all along.
    assert_eq!(tk.push(b"\x1bP"), 2);
    assert_eq!(tk.getkey().0, Res::Again);
    let (res, key) = tk.getkey_force();
    assert_eq!(res, Res::Key);
    let key = key.expect("a key");
    assert_eq!(codepoint(&key), i32::from(b'P'));
    assert_eq!(key.modifiers(), Modifiers::ALT);
}

/// The reader for a described terminal: the description's sequences win over
/// the generic reading of the same bytes, and the program can overrule the
/// description one capability at a time.
#[test]
fn a_described_terminal_s_own_sequences_come_first() {
    let entry = terminfo::Entry::builtin("xterm");
    let mut tk = TermKey::for_terminal(&entry, Flags::NONE);
    tk.push_bytes(b"\x1b[1;2D\x1b[15~\x08\x7f");
    let Read::Key(key) = tk.read() else {
        panic!("Shift-Left");
    };
    assert_eq!(sym(&key), Sym::Left);
    assert_eq!(key.modifiers(), Modifiers::SHIFT);
    assert!(matches!(
        tk.read(),
        Read::Key(Key::Function { number: 5, .. })
    ));
    // The description says the backspace key sends ^H, which would
    // otherwise read as Ctrl-H; DEL is then a key of its own.
    let Read::Key(key) = tk.read() else {
        panic!("backspace");
    };
    assert_eq!(sym(&key), Sym::Backspace);
    let Read::Key(key) = tk.read() else {
        panic!("DEL");
    };
    assert_eq!(sym(&key), Sym::Del);

    // The program knows better: this terminal's backspace sends DEL.
    let mut tk =
        TermKey::for_terminal_with(Some(&entry), Flags::NONE, |name, described| match name {
            "key_backspace" => Some(b"\x7f".to_vec()),
            _ => described.map(<[u8]>::to_vec),
        });
    tk.push_bytes(b"\x7f\x08");
    let Read::Key(key) = tk.read() else {
        panic!("backspace");
    };
    assert_eq!(sym(&key), Sym::Backspace);
    let Read::Key(key) = tk.read() else {
        panic!("Ctrl-H");
    };
    assert_eq!(codepoint(&key), i32::from(b'h'));
    assert_eq!(key.modifiers(), Modifiers::CTRL);
}

/// An escape before a sequence that turns out to be an unrecognised
/// release is the Escape key on its own, and the sequence after it is still
/// there to be read, whole.
#[test]
fn an_escape_before_an_unknown_release_leaves_the_sequence_unread() {
    let mut tk = TermKey::new(Flags::NONE);
    // `CSI 99 ; 1:3 ~`: no numbered key 99, event 3 (release).
    tk.push_bytes(b"\x1b\x1b[99;1:3~");

    match tk.read() {
        Read::Key(key) => assert_eq!(key.format(Format::NONE), b"Escape"),
        other => panic!("no key: {other:?}"),
    }
    match tk.read() {
        Read::Key(key) => assert_eq!(csi(&key), (2, u32::from(b'~'))),
        other => panic!("no key: {other:?}"),
    }
    assert_eq!(tk.read(), Read::None);
}
