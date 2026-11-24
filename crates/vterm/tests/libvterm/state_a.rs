//! Translated from libvterm's suite (`t/*.test`), by way of neovim's
//! `test/unit/vterm_spec.lua`.

use crate::harness::Term;

#[test]
fn t10state_putglyph() {
    let mut t = Term::new();
    t.want_state("g");
    // Low
    t.reset(true, false);
    t.push(b"ABC");
    t.expect(b"putglyph 41 1 0,0\nputglyph 42 1 0,1\nputglyph 43 1 0,2");
    // UTF-8 1 char
    // U+00C1 = 0xC3 0x81  name: LATIN CAPITAL LETTER A WITH ACUTE
    // U+00E9 = 0xC3 0xA9  name: LATIN SMALL LETTER E WITH ACUTE
    t.reset(true, false);
    t.push(b"\xc3\x81\xc3\xa9");
    t.expect(b"putglyph c1 1 0,0\nputglyph e9 1 0,1");
    // UTF-8 split writes
    t.reset(true, false);
    t.push(b"\xc3");
    t.push(b"\x81");
    t.expect(b"putglyph c1 1 0,0");
    // UTF-8 wide char
    // U+FF10 = EF BC 90  name: FULLWIDTH DIGIT ZERO
    t.reset(true, false);
    t.push(b"\xef\xbc\x90 ");
    t.expect(b"putglyph ff10 2 0,0\nputglyph 20 1 0,2");
    // UTF-8 emoji wide char
    // U+1F600 = F0 9F 98 80  name: GRINNING FACE
    t.reset(true, false);
    t.push(b"\xf0\x9f\x98\x80 ");
    t.expect(b"putglyph 1f600 2 0,0\nputglyph 20 1 0,2");
    // UTF-8 combining chars
    // U+0301 = CC 81  name: COMBINING ACUTE
    t.reset(true, false);
    t.push(b"e\xcc\x81Z");
    t.expect(b"putglyph 65,301 1 0,0\nputglyph 5a 1 0,1");
    // Combining across buffers
    t.reset(true, false);
    t.push(b"e");
    t.expect(b"putglyph 65 1 0,0");
    t.push(b"\xcc\x81Z");
    t.expect(b"putglyph 65,301 1 0,0\nputglyph 5a 1 0,1");
    // Spare combining chars get truncated
    t.reset(true, false);
    t.push(&[&b"e"[..], &b"\xcc\x81".repeat(20)[..]].concat());
    t.expect(b"putglyph 65,301,301,301,301,301,301,301,301,301,301,301,301,301,301 1 0,0");
    // and nothing more
    // Combining across buffers multiple times
    t.reset(true, false);
    t.push(b"e");
    t.expect(b"putglyph 65 1 0,0");
    t.push(b"\xcc\x81");
    t.expect(b"putglyph 65,301 1 0,0");
    t.push(b"\xcc\x82");
    t.expect(b"putglyph 65,301,302 1 0,0");
    // Combining across buffers at right edge
    t.reset(true, false);
    t.push(b"\x1b[5;80H");
    t.push(b"e");
    t.expect(b"putglyph 65 1 4,79");
    t.push(b"\xcc\x81");
    t.expect(b"putglyph 65,301 1 4,79");
    t.push(b"\xcc\x82Z");
    t.expect(b"putglyph 65,301,302 1 4,79\nputglyph 5a 1 5,0");
    // Combining regional indicators
    t.reset(true, false);
    t.push(b"\x1b[5;77H");
    t.push(b"\xf0\x9f\x87\xa6");
    t.expect(b"putglyph 1f1e6 2 4,76");
    t.push(b"\xf0\x9f\x87\xa9");
    t.expect(b"putglyph 1f1e6,1f1e9 2 4,76");
    t.push(b"\xf0\x9f\x87\xb1");
    t.expect(b"putglyph 1f1f1 2 4,78");
    t.push(b"\xf0\x9f\x87\xae");
    t.expect(b"putglyph 1f1f1,1f1ee 2 4,78");
    t.push(b"\xf0\x9f\x87\xb2");
    t.expect(b"putglyph 1f1f2 2 5,0");
    t.push(b"\xf0\x9f\x87\xa8");
    t.expect(b"putglyph 1f1f2,1f1e8 2 5,0");
    // emoji with ZWJ and variant selectors, as one chunk
    t.reset(true, false);
    t.push(b"\xf0\x9f\x8f\xb3\xef\xb8\x8f\xe2\x80\x8d\xf0\x9f\x8c\x88\xf0\x9f\x8f\xb3\xef\xb8\x8f\xe2\x80\x8d\xe2\x9a\xa7\xef\xb8\x8f\xf0\x9f\x8f\xb4\xe2\x80\x8d\xe2\x98\xa0\xef\xb8\x8f");
    t.expect(b"putglyph 1f3f3,fe0f,200d,1f308 2 0,0\nputglyph 1f3f3,fe0f,200d,26a7,fe0f 2 0,2\nputglyph 1f3f4,200d,2620,fe0f 2 0,4");
    // emoji, one code point at a time
    t.reset(true, false);
    t.push(b"\xf0\x9f\x8f\xb3");
    t.expect(b"putglyph 1f3f3 2 0,0");
    t.push(b"\xef\xb8\x8f");
    t.expect(b"putglyph 1f3f3,fe0f 2 0,0");
    t.push(b"\xe2\x80\x8d");
    t.expect(b"putglyph 1f3f3,fe0f,200d 2 0,0");
    t.push(b"\xf0\x9f\x8c\x88");
    t.expect(b"putglyph 1f3f3,fe0f,200d,1f308 2 0,0");
    // modifier can change width
    t.push(b"\xe2\x9d\xa4");
    t.expect(b"putglyph 2764 1 0,2");
    t.push(b"\xef\xb8\x8f");
    t.expect(b"putglyph 2764,fe0f 2 0,2");
    // also works batched
    t.push(b"\xe2\x9d\xa4\xef\xb8\x8f");
    t.expect(b"putglyph 2764,fe0f 2 0,4");
    // DECSCA protected
    t.reset(true, false);
    t.push(b"A\x1b[1\"qB\x1b[2\"qC");
    t.expect(b"putglyph 41 1 0,0\nputglyph 42 1 0,1 prot\nputglyph 43 1 0,2");
}

#[test]
fn t11state_movecursor() {
    let mut t = Term::new();
    t.want_state("");
    // Implicit
    t.push(b"ABC");
    t.cursor(0, 3);
    // Backspace
    t.push(b"\x08");
    t.cursor(0, 2);
    // Horizontal Tab
    t.push(b"\t");
    t.cursor(0, 8);
    // Carriage Return
    t.push(b"\r");
    t.cursor(0, 0);
    // Linefeed
    t.push(b"\n");
    t.cursor(1, 0);
    // Backspace bounded by lefthand edge
    t.push(b"\x1b[4;2H");
    t.cursor(3, 1);
    t.push(b"\x08");
    t.cursor(3, 0);
    t.push(b"\x08");
    t.cursor(3, 0);
    // Backspace cancels phantom
    t.push(b"\x1b[4;80H");
    t.cursor(3, 79);
    t.push(b"X");
    t.cursor(3, 79);
    t.push(b"\x08");
    t.cursor(3, 78);
    // HT bounded by righthand edge
    t.push(b"\x1b[1;78H");
    t.cursor(0, 77);
    t.push(b"\t");
    t.cursor(0, 79);
    t.push(b"\t");
    t.cursor(0, 79);
    t.reset(true, false);
    // Index
    t.push(b"ABC\x1bD");
    t.cursor(1, 3);
    // Reverse Index
    t.push(b"\x1bM");
    t.cursor(0, 3);
    // Newline
    t.push(b"\x1bE");
    t.cursor(1, 0);
    t.reset(true, false);
    // Cursor Forward
    t.push(b"\x1b[B");
    t.cursor(1, 0);
    t.push(b"\x1b[3B");
    t.cursor(4, 0);
    t.push(b"\x1b[0B");
    t.cursor(5, 0);
    // Cursor Down
    t.push(b"\x1b[C");
    t.cursor(5, 1);
    t.push(b"\x1b[3C");
    t.cursor(5, 4);
    t.push(b"\x1b[0C");
    t.cursor(5, 5);
    // Cursor Up
    t.push(b"\x1b[A");
    t.cursor(4, 5);
    t.push(b"\x1b[3A");
    t.cursor(1, 5);
    t.push(b"\x1b[0A");
    t.cursor(0, 5);
    // Cursor Backward
    t.push(b"\x1b[D");
    t.cursor(0, 4);
    t.push(b"\x1b[3D");
    t.cursor(0, 1);
    t.push(b"\x1b[0D");
    t.cursor(0, 0);
    // Cursor Next Line
    t.push(b"   ");
    t.cursor(0, 3);
    t.push(b"\x1b[E");
    t.cursor(1, 0);
    t.push(b"   ");
    t.cursor(1, 3);
    t.push(b"\x1b[2E");
    t.cursor(3, 0);
    t.push(b"\x1b[0E");
    t.cursor(4, 0);
    // Cursor Previous Line
    t.push(b"   ");
    t.cursor(4, 3);
    t.push(b"\x1b[F");
    t.cursor(3, 0);
    t.push(b"   ");
    t.cursor(3, 3);
    t.push(b"\x1b[2F");
    t.cursor(1, 0);
    t.push(b"\x1b[0F");
    t.cursor(0, 0);
    // Cursor Horizontal Absolute
    t.push(b"\n");
    t.cursor(1, 0);
    t.push(b"\x1b[20G");
    t.cursor(1, 19);
    t.push(b"\x1b[G");
    t.cursor(1, 0);
    // Cursor Position
    t.push(b"\x1b[10;5H");
    t.cursor(9, 4);
    t.push(b"\x1b[8H");
    t.cursor(7, 0);
    t.push(b"\x1b[H");
    t.cursor(0, 0);
    // Cursor Position cancels phantom
    t.push(b"\x1b[10;78H");
    t.cursor(9, 77);
    t.push(b"ABC");
    t.cursor(9, 79);
    t.push(b"\x1b[10;80H");
    t.push(b"C");
    t.cursor(9, 79);
    t.push(b"X");
    t.cursor(10, 1);
    t.reset(true, false);
    // Bounds Checking
    t.push(b"\x1b[A");
    t.cursor(0, 0);
    t.push(b"\x1b[D");
    t.cursor(0, 0);
    t.push(b"\x1b[25;80H");
    t.cursor(24, 79);
    t.push(b"\x1b[B");
    t.cursor(24, 79);
    t.push(b"\x1b[C");
    t.cursor(24, 79);
    t.push(b"\x1b[E");
    t.cursor(24, 0);
    t.push(b"\x1b[H");
    t.cursor(0, 0);
    t.push(b"\x1b[F");
    t.cursor(0, 0);
    t.push(b"\x1b[999G");
    t.cursor(0, 79);
    t.push(b"\x1b[99;99H");
    t.cursor(24, 79);
    t.reset(true, false);
    // Horizontal Position Absolute
    t.push(b"\x1b[5`");
    t.cursor(0, 4);
    // Horizontal Position Relative
    t.push(b"\x1b[3a");
    t.cursor(0, 7);
    // Horizontal Position Backward
    t.push(b"\x1b[3j");
    t.cursor(0, 4);
    // Horizontal and Vertical Position
    t.push(b"\x1b[3;3f");
    t.cursor(2, 2);
    // Vertical Position Absolute
    t.push(b"\x1b[5d");
    t.cursor(4, 2);
    // Vertical Position Relative
    t.push(b"\x1b[2e");
    t.cursor(6, 2);
    // Vertical Position Backward
    t.push(b"\x1b[2k");
    t.cursor(4, 2);
    t.reset(true, false);
    // Horizontal Tab
    t.push(b"\t");
    t.cursor(0, 8);
    t.push(b"   ");
    t.cursor(0, 11);
    t.push(b"\t");
    t.cursor(0, 16);
    t.push(b"       ");
    t.cursor(0, 23);
    t.push(b"\t");
    t.cursor(0, 24);
    t.push(b"        ");
    t.cursor(0, 32);
    t.push(b"\t");
    t.cursor(0, 40);
    // Cursor Horizontal Tab
    t.push(b"\x1b[I");
    t.cursor(0, 48);
    t.push(b"\x1b[2I");
    t.cursor(0, 64);
    // Cursor Backward Tab
    t.push(b"\x1b[Z");
    t.cursor(0, 56);
    t.push(b"\x1b[2Z");
    t.cursor(0, 40);
}

#[test]
fn t12state_scroll() {
    let mut t = Term::new();
    t.want_state("s");
    // Linefeed
    t.push(&b"\n".repeat(24));
    t.cursor(24, 0);
    t.push(b"\n");
    t.expect(b"scrollrect 0..25,0..80 => +1,+0");
    t.cursor(24, 0);
    t.reset(true, false);
    // Index
    t.push(b"\x1b[25H");
    t.push(b"\x1bD");
    t.expect(b"scrollrect 0..25,0..80 => +1,+0");
    t.reset(true, false);
    // Reverse Index
    t.push(b"\x1bM");
    t.expect(b"scrollrect 0..25,0..80 => -1,+0");
    t.reset(true, false);
    // Linefeed in DECSTBM
    t.push(b"\x1b[1;10r");
    t.cursor(0, 0);
    t.push(&b"\n".repeat(9));
    t.cursor(9, 0);
    t.push(b"\n");
    t.expect(b"scrollrect 0..10,0..80 => +1,+0");
    t.cursor(9, 0);
    // Linefeed outside DECSTBM
    t.push(b"\x1b[20H");
    t.cursor(19, 0);
    t.push(b"\n");
    t.cursor(20, 0);
    // Index in DECSTBM
    t.push(b"\x1b[9;10r");
    t.push(b"\x1b[10H");
    t.push(b"\x1bM");
    t.cursor(8, 0);
    t.push(b"\x1bM");
    t.expect(b"scrollrect 8..10,0..80 => -1,+0");
    // Reverse Index in DECSTBM
    t.push(b"\x1b[25H");
    t.cursor(24, 0);
    t.push(b"\n");
    // no scrollrect
    t.cursor(24, 0);
    // Linefeed in DECSTBM+DECSLRM
    t.push(b"\x1b[?69h");
    t.push(b"\x1b[3;10r\x1b[10;40s");
    t.push(b"\x1b[10;10H\n");
    t.expect(b"scrollrect 2..10,9..40 => +1,+0");
    // IND/RI in DECSTBM+DECSLRM
    t.push(b"\x1bD");
    t.expect(b"scrollrect 2..10,9..40 => +1,+0");
    t.push(b"\x1b[3;10H\x1bM");
    t.expect(b"scrollrect 2..10,9..40 => -1,+0");
    // DECRQSS on DECSTBM
    t.push(b"\x1bP$qr\x1b\\");
    t.expect_output(b"\x1bP1$r3;10r\x1b\\");
    // DECRQSS on DECSLRM
    t.push(b"\x1bP$qs\x1b\\");
    t.expect_output(b"\x1bP1$r10;40s\x1b\\");
    // Setting invalid DECSLRM with !DECVSSM is still rejected
    t.push(b"\x1b[?69l\x1b[;0s\x1b[?69h");
    t.reset(true, false);
    // Scroll Down
    t.push(b"\x1b[S");
    t.expect(b"scrollrect 0..25,0..80 => +1,+0");
    t.cursor(0, 0);
    t.push(b"\x1b[2S");
    t.expect(b"scrollrect 0..25,0..80 => +2,+0");
    t.cursor(0, 0);
    t.push(b"\x1b[100S");
    t.expect(b"scrollrect 0..25,0..80 => +25,+0");
    // Scroll Up
    t.push(b"\x1b[T");
    t.expect(b"scrollrect 0..25,0..80 => -1,+0");
    t.cursor(0, 0);
    t.push(b"\x1b[2T");
    t.expect(b"scrollrect 0..25,0..80 => -2,+0");
    t.cursor(0, 0);
    t.push(b"\x1b[100T");
    t.expect(b"scrollrect 0..25,0..80 => -25,+0");
    // SD/SU in DECSTBM
    t.push(b"\x1b[5;20r");
    t.push(b"\x1b[S");
    t.expect(b"scrollrect 4..20,0..80 => +1,+0");
    t.push(b"\x1b[T");
    t.expect(b"scrollrect 4..20,0..80 => -1,+0");
    t.reset(true, false);
    // SD/SU in DECSTBM+DECSLRM
    t.push(b"\x1b[?69h");
    t.push(b"\x1b[3;10r\x1b[10;40s");
    t.cursor(0, 0);
    t.push(b"\x1b[3;10H");
    t.cursor(2, 9);
    t.push(b"\x1b[S");
    t.expect(b"scrollrect 2..10,9..40 => +1,+0");
    t.push(b"\x1b[?69l");
    t.push(b"\x1b[S");
    t.expect(b"scrollrect 2..10,0..80 => +1,+0");
    // Invalid boundaries
    t.reset(true, false);
    t.push(b"\x1b[100;105r\x1bD");
    t.push(b"\x1b[5;2r\x1bD");
    t.reset(true, false);
    t.want_state("em");
    // Scroll Down move+erase emulation
    t.push(b"\x1b[S");
    t.expect(b"moverect 1..25,0..80 -> 0..24,0..80\nerase 24..25,0..80");
    t.cursor(0, 0);
    t.push(b"\x1b[2S");
    t.expect(b"moverect 2..25,0..80 -> 0..23,0..80\nerase 23..25,0..80");
    t.cursor(0, 0);
    // Scroll Up move+erase emulation
    t.push(b"\x1b[T");
    t.expect(b"moverect 0..24,0..80 -> 1..25,0..80\nerase 0..1,0..80");
    t.cursor(0, 0);
    t.push(b"\x1b[2T");
    t.expect(b"moverect 0..23,0..80 -> 2..25,0..80\nerase 0..2,0..80");
    t.cursor(0, 0);
    // DECSTBM resets cursor position
    t.push(b"\x1b[5;5H");
    t.cursor(4, 4);
    t.push(b"\x1b[r");
    t.cursor(0, 0);
}

#[test]
fn t13state_edit() {
    let mut t = Term::new();
    t.want_state("bes");
    // ICH
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"ACD");
    t.push(b"\x1b[2D");
    t.cursor(0, 1);
    t.push(b"\x1b[@");
    t.expect(b"scrollrect 0..1,1..80 => +0,-1");
    t.cursor(0, 1);
    t.push(b"B");
    t.cursor(0, 2);
    t.push(b"\x1b[3@");
    t.expect(b"scrollrect 0..1,2..80 => +0,-3");
    // ICH with DECSLRM
    t.push(b"\x1b[?69h");
    t.push(b"\x1b[;50s");
    t.push(b"\x1b[20G\x1b[@");
    t.expect(b"scrollrect 0..1,19..50 => +0,-1");
    // ICH outside DECSLRM
    t.push(b"\x1b[70G\x1b[@");
    // nothing happens
    // DCH
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"ABBC");
    t.push(b"\x1b[3D");
    t.cursor(0, 1);
    t.push(b"\x1b[P");
    t.expect(b"scrollrect 0..1,1..80 => +0,+1");
    t.cursor(0, 1);
    t.push(b"\x1b[3P");
    t.expect(b"scrollrect 0..1,1..80 => +0,+3");
    t.cursor(0, 1);
    // DCH with DECSLRM
    t.push(b"\x1b[?69h");
    t.push(b"\x1b[;50s");
    t.push(b"\x1b[20G\x1b[P");
    t.expect(b"scrollrect 0..1,19..50 => +0,+1");
    // DCH outside DECSLRM
    t.push(b"\x1b[70G\x1b[P");
    // nothing happens
    // ECH
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"ABC");
    t.push(b"\x1b[2D");
    t.cursor(0, 1);
    t.push(b"\x1b[X");
    t.expect(b"erase 0..1,1..2");
    t.cursor(0, 1);
    t.push(b"\x1b[3X");
    t.expect(b"erase 0..1,1..4");
    t.cursor(0, 1);
    // ECH more columns than there are should be bounded
    t.push(b"\x1b[100X");
    t.expect(b"erase 0..1,1..80");
    // IL
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"A\r\nC");
    t.cursor(1, 1);
    t.push(b"\x1b[L");
    t.expect(b"scrollrect 1..25,0..80 => -1,+0");
    // TODO(libvterm): ECMA-48 says we should move to line home, but neither xterm nor xfce4-terminal do this
    t.cursor(1, 1);
    t.push(b"\rB");
    t.cursor(1, 1);
    t.push(b"\x1b[3L");
    t.expect(b"scrollrect 1..25,0..80 => -3,+0");
    // IL with DECSTBM
    t.push(b"\x1b[5;15r");
    t.push(b"\x1b[5H\x1b[L");
    t.expect(b"scrollrect 4..15,0..80 => -1,+0");
    // IL outside DECSTBM
    t.push(b"\x1b[20H\x1b[L");
    // nothing happens
    // IL with DECSTBM+DECSLRM
    t.push(b"\x1b[?69h");
    t.push(b"\x1b[10;50s");
    t.push(b"\x1b[5;10H\x1b[L");
    t.expect(b"scrollrect 4..15,9..50 => -1,+0");
    // DL
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"A\r\nB\r\nB\r\nC");
    t.cursor(3, 1);
    t.push(b"\x1b[2H");
    t.cursor(1, 0);
    t.push(b"\x1b[M");
    t.expect(b"scrollrect 1..25,0..80 => +1,+0");
    t.cursor(1, 0);
    t.push(b"\x1b[3M");
    t.expect(b"scrollrect 1..25,0..80 => +3,+0");
    t.cursor(1, 0);
    // DL with DECSTBM
    t.push(b"\x1b[5;15r");
    t.push(b"\x1b[5H\x1b[M");
    t.expect(b"scrollrect 4..15,0..80 => +1,+0");
    // DL outside DECSTBM
    t.push(b"\x1b[20H\x1b[M");
    // nothing happens
    // DL with DECSTBM+DECSLRM
    t.push(b"\x1b[?69h");
    t.push(b"\x1b[10;50s");
    t.push(b"\x1b[5;10H\x1b[M");
    t.expect(b"scrollrect 4..15,9..50 => +1,+0");
    // DECIC
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.push(b"\x1b[20G\x1b[5'}");
    t.expect(b"scrollrect 0..25,19..80 => +0,-5");
    // DECIC with DECSTBM+DECSLRM
    t.push(b"\x1b[?69h");
    t.push(b"\x1b[4;20r\x1b[20;60s");
    t.push(b"\x1b[4;20H\x1b[3'}");
    t.expect(b"scrollrect 3..20,19..60 => +0,-3");
    // DECIC outside DECSLRM
    t.push(b"\x1b[70G\x1b['}");
    // nothing happens
    // DECDC
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.push(b"\x1b[20G\x1b[5'~");
    t.expect(b"scrollrect 0..25,19..80 => +0,+5");
    // DECDC with DECSTBM+DECSLRM
    t.push(b"\x1b[?69h");
    t.push(b"\x1b[4;20r\x1b[20;60s");
    t.push(b"\x1b[4;20H\x1b[3'~");
    t.expect(b"scrollrect 3..20,19..60 => +0,+3");
    // DECDC outside DECSLRM
    t.push(b"\x1b[70G\x1b['~");
    // nothing happens
    // EL 0
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"ABCDE");
    t.push(b"\x1b[3D");
    t.cursor(0, 2);
    t.push(b"\x1b[0K");
    t.expect(b"erase 0..1,2..80");
    t.cursor(0, 2);
    // EL 1
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"ABCDE");
    t.push(b"\x1b[3D");
    t.cursor(0, 2);
    t.push(b"\x1b[1K");
    t.expect(b"erase 0..1,0..3");
    t.cursor(0, 2);
    // EL 2
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"ABCDE");
    t.push(b"\x1b[3D");
    t.cursor(0, 2);
    t.push(b"\x1b[2K");
    t.expect(b"erase 0..1,0..80");
    t.cursor(0, 2);
    // SEL
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"\x1b[11G");
    t.cursor(0, 10);
    t.push(b"\x1b[?0K");
    t.expect(b"erase 0..1,10..80 selective");
    t.cursor(0, 10);
    t.push(b"\x1b[?1K");
    t.expect(b"erase 0..1,0..11 selective");
    t.cursor(0, 10);
    t.push(b"\x1b[?2K");
    t.expect(b"erase 0..1,0..80 selective");
    t.cursor(0, 10);
    // ED 0
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"\x1b[2;2H");
    t.cursor(1, 1);
    t.push(b"\x1b[0J");
    t.expect(b"erase 1..2,1..80\nerase 2..25,0..80");
    t.cursor(1, 1);
    // ED 1
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"\x1b[2;2H");
    t.cursor(1, 1);
    t.push(b"\x1b[1J");
    t.expect(b"erase 0..1,0..80\nerase 1..2,0..2");
    t.cursor(1, 1);
    // ED 2
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"\x1b[2;2H");
    t.cursor(1, 1);
    t.push(b"\x1b[2J");
    t.expect(b"erase 0..25,0..80");
    t.cursor(1, 1);
    // ED 3
    t.push(b"\x1b[3J");
    t.expect(b"sb_clear");
    // SED
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.push(b"\x1b[5;5H");
    t.cursor(4, 4);
    t.push(b"\x1b[?0J");
    t.expect(b"erase 4..5,4..80 selective\nerase 5..25,0..80 selective");
    t.cursor(4, 4);
    t.push(b"\x1b[?1J");
    t.expect(b"erase 0..4,0..80 selective\nerase 4..5,0..5 selective");
    t.cursor(4, 4);
    t.push(b"\x1b[?2J");
    t.expect(b"erase 0..25,0..80 selective");
    t.cursor(4, 4);
    // DECRQSS on DECSCA
    t.push(b"\x1b[2\"q");
    t.push(b"\x1bP$q\"q\x1b\\");
    t.expect_output(b"\x1bP1$r2\"q\x1b\\");
    t.want_state("bem");
    t.expect(b"erase 0..25,0..80");
    // TODO(dundargoc): strange, this should not be needed according to the original code
    // ICH move+erase emuation
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"ACD");
    t.push(b"\x1b[2D");
    t.cursor(0, 1);
    t.push(b"\x1b[@");
    t.expect(b"moverect 0..1,1..79 -> 0..1,2..80\nerase 0..1,1..2");
    t.cursor(0, 1);
    t.push(b"B");
    t.cursor(0, 2);
    t.push(b"\x1b[3@");
    t.expect(b"moverect 0..1,2..77 -> 0..1,5..80\nerase 0..1,2..5");
    // DCH move+erase emulation
    t.reset(true, false);
    t.expect(b"erase 0..25,0..80");
    t.cursor(0, 0);
    t.push(b"ABBC");
    t.push(b"\x1b[3D");
    t.cursor(0, 1);
    t.push(b"\x1b[P");
    t.expect(b"moverect 0..1,2..80 -> 0..1,1..79\nerase 0..1,79..80");
    t.cursor(0, 1);
    t.push(b"\x1b[3P");
    t.expect(b"moverect 0..1,4..80 -> 0..1,1..77\nerase 0..1,77..80");
    t.cursor(0, 1);
}
