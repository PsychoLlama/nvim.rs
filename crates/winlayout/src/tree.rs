//! The tree of frames, and what a change to it answers.

use crate::cmdline::NoRoom;

/// A direction in which there is room to share.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// Left to right: a row shares its width between its frames.
    Width,
    /// Top to bottom: a column shares its height.
    Height,
}

/// How the frames in a frame are laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Side by side.
    Row,
    /// One above the other.
    Column,
}

impl Layout {
    /// The axis along which the frames share the room. Along the other one they
    /// all have the size of the whole.
    pub(crate) fn shares(self) -> Axis {
        match self {
            Layout::Row => Axis::Width,
            Layout::Column => Axis::Height,
        }
    }
}

/// Names a frame of one [`Tree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FrameIx(pub(crate) usize);

impl FrameIx {
    /// The frames count from zero, in the order they were added.
    #[must_use]
    pub fn index(self) -> usize {
        self.0
    }
}

/// What the layout needs to know of a window.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Window {
    /// Columns, the separator not counted.
    pub width: i32,
    /// Rows, the window bar counted, the status line and separator not.
    pub height: i32,
    /// The first row on the screen.
    pub row: i32,
    /// The first column on the screen.
    pub column: i32,
    /// Rows of the window bar.
    pub winbar: i32,
    /// Rows of the separator below.
    pub separator_below: i32,
    /// Rows of the status line.
    pub status: i32,
    /// Columns of the separator on the right.
    pub separator_right: i32,
    /// 'winfixwidth'
    pub fixed_width: bool,
    /// 'winfixheight'
    pub fixed_height: bool,
}

impl Window {
    /// What the frame has besides the window, along `axis`.
    pub(crate) fn border(&self, axis: Axis) -> i32 {
        match axis {
            Axis::Width => self.separator_right,
            Axis::Height => self.separator_below + self.status,
        }
    }
}

/// The options that say how small and how large windows are to be along an axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// 'winwidth' or 'winheight': what the current window is to have.
    pub wanted: i32,
    /// 'winminwidth' or 'winminheight': what every window keeps.
    pub minimum: i32,
}

/// The screen around the tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Screen {
    /// 'lines'
    pub rows: i32,
    /// 'columns'
    pub columns: i32,
    /// Rows of the tab line.
    pub tabline: i32,
    /// Rows of the status line that all windows share, if there is one.
    pub global_status: i32,
    /// 'winbar' has a global value, so each window has one.
    pub global_winbar: bool,
    /// The bottom windows never have a status line: 'laststatus' is 0.
    pub no_last_status: bool,
}

/// The command line below the tree, which can lend it rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cmdline {
    /// 'cmdheight'
    pub height: i32,
    /// The height that the tree makes room for now. Differs from `height` when
    /// that was changed and [`Tree::fit_cmdline`] is still to come.
    pub fitted: i32,
    /// What it keeps when it lends rows.
    pub minimum: i32,
    /// Its first row.
    pub row: i32,
    /// Its height comes out of the windows'.
    pub resizes_windows: bool,
}

/// What bears on the sizes besides the tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// For the widths.
    pub width: Limits,
    /// For the heights.
    pub height: Limits,
    /// The screen.
    pub screen: Screen,
    /// The command line.
    pub cmdline: Cmdline,
}

/// One thing to do, to a frame, its window or the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The frame itself gets this size.
    Frame(Axis, i32),
    /// It starts on this row.
    Row(i32),
    /// It starts in this column.
    Column(i32),
    /// It gets this many rows. Never negative, and never what it has.
    Height(i32),
    /// It gets this many columns. Never negative, but may be what it has.
    Width(i32),
    /// It has no separator below any more.
    NoSeparatorBelow,
    /// It has no separator on the right any more.
    NoSeparatorRight,
    /// Not for a window: the command line is like this now, and the frames fit
    /// it. It may have had to do with less than it was to get.
    Cmdline(Cmdline, Result<(), NoRoom>),
}

#[derive(Debug)]
pub(crate) enum Content {
    Window(Window),
    Branch(Layout, Vec<FrameIx>),
}

#[derive(Debug)]
pub(crate) struct Frame {
    width: i32,
    height: i32,
    pub(crate) parent: Option<FrameIx>,
    pub(crate) content: Content,
}

/// The frames on a screen. The first one added is the top: it holds all others.
#[derive(Debug)]
pub struct Tree {
    pub(crate) frames: Vec<Frame>,
    pub(crate) settings: Settings,
    pub(crate) current: Option<FrameIx>,
    pub(crate) steps: Vec<(FrameIx, Step)>,
}

impl Tree {
    /// A tree without frames.
    #[must_use]
    pub fn new(settings: Settings) -> Self {
        Tree {
            frames: Vec::new(),
            settings,
            current: None,
            steps: Vec::new(),
        }
    }

    /// Add a row or column behind the other frames in `parent`. `None` is for
    /// the top.
    ///
    /// # Panics
    ///
    /// When `parent` holds a window, or is `None` for a second frame.
    pub fn add_branch(
        &mut self,
        parent: Option<FrameIx>,
        layout: Layout,
        width: i32,
        height: i32,
    ) -> FrameIx {
        self.push(parent, width, height, Content::Branch(layout, Vec::new()))
    }

    /// Add a frame with a window in it: [`Tree::add_branch`].
    ///
    /// # Panics
    ///
    /// As [`Tree::add_branch`] does.
    pub fn add_window(
        &mut self,
        parent: Option<FrameIx>,
        width: i32,
        height: i32,
        window: Window,
    ) -> FrameIx {
        self.push(parent, width, height, Content::Window(window))
    }

    fn push(
        &mut self,
        parent: Option<FrameIx>,
        width: i32,
        height: i32,
        content: Content,
    ) -> FrameIx {
        let ix = FrameIx(self.frames.len());
        match parent.map(|parent| &mut self.frames[parent.0].content) {
            Some(Content::Branch(_, children)) => children.push(ix),
            Some(Content::Window(_)) => panic!("a frame with a window has no frames in it"),
            None => assert!(self.frames.is_empty(), "a tree has one top"),
        }
        self.frames.push(Frame {
            width,
            height,
            parent,
            content,
        });
        ix
    }

    /// Say which frame holds the current window, if one does.
    pub fn set_current(&mut self, current: Option<FrameIx>) {
        self.current = current;
    }

    /// The frame that holds all others.
    ///
    /// # Panics
    ///
    /// When the tree has no frames.
    #[must_use]
    pub fn top(&self) -> FrameIx {
        assert!(!self.frames.is_empty(), "the tree has a top");
        FrameIx(0)
    }

    /// The size of `frame`.
    #[must_use]
    pub fn size(&self, axis: Axis, frame: FrameIx) -> i32 {
        match axis {
            Axis::Width => self.frames[frame.0].width,
            Axis::Height => self.frames[frame.0].height,
        }
    }

    /// The window in `frame`, as the steps so far leave it.
    #[must_use]
    pub fn window(&self, frame: FrameIx) -> Option<&Window> {
        match &self.frames[frame.0].content {
            Content::Window(window) => Some(window),
            Content::Branch(..) => None,
        }
    }

    /// What to do to the frames and windows to get from the tree that was built to this
    /// one, first to last. A window can be in it more than once.
    #[must_use]
    pub fn steps(&self) -> &[(FrameIx, Step)] {
        &self.steps
    }

    /// The command line, as the changes so far leave it.
    #[must_use]
    pub fn cmdline(&self) -> Cmdline {
        self.settings.cmdline
    }

    pub(crate) fn put_size(&mut self, axis: Axis, frame: FrameIx, size: i32) {
        match axis {
            Axis::Width => self.frames[frame.0].width = size,
            Axis::Height => self.frames[frame.0].height = size,
        }
        self.steps.push((frame, Step::Frame(axis, size)));
    }

    pub(crate) fn limits(&self, axis: Axis) -> Limits {
        match axis {
            Axis::Width => self.settings.width,
            Axis::Height => self.settings.height,
        }
    }

    pub(crate) fn parent(&self, frame: FrameIx) -> Option<FrameIx> {
        self.frames[frame.0].parent
    }

    /// The frames in `frame`; none for a window.
    pub(crate) fn children(&self, frame: FrameIx) -> &[FrameIx] {
        match &self.frames[frame.0].content {
            Content::Window(_) => &[],
            Content::Branch(_, children) => children,
        }
    }

    /// Whether the frames in `frame` share its room along `axis`. False for a
    /// window.
    pub(crate) fn shares(&self, axis: Axis, frame: FrameIx) -> bool {
        matches!(&self.frames[frame.0].content, Content::Branch(layout, _) if layout.shares() == axis)
    }

    /// The frames beside `frame` in its row or column, nearest first.
    pub(crate) fn beside(&self, frame: FrameIx, after: bool) -> Vec<FrameIx> {
        let Some(parent) = self.parent(frame) else {
            return Vec::new();
        };
        let siblings = self.children(parent);
        let at = siblings
            .iter()
            .position(|&child| child == frame)
            .expect("a frame is among its parent's");
        if after {
            siblings[at + 1..].to_vec()
        } else {
            siblings[..at].iter().rev().copied().collect()
        }
    }

    pub(crate) fn next(&self, frame: FrameIx) -> Option<FrameIx> {
        self.beside(frame, true).first().copied()
    }

    /// Whether `inner` is `frame` or somewhere in it.
    pub(crate) fn holds(&self, frame: FrameIx, inner: FrameIx) -> bool {
        std::iter::successors(Some(inner), |&at| self.parent(at)).any(|at| at == frame)
    }

    /// The first window in `frame`. `None` only for a branch without frames.
    pub(crate) fn first_window(&self, frame: FrameIx) -> Option<&Window> {
        match &self.frames[frame.0].content {
            Content::Window(window) => Some(window),
            Content::Branch(_, children) => self.first_window(*children.first()?),
        }
    }

    /// The frame with the last window.
    pub(crate) fn last(&self) -> FrameIx {
        let mut frame = self.top();
        while let Some(&child) = self.children(frame).last() {
            frame = child;
        }
        frame
    }

    /// Whether nothing comes after `frame` along `axis`, up to the edge of the
    /// screen.
    pub(crate) fn at_far_edge(&self, axis: Axis, frame: FrameIx) -> bool {
        std::iter::successors(Some(frame), |&at| self.parent(at)).all(|at| {
            self.parent(at)
                .is_none_or(|parent| !self.shares(axis, parent) || self.next(at).is_none())
        })
    }

    /// Change the window in `frame`, and note it down for the caller.
    pub(crate) fn step(&mut self, frame: FrameIx, step: Step) {
        self.steps.push((frame, step));
        let Content::Window(window) = &mut self.frames[frame.0].content else {
            return; // only the command line's step names a branch
        };
        match step {
            Step::Row(row) => window.row = row,
            Step::Column(column) => window.column = column,
            Step::Height(height) => window.height = height,
            Step::Width(width) => window.width = width,
            Step::NoSeparatorBelow => window.separator_below = 0,
            Step::NoSeparatorRight => window.separator_right = 0,
            Step::Frame(..) | Step::Cmdline(..) => {}
        }
    }

    /// Work out where each window is on the screen, without steps: the caller
    /// does the same once the sizes are applied.
    pub(crate) fn place(&mut self) {
        let (mut row, mut column) = (self.settings.screen.tabline, 0);
        self.place_in(self.top(), &mut row, &mut column);
    }

    fn place_in(&mut self, frame: FrameIx, row: &mut i32, column: &mut i32) {
        let height = self.size(Axis::Height, frame);
        match &mut self.frames[frame.0].content {
            Content::Window(window) => {
                (window.row, window.column) = (*row, *column);
                *row += (window.height + window.border(Axis::Height)).min(height);
                *column += window.width + window.border(Axis::Width);
            }
            Content::Branch(layout, children) => {
                let (layout, children) = (*layout, children.clone());
                let start = (*row, *column);
                for child in children {
                    match layout {
                        Layout::Row => *row = start.0,
                        Layout::Column => *column = start.1,
                    }
                    self.place_in(child, row, column);
                }
            }
        }
    }
}
