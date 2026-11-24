//! Translated from libvterm's suite (`t/*.test`), by way of neovim's
//! `test/unit/vterm_spec.lua`.

use crate::harness::Term;

#[test]
fn t30state_pen() {
    let mut t = Term::new();
    t.want_state("");
    // Reset
    t.push(b"\x1b[m");
    t.pen("bold", 0);
    t.pen("underline", 0);
    t.pen("italic", 0);
    t.pen("blink", 0);
    t.pen("reverse", 0);
    t.pen("font", 0);
    // TODO(dundargoc): fix
    // ?pen foreground = rgb(240,240,240,is_default_fg)
    // ?pen background = rgb(0,0,0,is_default_bg)
    // Bold
    t.push(b"\x1b[1m");
    t.pen("bold", 1);
    t.push(b"\x1b[22m");
    t.pen("bold", 0);
    t.push(b"\x1b[1m\x1b[m");
    t.pen("bold", 0);
    // Underline
    t.push(b"\x1b[4m");
    t.pen("underline", 1);
    t.push(b"\x1b[21m");
    t.pen("underline", 2);
    t.push(b"\x1b[24m");
    t.pen("underline", 0);
    t.push(b"\x1b[4m\x1b[4:0m");
    t.pen("underline", 0);
    t.push(b"\x1b[4:1m");
    t.pen("underline", 1);
    t.push(b"\x1b[4:2m");
    t.pen("underline", 2);
    t.push(b"\x1b[4:3m");
    t.pen("underline", 3);
    t.push(b"\x1b[4m\x1b[m");
    t.pen("underline", 0);
    // Italic
    t.push(b"\x1b[3m");
    t.pen("italic", 1);
    t.push(b"\x1b[23m");
    t.pen("italic", 0);
    t.push(b"\x1b[3m\x1b[m");
    t.pen("italic", 0);
    // Blink
    t.push(b"\x1b[5m");
    t.pen("blink", 1);
    t.push(b"\x1b[25m");
    t.pen("blink", 0);
    t.push(b"\x1b[5m\x1b[m");
    t.pen("blink", 0);
    // Reverse
    t.push(b"\x1b[7m");
    t.pen("reverse", 1);
    t.push(b"\x1b[27m");
    t.pen("reverse", 0);
    t.push(b"\x1b[7m\x1b[m");
    t.pen("reverse", 0);
    // Font Selection
    t.push(b"\x1b[11m");
    t.pen("font", 1);
    t.push(b"\x1b[19m");
    t.pen("font", 9);
    t.push(b"\x1b[10m");
    t.pen("font", 0);
    t.push(b"\x1b[11m\x1b[m");
    t.pen("font", 0);
    // Dim
    t.push(b"\x1b[2m");
    t.pen("dim", 1);
    t.push(b"\x1b[22m");
    t.pen("dim", 0);
    t.push(b"\x1b[2m\x1b[m");
    t.pen("dim", 0);
    // Bold and Dim interaction (SGR 22 turns off both)
    t.push(b"\x1b[1;2m");
    t.pen("bold", 1);
    t.pen("dim", 1);
    t.push(b"\x1b[22m");
    t.pen("bold", 0);
    t.pen("dim", 0);
    // Overline
    t.push(b"\x1b[53m");
    t.pen("overline", 1);
    t.push(b"\x1b[55m");
    t.pen("overline", 0);
    t.push(b"\x1b[53m\x1b[m");
    t.pen("overline", 0);
    // TODO(dundargoc): fix
    // Foreground
    // push "\x1b[31m"
    //   ?pen foreground = idx(1)
    // push "\x1b[32m"
    //   ?pen foreground = idx(2)
    // push "\x1b[34m"
    //   ?pen foreground = idx(4)
    // push "\x1b[91m"
    //   ?pen foreground = idx(9)
    // push "\x1b[38:2:10:20:30m"
    //   ?pen foreground = rgb(10,20,30)
    // push "\x1b[38:5:1m"
    //   ?pen foreground = idx(1)
    // push "\x1b[39m"
    //   ?pen foreground = rgb(240,240,240,is_default_fg)
    //
    // Background
    // push "\x1b[41m"
    //   ?pen background = idx(1)
    // push "\x1b[42m"
    //   ?pen background = idx(2)
    // push "\x1b[44m"
    //   ?pen background = idx(4)
    // push "\x1b[101m"
    //   ?pen background = idx(9)
    // push "\x1b[48:2:10:20:30m"
    //   ?pen background = rgb(10,20,30)
    // push "\x1b[48:5:1m"
    //   ?pen background = idx(1)
    // push "\x1b[49m"
    //   ?pen background = rgb(0,0,0,is_default_bg)
    //
    // Bold+ANSI colour == highbright
    // push "\x1b[m\x1b[1;37m"
    //   ?pen bold = on
    //   ?pen foreground = idx(15)
    // push "\x1b[m\x1b[37;1m"
    //   ?pen bold = on
    //   ?pen foreground = idx(15)
    //
    // Super/Subscript
    // push "\x1b[73m"
    //   ?pen small = on
    //   ?pen baseline = raise
    // push "\x1b[74m"
    //   ?pen small = on
    //   ?pen baseline = lower
    // push "\x1b[75m"
    //   ?pen small = off
    //   ?pen baseline = normal
    //
    // DECSTR resets pen attributes
    // push "\x1b[1;4m"
    //   ?pen bold = on
    //   ?pen underline = 1
    // push "\x1b[!p"
    //   ?pen bold = off
    //   ?pen underline = 0
}

#[test]
fn t31state_rep() {
    let mut t = Term::new();
    t.want_state("g");
    // REP no argument
    t.reset(true, false);
    t.push(b"a\x1b[b");
    t.expect(b"putglyph 61 1 0,0\nputglyph 61 1 0,1");
    // REP zero (zero should be interpreted as one)
    t.reset(true, false);
    t.push(b"a\x1b[0b");
    t.expect(b"putglyph 61 1 0,0\nputglyph 61 1 0,1");
    // REP lowercase a times two
    t.reset(true, false);
    t.push(b"a\x1b[2b");
    t.expect(b"putglyph 61 1 0,0\nputglyph 61 1 0,1\nputglyph 61 1 0,2");
    // REP with UTF-8 1 char
    // U+00E9 = C3 A9  name: LATIN SMALL LETTER E WITH ACUTE
    t.reset(true, false);
    t.push(b"\xc3\xa9\x1b[b");
    t.expect(b"putglyph e9 1 0,0\nputglyph e9 1 0,1");
    // REP with UTF-8 wide char
    // U+00E9 = C3 A9  name: LATIN SMALL LETTER E WITH ACUTE
    t.reset(true, false);
    t.push(b"\xef\xbc\x90\x1b[b");
    t.expect(b"putglyph ff10 2 0,0\nputglyph ff10 2 0,2");
    // REP with UTF-8 combining character
    t.reset(true, false);
    t.push(b"e\xcc\x81\x1b[b");
    t.expect(b"putglyph 65,301 1 0,0\nputglyph 65,301 1 0,1");
    // REP till end of line
    t.reset(true, false);
    t.push(b"a\x1b[1000bb");
    t.expect(b"putglyph 61 1 0,0\nputglyph 61 1 0,1\nputglyph 61 1 0,2\nputglyph 61 1 0,3\nputglyph 61 1 0,4\nputglyph 61 1 0,5\nputglyph 61 1 0,6\nputglyph 61 1 0,7\nputglyph 61 1 0,8\nputglyph 61 1 0,9\nputglyph 61 1 0,10\nputglyph 61 1 0,11\nputglyph 61 1 0,12\nputglyph 61 1 0,13\nputglyph 61 1 0,14\nputglyph 61 1 0,15\nputglyph 61 1 0,16\nputglyph 61 1 0,17\nputglyph 61 1 0,18\nputglyph 61 1 0,19\nputglyph 61 1 0,20\nputglyph 61 1 0,21\nputglyph 61 1 0,22\nputglyph 61 1 0,23\nputglyph 61 1 0,24\nputglyph 61 1 0,25\nputglyph 61 1 0,26\nputglyph 61 1 0,27\nputglyph 61 1 0,28\nputglyph 61 1 0,29\nputglyph 61 1 0,30\nputglyph 61 1 0,31\nputglyph 61 1 0,32\nputglyph 61 1 0,33\nputglyph 61 1 0,34\nputglyph 61 1 0,35\nputglyph 61 1 0,36\nputglyph 61 1 0,37\nputglyph 61 1 0,38\nputglyph 61 1 0,39\nputglyph 61 1 0,40\nputglyph 61 1 0,41\nputglyph 61 1 0,42\nputglyph 61 1 0,43\nputglyph 61 1 0,44\nputglyph 61 1 0,45\nputglyph 61 1 0,46\nputglyph 61 1 0,47\nputglyph 61 1 0,48\nputglyph 61 1 0,49\nputglyph 61 1 0,50\nputglyph 61 1 0,51\nputglyph 61 1 0,52\nputglyph 61 1 0,53\nputglyph 61 1 0,54\nputglyph 61 1 0,55\nputglyph 61 1 0,56\nputglyph 61 1 0,57\nputglyph 61 1 0,58\nputglyph 61 1 0,59\nputglyph 61 1 0,60\nputglyph 61 1 0,61\nputglyph 61 1 0,62\nputglyph 61 1 0,63\nputglyph 61 1 0,64\nputglyph 61 1 0,65\nputglyph 61 1 0,66\nputglyph 61 1 0,67\nputglyph 61 1 0,68\nputglyph 61 1 0,69\nputglyph 61 1 0,70\nputglyph 61 1 0,71\nputglyph 61 1 0,72\nputglyph 61 1 0,73\nputglyph 61 1 0,74\nputglyph 61 1 0,75\nputglyph 61 1 0,76\nputglyph 61 1 0,77\nputglyph 61 1 0,78\nputglyph 61 1 0,79\nputglyph 62 1 1,0");
}

#[test]
fn t32state_flow() {
    let mut t = Term::new();
    t.want_state("");
    // Many of these test cases inspired by
    // https://blueprints.launchpad.net/libvterm/+spec/reflow-cases
    // Spillover text marks continuation on second line
    t.reset(true, false);
    t.push(&b"A".repeat(100));
    t.push(b"\r\n");
    t.lineinfo(0, "");
    t.lineinfo(1, "cont");
    // CRLF in column 80 does not mark continuation
    t.reset(true, false);
    t.push(&b"B".repeat(80));
    t.push(b"\r\n");
    t.push(&b"B".repeat(20));
    t.push(b"\r\n");
    t.lineinfo(0, "");
    t.lineinfo(1, "");
    // EL cancels continuation of following line
    t.reset(true, false);
    t.push(&b"D".repeat(100));
    t.lineinfo(1, "cont");
    t.push(b"\x1bM\x1b[79G\x1b[K");
    t.lineinfo(1, "");
}

#[test]
fn t40state_selection() {
    let mut t = Term::new();
    t.want_state("");
    // Set clipboard; final chunk len 4
    t.push(b"\x1b]52;c;SGVsbG8s\x1b\\");
    t.expect(b"selection-set mask=0001 [Hello,]");
    // Set clipboard; final chunk len 3
    t.push(b"\x1b]52;c;SGVsbG8sIHc=\x1b\\");
    t.expect(b"selection-set mask=0001 [Hello, w]");
    // Set clipboard; final chunk len 2
    t.push(b"\x1b]52;c;SGVsbG8sIHdvcmxkCg==\x1b\\");
    t.expect(b"selection-set mask=0001 [Hello, world\n]");
    // Set clipboard; split between chunks
    t.push(b"\x1b]52;c;SGVs");
    t.expect(b"selection-set mask=0001 [Hel");
    t.push(b"bG8s\x1b\\");
    t.expect(b"selection-set mask=0001 lo,]");
    // Set clipboard; split within chunk
    t.push(b"\x1b]52;c;SGVsbG");
    t.expect(b"selection-set mask=0001 [Hel");
    t.push(b"8s\x1b\\");
    t.expect(b"selection-set mask=0001 lo,]");
    // Set clipboard; empty first chunk
    t.push(b"\x1b]52;c;");
    t.push(b"SGVsbG8s\x1b\\");
    t.expect(b"selection-set mask=0001 [Hello,]");
    // Set clipboard; empty final chunk
    t.push(b"\x1b]52;c;SGVsbG8s");
    t.expect(b"selection-set mask=0001 [Hello,");
    t.push(b"\x1b\\");
    t.expect(b"selection-set mask=0001 ]");
    // Set clipboard; longer than buffer
    t.push(
        &[
            &[&b"\x1b]52;c;"[..], &b"LS0t".repeat(10)[..]].concat()[..],
            &b"\x1b\\"[..],
        ]
        .concat(),
    );
    t.expect(b"selection-set mask=0001 [---------------\nselection-set mask=0001 ---------------]");
    // Clear clipboard
    t.push(b"\x1b]52;c;\x1b\\");
    t.expect(b"selection-set mask=0001 []");
    // Set invalid data clears and ignores
    t.push(b"\x1b]52;c;SGVs*SGVsbG8s\x1b\\");
    t.expect(b"selection-set mask=0001 []");
    // Query clipboard
    t.push(b"\x1b]52;c;?\x1b\\");
    t.expect(b"selection-query mask=0001");
    // TODO(dundargoc): fix
    // Send clipboard; final chunk len 4
    // SELECTION 1 ["Hello,"]
    //   output "\x1b]52;c;"
    //   output "SGVsbG8s"
    //   output "\x1b\\"
    //
    // Send clipboard; final chunk len 3
    // SELECTION 1 ["Hello, w"]
    //   output "\x1b]52;c;"
    //   output "SGVsbG8s"
    //   output "IHc=\x1b\\"
    //
    // Send clipboard; final chunk len 2
    // SELECTION 1 ["Hello, world\n"]
    //   output "\x1b]52;c;"
    //   output "SGVsbG8sIHdvcmxk"
    //   output "Cg==\x1b\\"
    //
    // Send clipboard; split between chunks
    // SELECTION 1 ["Hel"
    //   output "\x1b]52;c;"
    //   output "SGVs"
    // SELECTION 1  "lo,"]
    //   output "bG8s"
    //   output "\x1b\\"
    //
    // Send clipboard; split within chunk
    // SELECTION 1 ["Hello"
    //   output "\x1b]52;c;"
    //   output "SGVs"
    // SELECTION 1 ","]
    //   output "bG8s"
    //   output "\x1b\\"
}

#[test]
fn mouse_reporting_should_not_break_by_idempotent_decsm_1002() {
    // Regression test for https://bugs.launchpad.net/libvterm/+bug/1640917
    // Related: https://github.com/neovim/neovim/issues/5583
    let mut t = Term::new();
    t.want_state("");
    t.push(b"\x1b[?1002h");
    t.mousemove(0, 0, "");
    t.mousebtn('d', 1, "");
    t.expect_output(b"\x1b[M !!");
    t.mousemove(1, 0, "");
    t.expect_output(b"\x1b[M@!\"");
    t.push(b"\x1b[?1002h");
    t.mousemove(2, 0, "");
    t.expect_output(b"\x1b[M@!#");
}
