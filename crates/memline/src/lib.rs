//! Lines of text in a swap-backed B-tree.
//!
//! A [`MemLine`] is the line store under a buffer: a tree of blocks in a
//! [`MemFile`](memfile::MemFile), where pointer blocks branch by line count
//! and data blocks hold the text. It reads a line, inserts one, deletes one
//! and writes one back, and it answers where a line starts in bytes. The
//! block layouts ([`DataBlock`], [`PointerBlock`], [`ZeroBlock`]) are the
//! swap file's format.
//!
//! The store knows nothing of what holds it. What a holder may want to hear
//! -- that a line is going in or out, or that the tree turned out to be
//! damaged -- it is told through a [`Host`], which every changing call
//! takes. A host is called while the memline is borrowed, so it takes
//! notes; what it does about them it does once the call is over.

mod blocks;
mod edit;
mod offsets;
mod range;
mod state;
mod tree;

use core::ffi::c_int;

use memfile::BlockNr;
use pos::LineNr;

pub use self::blocks::*;
pub use self::offsets::Breaks;
pub use self::range::ReplaceError;
pub use self::state::*;
pub use self::tree::{Action, Cached, WrongBlock, new_data_block, new_pointer_block};

/// The fewest lines a chunk of the offset index covers before it may be
/// split off.
const MLCS_MINL: c_int = 400;
/// The most lines a chunk covers before it is split.
const MLCS_MAXL: c_int = 800;

/// `flags` for [`MemLine::append`]: this is a fresh file being read in, so
/// the new blocks get negative numbers and the old one is not marked moved.
pub const APPEND_NEW: c_int = 1;
/// `flags` for [`MemLine::append`]: carry the [`DB_MARKED`] bit onto the
/// new line.
pub const APPEND_MARK: c_int = 2;

/// Why a line could not be appended to, or deleted from, a memline.
///
/// One byte, `Copy`, with no drop glue: appending is the hottest call there
/// is, and a file read carries one of these per line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineError {
    /// The line number is not in the memline, or the memline is not open.
    NoSuchLine,
    /// The memline failed underneath: a block could not be read, found,
    /// split or freed. Damage, where it was detected, went to the
    /// [`Host`] as a [`Fault`]; a block the memfile could not read was
    /// reported by the memfile.
    Broken,
}

/// The memfile that would not open has said why.
impl From<logmsg::Failed> for LineError {
    fn from(_: logmsg::Failed) -> Self {
        Self::Broken
    }
}

/// Damage the tree found in itself: the internal errors of upstream's
/// memline, as values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// A read of a line past the last one (E315).
    InvalidLnum(LineNr),
    /// The tree has no block for a line the line count says it has (E316).
    LineNotFound(LineNr),
    /// A block that had to be a pointer block is not one (E317). The number
    /// is which of the four checks found it, 1 for the walk down.
    PointerBlockId(u8),
    /// A split climbed past the root (E318).
    TooManyBlocks,
    /// The line being written back has no block (E320).
    CannotWriteLine(LineNr),
    /// The walk ran off the end of a pointer block for a line past the last
    /// one, by this many lines (E322).
    PastTheEnd(i64),
    /// The walk ran off the end of this pointer block for a line the count
    /// says exists (E323).
    LineCountWrong(BlockNr),
}

/// What holds a [`MemLine`], as the memline sees it: told when a line goes
/// in or out and when the tree is found damaged.
///
/// Every method is called with the memline borrowed, so none can reach it:
/// a host records what it is told and acts on it after the call that told
/// it returns. `()` is the host that wants to hear nothing.
pub trait Host {
    /// The tree is damaged.
    fn fault(&mut self, _fault: Fault) {}

    /// A line is about to go in after line `after` of a memline holding
    /// `count` lines.
    fn appending(&mut self, _after: LineNr, _count: LineNr) {}

    /// Line `lnum` was asked to go.
    fn deleting(&mut self, _lnum: LineNr) {}

    /// The line [`deleting`](Self::deleting) named is found and is going:
    /// `text` is what it held (without the NUL that ends it), and `count`
    /// how many lines the memline held with it.
    fn deleted(&mut self, _text: &[u8], _count: LineNr) {}

    /// [`MemLine::replace_lines`] is about to write over a line that holds
    /// `text` (without the NUL that ends it).
    fn replacing(&mut self, _text: &[u8]) {}
}

impl Host for () {}

#[cfg(test)]
mod tests {
    use memfile::{MemFile, Silent};
    use pos::LineNr;

    use super::*;

    /// A host that keeps what it is told.
    #[derive(Default)]
    struct Notes {
        faults: Vec<Fault>,
        appended: usize,
        deleted: Vec<Vec<u8>>,
        replaced: Vec<Vec<u8>>,
    }

    impl Host for Notes {
        fn fault(&mut self, fault: Fault) {
            self.faults.push(fault);
        }
        fn appending(&mut self, _after: LineNr, _count: LineNr) {
            self.appended += 1;
        }
        fn deleted(&mut self, text: &[u8], _count: LineNr) {
            self.deleted.push(text.to_vec());
        }
        fn replacing(&mut self, text: &[u8]) {
            self.replaced.push(text.to_vec());
        }
    }

    /// A fresh memline in memory: block zero, then the planted tree.
    fn fresh() -> MemLine {
        let mut ml = MemLine::<Silent>::closed();
        let mut memfile = MemFile::in_memory(Silent);
        let zero = memfile.new_block(false, 1);
        assert_eq!(memfile.block_nr(zero), 0);
        memfile.put(zero, true, false);
        ml.memfile = Some(memfile);
        ml.plant().expect("blocks one and two");
        ml
    }

    fn lnum(n: usize) -> LineNr {
        LineNr::new(i32::try_from(n).unwrap())
    }

    /// Line `n` (from 1) of the memline, as the cache holds it.
    fn read(ml: &mut MemLine, n: usize, host: &mut Notes) -> Vec<u8> {
        assert_eq!(ml.fetch(lnum(n), host), Cached::Line);
        ml.cached_bytes().to_vec()
    }

    /// The memline holds exactly `model`, line for line and byte for byte.
    fn assert_matches(ml: &mut MemLine, model: &[Vec<u8>], host: &mut Notes) {
        assert_eq!(ml.line_count, lnum(model.len()));
        let mut offset = 0;
        for (at, want) in model.iter().enumerate() {
            assert_eq!(&read(ml, at + 1, host), want, "line {}", at + 1);
            ml.flush_line(host);
            let breaks = Breaks {
                plain: true,
                ..Breaks::default()
            };
            let found = ml.find_line_or_offset(lnum(at + 1), None, breaks, false, host);
            assert_eq!(found, Some(offset), "offset of line {}", at + 1);
            offset += i32::try_from(want.len()).unwrap() + 1;
        }
    }

    /// A deterministic stream of numbers: no dependency for a shuffle.
    fn next(state: &mut u64) -> usize {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(*state >> 33).unwrap()
    }

    fn text(state: &mut u64) -> Vec<u8> {
        let len = next(state) % 120;
        (0..len)
            .map(|_| b'a' + u8::try_from(next(state) % 26).unwrap())
            .collect()
    }

    #[test]
    fn a_planted_memline_is_one_empty_line() {
        let mut ml = fresh();
        let mut host = Notes::default();
        assert!(ml.empty);
        assert_matches(&mut ml, &[Vec::new()], &mut host);
        assert!(host.faults.is_empty());
    }

    #[test]
    fn appends_deletes_and_rewrites_keep_to_a_model() {
        let mut ml = fresh();
        let mut host = Notes::default();
        let mut model = vec![Vec::new()];
        let mut state = 7;
        let mut deleted = Vec::new();

        // Enough lines for the tree to grow a level and the chunk index to
        // split, appended in order and then at random.
        for round in 0..6000 {
            let after = if round < 3000 {
                model.len()
            } else {
                next(&mut state) % (model.len() + 1)
            };
            let line = text(&mut state);
            let mut bytes = line.clone();
            bytes.push(0);
            ml.append(lnum(after), &bytes, 0, &mut host)
                .expect("a line in range");
            model.insert(after, line);
        }
        assert_eq!(host.appended, 6000);
        assert_matches(&mut ml, &model, &mut host);

        // Delete a third of them, wherever.
        for _ in 0..2000 {
            let at = next(&mut state) % model.len();
            ml.delete(lnum(at + 1), &mut host).expect("a line in range");
            deleted.push(model.remove(at));
        }
        assert_eq!(host.deleted, deleted);
        assert_matches(&mut ml, &model, &mut host);

        // Write some back longer and some shorter, through the line cache.
        for _ in 0..1000 {
            let at = next(&mut state) % model.len();
            let mut line = text(&mut state);
            line.extend_from_slice(&model[at]);
            if next(&mut state) % 2 == 0 {
                line.truncate(line.len() / 3);
            }
            let mut bytes = line.clone();
            bytes.push(0);
            assert_eq!(ml.fetch(lnum(at + 1), &mut host), Cached::Line);
            ml.cache_replacement(bytes, lnum(at + 1));
            ml.flush_line(&mut host);
            model[at] = line;
        }
        assert_matches(&mut ml, &model, &mut host);
        assert!(host.faults.is_empty(), "{:?}", host.faults);
    }

    #[test]
    fn replaced_ranges_keep_to_a_model() {
        let mut ml = fresh();
        let mut host = Notes::default();
        let mut model = vec![Vec::new()];
        let mut state = 11;
        for _ in 0..3000 {
            let first = next(&mut state) % (model.len() + 1);
            let count = (next(&mut state) % 6).min(model.len() - first);
            let new: Vec<Vec<u8>> = (0..next(&mut state) % 8)
                .map(|_| text(&mut state))
                .collect();
            let stored: Vec<Vec<u8>> = new
                .iter()
                .map(|line| [line.as_slice(), b"\0"].concat())
                .collect();
            ml.replace_lines(lnum(first + 1), count, &stored, &mut host)
                .expect("a range in the memline");
            model.splice(first..first + count, new);
            let is_empty = model.is_empty();
            if is_empty {
                model.push(Vec::new());
            }
            assert_eq!(ml.is_empty(), is_empty);
        }
        assert!(model.len() > 1000);
        assert_matches(&mut ml, &model, &mut host);
        assert!(host.faults.is_empty(), "{:?}", host.faults);
    }

    #[test]
    fn a_replaced_range_tells_what_went_and_can_be_all_there_is() {
        let mut ml = fresh();
        let mut host = Notes::default();
        ml.replace_lines(LineNr::ONE, 1, &[b"one\0".as_slice(), b"two\0"], &mut host)
            .expect("the only line");
        assert!(!ml.is_empty());
        assert_eq!(host.replaced, [b""]);

        host = Notes::default();
        ml.replace_lines(LineNr::ONE, 2, &[] as &[&[u8]], &mut host)
            .expect("both lines");
        assert!(ml.is_empty());
        assert_eq!(host.deleted, [b"one"]);
        assert_eq!(host.replaced, [b"two"]);
        assert_matches(&mut ml, &[Vec::new()], &mut host);
    }

    #[test]
    fn a_shrinking_range_goes_from_its_end() {
        let mut ml = fresh();
        let mut host = Notes::default();
        let old = [b"a\0".as_slice(), b"b\0", b"c\0"];
        ml.replace_lines(LineNr::ONE, 1, &old, &mut host)
            .expect("the only line");
        host = Notes::default();
        ml.replace_lines(LineNr::ONE, 3, &[b"x\0"], &mut host)
            .expect("all three");
        // The line that is written over is the first, with what is known of it.
        assert_eq!(host.replaced, [b"a"]);
        assert_eq!(host.deleted, [b"b", b"c"]);
        assert_matches(&mut ml, &[b"x".to_vec()], &mut host);
    }

    #[test]
    fn a_range_that_is_not_there_changes_nothing() {
        let mut ml = fresh();
        let mut host = Notes::default();
        let new = [b"x\0"];
        for (first, count) in [(0, 1), (1, 2), (3, 0), (1, usize::MAX)] {
            assert_eq!(
                ml.replace_lines(LineNr::new(first), count, &new, &mut host),
                Err(ReplaceError::NoSuchRange)
            );
        }
        assert_matches(&mut ml, &[Vec::new()], &mut host);
        assert!(ml.is_empty() && host.replaced.is_empty());
    }

    #[test]
    fn the_last_line_stays_and_a_line_past_the_end_is_a_fault() {
        let mut ml = fresh();
        let mut host = Notes::default();
        assert_eq!(
            ml.delete(LineNr::ONE, &mut host),
            Err(LineError::NoSuchLine)
        );
        assert_eq!(
            ml.append(lnum(5), b"x\0", 0, &mut host),
            Err(LineError::NoSuchLine)
        );
        assert_eq!(ml.fetch(lnum(9), &mut host), Cached::Placeholder);
        assert_eq!(ml.cached_bytes(), b"???");
        assert_eq!(host.faults, [Fault::InvalidLnum(lnum(9))]);
    }
}
