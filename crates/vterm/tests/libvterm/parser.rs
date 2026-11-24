//! Translated from libvterm's suite (`t/*.test`), by way of neovim's
//! `test/unit/vterm_spec.lua`.

use crate::harness::Term;

#[test]
fn t02parser() {
    let mut t = Term::new();
    t.set_utf8(false);
    t.want_parser();
    // Basic text
    t.push(b"hello");
    t.expect(b"text 68,65,6c,6c,6f");
    // C0
    t.push(b"\x03");
    t.expect(b"control 03");
    t.push(b"\x1f");
    t.expect(b"control 1f");
    // C1 8bit
    t.push(b"\x83");
    t.expect(b"control 83");
    t.push(b"\x99");
    t.expect(b"control 99");
    // C1 7bit
    t.push(b"\x1bC");
    t.expect(b"control 83");
    t.push(b"\x1bY");
    t.expect(b"control 99");
    // High bytes
    t.push(b"\xa0\xcc\xfe");
    t.expect(b"text a0,cc,fe");
    // Mixed
    t.push(b"1\n2");
    t.expect(b"text 31\ncontrol 0a\ntext 32");
    // Escape
    t.push(b"\x1b=");
    t.expect(b"escape =");
    // Escape 2-byte
    t.push(b"\x1b(X");
    t.expect(b"escape (X");
    // Split write Escape
    t.push(b"\x1b(");
    t.push(b"Y");
    t.expect(b"escape (Y");
    // Escape cancels Escape, starts another
    t.push(b"\x1b(\x1b)Z");
    t.expect(b"escape )Z");
    // CAN cancels Escape, returns to normal mode
    t.push(b"\x1b(\x18AB");
    t.expect(b"text 41,42");
    // C0 in Escape interrupts and continues
    t.push(b"\x1b(\nX");
    t.expect(b"control 0a\nescape (X");
    // CSI 0 args
    t.push(b"\x1b[a");
    t.expect(b"csi 61 *");
    // CSI 1 arg
    t.push(b"\x1b[9b");
    t.expect(b"csi 62 9");
    // CSI 2 args
    t.push(b"\x1b[3;4c");
    t.expect(b"csi 63 3,4");
    // CSI 1 arg 1 sub
    t.push(b"\x1b[1:2c");
    t.expect(b"csi 63 1+,2");
    // CSI many digits
    t.push(b"\x1b[678d");
    t.expect(b"csi 64 678");
    // CSI leading zero
    t.push(b"\x1b[007e");
    t.expect(b"csi 65 7");
    // CSI qmark
    t.push(b"\x1b[?2;7f");
    t.expect(b"csi 66 L=3f 2,7");
    // CSI greater
    t.push(b"\x1b[>c");
    t.expect(b"csi 63 L=3e *");
    // CSI SP
    t.push(b"\x1b[12 q");
    t.expect(b"csi 71 12 I=20");
    // Mixed CSI
    t.push(b"A\x1b[8mB");
    t.expect(b"text 41\ncsi 6d 8\ntext 42");
    // Split write
    t.push(b"\x1b");
    t.push(b"[a");
    t.expect(b"csi 61 *");
    t.push(b"foo\x1b[");
    t.expect(b"text 66,6f,6f");
    t.push(b"4b");
    t.expect(b"csi 62 4");
    t.push(b"\x1b[12;");
    t.push(b"3c");
    t.expect(b"csi 63 12,3");
    // Escape cancels CSI, starts Escape
    t.push(b"\x1b[123\x1b9");
    t.expect(b"escape 9");
    // CAN cancels CSI, returns to normal mode
    t.push(b"\x1b[12\x18AB");
    t.expect(b"text 41,42");
    // C0 in Escape interrupts and continues
    t.push(b"\x1b(\nX");
    t.expect(b"control 0a\nescape (X");
    // OSC BEL
    t.push(b"\x1b]1;Hello\x07");
    t.expect(b"osc [1;Hello]");
    // OSC ST (7bit)
    t.push(b"\x1b]1;Hello\x1b\\");
    t.expect(b"osc [1;Hello]");
    // OSC ST (8bit)
    t.push(b"\x9d1;Hello\x9c");
    t.expect(b"osc [1;Hello]");
    // OSC in parts
    t.push(b"\x1b]52;abc");
    t.expect(b"osc [52;abc");
    t.push(b"def");
    t.expect(b"osc def");
    t.push(b"ghi\x1b\\");
    t.expect(b"osc ghi]");
    // OSC BEL without semicolon
    t.push(b"\x1b]1234\x07");
    t.expect(b"osc [1234;]");
    // OSC ST without semicolon
    t.push(b"\x1b]1234\x1b\\");
    t.expect(b"osc [1234;]");
    // Escape cancels OSC, starts Escape
    t.push(b"\x1b]Something\x1b9");
    t.expect(b"escape 9");
    // CAN cancels OSC, returns to normal mode
    t.push(b"\x1b]12\x18AB");
    t.expect(b"text 41,42");
    // C0 in OSC interrupts and continues
    t.push(b"\x1b]2;\nBye\x07");
    t.expect(b"osc [2;\ncontrol 0a\nosc Bye]");
    // DCS BEL
    t.push(b"\x1bPHello\x07");
    t.expect(b"dcs [Hello]");
    // DCS ST (7bit)
    t.push(b"\x1bPHello\x1b\\");
    t.expect(b"dcs [Hello]");
    // DCS ST (8bit)
    t.push(b"\x90Hello\x9c");
    t.expect(b"dcs [Hello]");
    // Split write of 7bit ST
    t.push(b"\x1bPABC\x1b");
    t.expect(b"dcs [ABC");
    t.push(b"\\");
    t.expect(b"dcs ]");
    // Escape cancels DCS, starts Escape
    t.push(b"\x1bPSomething\x1b9");
    t.expect(b"escape 9");
    // CAN cancels DCS, returns to normal mode
    t.push(b"\x1bP12\x18AB");
    t.expect(b"text 41,42");
    // C0 in OSC interrupts and continues
    t.push(b"\x1bPBy\ne\x07");
    t.expect(b"dcs [By\ncontrol 0a\ndcs e]");
    // APC BEL
    t.push(b"\x1b_Hello\x07");
    t.expect(b"apc [Hello]");
    // APC ST (7bit)
    t.push(b"\x1b_Hello\x1b\\");
    t.expect(b"apc [Hello]");
    // APC ST (8bit)
    t.push(b"\x9fHello\x9c");
    t.expect(b"apc [Hello]");
    // PM BEL
    t.push(b"\x1b^Hello\x07");
    t.expect(b"pm [Hello]");
    // PM ST (7bit)
    t.push(b"\x1b^Hello\x1b\\");
    t.expect(b"pm [Hello]");
    // PM ST (8bit)
    t.push(b"\x9eHello\x9c");
    t.expect(b"pm [Hello]");
    // SOS BEL
    t.push(b"\x1bXHello\x07");
    t.expect(b"sos [Hello]");
    // SOS ST (7bit)
    t.push(b"\x1bXHello\x1b\\");
    t.expect(b"sos [Hello]");
    // SOS ST (8bit)
    t.push(b"\x98Hello\x9c");
    t.expect(b"sos [Hello]");
    t.push(b"\x1bXABC\x01DEF\x1b\\");
    t.expect(b"sos [ABC\x01DEF]");
    t.push(b"\x1bXABC\x99DEF\x1b\\");
    t.expect(b"sos [ABC\x99DEF]");
    // NUL ignored
    t.push(b"\x00");
    // NUL ignored within CSI
    t.push(b"\x1b[12\x003m");
    t.expect(b"csi 6d 123");
    // DEL ignored
    t.push(b"\x7f");
    // DEL ignored within CSI
    t.push(b"\x1b[12\x7f3m");
    t.expect(b"csi 6d 123");
    // DEL inside text"
    t.push(b"AB\x7fC");
    t.expect(b"text 41,42\ntext 43");
}
