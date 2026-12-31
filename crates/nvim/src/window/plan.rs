//! The layout tree as [`winlayout`] sees it, and back.
//!
//! A [`Plan`] is a copy of the frames with what matters of their windows and of
//! the options. A change is worked out on the copy, and [`Plan::apply`] then
//! does it to the windows. Resizing a window can run user code (a
//! `'statuscolumn'`, a terminal, `'cmdheight'`'s autocommands), so by then the
//! frames have their new sizes, and what is gone is passed over.
//!
//! Original: `src/nvim/window.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use winlayout::{
    Axis, Cmdline, FrameIx, Layout, Limits, NoRoom, Screen, Settings, Step, Tree, Window,
};

use super::*;
use crate::drawscreen::state::CMDLINE_ROW;
use crate::option::defs::{OptVal, OptionSetFlags};
use crate::option::set_option_value;
use crate::option::vars::{p_ch, p_ls, p_wh, p_wiw, p_wmh, p_wmw};
use crate::options::OPT_CMDHEIGHT;
use crate::types::OptInt;
use crate::ui::state::{COLUMNS, ROWS};
use crate::winlayer::{FrameId, FrameRef, TabId, TabPage, Win, WinId, tabs};

/// A change to the layout in the making.
#[derive(Debug)]
pub(crate) struct Plan {
    /// Where the change is worked out.
    pub(crate) tree: Tree,
    /// The frames in it, in the order of [`FrameIx::index`].
    frames: Vec<(FrameIx, FrameId, Option<WinId>)>,
    /// The tab page the tree is of, when it is not the current one.
    other_tab: Option<TabId>,
}

impl Plan {
    /// A plan for the whole tree that `frame` is in.
    pub(crate) fn around(frame: FrameRef) -> Self {
        Self::of(frame.ancestors().last().unwrap_or(frame))
    }

    /// A plan for `top` and what is in it.
    pub(crate) fn of(top: FrameRef) -> Self {
        let other_tab = tabs().find(|tab| !tab.is_current() && tab.topframe() == top);
        let mut plan = Plan {
            tree: Tree::new(settings(other_tab.map(|tab| (tab, top)))),
            frames: Vec::new(),
            other_tab: other_tab.map(TabPage::id),
        };
        plan.copy(None, top);
        if let Some(current) = Win::current_or_none() {
            plan.tree.set_current(plan.window(current));
        }
        plan
    }

    fn copy(&mut self, parent: Option<FrameIx>, frame: FrameRef) {
        let (width, height) = (frame.fr_width(), frame.fr_height());
        let win = frame.win();
        let ix = if let Some(win) = win {
            self.tree.add_window(parent, width, height, window(win))
        } else {
            let layout = if c_int::from(frame.fr_layout()) == FR_ROW {
                Layout::Row
            } else {
                Layout::Column
            };
            self.tree.add_branch(parent, layout, width, height)
        };
        self.frames.push((ix, frame.id(), win.map(Win::id)));
        for child in frame.children() {
            self.copy(Some(ix), child);
        }
    }

    /// Where `frame` is in [`Plan::tree`].
    pub(crate) fn ix(&self, frame: FrameRef) -> FrameIx {
        let found = self.frames.iter().find(|(_, at, _)| *at == frame.id());
        found.expect("the frame is in the tree under its top").0
    }

    /// Where `win` is in [`Plan::tree`]. `None` for a float, or a window in
    /// another tab page.
    pub(crate) fn window(&self, win: Win) -> Option<FrameIx> {
        let found = self.frames.iter().find(|(.., at)| *at == Some(win.id()));
        found.map(|(ix, ..)| *ix)
    }

    /// Give the frames and windows their new sizes.
    ///
    /// The command line changes on what is there by then, so what comes before
    /// it is done first, and what comes after it later.
    pub(crate) fn apply(&self) {
        let is_cmdline = |step: &(FrameIx, Step)| matches!(step.1, Step::Cmdline(..));
        for steps in self.tree.steps().split_inclusive(is_cmdline) {
            self.size_frames(steps);
            self.size_windows(steps);
        }
    }

    fn size_frames(&self, steps: &[(FrameIx, Step)]) {
        for &(ix, step) in steps {
            if let Step::Frame(axis, size) = step
                && let Some(frame) = self.frames[ix.index()].1.get()
            {
                match axis {
                    Axis::Width => frame.set_fr_width(size),
                    Axis::Height => frame.set_fr_height(size),
                }
            }
        }
    }

    fn size_windows(&self, steps: &[(FrameIx, Step)]) {
        for &(ix, step) in steps {
            if let Step::Cmdline(line, fits) = step {
                match self.other_tab {
                    None => set_cmdline(line, fits),
                    Some(tab) => set_cmdline_of(tab, line, fits),
                }
                continue;
            }
            let Some(win) = self.frames[ix.index()].2.and_then(WinId::get) else {
                continue;
            };
            match step {
                Step::Row(row) => win.set_w_winrow(row),
                Step::Column(column) => win.set_w_wincol(column),
                Step::Height(height) => win_new_height(win, height),
                Step::Width(width) => win_new_width(win, width),
                Step::NoSeparatorBelow => win.set_w_hsep_height(0),
                Step::NoSeparatorRight => win.set_w_vsep_width(0),
                Step::Frame(..) | Step::Cmdline(..) => {}
            }
        }
    }
}

/// The command line gets the rows it was lent, or gives back what it borrowed.
/// The frames fit that already.
fn set_cmdline(line: Cmdline, fits: Result<(), NoRoom>) {
    if fits.is_err() {
        err(WinError::NoRoom);
    }
    TabPage::current().set_tp_ch_used(OptInt::from(line.height));
    if OptInt::from(line.height) == p_ch() {
        command_height();
    } else {
        let height = OptVal::Number(OptInt::from(line.height));
        let _ = set_option_value(OPT_CMDHEIGHT, height, OptionSetFlags::NONE);
    }
    MIN_SET_CH.set(OptInt::from(line.minimum));
}

/// [`set_cmdline`] for a tab page that is not the current one: its command
/// line gets its height when the tab page is entered.
fn set_cmdline_of(tab: TabId, line: Cmdline, fits: Result<(), NoRoom>) {
    if fits.is_err() {
        err(WinError::NoRoom);
    }
    if let Some(tab) = tab.get() {
        tab.set_tp_ch_used(OptInt::from(line.height));
    }
}

fn window(win: Win) -> Window {
    Window {
        width: win.w_width(),
        height: win.w_height(),
        row: win.w_winrow(),
        column: win.w_wincol(),
        winbar: win.w_winbar_height(),
        separator_below: win.w_hsep_height(),
        status: win.w_status_height(),
        separator_right: win.w_vsep_width(),
        fixed_width: win.wo_wfw() != 0,
        fixed_height: win.wo_wfh() != 0,
    }
}

/// The options and the screen, as they are now. `other` is the tab page the
/// tree is of, and its top frame, when it is not the current one.
fn settings(other: Option<(TabPage, FrameRef)>) -> Settings {
    // Some of these take any number.
    let int = |n: OptInt| c_int::try_from(n).unwrap_or(c_int::MAX);
    let cmdline = if let Some((tab, top)) = other {
        let height = int(tab.tp_ch_used());
        let rows_around = tabline_height() + global_stl_height();
        Cmdline {
            height,
            // The height may have been set since the frames were made to fit.
            fitted: ROWS.get() - rows_around - top.fr_height(),
            minimum: height.min(int(MIN_SET_CH.get())),
            row: ROWS.get() - height,
            resizes_windows: true,
        }
    } else {
        Cmdline {
            height: int(p_ch()),
            fitted: int(TabPage::current().tp_ch_used()),
            minimum: int(MIN_SET_CH.get()),
            row: CMDLINE_ROW.get(),
            resizes_windows: COMMAND_FRAME_HEIGHT.get(),
        }
    };
    Settings {
        width: Limits {
            wanted: int(p_wiw()),
            minimum: int(p_wmw()),
        },
        height: Limits {
            wanted: int(p_wh()),
            minimum: int(p_wmh()),
        },
        screen: Screen {
            rows: ROWS.get(),
            columns: COLUMNS.get(),
            tabline: tabline_height(),
            global_status: global_stl_height(),
            global_winbar: global_winbar_rows() != 0,
            no_last_status: p_ls() == 0,
        },
        cmdline,
    }
}
