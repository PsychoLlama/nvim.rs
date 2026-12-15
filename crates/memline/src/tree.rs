//! Walking the block tree, and reading a line out of it.
//!
//! A memline is a B-tree: pointer blocks branch by line count, and data blocks
//! hold the text. [`MemLine::find_line`] is the walk every read and write
//! starts from, and the one place the locked block and the block stack are
//! built. [`MemLine::fetch`] is the read on top of it, and
//! [`MemLine::flush_line`] the write back of a line a replacement left in
//! the cache.
//!
//! Every block is reached through the memfile by its [`BlockId`] and read
//! through a view ([`DataBlock`], [`PointerBlock`]) made fresh after any call
//! that can reach the memfile again: a view is a borrow of the page, and
//! nothing holds one across a `get`, a `new_block` or a split.

use core::ffi::{c_int, c_uint};

use memfile::{BlockId, BlockNr, MemFile, Report};
use pos::LineNr;

use crate::offsets::ChunkUpdate;
use crate::{APPEND_MARK, DataBlock, Fault, Host, INDEX_BYTES, InfoPtr, MemLine, PointerBlock};

/// What a walk down the tree is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// Only release the locked block.
    Flush,
    /// A line is about to be deleted here: take it off the counts on the
    /// way down.
    Delete,
    /// A line is about to be inserted here: add it to the counts on the
    /// way down.
    Insert,
    /// Just look the line up.
    Find,
}

/// What [`MemLine::fetch`] left in the line cache.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cached {
    /// The line itself.
    Line,
    /// A stand-in: there are no lines, or not this one.
    Placeholder,
}

impl<R: Report> MemLine<R> {
    /// Block `id`'s bytes.
    #[inline]
    pub fn page(&self, id: BlockId) -> &[u8] {
        self.ml_mfp.as_deref().expect("an open memline").page(id)
    }

    /// Block `id`'s bytes, writable.
    #[inline]
    pub fn page_mut(&mut self, id: BlockId) -> &mut [u8] {
        self.memfile().page_mut(id)
    }

    /// Give block `id` back to the memfile.
    pub fn put(&mut self, id: BlockId, dirty: bool) {
        self.memfile().put(id, dirty, false);
    }

    /// Unpack line `lnum` into the line cache: the line in the data block
    /// holding it, or the replacement a pending write left.
    ///
    /// Never fails: a memline with no lines, a line past the last one
    /// ([`Fault::InvalidLnum`]) and a line the tree has lost
    /// ([`Fault::LineNotFound`]) cache a placeholder.
    #[inline]
    pub fn fetch(&mut self, lnum: LineNr, host: &mut impl Host) -> Cached {
        if let Some(cached) = self.fetch_in_reach(lnum) {
            return cached;
        }
        if lnum > self.ml_line_count {
            return self.fetch_past_the_end(lnum, host);
        }
        // Pretend line 0 is line 1.
        self.fetch_by_walk(lnum.max(LineNr::ONE), host)
    }

    /// [`Self::fetch`] where it takes no walk and can find no damage, so
    /// needs no host: the memline is closed, or the line is the cached one
    /// or in the locked block. `None` when it takes the tree.
    #[inline]
    pub fn fetch_in_reach(&mut self, lnum: LineNr) -> Option<Cached> {
        if !self.is_open() {
            // There are no lines at all.
            self.cache_placeholder(c"", LineNr::ZERO);
            return Some(Cached::Placeholder);
        }

        if lnum > self.ml_line_count {
            return None;
        }

        // Pretend line 0 is line 1.
        let lnum = lnum.max(LineNr::ONE);

        // If it is the line handed out last time, it is already unpacked;
        // otherwise the one that was may need flushing first.
        if self.cached_lnum() == lnum {
            return Some(Cached::Line);
        }
        // The common case, a run of reads through one block: the line is in
        // the block already locked and nothing is waiting to be written back,
        // so a flush would only forget the cached line and the walk would
        // only answer the locked block. Both are done here without the two
        // calls.
        if !self.line_is_dirty()
            && let Some(id) = self.locked_id()
            && self.locked_low() <= lnum
            && lnum <= self.locked_high()
        {
            if self.cached_lnum() != LineNr::ZERO {
                self.clear_cache();
            }
            let idx = (lnum - self.locked_low()).cast_unsigned() as usize;
            self.cache_block_line(id, idx, lnum);
            return Some(Cached::Line);
        }
        None
    }

    /// [`Self::fetch`] past the locked block: flush, then find the block
    /// through the tree.
    #[cold]
    #[inline(never)]
    fn fetch_by_walk(&mut self, lnum: LineNr, host: &mut impl Host) -> Cached {
        self.flush_line(host);

        // Find the data block holding the line. This also fills the stack with
        // the blocks from the root down and releases any block that was locked.
        let Some(id) = self.find_line(lnum, Action::Find, host) else {
            // The line count says the tree has it.
            host.fault(Fault::LineNotFound(lnum));
            self.cache_placeholder(c"???", lnum);
            return Cached::Placeholder;
        };
        let idx = (lnum - self.locked_low()).cast_unsigned() as usize;
        self.cache_block_line(id, idx, lnum);
        Cached::Line
    }

    /// Line `lnum` is past the end: say so and cache the `???` placeholder.
    #[cold]
    #[inline(never)]
    fn fetch_past_the_end(&mut self, lnum: LineNr, host: &mut impl Host) -> Cached {
        host.fault(Fault::InvalidLnum(lnum));
        self.flush_line(host);
        self.cache_placeholder(c"???", lnum);
        Cached::Placeholder
    }

    /// Write the replacement the line cache holds back into its data block,
    /// and forget the cached line.
    pub fn flush_line(&mut self, host: &mut impl Host) {
        if self.cached_lnum() == LineNr::ZERO || !self.is_open() {
            return; // nothing to do
        }

        if self.line_is_dirty() {
            let lnum = self.cached_lnum();
            let len = usize::try_from(self.cached_len()).unwrap_or(0);
            let new_line = self.take_replacement().unwrap_or_default();
            self.flush_text(lnum, &new_line[..len.min(new_line.len())], host);
        }

        self.clear_cache();
    }

    /// Write `text` (its NUL included) over line `lnum`, as flushing the
    /// line cache does. The cache's line number and length are what the
    /// chunk index reads while it happens.
    pub fn flush_text(&mut self, lnum: LineNr, text: &[u8], host: &mut impl Host) {
        self.flush_count += 1;
        match self.find_line(lnum, Action::Find, host) {
            None => host.fault(Fault::CannotWriteLine(lnum)),
            Some(id) => self.store_line(id, lnum, text, host),
        }
    }

    /// The body of [`Self::flush_text`] once the block is found: overwrite
    /// line `lnum` in block `id` with `new_line`, in place if the new text
    /// fits.
    fn store_line(&mut self, id: BlockId, lnum: LineNr, new_line: &[u8], host: &mut impl Host) {
        let idx = (lnum - self.locked_low()).cast_unsigned() as usize;
        let count = (self.locked_high() - self.locked_low() + 1).cast_unsigned() as usize;
        let data = DataBlock(self.page(id));
        let start = data.line_start(idx);
        // The text of the previous line follows it, or the block ends.
        let old_len = data.line_end(idx).cast_signed() - start.cast_signed();
        let (free, txt_start, marked) = (data.free(), data.txt_start(), data.is_marked(idx));
        let new_len = c_int::try_from(new_line.len()).expect("a line shorter than INT_MAX");
        // Negative if the line got smaller.
        let extra = new_len - old_len;

        if free.cast_signed() < extra {
            // It does not fit: delete and append instead. Append first,
            // because the last line of a memline cannot be deleted, which
            // is trouble for one that has only one. The mark has to come
            // along.
            let mark = if marked { APPEND_MARK } else { 0 };
            let _ = self.append(lnum, new_line, mark, host);
            let _ = self.delete(lnum, host);
            return;
        }

        let shift = extra.cast_unsigned();
        let mut data = DataBlock(self.page_mut(id));
        if extra != 0 && idx + 1 < count {
            // Move the text of the lines that follow, and adjust their
            // offsets. (Lines are stored back to front, so "following"
            // lines sit at *lower* offsets.)
            let to = txt_start.wrapping_sub(shift) as usize;
            data.move_bytes(txt_start as usize, to, (start - txt_start) as usize);
            data.shift_index(idx + 1, count, shift.wrapping_neg());
        }
        data.set_index(idx, data.index(idx).wrapping_sub(shift));
        data.set_free(free.wrapping_sub(shift));
        data.set_txt_start(txt_start.wrapping_sub(shift));
        data.write(start.wrapping_sub(shift) as usize, new_line);
        self.locked_has_moved();

        // The `extra == 0` case is already covered by the insert and delete.
        if extra != 0 {
            self.update_chunks(lnum, extra, ChunkUpdate::Resized, host);
        }
    }

    /// Find the data block holding line `lnum`, locking it and leaving the
    /// path from the root in the block stack.
    ///
    /// `action` says what the walk is for; [`Action::Flush`] answers `None`
    /// having released the locked block. `None` otherwise is a tree that
    /// could not be walked: a block the memfile could not read, or damage
    /// the host was told of.
    ///
    /// `ip_high` in each stack entry reflects the last line in that block
    /// *after* the insert or delete, even though the pointer block itself
    /// may not have been updated yet — except that while a block is locked,
    /// the lines it owes its parents ([`LockedBlock::lineadd`]) still have
    /// to be added to it.
    ///
    /// [`LockedBlock::lineadd`]: crate::LockedBlock::lineadd
    pub fn find_line(
        &mut self,
        lnum: LineNr,
        action: Action,
        host: &mut impl Host,
    ) -> Option<BlockId> {
        // If a block is locked, see whether the wanted line is in it. Not
        // for a flush (the point of which is to release it).
        if self.is_locked() {
            if action != Action::Flush && self.locked_low() <= lnum && self.locked_high() >= lnum {
                // Remember to update the pointer blocks and the stack later.
                if action == Action::Insert {
                    self.shift_locked(1);
                } else if action == Action::Delete {
                    self.shift_locked(-1);
                }
                return self.locked_id();
            }

            // Give it back, telling the memfile what was done to it, and
            // then repair the line counts in the pointer blocks above: lines
            // were added or deleted in it and they were never told.
            if let Some(locked) = self.unlock() {
                self.memfile().put(locked.id, locked.dirty, locked.moved);
                if locked.lineadd != 0 {
                    self.lineadd(locked.lineadd, host);
                }
            }
        }

        if action == Action::Flush {
            return None; // nothing else to do
        }

        let mut bnum: BlockNr = 1; // start at the root of the tree
        let mut page_count: c_int = 1;
        let mut low: LineNr = LineNr::ONE;
        let mut high: LineNr = self.ml_line_count;

        if action == Action::Find {
            // The previous walk's stack usually still covers this line —
            // reads come in runs. Restart from the deepest entry that does.
            let mut top = self.stack_len();
            let mut resumed = false;
            while top > 0 {
                top -= 1;
                let ip = self.stack_at(top);
                if ip.ip_low <= lnum && ip.ip_high >= lnum {
                    bnum = ip.ip_bnum;
                    low = ip.ip_low;
                    high = ip.ip_high;
                    self.stack_truncate(top); // drop the entry itself
                    resumed = true;
                    break;
                }
            }
            if !resumed {
                self.stack_clear(); // not found, start at the root
            }
        } else {
            // A delete or an insert: the whole path has to be rewritten.
            self.stack_clear();
        }

        // Search downwards until a data block is found.
        while let Some(id) = self.memfile().get(bnum, page_count.cast_unsigned()) {
            if action == Action::Insert {
                high += 1;
            } else if action == Action::Delete {
                high -= 1;
            }

            if DataBlock(self.page(id)).is_data() {
                self.lock(id, low, high);
                return Some(id);
            }

            // Anything that is not a data block must be a pointer block.
            if !PointerBlock(self.page(id)).is_pointer() {
                self.put(id, false);
                host.fault(Fault::PointerBlockId(1));
                return self.find_line_failed(action, host);
            }

            let top = self.stack_push();
            let frame = InfoPtr {
                ip_bnum: bnum,
                ip_low: low,
                ip_high: high,
                ip_index: -1, // index not known yet
            };
            self.stack_set(top, frame);

            let mut dirty = false;
            let pointers = PointerBlock(self.page(id));
            let count = usize::from(pointers.count());
            let mut idx = 0;
            for t in pointers.line_counts() {
                low += t;
                if low > lnum {
                    break;
                }
                idx += 1;
            }

            if idx >= count {
                // Past the end: the tree disagrees with the line count.
                let line_count = self.ml_line_count;
                self.put(id, false);
                host.fault(if lnum > line_count {
                    Fault::PastTheEnd(i64::from(lnum) - i64::from(line_count))
                } else {
                    Fault::LineCountWrong(bnum)
                });
                return self.find_line_failed(action, host);
            }

            let entry = pointers.entry(idx);
            self.stack_set_index(top, c_int::try_from(idx).expect("an entry of one block"));
            bnum = entry.pe_bnum;
            page_count = entry.pe_page_count;
            high = low - 1;
            low -= entry.pe_line_count;

            // A negative block number is one that has not been written yet;
            // it may since have been given a real one.
            if bnum < 0 {
                let renumbered = self.memfile().trans_del(bnum);
                if bnum != renumbered {
                    bnum = renumbered;
                    PointerBlock(self.page_mut(id)).set_bnum(idx, bnum);
                    dirty = true;
                }
            }

            if action == Action::Delete {
                PointerBlock(self.page_mut(id)).add_line_count(idx, -1);
                dirty = true;
            } else if action == Action::Insert {
                PointerBlock(self.page_mut(id)).add_line_count(idx, 1);
                dirty = true;
            }
            self.put(id, dirty);
        }

        self.find_line_failed(action, host)
    }

    /// The walk failed. For a delete or an insert the counts on the way
    /// down were already adjusted for a line that will not be inserted or
    /// deleted after all, so put them back.
    #[cold]
    fn find_line_failed(&mut self, action: Action, host: &mut impl Host) -> Option<BlockId> {
        if action == Action::Delete {
            self.lineadd(1, host);
        } else if action == Action::Insert {
            self.lineadd(-1, host);
        }
        self.stack_clear();
        None
    }

    /// Add `count` (negative to subtract) to the line count of every pointer
    /// block on the stack, and to the stack entries themselves.
    ///
    /// This is the repair path: when an insert or delete fails part way down,
    /// the pointer blocks have already been updated for it.
    pub(crate) fn lineadd(&mut self, count: c_int, host: &mut impl Host) {
        let depth = self.stack_len();
        self.lineadd_depth(count, depth, host);
    }

    /// [`Self::lineadd`] over the bottom `depth` entries of the stack only.
    ///
    /// The two callers that repair a *pointer* block have already put the entry
    /// they are working on back on the stack, and it must not be corrected
    /// twice; upstream expressed that by dropping `ml_stack_top` for the call
    /// and reading the entry back from above it afterwards, which a `Vec` will
    /// not do.
    ///
    /// # Panics
    /// When `depth` is more than the stack holds.
    pub(crate) fn lineadd_depth(&mut self, count: c_int, depth: usize, host: &mut impl Host) {
        let mut idx = depth;
        while idx > 0 {
            idx -= 1;
            let ip = self.stack_at(idx);
            let Some(id) = self.memfile().get(ip.ip_bnum, 1) else {
                break;
            };
            // Must be a pointer block: it is on the stack.
            let mut pointers = PointerBlock(self.page_mut(id));
            if !pointers.is_pointer() {
                self.put(id, false);
                host.fault(Fault::PointerBlockId(2));
                return;
            }
            pointers.add_line_count(ip.ip_index.cast_unsigned() as usize, count);
            self.stack_add_high(idx, count);
            self.put(id, true);
        }
    }
}

/// The memfile handed out a block under another number than the one a fresh
/// tree puts there: the number the block had to have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WrongBlock(pub BlockNr);

impl<R: Report> MemLine<R> {
    /// Plant the tree of a fresh memline in its memfile, which holds block
    /// zero and nothing else: block one, the root pointer block, and block
    /// two, the data block holding the single empty line every memline
    /// starts with. The memline is then one line long, and empty.
    ///
    /// # Panics
    /// When the memline is closed.
    pub fn plant(&mut self) -> Result<(), WrongBlock> {
        let memfile = self.memfile();
        // Block one: the root pointer block, pointing at the one data block.
        let id = new_pointer_block(memfile);
        if memfile.block_nr(id) != 1 {
            memfile.put(id, false, false);
            return Err(WrongBlock(1));
        }
        let mut pointers = PointerBlock(memfile.page_mut(id));
        pointers.set_count(1);
        // Line count after the insertion below.
        pointers.set_child(0, 2, 1, 1, LineNr::ONE);
        memfile.put(id, true, false);

        // Block two: the first data block, holding one empty line.
        let id = new_data_block(memfile, false, 1);
        if memfile.block_nr(id) != 2 {
            memfile.put(id, false, false);
            return Err(WrongBlock(2));
        }
        let mut data = DataBlock(memfile.page_mut(id));
        let start = data.txt_start() - 1; // at the end of the block
        data.set_txt_start(start);
        data.set_index(0, start);
        data.set_free(data.free() - 1 - INDEX_BYTES);
        data.set_line_count(1);
        data.write(start as usize, &[0]);
        // The data block is not given back, as upstream's is not: it is
        // new, so dirty already, and stays in memory for the memline's life.

        self.ml_line_count = LineNr::ONE;
        self.empty = true;
        Ok(())
    }
}

/// A new, empty data block of `page_count` pages.
///
/// `negative` asks the memfile for a negative block number, which is what an
/// as-yet-unwritten block gets.
pub fn new_data_block<R: Report>(
    memfile: &mut MemFile<R>,
    negative: bool,
    page_count: i64,
) -> BlockId {
    debug_assert!(page_count >= 0);
    let id = memfile.new_block(
        negative,
        c_uint::try_from(page_count).expect("a block's pages"),
    );
    DataBlock(memfile.page_mut(id)).init();
    id
}

/// A new, empty pointer block.
pub fn new_pointer_block<R: Report>(memfile: &mut MemFile<R>) -> BlockId {
    let id = memfile.new_block(false, 1);
    let page_size = memfile.page_size();
    PointerBlock(memfile.page_mut(id)).init(page_size);
    id
}
