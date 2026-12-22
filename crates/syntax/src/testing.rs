//! A host for the engine's own tests: a block and some lines, no editor.

use core::cell::{Cell, Ref, RefCell, RefMut};
use core::ffi::c_int;

use pos::{ColNr, LineNr};
use unicode::{Codepoint, WordSet};

use crate::{Block, Exec, Host, Search};

/// What a [`TestHost`] answers from.
#[derive(Debug, Default)]
pub(crate) struct World {
    pub(crate) block: RefCell<Block<()>>,
    pub(crate) lines: Vec<Vec<u8>>,
    pub(crate) tick: Cell<u64>,
}

/// A host over a leaked [`World`]: patterns never match, the screen is
/// 10,000 rows high (more than any cache a test makes), nothing interrupts.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TestHost(pub(crate) &'static World);

impl TestHost {
    /// A host over `world`, which lives for the rest of the test run.
    pub(crate) fn new(world: World) -> TestHost {
        TestHost(Box::leak(Box::new(world)))
    }
}

impl Host for TestHost {
    type Prog = ();
    type Read = Ref<'static, Block<()>>;
    type Edit = RefMut<'static, Block<()>>;

    fn read(self) -> Self::Read {
        self.0.block.borrow()
    }

    fn edit(self) -> Self::Edit {
        self.0.block.borrow_mut()
    }

    fn same_target(self, other: TestHost) -> bool {
        core::ptr::eq(self.0, other.0)
    }

    fn buffer_key(self) -> i32 {
        1
    }

    fn changedtick(self) -> i64 {
        0
    }

    fn line_count(self) -> LineNr {
        LineNr::new(c_int::try_from(self.0.lines.len()).expect("a few lines"))
    }

    fn with_line<R>(self, lnum: LineNr, f: impl FnOnce(&[u8]) -> R) -> R {
        let at = usize::try_from(lnum.get() - 1).ok();
        f(at.and_then(|at| self.0.lines.get(at))
            .map_or(&[], Vec::as_slice))
    }

    fn line_len(self, lnum: LineNr) -> ColNr {
        self.with_line(lnum, |line| ColNr::from_index(line.len()))
    }

    fn synmaxcol(self) -> i64 {
        0
    }

    fn words(self) -> WordSet {
        WordSet::ASCII
    }

    fn syntax_words(self) -> Option<WordSet> {
        None
    }

    fn fold_keyword(self, keyword: &[u8], _room: usize) -> Vec<u8> {
        keyword.to_ascii_lowercase()
    }

    fn joins(self, _one: Codepoint, _two: Codepoint) -> bool {
        false
    }

    fn attr_of(self, id: c_int) -> i32 {
        id
    }

    fn rows(self) -> i32 {
        10_000
    }

    fn display_tick(self) -> u64 {
        self.0.tick.get()
    }

    fn interrupted(self) -> bool {
        false
    }

    fn timing(self) -> bool {
        false
    }

    fn now(self) -> u64 {
        0
    }

    fn exec(self, _prog: &mut Option<()>, _search: Search<'_>) -> Exec {
        Exec {
            found: None,
            timed_out: false,
        }
    }

    fn in_c_comment(self, _lnum: LineNr, _maxlines: c_int) -> bool {
        false
    }
}
