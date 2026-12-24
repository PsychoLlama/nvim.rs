//! Replacing a range of lines in one call.

use memfile::Report;
use pos::LineNr;

use crate::{Cached, Host, LineError, MemLine};

/// Which part of [`MemLine::replace_lines`] failed. The parts before it are
/// done: the lines are neither the old ones nor all of the new ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplaceError {
    /// The memline does not hold the range, and nothing has changed.
    NoSuchRange,
    /// A line too many could not be deleted.
    Delete(LineError),
    /// A line could not be written over.
    Write(LineError),
    /// A line more could not be inserted.
    Insert(LineError),
}

/// The line `offset` below `first`, if lines are numbered that high.
fn below(first: LineNr, offset: usize) -> Option<LineNr> {
    let offset = i64::try_from(offset).ok()?;
    LineNr::try_from(i64::from(first).checked_add(offset)?).ok()
}

impl<R: Report> MemLine<R> {
    /// Put `lines` in the place of the `count` lines from `first` on. Each
    /// holds its text and the NUL standing for its line break. With a
    /// `count` of zero they go in above `first`, which may then be one past
    /// the last line.
    ///
    /// The first lines of the range are written over, so they keep their
    /// [mark](crate::DB_MARKED), and the ones too many go.
    ///
    /// A memline is never without lines: when no line is left, one empty
    /// line stands in and [`is_empty`](Self::is_empty) says so.
    ///
    /// # Errors
    ///
    /// When there is no such range, and when the tree fails underneath.
    ///
    /// # Panics
    ///
    /// While a running match holds lines of the memline.
    pub fn replace_lines(
        &mut self,
        first: LineNr,
        count: usize,
        lines: &[impl AsRef<[u8]>],
        host: &mut impl Host,
    ) -> Result<(), ReplaceError> {
        let past_old = below(first, count).ok_or(ReplaceError::NoSuchRange)?;
        below(first, lines.len()).ok_or(ReplaceError::NoSuchRange)?;
        if !self.is_open() || first < LineNr::ONE || past_old > self.line_count() + 1 {
            return Err(ReplaceError::NoSuchRange);
        }

        self.flush_line(host);
        let shared = count.min(lines.len());
        let (over, more) = lines.split_at(shared);
        let mut lnum = first;
        for line in over {
            self.write_line(lnum, line.as_ref(), host)
                .map_err(ReplaceError::Write)?;
            lnum += 1;
        }
        for _ in shared..count {
            if self.line_count() == LineNr::ONE {
                self.empty_only_line(host).map_err(ReplaceError::Delete)?;
            } else {
                self.delete(lnum, host).map_err(ReplaceError::Delete)?;
            }
        }
        for line in more {
            self.append(lnum - 1, line.as_ref(), 0, host)
                .map_err(ReplaceError::Insert)?;
            lnum += 1;
        }
        Ok(())
    }

    /// Delete the one line there is, which leaves an empty one.
    fn empty_only_line(&mut self, host: &mut impl Host) -> Result<(), LineError> {
        host.deleting(LineNr::ONE);
        self.tell_replacing(LineNr::ONE, host)?;
        self.cache_replacement(vec![0], LineNr::ONE);
        self.set_empty(true);
        Ok(())
    }

    /// Write `line` over line `lnum`, into its block.
    fn write_line(
        &mut self,
        lnum: LineNr,
        line: &[u8],
        host: &mut impl Host,
    ) -> Result<(), LineError> {
        debug_assert_eq!(line.last(), Some(&0), "the line carries its NUL");
        self.tell_replacing(lnum, host)?;
        let len = i32::try_from(line.len()).expect("a line shorter than INT_MAX");
        self.cache_pending(lnum, pos::ColNr::new(len));
        self.flush_text(lnum, line, host);
        self.clear_cache();
        Ok(())
    }

    /// Tell the host what line `lnum` holds, which is about to go.
    fn tell_replacing(&mut self, lnum: LineNr, host: &mut impl Host) -> Result<(), LineError> {
        match self.fetch(lnum, host) {
            Cached::Line => host.replacing(self.cached_bytes()),
            // The host was told of the damage.
            Cached::Placeholder => return Err(LineError::Broken),
        }
        Ok(())
    }
}
