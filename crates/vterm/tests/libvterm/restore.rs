//! Port-authored cases beside the translated suite.

use crate::harness::Term;

/// DECRC clamps the saved cursor to the terminal as it is *now*
/// (vim-patch 9.2.1393): after a shrink it lands on the last row and
/// column, and after a shrink and a grow back it is where DECSC left it.
#[test]
fn decrc_clamps_to_the_current_size() {
    let mut t = Term::new();
    t.want_state("");
    t.push(b"\x1b[20;70H\x1b7");
    t.cursor(19, 69);
    t.resize(10, 40);
    t.push(b"\x1b8");
    t.cursor(9, 39);

    t.push(b"\x1b[1;1H");
    t.resize(25, 80);
    t.push(b"\x1b8");
    t.cursor(19, 69);
}
