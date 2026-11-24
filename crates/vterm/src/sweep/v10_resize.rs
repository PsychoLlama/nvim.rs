//! v10: resizing. Growing and shrinking with and without reflow, long
//! wrapped content (which is what reflow actually rewrites), scrollback
//! pushed on scroll and popped on growth, the alternate screen enabled and
//! not, and hard and soft resets from a dirtied terminal.

#![forbid(unsafe_code)]

use super::Rows;
use super::term::{CSI, Setup, Term, cat};

const SIZES: [(i32, i32); 10] = [
    (6, 20),
    (3, 20),
    (12, 20),
    (6, 10),
    (6, 40),
    (1, 1),
    (2, 3),
    (6, 21),
    (7, 19),
    (24, 80),
];

pub(super) fn run(rows: &mut Rows) {
    for (reflow, name) in [(false, "noreflow"), (true, "reflow")] {
        for (height, width) in SIZES {
            let mut term = Term::new(Setup::screen().size(6, 20).reflow(reflow));
            term.write("row1\r\nrow2\r\nrow3\r\nrow4\r\nrow5\r\nrow6");
            term.forget();
            term.set_size(height, width);
            let label = format!("v10/resize/{name}/{height}x{width}");
            let kept = format!("sb={}", term.scrollback_len());
            rows.screen(label, &term, &kept);
        }
    }
    // Long wrapped content is what reflow actually rewrites.
    for (reflow, name) in [(false, "off"), (true, "on")] {
        for width in [5, 10, 15, 19, 21, 40] {
            let mut term = Term::new(Setup::screen().size(6, 20).reflow(reflow));
            term.write("abcdefghij".repeat(6));
            term.forget();
            term.set_size(6, width);
            let label = format!("v10/reflow/{name}/c{width}");
            let kept = format!("sb={}", term.scrollback_len());
            rows.screen(label, &term, &kept);
        }
    }
    // Scrollback: push on scroll, pop on grow.
    for lines in [1, 2, 6, 7, 13, 30] {
        let mut term = Term::new(Setup::screen().size(6, 20));
        term.write("L\r\n".repeat(lines));
        let pushed = term.scrollback_len();
        term.forget();
        term.set_size(12, 20);
        let kept = format!("pushed={pushed} left={}", term.scrollback_len());
        rows.screen(format!("v10/sb/grow/{lines}"), &term, &kept);
    }
    for lines in [1, 6, 13] {
        let mut term = Term::new(Setup::screen().size(6, 20));
        term.write("L\r\n".repeat(lines));
        term.forget();
        term.set_size(3, 20);
        let kept = format!("left={}", term.scrollback_len());
        rows.screen(format!("v10/sb/shrink/{lines}"), &term, &kept);
    }
    // The altscreen has no scrollback, and swapping must not lose the
    // primary.
    for seq in [
        "?47h", "?47l", "?1047h", "?1047l", "?1048h", "?1048l", "?1049h", "?1049l",
    ] {
        for (enabled, name) in [(false, "dis"), (true, "en")] {
            let mut term = Term::new(Setup::screen().altscreen(enabled));
            term.write("PRIMARY\r\nSECOND");
            term.forget();
            term.write(cat![CSI, seq, "ALT"]);
            let label = format!("v10/alt/{}/{name}", seq.replace('?', "q"));
            rows.screen(label, &term, "");
        }
    }
    // Reset, hard and soft, from a dirtied terminal.
    for hard in [false, true] {
        let mut term = Term::new(Setup::screen().altscreen(true));
        term.write(cat![
            CSI, "1;31m", "DIRTY", CSI, "2;5r", CSI, "?6h", CSI, "?1049h"
        ]);
        term.forget();
        term.vt.screen_reset(hard);
        let label = format!("v10/reset/screen{}", u8::from(hard));
        rows.screen(label, &term, "");
    }
    for hard in [false, true] {
        let mut term = Term::new(Setup::state());
        term.write(cat![CSI, "1;31m", "DIRTY", CSI, "2;5r", CSI, "?6h"]);
        term.forget();
        term.vt.state_reset(hard);
        let label = format!("v10/reset/state{}", u8::from(hard));
        rows.state(label, &term, "");
    }
}
