//! Translated from libvterm's suite (`t/*.test`), by way of neovim's
//! `test/unit/vterm_spec.lua`.

use crate::harness::Term;

#[test]
fn t90vttest_01_movement_3() {
    // Test of cursor-control characters inside ESC sequences
    let mut t = Term::new();
    t.want_state("");
    t.want_screen("");
    t.reset(true, true);
    t.push(b"A B C D E F G H I");
    t.push(b"\r\n");
    t.push(b"A\x1b[2\x08CB\x1b[2\x08CC\x1b[2\x08CD\x1b[2\x08CE\x1b[2\x08CF\x1b[2\x08CG\x1b[2\x08CH\x1b[2\x08CI");
    t.push(b"\r\n");
    t.push(
        b"A \x1b[\r2CB\x1b[\r4CC\x1b[\r6CD\x1b[\r8CE\x1b[\r10CF\x1b[\r12CG\x1b[\r14CH\x1b[\r16CI",
    );
    t.push(b"\r\n");
    t.push(b"A \x1b[1\x0bAB \x1b[1\x0bAC \x1b[1\x0bAD \x1b[1\x0bAE \x1b[1\x0bAF \x1b[1\x0bAG \x1b[1\x0bAH \x1b[1\x0bAI \x1b[1\x0bA");
    // Output
    for i in 0..=2 {
        t.screen_row(i, b"A B C D E F G H I");
    }
    t.screen_row(3, b"A B C D E F G H I ");
    t.cursor(3, 18);
}

#[test]
fn t90vttest_01_movement_4() {
    // Test of leading zeroes in ESC sequences
    let mut t = Term::new();
    t.want_screen("");
    t.reset(false, true);
    t.push(b"\x1b[00000000004;000000001HT");
    t.push(b"\x1b[00000000004;000000002Hh");
    t.push(b"\x1b[00000000004;000000003Hi");
    t.push(b"\x1b[00000000004;000000004Hs");
    t.push(b"\x1b[00000000004;000000005H ");
    t.push(b"\x1b[00000000004;000000006Hi");
    t.push(b"\x1b[00000000004;000000007Hs");
    t.push(b"\x1b[00000000004;000000008H ");
    t.push(b"\x1b[00000000004;000000009Ha");
    t.push(b"\x1b[00000000004;0000000010H ");
    t.push(b"\x1b[00000000004;0000000011Hc");
    t.push(b"\x1b[00000000004;0000000012Ho");
    t.push(b"\x1b[00000000004;0000000013Hr");
    t.push(b"\x1b[00000000004;0000000014Hr");
    t.push(b"\x1b[00000000004;0000000015He");
    t.push(b"\x1b[00000000004;0000000016Hc");
    t.push(b"\x1b[00000000004;0000000017Ht");
    t.push(b"\x1b[00000000004;0000000018H ");
    t.push(b"\x1b[00000000004;0000000019Hs");
    t.push(b"\x1b[00000000004;0000000020He");
    t.push(b"\x1b[00000000004;0000000021Hn");
    t.push(b"\x1b[00000000004;0000000022Ht");
    t.push(b"\x1b[00000000004;0000000023He");
    t.push(b"\x1b[00000000004;0000000024Hn");
    t.push(b"\x1b[00000000004;0000000025Hc");
    t.push(b"\x1b[00000000004;0000000026He");
    // Output
    t.screen_row(3, b"This is a correct sentence");
}

#[test]
fn t90vttest_02_screen_3() {
    // Origin mode
    let mut t = Term::new();
    t.want_screen("");
    t.reset(false, true);
    t.push(b"\x1b[?6h");
    t.push(b"\x1b[23;24r");
    t.push(b"\n");
    t.push(b"Bottom");
    t.push(b"\x1b[1;1H");
    t.push(b"Above");
    // Output
    t.screen_row(22, b"Above");
    t.screen_row(23, b"Bottom");
}

#[test]
fn t90vttest_02_screen_4() {
    // Origin mode (2)
    let mut t = Term::new();
    t.want_screen("");
    t.reset(false, true);
    t.push(b"\x1b[?6l");
    t.push(b"\x1b[23;24r");
    t.push(b"\x1b[24;1H");
    t.push(b"Bottom");
    t.push(b"\x1b[1;1H");
    t.push(b"Top");
    // Output
    t.screen_row(23, b"Bottom");
    t.screen_row(0, b"Top");
}
