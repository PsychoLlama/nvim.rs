//! How small a frame can get.
//!
//! Each expectation is derived from v0.12.4's `src/nvim/window.c`, not from this
//! crate: `frame_minheight()` and `frame_minwidth()`.

use winlayout::Axis::{Height, Width};
use winlayout::{Favored, FrameIx, Layout, Limits, Settings, Tree, Window};

fn tree(wanted: i32, minimum: i32) -> Tree {
    let limits = Limits { wanted, minimum };
    Tree::new(Settings {
        width: limits,
        height: limits,
        ..Settings::default()
    })
}

/// A window with a window bar, a separator below, a status line and a
/// separator on the right.
fn window(winbar: i32, below: i32, status: i32, right: i32) -> Window {
    Window {
        winbar,
        separator_below: below,
        status,
        separator_right: right,
        ..Window::default()
    }
}

fn add(tree: &mut Tree, parent: FrameIx, window: Window) -> FrameIx {
    tree.add_window(Some(parent), 0, 0, window)
}

#[test]
fn a_window_costs_the_minimum_and_what_is_around_it() {
    let mut tree = tree(20, 3);
    let top = tree.add_window(None, 0, 0, window(1, 1, 1, 1));
    assert_eq!(tree.min_size(Height, top, Favored::Current), 6);
    assert_eq!(tree.min_size(Width, top, Favored::Current), 4);
}

#[test]
fn the_next_current_window_costs_what_is_wanted() {
    let mut tree = tree(20, 1);
    let top = tree.add_branch(None, Layout::Column, 0, 0);
    let one = add(&mut tree, top, window(0, 0, 1, 0));
    let two = add(&mut tree, top, window(0, 0, 1, 0));
    assert_eq!(tree.min_size(Height, one, Favored::Next(one)), 21);
    assert_eq!(tree.min_size(Height, one, Favored::Next(two)), 2);
    assert_eq!(tree.min_size(Height, top, Favored::Next(two)), 23);
}

#[test]
fn only_the_current_window_keeps_one_cell_when_the_minimum_is_zero() {
    let mut tree = tree(20, 0);
    let top = tree.add_branch(None, Layout::Row, 0, 0);
    let one = add(&mut tree, top, Window::default());
    let two = add(&mut tree, top, Window::default());
    tree.set_current(Some(one));
    for axis in [Width, Height] {
        assert_eq!(tree.min_size(axis, one, Favored::Current), 1);
        assert_eq!(tree.min_size(axis, two, Favored::Current), 0);
        assert_eq!(tree.min_size(axis, one, Favored::Nobody), 0);
        assert_eq!(tree.min_size(axis, one, Favored::Next(two)), 0);
    }
}

#[test]
fn frames_that_share_add_up_and_others_have_the_largest() {
    let mut tree = tree(20, 1);
    let top = tree.add_branch(None, Layout::Row, 0, 0);
    add(&mut tree, top, window(0, 0, 1, 1));
    add(&mut tree, top, window(1, 1, 1, 0));
    assert_eq!(tree.min_size(Width, top, Favored::Current), 3);
    assert_eq!(tree.min_size(Height, top, Favored::Current), 4);
}

#[test]
fn a_frame_without_frames_costs_nothing() {
    let mut tree = tree(20, 1);
    let top = tree.add_branch(None, Layout::Column, 0, 0);
    assert_eq!(tree.min_size(Height, top, Favored::Current), 0);
    assert_eq!(tree.min_size(Width, top, Favored::Current), 0);
}

#[test]
fn sums_stop_at_the_largest_number() {
    let mut tree = tree(i32::MAX, i32::MAX);
    let top = tree.add_branch(None, Layout::Column, 0, 0);
    let one = add(&mut tree, top, window(1, 1, 1, 1));
    add(&mut tree, top, window(1, 1, 1, 1));
    assert_eq!(tree.min_size(Height, one, Favored::Next(one)), i32::MAX);
    assert_eq!(tree.min_size(Height, top, Favored::Current), i32::MAX);
}

#[test]
fn a_row_is_fixed_in_height_by_one_window_and_in_width_by_all() {
    let mut tree = tree(20, 1);
    let top = tree.add_branch(None, Layout::Row, 0, 0);
    let fixed = Window {
        fixed_width: true,
        fixed_height: true,
        ..Window::default()
    };
    add(&mut tree, top, fixed.clone());
    assert!(tree.is_fixed(Width, top) && tree.is_fixed(Height, top));
    add(&mut tree, top, Window::default());
    assert!(!tree.is_fixed(Width, top) && tree.is_fixed(Height, top));
}
