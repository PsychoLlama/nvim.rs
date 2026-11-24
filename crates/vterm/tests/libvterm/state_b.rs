//! Translated from libvterm's suite (`t/*.test`), by way of neovim's
//! `test/unit/vterm_spec.lua`.

use crate::harness::Term;

#[test]
fn t20state_wrapping() {
    let mut t = Term::new();
    t.want_state("gm");
    // 79th Column
    t.push(b"\x1b[75G");
    t.push(&b"A".repeat(5));
    t.expect(b"putglyph 41 1 0,74\nputglyph 41 1 0,75\nputglyph 41 1 0,76\nputglyph 41 1 0,77\nputglyph 41 1 0,78");
    t.cursor(0, 79);
    // 80th Column Phantom
    t.push(b"A");
    t.expect(b"putglyph 41 1 0,79");
    t.cursor(0, 79);
    // Line Wraparound
    t.push(b"B");
    t.expect(b"putglyph 42 1 1,0");
    t.cursor(1, 1);
    // Line Wraparound during combined write
    t.push(b"\x1b[78G");
    t.push(b"BBBCC");
    t.expect(b"putglyph 42 1 1,77\nputglyph 42 1 1,78\nputglyph 42 1 1,79\nputglyph 43 1 2,0\nputglyph 43 1 2,1");
    t.cursor(2, 2);
    // DEC Auto Wrap Mode
    t.reset(true, false);
    t.push(b"\x1b[?7l");
    t.push(b"\x1b[75G");
    t.push(&b"D".repeat(6));
    t.expect(b"putglyph 44 1 0,74\nputglyph 44 1 0,75\nputglyph 44 1 0,76\nputglyph 44 1 0,77\nputglyph 44 1 0,78\nputglyph 44 1 0,79");
    t.cursor(0, 79);
    t.push(b"D");
    t.expect(b"putglyph 44 1 0,79");
    t.cursor(0, 79);
    t.push(b"\x1b[?7h");
    // 80th column causes linefeed on wraparound
    t.push(b"\x1b[25;78HABC");
    t.expect(b"putglyph 41 1 24,77\nputglyph 42 1 24,78\nputglyph 43 1 24,79");
    t.cursor(24, 79);
    t.push(b"D");
    t.expect(b"moverect 1..25,0..80 -> 0..24,0..80\nputglyph 44 1 24,0");
    // 80th column phantom linefeed phantom cancelled by explicit cursor move
    t.push(b"\x1b[25;78HABC");
    t.expect(b"putglyph 41 1 24,77\nputglyph 42 1 24,78\nputglyph 43 1 24,79");
    t.cursor(24, 79);
    t.push(b"\x1b[25;1HD");
    t.expect(b"putglyph 44 1 24,0");
}

#[test]
fn t21state_tabstops() {
    let mut t = Term::new();
    t.want_state("g");
    // Initial
    t.reset(true, false);
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,8");
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,16");
    t.cursor(0, 17);
    // HTS
    t.push(b"\x1b[5G\x1bH");
    t.push(b"\x1b[G\tX");
    t.expect(b"putglyph 58 1 0,4");
    t.cursor(0, 5);
    // TBC 0
    t.push(b"\x1b[9G\x1b[g");
    t.push(b"\x1b[G\tX\tX");
    t.expect(b"putglyph 58 1 0,4\nputglyph 58 1 0,16");
    t.cursor(0, 17);
    // TBC 3
    t.push(b"\x1b[3g\x1b[50G\x1bH\x1b[G");
    t.cursor(0, 0);
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,49");
    t.cursor(0, 50);
    // Tabstops after resize
    t.reset(true, false);
    t.resize(30, 100);
    // Should be 100/8 = 12 tabstops
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,8");
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,16");
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,24");
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,32");
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,40");
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,48");
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,56");
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,64");
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,72");
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,80");
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,88");
    t.push(b"\tX");
    t.expect(b"putglyph 58 1 0,96");
    t.cursor(0, 97);
}

#[test]
fn t22state_save() {
    let mut t = Term::new();
    t.want_state("p");
    t.reset(true, false);
    t.expect(b"settermprop 1 true\nsettermprop 2 true\nsettermprop 7 1");
    // Set up state
    t.push(b"\x1b[2;2H");
    t.cursor(1, 1);
    t.push(b"\x1b[1m");
    t.pen("bold", 1);
    // Save
    t.push(b"\x1b[?1048h");
    // Change state
    t.push(b"\x1b[5;5H");
    t.cursor(4, 4);
    t.push(b"\x1b[4 q");
    t.expect(b"settermprop 2 false\nsettermprop 7 2");
    t.push(b"\x1b[22;4m");
    t.pen("bold", 0);
    t.pen("underline", 1);
    // Restore
    t.push(b"\x1b[?1048l");
    t.expect(b"settermprop 1 true\nsettermprop 2 true\nsettermprop 7 1");
    t.cursor(1, 1);
    t.pen("bold", 1);
    t.pen("underline", 0);
    // Save/restore using DECSC/DECRC
    t.push(b"\x1b[2;2H\x1b7");
    t.cursor(1, 1);
    t.push(b"\x1b[5;5H");
    t.cursor(4, 4);
    t.push(b"\x1b8");
    t.expect(b"settermprop 1 true\nsettermprop 2 true\nsettermprop 7 1");
    t.cursor(1, 1);
    // Save twice, restore twice happens on both edge transitions
    t.push(b"\x1b[2;10H\x1b[?1048h\x1b[6;10H\x1b[?1048h");
    t.push(b"\x1b[H");
    t.cursor(0, 0);
    t.push(b"\x1b[?1048l");
    t.expect(b"settermprop 1 true\nsettermprop 2 true\nsettermprop 7 1");
    t.cursor(5, 9);
    t.push(b"\x1b[H");
    t.cursor(0, 0);
    t.push(b"\x1b[?1048l");
    t.expect(b"settermprop 1 true\nsettermprop 2 true\nsettermprop 7 1");
    t.cursor(5, 9);
}

#[test]
fn t25state_input() {
    let mut t = Term::new();
    t.want_state("");
    // Disambiguate escape codes enabled
    t.push(b"\x1b[>1u");
    // Unmodified ASCII
    t.inchar(0x41, "");
    t.expect_output(b"A");
    t.inchar(0x61, "");
    t.expect_output(b"a");
    // Ctrl modifier on ASCII letters
    t.inchar(0x41, "C");
    t.expect_output(b"\x1b[97;6u");
    t.inchar(0x61, "C");
    t.expect_output(b"\x1b[97;5u");
    // Alt modifier on ASCII letters
    t.inchar(0x41, "A");
    t.expect_output(b"\x1b[97;4u");
    t.inchar(0x61, "A");
    t.expect_output(b"\x1b[97;3u");
    // Ctrl-Alt modifier on ASCII letters
    t.inchar(0x41, "AC");
    t.expect_output(b"\x1b[97;8u");
    t.inchar(0x61, "AC");
    t.expect_output(b"\x1b[97;7u");
    // Ctrl-I is disambiguated
    t.inchar(0x49, "");
    t.expect_output(b"I");
    t.inchar(0x69, "");
    t.expect_output(b"i");
    t.inchar(0x49, "C");
    t.expect_output(b"\x1b[105;6u");
    t.inchar(0x69, "C");
    t.expect_output(b"\x1b[105;5u");
    t.inchar(0x49, "A");
    t.expect_output(b"\x1b[105;4u");
    t.inchar(0x69, "A");
    t.expect_output(b"\x1b[105;3u");
    t.inchar(0x49, "AC");
    t.expect_output(b"\x1b[105;8u");
    t.inchar(0x69, "AC");
    t.expect_output(b"\x1b[105;7u");
    // Ctrl+Digits
    for i in 0..=9 {
        let c = 0x30 + i;
        t.inchar(c, "");
        t.expect_output(&i.to_string().into_bytes());
        t.inchar(c, "C");
        t.expect_output(&format!("\x1b[{};5u", c).into_bytes());
        t.inchar(c, "CS");
        t.expect_output(&format!("\x1b[{};6u", c).into_bytes());
        t.inchar(c, "AC");
        t.expect_output(&format!("\x1b[{};7u", c).into_bytes());
        t.inchar(c, "ACS");
        t.expect_output(&format!("\x1b[{};8u", c).into_bytes());
    }
    // Special handling of Space
    t.inchar(0x20, "");
    t.expect_output(b" ");
    t.inchar(0x20, "S");
    t.expect_output(b"\x1b[32;2u");
    t.inchar(0x20, "C");
    t.expect_output(b"\x1b[32;5u");
    t.inchar(0x20, "CS");
    t.expect_output(b"\x1b[32;6u");
    t.inchar(0x20, "A");
    t.expect_output(b"\x1b[32;3u");
    t.inchar(0x20, "AS");
    t.expect_output(b"\x1b[32;4u");
    t.inchar(0x20, "AC");
    t.expect_output(b"\x1b[32;7u");
    t.inchar(0x20, "ACS");
    t.expect_output(b"\x1b[32;8u");
    // Cursor keys in reset (cursor) mode
    t.inkey("up", "");
    t.expect_output(b"\x1b[A");
    t.inkey("up", "S");
    t.expect_output(b"\x1b[1;2A");
    t.inkey("up", "C");
    t.expect_output(b"\x1b[1;5A");
    t.inkey("up", "CS");
    t.expect_output(b"\x1b[1;6A");
    t.inkey("up", "A");
    t.expect_output(b"\x1b[1;3A");
    t.inkey("up", "AS");
    t.expect_output(b"\x1b[1;4A");
    t.inkey("up", "AC");
    t.expect_output(b"\x1b[1;7A");
    t.inkey("up", "ACS");
    t.expect_output(b"\x1b[1;8A");
    // Cursor keys in application mode
    t.push(b"\x1b[?1h");
    // Plain "Up" should be SS3 A now
    t.inkey("up", "");
    t.expect_output(b"\x1bOA");
    // Modified keys should still use CSI
    t.inkey("up", "S");
    t.expect_output(b"\x1b[1;2A");
    t.inkey("up", "C");
    t.expect_output(b"\x1b[1;5A");
    // Tab
    t.inkey("tab", "");
    t.expect_output(b"\t");
    t.inkey("tab", "S");
    t.expect_output(b"\x1b[9;2u");
    t.inkey("tab", "C");
    t.expect_output(b"\x1b[9;5u");
    t.inkey("tab", "A");
    t.expect_output(b"\x1b[9;3u");
    t.inkey("tab", "AC");
    t.expect_output(b"\x1b[9;7u");
    // Backspace
    t.inkey("bs", "");
    t.expect_output(b"\x7f");
    t.inkey("bs", "S");
    t.expect_output(b"\x1b[127;2u");
    t.inkey("bs", "C");
    t.expect_output(b"\x1b[127;5u");
    t.inkey("bs", "A");
    t.expect_output(b"\x1b[127;3u");
    t.inkey("bs", "AC");
    t.expect_output(b"\x1b[127;7u");
    // DEL
    t.inkey("del", "");
    t.expect_output(b"\x1b[3~");
    t.inkey("del", "S");
    t.expect_output(b"\x1b[3;2~");
    t.inkey("del", "C");
    t.expect_output(b"\x1b[3;5~");
    t.inkey("del", "A");
    t.expect_output(b"\x1b[3;3~");
    t.inkey("del", "AC");
    t.expect_output(b"\x1b[3;7~");
    // ESC
    t.inkey("esc", "");
    t.expect_output(b"\x1b[27;1u");
    t.inkey("esc", "S");
    t.expect_output(b"\x1b[27;2u");
    t.inkey("esc", "C");
    t.expect_output(b"\x1b[27;5u");
    t.inkey("esc", "A");
    t.expect_output(b"\x1b[27;3u");
    t.inkey("esc", "AC");
    t.expect_output(b"\x1b[27;7u");
    // Enter in linefeed mode
    t.inkey("enter", "");
    t.expect_output(b"\r");
    t.inkey("enter", "S");
    t.expect_output(b"\x1b[13;2u");
    t.inkey("enter", "C");
    t.expect_output(b"\x1b[13;5u");
    t.inkey("enter", "A");
    t.expect_output(b"\x1b[13;3u");
    t.inkey("enter", "AC");
    t.expect_output(b"\x1b[13;7u");
    // Enter in newline mode
    t.push(b"\x1b[20h");
    t.inkey("enter", "");
    t.expect_output(b"\r\n");
    // Unmodified F1 is SS3 P
    t.inkey("f1", "");
    t.expect_output(b"\x1bOP");
    // Modified F1 is CSI P
    t.inkey("f1", "S");
    t.expect_output(b"\x1b[1;2P");
    t.inkey("f1", "A");
    t.expect_output(b"\x1b[1;3P");
    t.inkey("f1", "C");
    t.expect_output(b"\x1b[1;5P");
    // Keypad in DECKPNM
    t.inkey("kp0", "");
    t.expect_output(b"\x1b[57399;1u");
    // Keypad in DECKPAM
    t.push(b"\x1b=");
    t.inkey("kp0", "");
    t.expect_output(b"\x1bOp");
    // Bracketed paste mode off
    t.start_paste();
    t.end_paste();
    // Bracketed paste mode on
    t.push(b"\x1b[?2004h");
    t.start_paste();
    t.expect_output(b"\x1b[200~");
    t.end_paste();
    t.expect_output(b"\x1b[201~");
    // Focus reporting disabled
    t.focus(true);
    t.focus(false);
    // Focus reporting enabled
    t.want_state("p");
    t.push(b"\x1b[?1004h");
    t.expect(b"settermprop 9 true");
    t.focus(true);
    t.expect_output(b"\x1b[I");
    t.focus(false);
    t.expect_output(b"\x1b[O");
    // Synchronized output mode 2026
    t.push(b"\x1b[?2026h");
    t.expect(b"settermprop 11 true");
    t.push(b"\x1b[?2026l");
    t.expect(b"settermprop 11 false");
    // DECRQM on synchronized output
    t.push(b"\x1b[?2026h");
    t.expect(b"settermprop 11 true");
    t.push(b"\x1b[?2026$p");
    t.expect_output(b"\x1b[?2026;1$y");
    t.push(b"\x1b[?2026l");
    t.expect(b"settermprop 11 false");
    t.push(b"\x1b[?2026$p");
    t.expect_output(b"\x1b[?2026;2$y");
    // Disambiguate escape codes disabled
    t.push(b"\x1b[<u");
    // Unmodified ASCII
    t.inchar(0x41, "");
    t.expect_output(b"A");
    t.inchar(0x61, "");
    t.expect_output(b"a");
    // Ctrl modifier on ASCII letters
    t.inchar(0x41, "C");
    t.expect_output(b"\x01");
    t.inchar(0x61, "C");
    t.expect_output(b"\x01");
    // Alt modifier on ASCII letters
    t.inchar(0x41, "A");
    t.expect_output(b"\x1bA");
    t.inchar(0x61, "A");
    t.expect_output(b"\x1ba");
    // Ctrl-Alt modifier on ASCII letters
    t.inchar(0x41, "AC");
    t.expect_output(b"\x1b\x01");
    t.inchar(0x61, "AC");
    t.expect_output(b"\x1b\x01");
    // Ctrl-I is ambiguous
    t.inchar(0x49, "");
    t.expect_output(b"I");
    t.inchar(0x69, "");
    t.expect_output(b"i");
    t.inchar(0x49, "C");
    t.expect_output(b"\t");
    t.inchar(0x69, "C");
    t.expect_output(b"\t");
    t.inchar(0x49, "A");
    t.expect_output(b"\x1bI");
    t.inchar(0x69, "A");
    t.expect_output(b"\x1bi");
    t.inchar(0x49, "AC");
    t.expect_output(b"\x1b\t");
    t.inchar(0x69, "AC");
    t.expect_output(b"\x1b\t");
    // Ctrl+Digits
    t.inchar(0x30, "C");
    t.expect_output(b"0");
    t.inchar(0x31, "C");
    t.expect_output(b"1");
    t.inchar(0x32, "C");
    t.expect_output(b"\x00");
    t.inchar(0x33, "C");
    t.expect_output(b"\x1b");
    t.inchar(0x34, "C");
    t.expect_output(b"\x1c");
    t.inchar(0x35, "C");
    t.expect_output(b"\x1d");
    t.inchar(0x36, "C");
    t.expect_output(b"\x1e");
    t.inchar(0x37, "C");
    t.expect_output(b"\x1f");
    t.inchar(0x38, "C");
    t.expect_output(b"\x7f");
    t.inchar(0x39, "C");
    t.expect_output(b"9");
    // Ctrl+/
    t.inchar(0x2F, "C");
    t.expect_output(b"\x1f");
}

#[test]
fn t26state_query() {
    let mut t = Term::new();
    t.want_state("");
    // DA
    t.reset(true, false);
    t.push(b"\x1b[c");
    t.expect_output(b"\x1b[?61;22;52c");
    // XTVERSION
    t.reset(true, false);
    t.push(b"\x1b[>q");
    t.expect_output(b"\x1bP>|libvterm(0.3)\x1b\\");
    // DSR
    t.reset(true, false);
    t.push(b"\x1b[5n");
    t.expect_output(b"\x1b[0n");
    // CPR
    t.push(b"\x1b[6n");
    t.expect_output(b"\x1b[1;1R");
    t.push(b"\x1b[10;10H\x1b[6n");
    t.expect_output(b"\x1b[10;10R");
    // DECCPR
    t.push(b"\x1b[?6n");
    t.expect_output(b"\x1b[?10;10R");
    // DECRQSS on DECSCUSR
    t.push(b"\x1b[3 q");
    t.push(b"\x1bP$q q\x1b\\");
    t.expect_output(b"\x1bP1$r3 q\x1b\\");
    // DECRQSS on SGR
    t.push(b"\x1b[1;5;7m");
    t.push(b"\x1bP$qm\x1b\\");
    t.expect_output(b"\x1bP1$r1;5;7m\x1b\\");
    // DECRQSS on SGR ANSI colours
    t.push(b"\x1b[0;31;42m");
    t.push(b"\x1bP$qm\x1b\\");
    t.expect_output(b"\x1bP1$r31;42m\x1b\\");
    // DECRQSS on SGR ANSI hi-bright colours
    t.push(b"\x1b[0;93;104m");
    t.push(b"\x1bP$qm\x1b\\");
    t.expect_output(b"\x1bP1$r93;104m\x1b\\");
    // DECRQSS on SGR 256-palette colours
    t.push(b"\x1b[0;38:5:56;48:5:78m");
    t.push(b"\x1bP$qm\x1b\\");
    t.expect_output(b"\x1bP1$r38:5:56;48:5:78m\x1b\\");
    // DECRQSS on SGR RGB8 colours
    t.push(b"\x1b[0;38:2:24:68:112;48:2:13:57:101m");
    t.push(b"\x1bP$qm\x1b\\");
    t.expect_output(b"\x1bP1$r38:2:24:68:112;48:2:13:57:101m\x1b\\");
    // S8C1T on DSR
    t.push(b"\x1b G");
    t.push(b"\x1b[5n");
    t.expect_output(b"\x9b0n");
    t.push(b"\x1b F");
}

#[test]
fn t27state_reset() {
    let mut t = Term::new();
    t.want_state("");
    t.reset(true, false);
    // RIS homes cursor
    t.push(b"\x1b[5;5H");
    t.cursor(4, 4);
    t.want_state("m");
    t.push(b"\x1bc");
    t.cursor(0, 0);
    t.want_state("");
    // RIS cancels scrolling region
    t.push(b"\x1b[5;10r");
    t.want_state("s");
    t.push(b"\x1bc\x1b[25H\n");
    t.expect(b"scrollrect 0..25,0..80 => +1,+0");
    t.want_state("");
    // RIS erases screen
    t.push(b"ABCDE");
    t.want_state("e");
    t.push(b"\x1bc");
    t.expect(b"erase 0..25,0..80");
    t.want_state("");
    // RIS clears tabstops
    t.push(b"\x1b[5G\x1bH\x1b[G\t");
    t.cursor(0, 4);
    t.push(b"\x1bc\t");
    t.cursor(0, 8);
}

#[test]
fn t28state_dbl_wh() {
    let mut t = Term::new();
    t.want_state("g");
    // Single Width, Single Height
    t.reset(true, false);
    t.push(b"\x1b#5");
    t.push(b"Hello");
    t.expect(b"putglyph 48 1 0,0\nputglyph 65 1 0,1\nputglyph 6c 1 0,2\nputglyph 6c 1 0,3\nputglyph 6f 1 0,4");
    // Double Width, Single Height
    t.reset(true, false);
    t.push(b"\x1b#6");
    t.push(b"Hello");
    t.expect(b"putglyph 48 1 0,0 dwl\nputglyph 65 1 0,1 dwl\nputglyph 6c 1 0,2 dwl\nputglyph 6c 1 0,3 dwl\nputglyph 6f 1 0,4 dwl");
    t.cursor(0, 5);
    t.push(b"\x1b[40GAB");
    t.expect(b"putglyph 41 1 0,39 dwl\nputglyph 42 1 1,0");
    t.cursor(1, 1);
    // Double Height
    t.reset(true, false);
    t.push(b"\x1b#3");
    t.push(b"Hello");
    t.expect(b"putglyph 48 1 0,0 dwl dhl-top\nputglyph 65 1 0,1 dwl dhl-top\nputglyph 6c 1 0,2 dwl dhl-top\nputglyph 6c 1 0,3 dwl dhl-top\nputglyph 6f 1 0,4 dwl dhl-top");
    t.cursor(0, 5);
    t.push(b"\r\n\x1b#4");
    t.push(b"Hello");
    t.expect(b"putglyph 48 1 1,0 dwl dhl-bottom\nputglyph 65 1 1,1 dwl dhl-bottom\nputglyph 6c 1 1,2 dwl dhl-bottom\nputglyph 6c 1 1,3 dwl dhl-bottom\nputglyph 6f 1 1,4 dwl dhl-bottom");
    t.cursor(1, 5);
    // Double Width scrolling
    t.reset(true, false);
    t.push(b"\x1b[20H\x1b#6ABC");
    t.expect(b"putglyph 41 1 19,0 dwl\nputglyph 42 1 19,1 dwl\nputglyph 43 1 19,2 dwl");
    t.push(b"\x1b[25H\n");
    t.push(b"\x1b[19;4HDE");
    t.expect(b"putglyph 44 1 18,3 dwl\nputglyph 45 1 18,4 dwl");
    t.push(b"\x1b[H\x1bM");
    t.push(b"\x1b[20;6HFG");
    t.expect(b"putglyph 46 1 19,5 dwl\nputglyph 47 1 19,6 dwl");
}

#[test]
fn t29state_fallback() {
    let mut t = Term::new();
    t.want_state("f");
    t.reset(true, false);
    // Unrecognised control
    t.push(b"\x03");
    t.expect(b"control 03");
    // Unrecognised CSI
    t.push(b"\x1b[?15;2z");
    t.expect(b"csi 7a L=3f 15,2");
    // Unrecognised OSC
    t.push(b"\x1b]27;Something\x1b\\");
    t.expect(b"osc [27;Something]");
    // Unrecognised DCS
    t.push(b"\x1bPz123\x1b\\");
    t.expect(b"dcs [z123]");
    // Unrecognised APC
    t.push(b"\x1b_z123\x1b\\");
    t.expect(b"apc [z123]");
    // Unrecognised PM
    t.push(b"\x1b^z123\x1b\\");
    t.expect(b"pm [z123]");
    // Unrecognised SOS
    t.push(b"\x1bXz123\x1b\\");
    t.expect(b"sos [z123]");
}
