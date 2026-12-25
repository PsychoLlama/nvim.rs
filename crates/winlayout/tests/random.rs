//! Random changes to random trees: whatever is asked, the frames fill the
//! screen, and each window fills its frame.

use winlayout::Axis::{Height, Width};
use winlayout::{
    Axis, Cmdline, Favored, FrameIx, Layout, Limits, Screen, Settings, Step, Tree, Window,
};

/// Numbers that look random and are the same in every run (xorshift).
#[derive(Debug)]
struct Random(u64);

impl Random {
    fn below(&mut self, end: i32) -> i32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        let end = u64::try_from(end).expect("a positive bound");
        i32::try_from(self.0 % end).expect("below an i32")
    }
}

/// A tree, and what the test knows of it.
#[derive(Debug)]
struct Case {
    tree: Tree,
    branches: Vec<(FrameIx, Layout, Vec<FrameIx>)>,
    windows: Vec<FrameIx>,
    settings: Settings,
}

impl Case {
    fn new(random: &mut Random, fixed: bool) -> Case {
        let (columns, rows) = (60 + random.below(60), 40 + random.below(30));
        let cmdheight = 1 + random.below(3);
        let settings = Settings {
            width: limits(random, 40),
            height: limits(random, 20),
            screen: Screen {
                rows,
                columns,
                ..Screen::default()
            },
            cmdline: Cmdline {
                height: cmdheight,
                fitted: cmdheight,
                minimum: 1,
                row: rows - cmdheight,
                resizes_windows: true,
            },
        };
        let mut case = Case {
            tree: Tree::new(settings),
            branches: Vec::new(),
            windows: Vec::new(),
            settings,
        };
        case.fill(
            random,
            None,
            Layout::Column,
            [columns, rows - cmdheight],
            [0, 0],
            fixed,
            3,
        );
        let current = case.windows[case.pick(random)];
        case.tree.set_current(Some(current));
        case
    }

    fn pick(&self, random: &mut Random) -> usize {
        let count = i32::try_from(self.windows.len()).expect("few windows");
        usize::try_from(random.below(count)).expect("not negative")
    }

    #[expect(clippy::too_many_arguments, reason = "a recursive builder")]
    fn fill(
        &mut self,
        random: &mut Random,
        parent: Option<FrameIx>,
        layout: Layout,
        [width, height]: [i32; 2],
        [column, row]: [i32; 2],
        fixed: bool,
        depth: i32,
    ) -> FrameIx {
        let count = if parent.is_none() { 3 } else { random.below(4) };
        // Room for each window with a line around it, twice over.
        let length = match layout {
            Layout::Row => width,
            Layout::Column => height,
        };
        if depth == 0 || count < 2 || length < count * 8 {
            let right = i32::from(column + width < self.tree_columns());
            let window = Window {
                width: width - right,
                height: height - 1,
                row,
                column,
                status: 1,
                separator_right: right,
                fixed_width: fixed && random.below(4) == 0,
                fixed_height: fixed && random.below(4) == 0,
                ..Window::default()
            };
            let ix = self.tree.add_window(parent, width, height, window);
            self.windows.push(ix);
            return ix;
        }
        let ix = self.tree.add_branch(parent, layout, width, height);
        let mut children = Vec::new();
        let each = length / count;
        for at in 0..count {
            let size = if at + 1 == count {
                length - each * at
            } else {
                each
            };
            let (inner, size, start) = match layout {
                Layout::Row => (Layout::Column, [size, height], [column + each * at, row]),
                Layout::Column => (Layout::Row, [width, size], [column, row + each * at]),
            };
            children.push(self.fill(random, Some(ix), inner, size, start, fixed, depth - 1));
        }
        self.branches.push((ix, layout, children));
        ix
    }

    fn tree_columns(&self) -> i32 {
        self.tree.size(Width, self.tree.top())
    }

    /// A new tree of the same frames, with each window where it is now: the
    /// editor makes one for every change.
    fn renew(&mut self, current: FrameIx) {
        let height = self.tree.cmdline().height;
        self.settings.cmdline.height = height;
        self.settings.cmdline.fitted = height;
        self.settings.cmdline.row = self.settings.screen.rows - height;
        let mut tree = Tree::new(self.settings);
        self.copy(&mut tree, None, self.tree.top(), [0, 0]);
        tree.set_current(Some(current));
        self.tree = tree;
    }

    fn copy(&self, tree: &mut Tree, parent: Option<FrameIx>, ix: FrameIx, at: [i32; 2]) {
        let [mut column, mut row] = at;
        let (width, height) = (self.tree.size(Width, ix), self.tree.size(Height, ix));
        let Some((_, layout, children)) = self.branches.iter().find(|branch| branch.0 == ix) else {
            let window = Window {
                row,
                column,
                ..self.tree.window(ix).expect("a window").clone()
            };
            assert_eq!(tree.add_window(parent, width, height, window), ix);
            return;
        };
        assert_eq!(tree.add_branch(parent, *layout, width, height), ix);
        for &child in children {
            self.copy(tree, Some(ix), child, [column, row]);
            match layout {
                Layout::Row => column += self.tree.size(Width, child),
                Layout::Column => row += self.tree.size(Height, child),
            }
        }
    }

    /// The tree in short, to say what a change began with.
    fn show(&self, ix: FrameIx) -> String {
        let size = format!(
            "{}x{}",
            self.tree.size(Width, ix),
            self.tree.size(Height, ix)
        );
        match self.branches.iter().find(|branch| branch.0 == ix) {
            None => {
                let fixed = [(Width, "w"), (Height, "h")].map(|(axis, name)| {
                    if self.tree.is_fixed(axis, ix) {
                        name
                    } else {
                        ""
                    }
                });
                format!("{ix:?}={size}{}", fixed.concat())
            }
            Some((_, layout, children)) => {
                let inner: Vec<_> = children.iter().map(|&child| self.show(child)).collect();
                format!("{layout:?} {size} [{}]", inner.join(", "))
            }
        }
    }

    /// Everything adds up, and nothing is below its minimum.
    fn check(&self, what: &str) {
        for (ix, layout, children) in &self.branches {
            for axis in [Width, Height] {
                let size = self.tree.size(axis, *ix);
                let mut sizes = children.iter().map(|&child| self.tree.size(axis, child));
                if (*layout == Layout::Row) == (axis == Width) {
                    assert_eq!(sizes.sum::<i32>(), size, "{what}: {axis:?} of {ix:?}");
                } else {
                    assert!(
                        sizes.all(|child| child == size),
                        "{what}: {axis:?} in {ix:?}"
                    );
                }
            }
        }
        for &ix in &self.windows {
            let window = self.tree.window(ix).expect("a frame with a window");
            assert_eq!(
                window.width + window.separator_right,
                self.tree.size(Width, ix)
            );
            assert_eq!(window.height + window.status, self.tree.size(Height, ix));
            for axis in [Width, Height] {
                let least = self.tree.min_size(axis, ix, Favored::Nobody);
                assert!(
                    self.tree.size(axis, ix) >= least,
                    "{what}: {axis:?} of {ix:?}"
                );
            }
        }
        let line = self.tree.cmdline();
        let rows = self.tree.size(Height, self.tree.top()) + line.height;
        assert_eq!(rows, self.settings.screen.rows, "{what}: {line:?}");
    }
}

/// What is wanted is never below the minimum: the options see to that.
fn limits(random: &mut Random, wanted: i32) -> Limits {
    let minimum = random.below(3);
    Limits {
        wanted: (1 + random.below(wanted)).max(minimum),
        minimum,
    }
}

fn axis(random: &mut Random) -> Axis {
    [Width, Height][usize::try_from(random.below(2)).expect("0 or 1")]
}

fn run(seed: u64, fixed: bool) {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut case = Case::new(&mut random, fixed);
    case.check("built");
    for _ in 0..30 {
        let frame = case.windows[case.pick(&mut random)];
        case.renew(frame);
        let was = case.show(case.tree.top());
        let axis = axis(&mut random);
        let start = random.below(2) == 0;
        match random.below(5) {
            0 => {
                // Callers ask for the minimum at least.
                let least = case.tree.min_size(axis, frame, Favored::Current);
                let size = least.max(random.below(150));
                case.tree.set_size(axis, frame, size, start);
                case.check(&format!(
                    "seed {seed}: {axis:?} of {frame:?} to {size}, {start} in {was}"
                ));
            }
            1 => {
                let only = [None, Some(axis)][usize::from(start)];
                case.tree.equalize(Some(frame), false, only);
                case.check(&format!(
                    "seed {seed}: equal for {frame:?}, only {only:?} in {was}"
                ));
            }
            2 => {
                let screen = &mut case.settings.screen;
                let around = case.tree.cmdline().height;
                let least = case.tree.min_size(axis, case.tree.top(), Favored::Current);
                let size = least.max(10 + random.below(90));
                match axis {
                    Width => screen.columns = size,
                    Height => screen.rows = size + around,
                }
                case.renew(frame);
                case.tree.resize_top(axis, size);
                case.check(&format!("seed {seed}: screen {axis:?} to {size} in {was}"));
            }
            3 => {
                let rows = random.below(40) - 20;
                case.tree.drag_status_line(frame, rows);
                case.check(&format!(
                    "seed {seed}: status line of {frame:?} by {rows} in {was}"
                ));
            }
            _ => {
                let columns = random.below(60) - 30;
                case.tree.drag_separator(frame, columns);
                case.check(&format!(
                    "seed {seed}: separator of {frame:?} by {columns} in {was}"
                ));
            }
        }
    }
}

#[test]
fn windows_always_fill_the_screen() {
    for seed in 1..=3000 {
        run(seed, false);
    }
}

#[test]
fn windows_always_fill_the_screen_when_some_are_fixed() {
    for seed in 1..=3000 {
        run(seed, true);
    }
}

/// Doing the steps to the windows gives the windows of the tree.
#[test]
fn the_steps_lead_to_the_windows_in_the_tree() {
    for seed in 1..=300 {
        let mut random = Random(seed);
        let mut case = Case::new(&mut random, true);
        let mut windows: Vec<_> = case
            .windows
            .iter()
            .map(|&ix| (ix, case.tree.window(ix).expect("a window").clone()))
            .collect();
        let frame = case.windows[case.pick(&mut random)];
        case.tree.equalize(Some(frame), false, None);
        case.tree.set_size(Height, frame, 30, true);
        for &(ix, step) in case.tree.steps() {
            let Some((_, window)) = windows.iter_mut().find(|(at, _)| *at == ix) else {
                assert!(
                    matches!(step, Step::Frame(..) | Step::Cmdline(..)),
                    "{step:?} is not for a window"
                );
                continue;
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
        for (ix, window) in windows {
            let there = case.tree.window(ix).expect("a window");
            assert_eq!((window.width, window.height), (there.width, there.height));
        }
    }
}
