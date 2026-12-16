//! The word numbers a `.sug` file lists.

#![forbid(unsafe_code)]

use crate::ex_docmd::cmdmod_has;
use crate::fileio::temp_name;
use crate::log::{LOGLVL_ERR, logmsg};
use crate::memfile::{SwapMessages, close_memfile, open_swap_file};
use crate::message::internal_error;
use crate::types::{CmdModFlags, LineNr};
use ::memline::{APPEND_NEW, Fault, Host, LineError, MemLine};
use core::cell::{Ref, RefCell};

/// For every sound-folded word, the numbers of the words that sound like
/// it: a list of encoded differences, which holds no NUL.
///
/// The lists of a big dictionary need not stay in memory. They are the lines
/// of a memline with a swap file among the temporary files, which goes when
/// this is dropped. The memline keeps one empty line after the last list.
#[derive(Debug)]
pub struct WordNumbers {
    /// Reading a line moves the memline about, so it is lent to a reader.
    lines: RefCell<MemLine<SwapMessages>>,
}

/// Whether the memline found itself damaged.
#[derive(Default)]
struct Damage(bool);

impl Host for Damage {
    fn fault(&mut self, _fault: Fault) {
        self.0 = true;
    }
}

impl Damage {
    /// Say so, the memline no longer lent.
    fn report(self) {
        if self.0 {
            internal_error(c"WordNumbers");
        }
    }
}

impl WordNumbers {
    /// No lists yet. Without a swap file they stay in memory.
    pub fn new() -> Self {
        let mut lines = MemLine::closed();
        if lines.open(SwapMessages).is_err() {
            // Every later call finds it closed, and fails.
            logmsg!(
                LOGLVL_ERR,
                c"WordNumbers",
                line!(),
                "Error opening a new memline"
            );
        } else if !cmdmod_has(CmdModFlags::NOSWAPFILE)
            && let Some(fname) = temp_name()
        {
            let _ = open_swap_file(lines.memfile(), fname.as_cstr().to_owned());
        }
        Self {
            lines: RefCell::new(lines),
        }
    }

    /// The number of lines, the empty one at the end included.
    pub fn line_count(&self) -> usize {
        let lines = self.lines.borrow();
        usize::try_from(lines.line_count().get()).expect("a count is not negative")
    }

    /// Make `list` the list of word `nr`, counted from 0. Lists are added in
    /// order. `list` ends in a NUL.
    pub fn append(&mut self, nr: i32, list: &[u8]) -> Result<(), LineError> {
        let mut damage = Damage::default();
        let lines = self.lines.get_mut();
        let added = lines.append(LineNr::new(nr), list, APPEND_NEW, &mut damage);
        damage.report();
        added
    }

    /// The list of word `nr`, counted from 0.
    pub fn list(&self, nr: i32) -> Ref<'_, [u8]> {
        let mut damage = Damage::default();
        let lnum = LineNr::new(nr) + 1;
        self.lines.borrow_mut().fetch(lnum, &mut damage);
        damage.report();
        Ref::map(self.lines.borrow(), MemLine::cached_bytes)
    }
}

impl Drop for WordNumbers {
    fn drop(&mut self) {
        if let Some(memfile) = self.lines.get_mut().close() {
            close_memfile(memfile, true);
        }
    }
}
