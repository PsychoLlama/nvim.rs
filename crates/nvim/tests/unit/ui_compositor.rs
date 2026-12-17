//! The stack of grids: which one is at a place of the screen, as floats are
//! opened, moved, hidden, restacked and closed. `screenstring()` reads the
//! topmost grid, so no UI is needed.
//! The window below them is blank: the fixture draws no text into it.

#![cfg(not(miri))]

use crate::support::{Probe, Sandbox};

/// Open a float full of `fill`, 4 columns wide and 2 rows high, and name its
/// window `g:{fill}`.
fn float(fx: &Probe, fill: char, (row, col): (u32, u32), zindex: u32) {
    fx.run(&format!(
        "let g:buf = nvim_create_buf(v:false, v:true) \
         | call nvim_buf_set_lines(g:buf, 0, -1, v:false, ['{0}{0}{0}{0}', '{0}{0}{0}{0}']) \
         | let g:{fill} = nvim_open_win(g:buf, v:false, #{{relative: 'editor', \
         row: {row}, col: {col}, width: 4, height: 2, zindex: {zindex}, style: 'minimal'}})",
        fill
    ));
}

/// The screen's second row from column 1 to 8.
const ROW: &str = "join(map(range(1, 8), 'screenstring(2, v:val)'), '')";

#[test]
fn the_topmost_grid_is_at_a_place_of_the_screen() {
    let sandbox = Sandbox::globals();
    let fx = Probe::new(sandbox.editor());
    fx.home();
    let shows = |change: &str, want: &str| {
        fx.run(change);
        // A float is put in its place at the end of a redraw.
        fx.run("redraw");
        fx.run("redraw");
        fx.check(ROW, &format!("'{want}'"));
    };
    shows("let g:none = 0", "        ");
    float(&fx, 'a', (1, 1), 50);
    shows("let g:none = 0", " aaaa   ");
    float(&fx, 'b', (1, 3), 60);
    shows("let g:none = 0", " aabbbb ");
    // Equals are put on top of each other in turn, and lower ones below.
    float(&fx, 'c', (0, 0), 50);
    shows("let g:none = 0", "cccbbbb ");

    shows("call nvim_win_set_config(g:a, #{zindex: 70})", "caaaabb ");
    let moved = "call nvim_win_set_config(g:b, #{relative: 'editor', row: 1, col: 4})";
    shows(moved, "caaaabbb");
    shows("call nvim_win_set_config(g:a, #{hide: v:true})", "ccccbbbb");
    shows("call nvim_win_close(g:c, v:true)", "    bbbb");
    shows(
        "call nvim_win_set_config(g:a, #{hide: v:false})",
        " aaaabbb",
    );
    shows("call nvim_win_close(g:b, v:true)", " aaaa   ");
    shows("call nvim_win_close(g:a, v:true)", "        ");
    fx.home();
}
