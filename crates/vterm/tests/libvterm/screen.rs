//! Translated from libvterm's suite (`t/*.test`), by way of neovim's
//! `test/unit/vterm_spec.lua`.

use crate::harness::Term;

#[test]
fn t60screen_ascii() {
    let mut t = Term::new();
    t.want_screen("ac");
    // Get
    t.reset(false, true);
    t.push(b"ABC");
    t.expect(b"movecursor 0,3");
    t.screen_chars(0, 0, 1, 3, b"ABC");
    t.screen_chars(0, 0, 1, 80, b"ABC");
    t.screen_text(0, 0, 1, 3, b"41,42,43");
    t.screen_text(0, 0, 1, 80, b"41,42,43");
    t.screen_cell(
        0,
        0,
        b"{41} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.screen_cell(
        0,
        1,
        b"{42} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.screen_cell(
        0,
        2,
        b"{43} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.screen_row(0, b"ABC");
    t.screen_eol(0, 0, false);
    t.screen_eol(0, 2, false);
    t.screen_eol(0, 3, true);
    t.push(b"\x1b[H");
    t.expect(b"movecursor 0,0");
    t.screen_row(0, b"ABC");
    t.screen_text(0, 0, 1, 80, b"41,42,43");
    t.push(b"E");
    t.expect(b"movecursor 0,1");
    t.screen_row(0, b"EBC");
    t.screen_text(0, 0, 1, 80, b"45,42,43");
    t.want_screen("a");
    // Erase
    t.reset(false, true);
    t.push(b"ABCDE\x1b[H\x1b[K");
    // TODO(dundargoc): fix
    // screen_row(0, '', screen)
    t.screen_text(0, 0, 1, 80, b"");
    // Copycell
    t.reset(false, true);
    t.push(b"ABC\x1b[H\x1b[@");
    t.push(b"1");
    t.screen_row(0, b"1ABC");
    t.reset(false, true);
    t.push(b"ABC\x1b[H\x1b[P");
    t.screen_chars(0, 0, 1, 1, b"B");
    t.screen_chars(0, 1, 1, 2, b"C");
    t.screen_chars(0, 0, 1, 80, b"BC");
    // Space padding
    t.reset(false, true);
    t.push(b"Hello\x1b[CWorld");
    t.screen_row(0, b"Hello World");
    t.screen_text(0, 0, 1, 80, b"48,65,6c,6c,6f,20,57,6f,72,6c,64");
    // Linefeed padding
    t.reset(false, true);
    t.push(b"Hello\r\nWorld");
    t.screen_chars(0, 0, 2, 80, b"Hello\nWorld");
    t.screen_text(0, 0, 2, 80, b"48,65,6c,6c,6f,0a,57,6f,72,6c,64");
    // Altscreen
    t.reset(false, true);
    t.push(b"P");
    t.screen_row(0, b"P");
    // TODO(dundargoc): fix
    // push('\x1b[?1049h', vt)
    // screen_row(0, '', screen)
    // push('\x1b[2K\x1b[HA', vt)
    // screen_row(0, 'A', screen)
    // push('\x1b[?1049l', vt)
    // screen_row(0, 'P', screen)
}

#[test]
fn t61screen_unicode() {
    let mut t = Term::new();
    t.want_screen("");
    // Single width UTF-8
    // U+00C1 = C3 81  name: LATIN CAPITAL LETTER A WITH ACUTE
    // U+00E9 = C3 A9  name: LATIN SMALL LETTER E WITH ACUTE
    t.reset(false, true);
    t.push(b"\xc3\x81\xc3\xa9");
    t.screen_row(0, b"\xc3\x81\xc3\xa9");
    t.screen_text(0, 0, 1, 80, b"c3,81,c3,a9");
    t.screen_cell(
        0,
        0,
        b"{c1} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Wide char
    // U+FF10 = EF BC 90  name: FULLWIDTH DIGIT ZERO
    t.reset(false, true);
    t.push(b"0123\x1b[H");
    t.push(b"\xef\xbc\x90");
    t.screen_row(0, b"\xef\xbc\x9023");
    t.screen_text(0, 0, 1, 80, b"ef,bc,90,32,33");
    t.screen_cell(
        0,
        0,
        b"{ff10} width=2 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Combining char
    // U+0301 = CC 81  name: COMBINING ACUTE
    t.reset(false, true);
    t.push(b"0123\x1b[H");
    t.push(b"e\xcc\x81");
    t.screen_row(0, b"e\xcc\x81123");
    t.screen_text(0, 0, 1, 80, b"65,cc,81,31,32,33");
    t.screen_cell(
        0,
        0,
        b"{65,301} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // 10 combining accents should not crash
    t.reset(false, true);
    t.push(b"e\xcc\x81\xcc\x82\xcc\x83\xcc\x84\xcc\x85\xcc\x86\xcc\x87\xcc\x88\xcc\x89\xcc\x8a");
    t.screen_cell(0, 0, b"{65,301,302,303,304,305,306,307,308,309,30a} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)");
    // 40 combining accents in two split writes of 20 should not crash
    t.reset(false, true);
    t.push(b"e\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81");
    t.push(b"\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81\xcc\x81");
    t.screen_cell(0, 0, b"{65,301,301,301,301,301,301,301,301,301,301,301,301,301,301} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)");
    // Outputting CJK doublewidth in 80th column should wraparound to next line and not crash"
    t.reset(false, true);
    t.push(b"\x1b[80G\xef\xbc\x90");
    t.screen_cell(
        0,
        79,
        b"{} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.screen_cell(
        1,
        0,
        b"{ff10} width=2 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Outputting emoji with ZWJ and variant selectors
    t.reset(false, true);
    t.push(b"\xf0\x9f\x8f\xb3\xef\xb8\x8f\xe2\x80\x8d\xf0\x9f\x8c\x88\xf0\x9f\x8f\xb3\xef\xb8\x8f\xe2\x80\x8d\xe2\x9a\xa7\xef\xb8\x8f\xf0\x9f\x8f\xb4\xe2\x80\x8d\xe2\x98\xa0\xef\xb8\x8f");
    // stylua: ignore start
    t.screen_cell(
        0,
        0,
        b"{1f3f3,fe0f,200d,1f308} width=2 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.screen_cell(
        0,
        2,
        b"{1f3f3,fe0f,200d,26a7,fe0f} width=2 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.screen_cell(
        0,
        4,
        b"{1f3f4,200d,2620,fe0f} width=2 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // stylua: ignore end
}

#[test]
fn t63screen_resize() {
    let mut t = Term::new();
    t.want_state("");
    t.want_screen("");
    // Resize wider preserves cells
    t.reset(true, true);
    t.resize(25, 80);
    t.push(b"AB\r\nCD");
    t.screen_chars(0, 0, 1, 80, b"AB");
    t.screen_chars(1, 0, 2, 80, b"CD");
    t.resize(25, 100);
    t.screen_chars(0, 0, 1, 100, b"AB");
    t.screen_chars(1, 0, 2, 100, b"CD");
    // Resize wider allows print in new area
    t.reset(true, true);
    t.resize(25, 80);
    t.push(b"AB\x1b[79GCD");
    t.screen_chars(0, 0, 1, 2, b"AB");
    t.screen_chars(0, 78, 1, 80, b"CD");
    t.resize(25, 100);
    t.screen_chars(0, 0, 1, 2, b"AB");
    t.screen_chars(0, 78, 1, 80, b"CD");
    t.push(b"E");
    t.screen_chars(0, 78, 1, 81, b"CDE");
    // Resize shorter with blanks just truncates
    t.reset(true, true);
    t.resize(25, 80);
    t.push(b"Top\x1b[10HLine 10");
    t.screen_row(0, b"Top");
    t.screen_row(9, b"Line 10");
    t.cursor(9, 7);
    t.resize(20, 80);
    t.screen_row(0, b"Top");
    t.screen_row(9, b"Line 10");
    t.cursor(9, 7);
    // Resize shorter with content must scroll
    t.reset(true, true);
    t.resize(25, 80);
    t.push(b"Top\x1b[25HLine 25\x1b[15H");
    t.screen_row(0, b"Top");
    t.screen_row(24, b"Line 25");
    t.cursor(14, 0);
    t.want_screen("b");
    t.resize(20, 80);
    t.expect(b"sb_pushline 80 = 54 6f 70\nsb_pushline 80 =\nsb_pushline 80 =\nsb_pushline 80 =\nsb_pushline 80 =");
    // TODO(dundargoc): fix or remove
    // screen_row( 0  , "",screen)
    t.screen_row(19, b"Line 25");
    t.cursor(9, 0);
    // Resize shorter does not lose line with cursor
    // See also https://github.com/neovim/libvterm/commit/1b745d29d45623aa8d22a7b9288c7b0e331c7088
    t.reset(true, true);
    t.want_screen("");
    t.resize(25, 80);
    t.want_screen("b");
    t.push(b"\x1b[24HLine 24\r\nLine 25\r\n");
    t.expect(b"sb_pushline 80 =");
    t.screen_row(23, b"Line 25");
    t.cursor(24, 0);
    t.resize(24, 80);
    t.expect(b"sb_pushline 80 =");
    t.screen_row(22, b"Line 25");
    t.cursor(23, 0);
    // Resize shorter does not send the cursor to a negative row
    // See also https://github.com/vim/vim/pull/6141
    t.reset(true, true);
    t.want_screen("");
    t.resize(25, 80);
    t.want_screen("b");
    t.push(b"\x1b[24HLine 24\r\nLine 25\x1b[H");
    t.cursor(0, 0);
    t.resize(20, 80);
    t.expect(
        b"sb_pushline 80 =\nsb_pushline 80 =\nsb_pushline 80 =\nsb_pushline 80 =\nsb_pushline 80 =",
    );
    t.cursor(0, 0);
    // Resize taller attempts to pop scrollback
    t.reset(true, true);
    t.want_screen("");
    t.resize(25, 80);
    t.push(b"Line 1\x1b[25HBottom\x1b[15H");
    t.screen_row(0, b"Line 1");
    t.screen_row(24, b"Bottom");
    t.cursor(14, 0);
    t.want_screen("b");
    t.resize(30, 80);
    t.expect(b"sb_popline 80\nsb_popline 80\nsb_popline 80\nsb_popline 80\nsb_popline 80");
    t.screen_row(0, b"ABCDE");
    t.screen_row(5, b"Line 1");
    t.screen_row(29, b"Bottom");
    t.cursor(19, 0);
    t.want_screen("");
    // Resize can operate on altscreen
    t.reset(true, true);
    t.want_screen("a");
    t.resize(25, 80);
    t.push(b"Main screen\x1b[?1049h\x1b[HAlt screen");
    t.resize(30, 80);
    t.screen_row(0, b"Alt screen");
    t.push(b"\x1b[?1049l");
    t.screen_row(0, b"Main screen");
}

#[test]
fn t64screen_pen() {
    let mut t = Term::new();
    t.want_screen("");
    t.reset(false, true);
    // Plain
    t.push(b"A");
    t.screen_cell(
        0,
        0,
        b"{41} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Bold
    t.push(b"\x1b[1mB");
    t.screen_cell(
        0,
        1,
        b"{42} width=1 attrs={B} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Italic
    t.push(b"\x1b[3mC");
    t.screen_cell(
        0,
        2,
        b"{43} width=1 attrs={BI} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Underline
    t.push(b"\x1b[4mD");
    t.screen_cell(
        0,
        3,
        b"{44} width=1 attrs={BU1I} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Reset
    t.push(b"\x1b[mE");
    t.screen_cell(
        0,
        4,
        b"{45} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Font
    t.push(b"\x1b[11mF\x1b[m");
    t.screen_cell(
        0,
        5,
        b"{46} width=1 attrs={F1} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Foreground
    t.push(b"\x1b[31mG\x1b[m");
    t.screen_cell(0, 6, b"{47} width=1 attrs={} fg=rgb(224,0,0) bg=rgb(0,0,0)");
    // Background
    t.push(b"\x1b[42mH\x1b[m");
    t.screen_cell(
        0,
        7,
        b"{48} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,224,0)",
    );
    // Super/subscript
    t.push(b"x\x1b[74m0\x1b[73m2\x1b[m");
    t.screen_cell(
        0,
        8,
        b"{78} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.screen_cell(
        0,
        9,
        b"{30} width=1 attrs={S_} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.screen_cell(
        0,
        10,
        b"{32} width=1 attrs={S^} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Dim
    t.push(b"\x1b[2mI\x1b[m");
    t.screen_cell(
        0,
        11,
        b"{49} width=1 attrs={D} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Overline
    t.push(b"\x1b[53mJ\x1b[m");
    t.screen_cell(
        0,
        12,
        b"{4a} width=1 attrs={O} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // EL sets only colours to end of line, not other attrs
    t.push(b"\x1b[H\x1b[7;33;44m\x1b[K");
    t.screen_cell(
        0,
        0,
        b"{} width=1 attrs={} fg=rgb(224,224,0) bg=rgb(0,0,224)",
    );
    t.screen_cell(
        0,
        79,
        b"{} width=1 attrs={} fg=rgb(224,224,0) bg=rgb(0,0,224)",
    );
    // DECSCNM xors reverse for entire screen
    t.push(b"R\x1b[?5h");
    t.screen_cell(
        0,
        0,
        b"{52} width=1 attrs={} fg=rgb(224,224,0) bg=rgb(0,0,224)",
    );
    t.screen_cell(
        1,
        0,
        b"{} width=1 attrs={R} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.push(b"\x1b[?5$p");
    t.expect_output(b"\x1b[?5;1$y");
    t.push(b"\x1b[?5l");
    t.screen_cell(
        0,
        0,
        b"{52} width=1 attrs={R} fg=rgb(224,224,0) bg=rgb(0,0,224)",
    );
    t.screen_cell(
        1,
        0,
        b"{} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // TODO(dundargoc): fix
    // push('\x1b[?5$p')
    // expect_output('\x1b[?5;2$y')
    // Set default colours
    t.reset(false, true);
    t.push(b"ABC\x1b[31mDEF\x1b[m");
    t.screen_cell(
        0,
        0,
        b"{41} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.screen_cell(0, 3, b"{44} width=1 attrs={} fg=rgb(224,0,0) bg=rgb(0,0,0)");
    // TODO(dundargoc): fix
    // SETDEFAULTCOL rgb(252,253,254)
    //   ?screen_cell 0,0  = {41} width=1 attrs={} fg=rgb(252,253,254) bg=rgb(0,0,0)
    //   ?screen_cell 0,3  = {44} width=1 attrs={} fg=rgb(224,0,0) bg=rgb(0,0,0)
    // SETDEFAULTCOL rgb(250,250,250) rgb(10,20,30)
    //   ?screen_cell 0,0  = {41} width=1 attrs={} fg=rgb(250,250,250) bg=rgb(10,20,30)
    //   ?screen_cell 0,3  = {44} width=1 attrs={} fg=rgb(224,0,0) bg=rgb(10,20,30)
}

#[test]
fn t65screen_protect() {
    let mut t = Term::new();
    t.want_screen("");
    // Selective erase
    t.reset(false, true);
    t.push(b"A\x1b[1\"qB\x1b[\"qC");
    t.screen_row(0, b"ABC");
    t.push(b"\x1b[G\x1b[?J");
    t.screen_row(0, b" B");
    // Non-selective erase
    t.reset(false, true);
    t.push(b"A\x1b[1\"qB\x1b[\"qC");
    t.screen_row(0, b"ABC");
    // TODO(dundargoc): fix
    // push('\x1b[G\x1b[J', vt)
    // screen_row(0, '', screen)
}

#[test]
fn t66screen_extent() {
    let mut t = Term::new();
    t.want_screen("");
    // Bold extent
    t.reset(false, true);
    t.push(b"AB\x1b[1mCD\x1b[mE");
    t.screen_attrs_extent(0, 0, b"0,0-1,1");
    t.screen_attrs_extent(0, 1, b"0,0-1,1");
    t.screen_attrs_extent(0, 2, b"0,2-1,3");
    t.screen_attrs_extent(0, 3, b"0,2-1,3");
    t.screen_attrs_extent(0, 4, b"0,4-1,79");
}

#[test]
fn t67screen_dbl_wh() {
    let mut t = Term::new();
    t.want_screen("");
    t.reset(false, true);
    // Single Width, Single Height
    t.reset(false, true);
    t.push(b"\x1b#5");
    t.push(b"abcde");
    t.screen_cell(
        0,
        0,
        b"{61} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Double Width, Single Height
    t.reset(false, true);
    t.push(b"\x1b#6");
    t.push(b"abcde");
    t.screen_cell(
        0,
        0,
        b"{61} width=1 attrs={} dwl fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Double Height
    t.reset(false, true);
    t.push(b"\x1b#3");
    t.push(b"abcde");
    t.push(b"\r\n\x1b#4");
    t.push(b"abcde");
    t.screen_cell(
        0,
        0,
        b"{61} width=1 attrs={} dwl dhl-top fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.screen_cell(
        1,
        0,
        b"{61} width=1 attrs={} dwl dhl-bottom fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // Late change
    t.reset(false, true);
    t.push(b"abcde");
    t.screen_cell(
        0,
        0,
        b"{61} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.push(b"\x1b#6");
    t.screen_cell(
        0,
        0,
        b"{61} width=1 attrs={} dwl fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    // DWL doesn't spill over on scroll
    t.reset(false, true);
    t.push(b"\x1b[25H\x1b#6Final\r\n");
    t.screen_cell(
        23,
        0,
        b"{46} width=1 attrs={} dwl fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
    t.screen_cell(
        24,
        0,
        b"{} width=1 attrs={} fg=rgb(240,240,240) bg=rgb(0,0,0)",
    );
}

#[test]
fn t68screen_termprops() {
    let mut t = Term::new();
    t.want_screen("p");
    t.reset(false, true);
    t.expect(b"settermprop 1 true\nsettermprop 2 true\nsettermprop 7 1");
    // Cursor visibility
    t.push(b"\x1b[?25h");
    t.expect(b"settermprop 1 true");
    t.push(b"\x1b[?25l");
    t.expect(b"settermprop 1 false");
    // Title
    t.push(b"\x1b]2;Here is my title\x07");
    t.expect(b"settermprop 4 [\"Here is my title\"]");
}

#[test]
fn t69screen_pushline() {
    let mut t = Term::new();
    // Run these tests on a much smaller default screen, so debug output is nowhere near as noisy
    t.resize(5, 10);
    t.want_state("");
    t.want_screen("r");
    t.reset(true, true);
    // Resize wider reflows wide lines
    t.reset(true, true);
    t.push(&b"A".repeat(12));
    t.screen_row_to(0, b"AAAAAAAAAA", t.cols());
    t.screen_row_to(1, b"AA", t.cols());
    t.lineinfo(1, "cont");
    t.cursor(1, 2);
    t.resize(5, 15);
    t.screen_row_to(0, b"AAAAAAAAAAAA", t.cols());
    // TODO(dundargoc): fix
    // screen_row(1, '', screen, t.cols())
    t.lineinfo(1, "");
    t.cursor(0, 12);
    t.resize(5, 20);
    t.screen_row_to(0, b"AAAAAAAAAAAA", t.cols());
    // TODO(dundargoc): fix
    // screen_row( 1 ,'',screen, t.cols())
    t.lineinfo(1, "");
    t.cursor(0, 12);
    // Resize narrower can create continuation lines
    t.reset(true, true);
    t.resize(5, 10);
    t.push(b"ABCDEFGHI");
    t.screen_row_to(0, b"ABCDEFGHI", t.cols());
    // TODO(dundargoc): fix
    // screen_row( 1 , "",screen, t.cols())
    t.lineinfo(1, "");
    t.cursor(0, 9);
    t.resize(5, 8);
    // TODO(dundargoc): fix
    // screen_row( 0 , "ABCDEFGH",screen,t.cols())
    t.screen_row_to(1, b"I", t.cols());
    t.lineinfo(1, "cont");
    t.cursor(1, 1);
    t.resize(5, 6);
    t.screen_row_to(0, b"ABCDEF", t.cols());
    t.screen_row_to(1, b"GHI", t.cols());
    t.lineinfo(1, "cont");
    t.cursor(1, 3);
    // Shell wrapped prompt behaviour
    t.reset(true, true);
    t.resize(5, 10);
    t.push(b"PROMPT GOES HERE\r\n> \r\n\r\nPROMPT GOES HERE\r\n> ");
    t.screen_row_to(0, b"> ", t.cols());
    // TODO(dundargoc): fix
    // screen_row( 1 , "",screen,t.cols())
    t.screen_row_to(2, b"PROMPT GOE", t.cols());
    t.screen_row_to(3, b"S HERE", t.cols());
    t.lineinfo(3, "cont");
    t.screen_row_to(4, b"> ", t.cols());
    t.cursor(4, 2);
    t.resize(5, 11);
    t.screen_row_to(0, b"> ", t.cols());
    // TODO(dundargoc): fix
    // screen_row( 1 , "",screen,t.cols())
    t.screen_row_to(2, b"PROMPT GOES", t.cols());
    t.screen_row_to(3, b" HERE", t.cols());
    t.lineinfo(3, "cont");
    t.screen_row_to(4, b"> ", t.cols());
    t.cursor(4, 2);
    t.resize(5, 12);
    t.screen_row_to(0, b"> ", t.cols());
    // TODO(dundargoc): fix
    // screen_row( 1 , "",screen,t.cols())
    t.screen_row_to(2, b"PROMPT GOES ", t.cols());
    t.screen_row_to(3, b"HERE", t.cols());
    t.lineinfo(3, "cont");
    t.screen_row_to(4, b"> ", t.cols());
    t.cursor(4, 2);
    t.resize(5, 16);
    t.screen_row_to(0, b"> ", t.cols());
    // TODO(dundargoc): fix
    // screen_row( 1 , "",screen,t.cols())
    // screen_row( 2 , "PROMPT GOES HERE",screen,t.cols())
    t.lineinfo(3, "");
    t.screen_row_to(3, b"> ", t.cols());
    t.cursor(3, 2);
    // Cursor goes missing
    // For more context: https://github.com/neovim/neovim/pull/21124
    t.reset(true, true);
    t.resize(5, 5);
    t.resize(3, 1);
    t.push(b"\x1b[2;1Habc\r\n\x1b[H");
    t.resize(1, 1);
    t.cursor(0, 0);
}
