//! Translated from libvterm's suite (`t/*.test`), by way of neovim's
//! `test/unit/vterm_spec.lua`.

use crate::harness::Term;

#[test]
fn t14state_encoding() {
    let mut t = Term::new();
    t.set_utf8(false);
    t.want_state("g");
    // Default
    t.reset(true, false);
    t.push(b"#");
    t.expect(b"putglyph 23 1 0,0");
    // Designate G0=DEC drawing
    t.reset(true, false);
    t.push(b"\x1b(0");
    t.push(b"a");
    t.expect(b"putglyph 2592 1 0,0");
    // Designate G1 + LS1
    t.reset(true, false);
    t.push(b"\x1b)0");
    t.push(b"a");
    t.expect(b"putglyph 61 1 0,0");
    t.push(b"\x0e");
    t.push(b"a");
    t.expect(b"putglyph 2592 1 0,1");
    // LS0
    t.push(b"\x0f");
    t.push(b"a");
    t.expect(b"putglyph 61 1 0,2");
    // Designate G2 + LS2
    t.push(b"\x1b*0");
    t.push(b"a");
    t.expect(b"putglyph 61 1 0,3");
    t.push(b"\x1bn");
    t.push(b"a");
    t.expect(b"putglyph 2592 1 0,4");
    t.push(b"\x0f");
    t.push(b"a");
    t.expect(b"putglyph 61 1 0,5");
    // Designate G3 + LS3
    t.push(b"\x1b+0");
    t.push(b"a");
    t.expect(b"putglyph 61 1 0,6");
    t.push(b"\x1bo");
    t.push(b"a");
    t.expect(b"putglyph 2592 1 0,7");
    t.push(b"\x0f");
    t.push(b"a");
    t.expect(b"putglyph 61 1 0,8");
    // SS2
    t.push(b"a\x8eaa");
    t.expect(b"putglyph 61 1 0,9\nputglyph 2592 1 0,10\nputglyph 61 1 0,11");
    // SS3
    t.push(b"a\x8faa");
    t.expect(b"putglyph 61 1 0,12\nputglyph 2592 1 0,13\nputglyph 61 1 0,14");
    // LS1R
    t.reset(true, false);
    t.push(b"\x1b~");
    t.push(b"\xe1");
    t.expect(b"putglyph 61 1 0,0");
    t.push(b"\x1b)0");
    t.push(b"\xe1");
    t.expect(b"putglyph 2592 1 0,1");
    // LS2R
    t.reset(true, false);
    t.push(b"\x1b}");
    t.push(b"\xe1");
    t.expect(b"putglyph 61 1 0,0");
    t.push(b"\x1b*0");
    t.push(b"\xe1");
    t.expect(b"putglyph 2592 1 0,1");
    // LS3R
    t.reset(true, false);
    t.push(b"\x1b|");
    t.push(b"\xe1");
    t.expect(b"putglyph 61 1 0,0");
    t.push(b"\x1b+0");
    t.push(b"\xe1");
    t.expect(b"putglyph 2592 1 0,1");
    t.set_utf8(true);
    // Mixed US-ASCII and UTF-8
    // U+0108 == c4 88
    t.reset(true, false);
    t.push(b"\x1b(B");
    t.push(b"AB\xc4\x88D");
    t.expect(b"putglyph 41 1 0,0\nputglyph 42 1 0,1\nputglyph 108 1 0,2\nputglyph 44 1 0,3");
    // Split UTF-8 after US-ASCII
    t.reset(true, false);
    t.push(b"AB\xc4");
    t.expect(b"putglyph 41 1 0,0\nputglyph 42 1 0,1");
    t.push(b"\x88D");
    t.expect(b"putglyph 108 1 0,2\nputglyph 44 1 0,3");
}

#[test]
fn t15state_mode() {
    let mut t = Term::new();
    t.want_state("egm");
    // Insert/Replace Mode
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"AC\x1b[DB");
    t.expect(b"putglyph 41 1 0,0\nputglyph 43 1 0,1\nputglyph 42 1 0,1");
    t.push(b"\x1b[4h");
    t.push(b"\x1b[G");
    t.push(b"AC\x1b[DB");
    t.expect(b"moverect 0..1,0..79 -> 0..1,1..80\nerase 0..1,0..1\nputglyph 41 1 0,0\nmoverect 0..1,1..79 -> 0..1,2..80\nerase 0..1,1..2\nputglyph 43 1 0,1\nmoverect 0..1,1..79 -> 0..1,2..80\nerase 0..1,1..2\nputglyph 42 1 0,1");
    // Insert mode only happens once for UTF-8 combining
    t.push(b"e");
    t.expect(b"moverect 0..1,2..79 -> 0..1,3..80\nerase 0..1,2..3\nputglyph 65 1 0,2");
    t.push(b"\xcc\x81");
    t.expect(b"putglyph 65,301 1 0,2");
    // Newline/Linefeed mode
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"\x1b[5G\n");
    t.cursor(1, 4);
    t.push(b"\x1b[20h");
    t.push(b"\x1b[5G\n");
    t.cursor(2, 0);
    // DEC origin mode
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"\x1b[5;15r");
    t.push(b"\x1b[H");
    t.cursor(0, 0);
    t.push(b"\x1b[3;3H");
    t.cursor(2, 2);
    t.push(b"\x1b[?6h");
    t.push(b"\x1b[H");
    t.cursor(4, 0);
    t.push(b"\x1b[3;3H");
    t.cursor(6, 2);
    // DECRQM on DECOM
    t.push(b"\x1b[?6h");
    t.push(b"\x1b[?6$p");
    t.expect_output(b"\x1b[?6;1$y");
    t.push(b"\x1b[?6l");
    t.push(b"\x1b[?6$p");
    t.expect_output(b"\x1b[?6;2$y");
    // Origin mode with DECSLRM
    t.push(b"\x1b[?6h");
    t.push(b"\x1b[?69h");
    t.push(b"\x1b[20;60s");
    t.push(b"\x1b[H");
    t.cursor(4, 19);
    t.push(b"\x1b[?69l");
    // Origin mode bounds cursor to scrolling region
    t.push(b"\x1b[H");
    t.push(b"\x1b[10A");
    t.cursor(4, 0);
    t.push(b"\x1b[20B");
    t.cursor(14, 0);
    // Origin mode without scroll region
    t.push(b"\x1b[?6l");
    t.push(b"\x1b[r\x1b[?6h");
    t.cursor(0, 0);
}

#[test]
fn t16state_resize() {
    let mut t = Term::new();
    t.want_state("g");
    // Placement
    t.reset(true, false);
    t.push(b"AB\x1b[79GCDE");
    t.expect(b"putglyph 41 1 0,0\nputglyph 42 1 0,1\nputglyph 43 1 0,78\nputglyph 44 1 0,79\nputglyph 45 1 1,0");
    // Resize
    t.reset(true, false);
    t.resize(27, 85);
    t.push(b"AB\x1b[79GCDE");
    t.expect(b"putglyph 41 1 0,0\nputglyph 42 1 0,1\nputglyph 43 1 0,78\nputglyph 44 1 0,79\nputglyph 45 1 0,80");
    t.cursor(0, 81);
    // Resize without reset
    t.resize(28, 90);
    t.cursor(0, 81);
    t.push(b"FGHI");
    t.expect(b"putglyph 46 1 0,81\nputglyph 47 1 0,82\nputglyph 48 1 0,83\nputglyph 49 1 0,84");
    t.cursor(0, 85);
    // Resize shrink moves cursor
    t.resize(25, 80);
    t.cursor(0, 79);
    // Resize grow doesn't cancel phantom
    t.reset(true, false);
    t.push(b"\x1b[79GAB");
    t.expect(b"putglyph 41 1 0,78\nputglyph 42 1 0,79");
    t.cursor(0, 79);
    t.resize(30, 100);
    t.cursor(0, 80);
    t.push(b"C");
    t.expect(b"putglyph 43 1 0,80");
    t.cursor(0, 81);
}

#[test]
fn t17state_mouse() {
    let mut t = Term::new();
    t.want_state("p");
    // DECRQM on with mouse off
    t.push(b"\x1b[?1000$p");
    t.expect_output(b"\x1b[?1000;2$y");
    t.push(b"\x1b[?1002$p");
    t.expect_output(b"\x1b[?1002;2$y");
    t.push(b"\x1b[?1003$p");
    t.expect_output(b"\x1b[?1003;2$y");
    // Mouse in simple button report mode
    t.reset(true, false);
    t.expect(b"settermprop 1 true\nsettermprop 2 true\nsettermprop 7 1");
    t.push(b"\x1b[?1000h");
    t.expect(b"settermprop 8 1");
    // Press 1
    t.mousemove(0, 0, "");
    t.mousebtn('d', 1, "");
    t.expect_output(b"\x1b[M !!");
    // Release 1
    t.mousebtn('u', 1, "");
    t.expect_output(b"\x1b[M#!!");
    // Ctrl-Press 1
    t.mousebtn('d', 1, "C");
    t.expect_output(b"\x1b[M0!!");
    t.mousebtn('u', 1, "C");
    t.expect_output(b"\x1b[M3!!");
    // Button 2
    t.mousebtn('d', 2, "");
    t.expect_output(b"\x1b[M!!!");
    t.mousebtn('u', 2, "");
    t.expect_output(b"\x1b[M#!!");
    // Position
    t.mousemove(10, 20, "");
    t.mousebtn('d', 1, "");
    t.expect_output(b"\x1b[M 5+");
    t.mousebtn('u', 1, "");
    t.expect_output(b"\x1b[M#5+");
    t.mousemove(10, 21, "");
    // no output
    // Wheel events
    t.mousebtn('d', 4, "");
    t.expect_output(b"\x1b[M`6+");
    t.mousebtn('d', 4, "");
    t.expect_output(b"\x1b[M`6+");
    t.mousebtn('d', 5, "");
    t.expect_output(b"\x1b[Ma6+");
    t.mousebtn('d', 6, "");
    t.expect_output(b"\x1b[Mb6+");
    t.mousebtn('d', 7, "");
    t.expect_output(b"\x1b[Mc6+");
    // DECRQM on mouse button mode
    t.push(b"\x1b[?1000$p");
    t.expect_output(b"\x1b[?1000;1$y");
    t.push(b"\x1b[?1002$p");
    t.expect_output(b"\x1b[?1002;2$y");
    t.push(b"\x1b[?1003$p");
    t.expect_output(b"\x1b[?1003;2$y");
    // Drag events
    t.reset(true, false);
    t.expect(b"settermprop 1 true\nsettermprop 2 true\nsettermprop 7 1");
    t.push(b"\x1b[?1002h");
    t.expect(b"settermprop 8 2");
    t.mousemove(5, 5, "");
    t.mousebtn('d', 1, "");
    t.expect_output(b"\x1b[M &&");
    t.mousemove(5, 6, "");
    t.expect_output(b"\x1b[M@'&");
    t.mousemove(6, 6, "");
    t.expect_output(b"\x1b[M@''");
    t.mousemove(6, 6, "");
    // no output
    t.mousebtn('u', 1, "");
    t.expect_output(b"\x1b[M#''");
    t.mousemove(6, 7, "");
    // no output
    // DECRQM on mouse drag mode
    t.push(b"\x1b[?1000$p");
    t.expect_output(b"\x1b[?1000;2$y");
    t.push(b"\x1b[?1002$p");
    t.expect_output(b"\x1b[?1002;1$y");
    t.push(b"\x1b[?1003$p");
    t.expect_output(b"\x1b[?1003;2$y");
    // Non-drag motion events
    t.push(b"\x1b[?1003h");
    t.expect(b"settermprop 8 3");
    t.mousemove(6, 8, "");
    t.expect_output(b"\x1b[MC)'");
    // DECRQM on mouse motion mode
    t.push(b"\x1b[?1000$p");
    t.expect_output(b"\x1b[?1000;2$y");
    t.push(b"\x1b[?1002$p");
    t.expect_output(b"\x1b[?1002;2$y");
    t.push(b"\x1b[?1003$p");
    t.expect_output(b"\x1b[?1003;1$y");
    // Bounds checking
    t.mousemove(300, 300, "");
    t.expect_output(b"\x1b[MC\xff\xff");
    t.mousebtn('d', 1, "");
    t.expect_output(b"\x1b[M \xff\xff");
    t.mousebtn('u', 1, "");
    t.expect_output(b"\x1b[M#\xff\xff");
    // DECRQM on standard encoding mode
    t.push(b"\x1b[?1005$p");
    t.expect_output(b"\x1b[?1005;2$y");
    t.push(b"\x1b[?1006$p");
    t.expect_output(b"\x1b[?1006;2$y");
    t.push(b"\x1b[?1015$p");
    t.expect_output(b"\x1b[?1015;2$y");
    // UTF-8 extended encoding mode
    // 300 + 32 + 1 = 333 = U+014d = \xc5\x8d
    t.push(b"\x1b[?1005h");
    t.mousebtn('d', 1, "");
    t.expect_output(b"\x1b[M \xc5\x8d\xc5\x8d");
    t.mousebtn('u', 1, "");
    t.expect_output(b"\x1b[M#\xc5\x8d\xc5\x8d");
    // DECRQM on UTF-8 extended encoding mode
    t.push(b"\x1b[?1005$p");
    t.expect_output(b"\x1b[?1005;1$y");
    t.push(b"\x1b[?1006$p");
    t.expect_output(b"\x1b[?1006;2$y");
    t.push(b"\x1b[?1015$p");
    t.expect_output(b"\x1b[?1015;2$y");
    // SGR extended encoding mode
    t.push(b"\x1b[?1006h");
    t.mousebtn('d', 1, "");
    t.expect_output(b"\x1b[<0;301;301M");
    t.mousebtn('u', 1, "");
    t.expect_output(b"\x1b[<0;301;301m");
    // Button 8 on SGR extended encoding mode
    t.mousebtn('d', 8, "");
    t.expect_output(b"\x1b[<128;301;301M");
    t.mousebtn('u', 8, "");
    t.expect_output(b"\x1b[<128;301;301m");
    // Button 9 on SGR extended encoding mode
    t.mousebtn('d', 9, "");
    t.expect_output(b"\x1b[<129;301;301M");
    t.mousebtn('u', 9, "");
    t.expect_output(b"\x1b[<129;301;301m");
    // DECRQM on SGR extended encoding mode
    t.push(b"\x1b[?1005$p");
    t.expect_output(b"\x1b[?1005;2$y");
    t.push(b"\x1b[?1006$p");
    t.expect_output(b"\x1b[?1006;1$y");
    t.push(b"\x1b[?1015$p");
    t.expect_output(b"\x1b[?1015;2$y");
    // rxvt extended encoding mode
    t.push(b"\x1b[?1015h");
    t.mousebtn('d', 1, "");
    t.expect_output(b"\x1b[0;301;301M");
    t.mousebtn('u', 1, "");
    t.expect_output(b"\x1b[3;301;301M");
    // Button 8 on rxvt extended encoding mode
    t.mousebtn('d', 8, "");
    t.expect_output(b"\x1b[128;301;301M");
    t.mousebtn('u', 8, "");
    t.expect_output(b"\x1b[3;301;301M");
    // Button 9 on rxvt extended encoding mode
    t.mousebtn('d', 9, "");
    t.expect_output(b"\x1b[129;301;301M");
    t.mousebtn('u', 9, "");
    t.expect_output(b"\x1b[3;301;301M");
    // DECRQM on rxvt extended encoding mode
    t.push(b"\x1b[?1005$p");
    t.expect_output(b"\x1b[?1005;2$y");
    t.push(b"\x1b[?1006$p");
    t.expect_output(b"\x1b[?1006;2$y");
    t.push(b"\x1b[?1015$p");
    t.expect_output(b"\x1b[?1015;1$y");
    // Mouse disabled reports nothing
    t.reset(true, false);
    t.expect(b"settermprop 1 true\nsettermprop 2 true\nsettermprop 7 1");
    t.mousemove(0, 0, "");
    t.mousebtn('d', 1, "");
    t.mousebtn('u', 1, "");
    // DECSM can set multiple modes at once
    t.push(b"\x1b[?1002;1006h");
    t.expect(b"settermprop 8 2");
    t.mousebtn('d', 1, "");
    t.expect_output(b"\x1b[<0;1;1M");
}

#[test]
fn t18state_termprops() {
    let mut t = Term::new();
    t.want_state("p");
    t.reset(true, false);
    t.expect(b"settermprop 1 true\nsettermprop 2 true\nsettermprop 7 1");
    // Cursor visibility
    t.push(b"\x1b[?25h");
    t.expect(b"settermprop 1 true");
    t.push(b"\x1b[?25$p");
    t.expect_output(b"\x1b[?25;1$y");
    t.push(b"\x1b[?25l");
    t.expect(b"settermprop 1 false");
    t.push(b"\x1b[?25$p");
    t.expect_output(b"\x1b[?25;2$y");
    // Cursor blink
    t.push(b"\x1b[?12h");
    t.expect(b"settermprop 2 true");
    t.push(b"\x1b[?12$p");
    t.expect_output(b"\x1b[?12;1$y");
    t.push(b"\x1b[?12l");
    t.expect(b"settermprop 2 false");
    t.push(b"\x1b[?12$p");
    t.expect_output(b"\x1b[?12;2$y");
    // Cursor shape
    t.push(b"\x1b[3 q");
    t.expect(b"settermprop 2 true\nsettermprop 7 2");
    // Title
    t.push(b"\x1b]2;Here is my title\x07");
    t.expect(b"settermprop 4 [\"Here is my title\"]");
    // Title split write
    t.push(b"\x1b]2;Here is");
    t.expect(b"settermprop 4 [\"Here is\"");
    t.push(b" another title\x07");
    t.expect(b"settermprop 4 \" another title\"]");
}
