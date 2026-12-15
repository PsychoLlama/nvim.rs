//! Inserting and deleting a line: the two operations that change
//! the tree's shape.
//!
//! Everything else in memline reads the tree or rewrites a line in place.
//! These two are where a data block runs out of room and has to be split (and
//! then, possibly, the pointer block above it, all the way to the root), and
//! where a data block empties and has to be unhooked again.
//!
//! Blocks are held by [`BlockId`] across every call that can reach the
//! memfile — a split allocates while the block it splits is locked — and
//! read through views made after the last such call.

use core::ffi::{c_int, c_long, c_uint};

use memfile::{BlockId, BlockNr, Report};
use pos::LineNr;

use crate::offsets::ChunkUpdate;
use crate::{
    APPEND_MARK, APPEND_NEW, Action, DB_MARKED, DataBlock, DataHeader, Fault, HEADER_SIZE, Host,
    INDEX_BYTES, LineError, MemLine, PointerBlock, low32, new_data_block, new_pointer_block,
};

/// How a data block split came out, in the terms the pointer block above it
/// has to be told: two blocks side by side, each with a block number, a line
/// count and a page count.
///
/// The pointer-block walk mutates this as it climbs — once a pointer block
/// itself splits, *it* becomes the left/right pair its own parent must
/// describe.
#[derive(Debug)]
struct SplitBlocks {
    bnum_left: BlockNr,
    bnum_right: BlockNr,
    line_count_left: c_int,
    line_count_right: c_int,
    page_count_left: c_int,
    page_count_right: c_int,
    /// `pe_old_lnum`: which line the block held first when the file was read,
    /// which is all `:recover` has to order blocks by. Zero means "leave the
    /// entry's alone".
    lnum_left: LineNr,
    lnum_right: LineNr,
    /// Lines added to the old block that the pointer blocks above it have not
    /// been told about yet.
    lineadd: c_int,
}

/// The line being inserted, as `ml_append_int` was handed it.
#[derive(Debug)]
struct NewLine<'a> {
    /// The text, the last byte of which is the NUL standing for the line's
    /// newline.
    text: &'a [u8],
    /// [`APPEND_MARK`] and [`APPEND_NEW`].
    flags: c_int,
    /// `text.len()`, measured once.
    len: c_uint,
}

impl<'a> NewLine<'a> {
    fn new(text: &'a [u8], flags: c_int) -> Self {
        let len = c_uint::try_from(text.len()).expect("a line shorter than 4 GiB");
        NewLine { text, flags, len }
    }

    fn len(&self) -> c_uint {
        self.len
    }

    fn marked(&self) -> bool {
        self.flags & APPEND_MARK != 0
    }
}

/// Where in the data block `ml_find_line` returned the new line goes.
#[derive(Debug)]
struct InsertAt {
    /// Index of the line being appended *after*, within the block. Negative
    /// means "in front of the block's first line", which is the `lnum == 0`
    /// case and the "insert at the front of the next block" case.
    db_idx: c_int,
    /// Number of index entries in the block before the insertion.
    line_count: c_int,
}

impl<R: Report> MemLine<R> {
    /// Insert `line` as a new line just after `lnum` (or as line 1, if
    /// `lnum` is 0). `line` holds the text and the NUL standing for its line
    /// break.
    ///
    /// `flags` are [`APPEND_MARK`] and [`APPEND_NEW`].
    #[inline]
    pub fn append(
        &mut self,
        lnum: LineNr,
        line: &[u8],
        flags: c_int,
        host: &mut impl Host,
    ) -> Result<(), LineError> {
        if !self.is_open() {
            return Err(LineError::NoSuchLine);
        }
        let line_count = self.ml_line_count;
        if lnum > line_count {
            return Err(LineError::NoSuchLine);
        }
        host.appending(lnum, line_count);

        let new = NewLine::new(line, flags);
        // Space needed for the text, and then for its index entry too.
        let space_needed = i64::from(new.len()) + i64::from(INDEX_BYTES);

        if !append_to_locked(self, lnum, &new, space_needed) {
            return self.append_by_walk(lnum, &new, space_needed, host);
        }
        self.empty = false;
        self.ml_line_count += 1;
        // The line was inserted below `lnum`.
        self.update_chunks(lnum + 1, new.len().cast_signed(), ChunkUpdate::Added, host);
        Ok(())
    }
}

/// The append nearly every line of a file read makes: into the block that
/// is already locked, which has room for it. This is `ml_find_line`'s
/// locked-block answer and the insert without a split in one, with the
/// page looked up once. Answers false, having changed nothing, when the
/// walk is needed.
#[inline]
fn append_to_locked<R: Report>(
    ml: &mut MemLine<R>,
    lnum: LineNr,
    new: &NewLine,
    space_needed: i64,
) -> bool {
    let (Some(locked), Some(memfile)) = (ml.ml_locked.as_mut(), ml.ml_mfp.as_deref_mut()) else {
        return false;
    };
    // The line `ml_find_line` would be asked for.
    let wanted = if lnum == LineNr::ZERO { 1 } else { lnum.get() };
    if wanted < locked.low.get() || wanted > locked.high.get() {
        return false;
    }
    let mut data = DataBlock(memfile.page_mut(locked.id));
    let header = data.header();
    if i64::from(header.free) < space_needed {
        return false;
    }
    let at = InsertAt {
        db_idx: if lnum == LineNr::ZERO {
            -1
        } else {
            lnum - locked.low
        },
        line_count: locked.high + 1 - locked.low,
    };
    insert_line(&mut data, header, at, new, space_needed);
    // What `ml_find_line`'s answer and the insert tell the locked block.
    locked.lineadd += 1;
    locked.high += 1;
    locked.dirty = true;
    if new.flags & APPEND_NEW == 0 {
        locked.moved = true;
    }
    true
}

impl<R: Report> MemLine<R> {
    /// [`Self::append`] the long way: find the block through the tree, and
    /// split it when it has no room. Out of line, so that the common case
    /// stays a short function.
    #[cold]
    #[inline(never)]
    fn append_by_walk(
        &mut self,
        lnum: LineNr,
        new: &NewLine,
        space_needed: i64,
        host: &mut impl Host,
    ) -> Result<(), LineError> {
        // Find the data block holding the previous line. This also fills the
        // stack with the blocks from the root down, and releases any block
        // that was locked.
        let Some(mut id) = self.find_line(lnum.max(LineNr::ONE), Action::Insert, host) else {
            return Err(LineError::Broken);
        };
        self.empty = false;

        // Index of `lnum` within the block. Negative when the block found was
        // line one's rather than `lnum`'s, which is the `lnum == 0` case.
        let mut db_idx = if lnum == LineNr::ZERO {
            -1
        } else {
            lnum - self.locked_low()
        };
        // Number of index entries in the block before the insertion.
        let mut line_count = self.locked_high() - self.locked_low();
        let mut free = DataBlock(self.page(id)).free();

        // If there is no room here, and this is the last line of the block,
        // and it is not the last line of the file, insert at the front of the
        // *next* block instead — that one may have room, and this keeps a
        // sequential insert from splitting a block per line.
        if i64::from(free) < space_needed && db_idx == line_count - 1 && lnum < self.ml_line_count {
            // The line is not going into the block the walk just charged
            // it to, so take it back off through the block's `lineadd`.
            self.shift_locked(-1);
            let Some(next) = self.find_line(lnum + 1, Action::Insert, host) else {
                return Err(LineError::Broken);
            };
            id = next;
            db_idx = -1;
            line_count = self.locked_high() - self.locked_low();
            free = DataBlock(self.page(id)).free();
        }

        self.ml_line_count += 1;

        let at = InsertAt { db_idx, line_count };
        if i64::from(free) >= space_needed {
            let mut data = DataBlock(self.page_mut(id));
            let header = data.header();
            insert_line(&mut data, header, at, new, space_needed);
            self.locked_is_dirty();
            if new.flags & APPEND_NEW == 0 {
                self.locked_has_moved();
            }
        } else {
            let mut split = self.split_data_block(id, at, lnum, new, space_needed, host);
            if !self.insert_pointer(&mut split, host) {
                return Err(LineError::Broken);
            }
        }

        // The line was inserted below `lnum`.
        self.update_chunks(lnum + 1, new.len().cast_signed(), ChunkUpdate::Added, host);
        Ok(())
    }
}

/// Put the new line into the data block `data`, whose header is `header`
/// and which has room for it, shifting the lines that follow (which live
/// at *lower* offsets) down by its length.
#[inline(always)]
fn insert_line(
    data: &mut DataBlock<&mut [u8]>,
    mut header: DataHeader,
    at: InsertAt,
    new: &NewLine,
    space_needed: i64,
) {
    let InsertAt { db_idx, line_count } = at;
    let len = new.len();
    let old_start = header.txt_start;
    header.txt_start = old_start.wrapping_sub(len);
    header.free = header.free.wrapping_sub(low32(space_needed));
    header.line_count += 1;
    data.set_header(&header);

    // The lines after the new one, whose text moves to the front and whose
    // index entries shift up one slot.
    let following = (line_count - db_idx - 1).max(0).cast_unsigned() as usize;
    // The new line ends where the line it follows starts — the end of the
    // text for the block's first line — or, with no line after it, at the
    // old start of the text.
    let end = if following == 0 {
        old_start
    } else if db_idx < 0 {
        header.txt_end
    } else {
        data.line_start(db_idx.cast_unsigned() as usize)
    };
    data.insert_text(header.txt_start as usize, end as usize, new.text);
    let start = end.wrapping_sub(len);
    let entry = if new.marked() {
        start | DB_MARKED
    } else {
        start
    };
    data.insert_index(
        (db_idx + 1).cast_unsigned() as usize,
        following,
        len.wrapping_neg(),
        entry,
    );
}

/// Put `new` into the data block `data` as its line `slot`, at the front of
/// its text, which has room for it.
fn add_new_line(data: &mut DataBlock<&mut [u8]>, slot: usize, new: &NewLine) {
    let start = data.txt_start().wrapping_sub(new.len());
    data.set_txt_start(start);
    let room = data.free().wrapping_sub(new.len() + INDEX_BYTES);
    data.set_free(room);
    data.set_index(slot, start);
    if new.marked() {
        data.set_marked(slot, true);
    }
    data.write(start as usize, new.text);
}

impl<R: Report> MemLine<R> {
    /// There is no room: allocate a second data block and share the lines
    /// between the two, then hand back what the pointer block above has to be
    /// told.
    ///
    /// The new block goes to the left of the existing one when the insert is at
    /// the very front (`db_idx < 0`); otherwise to the right, taking the lines
    /// that follow the insertion point with it. The new line itself goes in
    /// whichever of the two has room after that — preferring the left, because
    /// that is what makes inserting a run of lines at one place cheap.
    ///
    /// `id` is the locked data block, and stays locked across the allocation
    /// of the new one: the memfile neither moves nor drops a locked block, and
    /// the handle is what is held, not the bytes.
    fn split_data_block(
        &mut self,
        id: BlockId,
        at: InsertAt,
        lnum: LineNr,
        new: &NewLine,
        space_needed_arg: i64,
        host: &mut impl Host,
    ) -> SplitBlocks {
        let InsertAt { db_idx, line_count } = at;
        let page_size = i64::from(self.memfile().page_size());
        let mut space_needed = space_needed_arg;

        let mut data_moved = 0;
        let mut total_moved = 0;
        let lines_moved;
        let in_left;
        if db_idx < 0 {
            // Left block is new, right block is the existing one; nothing
            // moves, and space_needed does not change.
            lines_moved = 0;
            in_left = true;
        } else {
            lines_moved = line_count - db_idx - 1;
            if lines_moved == 0 {
                in_left = false; // put the new line in the right block
            } else {
                let data = DataBlock(self.page(id));
                data_moved = data
                    .line_start(db_idx.cast_unsigned() as usize)
                    .wrapping_sub(data.txt_start())
                    .cast_signed();
                total_moved = data_moved + lines_moved * INDEX_BYTES.cast_signed();
                if i64::from(data.free()) + i64::from(total_moved) >= space_needed {
                    in_left = true;
                    space_needed = i64::from(total_moved);
                } else {
                    in_left = false;
                    space_needed += i64::from(total_moved);
                }
            }
        }

        let header = i64::try_from(HEADER_SIZE).expect("a block header is small");
        let page_count = (space_needed + header + page_size - 1) / page_size;
        let negative = new.flags & APPEND_NEW != 0;
        let new_id = new_data_block(self.memfile(), negative, page_count);

        let (id_left, id_right, mut line_count_left, mut line_count_right) = if db_idx < 0 {
            (new_id, id, 0, line_count)
        } else {
            (id, new_id, line_count, 0)
        };
        let memfile = self.memfile();
        let (bnum_left, bnum_right) = (memfile.block_nr(id_left), memfile.block_nr(id_right));
        let page_count_left = memfile.page_count(id_left).cast_signed();
        let page_count_right = memfile.page_count(id_right).cast_signed();

        {
            let (left_page, right_page) = memfile.pages_mut(id_left, id_right);
            let (mut left, mut right) = (DataBlock(left_page), DataBlock(right_page));

            // The new line may go into the right/new block.
            if !in_left {
                add_new_line(&mut right, 0, new);
                line_count_right += 1;
            }

            // Lines after the insertion point move from the left/old block to
            // the right/new one.
            if lines_moved != 0 {
                let room = right.txt_start().wrapping_sub(data_moved.cast_unsigned());
                right.set_txt_start(room);
                right.set_free(right.free().wrapping_sub(total_moved.cast_unsigned()));
                let (from, to) = (left.txt_start() as usize, right.txt_start() as usize);
                let n = data_moved.cast_unsigned() as usize;
                right.raw_mut()[to..to + n].copy_from_slice(&left.raw_mut()[from..from + n]);
                // How far the text shifted, and so how much every index entry
                // that came with it has to shift.
                let offset = right.txt_start().wrapping_sub(left.txt_start());
                left.set_txt_start(left.txt_start().wrapping_add(data_moved.cast_unsigned()));
                left.set_free(left.free().wrapping_add(total_moved.cast_unsigned()));

                let (from, to) = (
                    (db_idx + 1).cast_unsigned() as usize,
                    line_count_right.cast_unsigned() as usize,
                );
                right.copy_index_from(
                    &left,
                    from,
                    to,
                    lines_moved.cast_unsigned() as usize,
                    offset,
                );
                line_count_right += lines_moved;
                line_count_left -= lines_moved;
            }

            // The new line may go into the left (old or new) block.
            if in_left {
                add_new_line(&mut left, line_count_left.cast_unsigned() as usize, new);
                line_count_left += 1;
            }

            left.set_line_count(c_long::from(line_count_left));
            right.set_line_count(c_long::from(line_count_right));
        }

        let (lnum_left, lnum_right) = if db_idx < 0 {
            (lnum + 1, LineNr::ZERO) // left block is new
        } else if in_left {
            (LineNr::ZERO, lnum + 2) // right block is new
        } else {
            (LineNr::ZERO, lnum + 1)
        };

        // Release the two data blocks. The new one already has a correct
        // block number; the old one (still locked) gets a positive one
        // if it changed and this is not a file being read in for the first
        // time.
        if lines_moved != 0 || in_left {
            self.locked_is_dirty();
        }
        if new.flags & APPEND_NEW == 0 && db_idx >= 0 && in_left {
            self.locked_has_moved();
        }
        self.put(new_id, true);

        // Flush the old data block. The lines it owes the pointer blocks
        // above it go with it, because they are about to be paid by hand.
        let lineadd = self.take_locked_lineadd();
        let _ = self.find_line(LineNr::ZERO, Action::Flush, host);

        SplitBlocks {
            bnum_left,
            bnum_right,
            line_count_left,
            line_count_right,
            page_count_left,
            page_count_right,
            lnum_left,
            lnum_right,
            lineadd,
        }
    }

    /// Walk back up the stack replacing the entry that described the block that
    /// was split with the two that describe its halves, splitting pointer blocks
    /// on the way whenever one is full.
    ///
    /// Returns false if a block could not be read, in which case the append
    /// fails.
    fn insert_pointer(&mut self, split: &mut SplitBlocks, host: &mut impl Host) -> bool {
        let mut stack_idx = c_int::try_from(self.stack_len()).expect("a tree's depth") - 1;
        while stack_idx >= 0 {
            let ip = self.stack_at(stack_idx.cast_unsigned() as usize);
            let pb_idx = ip.ip_index;
            let Some(mut id) = self.memfile().get(ip.ip_bnum, 1) else {
                return false;
            };
            let pointers = PointerBlock(self.page(id));
            let (is_pointer, has_room) = (
                pointers.is_pointer(),
                pointers.count() < pointers.count_max(),
            );
            if !is_pointer {
                host.fault(Fault::PointerBlockId(3));
                self.put(id, false);
                return false;
            }

            if has_room {
                self.pointer_add_entry(
                    id,
                    pb_idx.cast_unsigned() as usize,
                    split,
                    stack_idx.cast_unsigned() as usize,
                    host,
                );
                return true;
            }

            // The pointer block is full: split it, and go round again to give
            // *its* parent the two halves.
            let new_id = self.split_pointer_block(&mut id, &mut stack_idx);

            // Move the entries after the current one into the new block; if
            // there are none, the new entry itself goes there.
            let pb_idx = pb_idx.cast_unsigned() as usize;
            let memfile = self.memfile();
            let (page, page_new) = memfile.pages_mut(id, new_id);
            let (mut pointers, mut new_pointers) = (PointerBlock(page), PointerBlock(page_new));
            let total_moved = usize::from(pointers.count()) - pb_idx - 1;
            if total_moved != 0 {
                new_pointers.write_entries(0, pointers.entry_bytes(pb_idx + 1, total_moved));
                let moved = u16::try_from(total_moved).expect("entries of one block");
                new_pointers.set_count(moved);
                pointers.set_count(pointers.count() - (moved - 1));
                let (bnum, lines, pages) = (
                    split.bnum_right,
                    split.line_count_right,
                    split.page_count_right,
                );
                pointers.set_child(pb_idx + 1, bnum, lines, pages, split.lnum_right);
            } else {
                new_pointers.set_count(1);
                new_pointers.set_child(
                    0,
                    split.bnum_right,
                    split.line_count_right,
                    split.page_count_right,
                    LineNr::ZERO,
                );
                new_pointers.set_old_lnum(0, split.lnum_right);
            }
            let (bnum, lines, pages) = (
                split.bnum_left,
                split.line_count_left,
                split.page_count_left,
            );
            pointers.set_child(pb_idx, bnum, lines, pages, split.lnum_left);
            split.lnum_left = LineNr::ZERO;
            split.lnum_right = LineNr::ZERO;

            // The two pointer blocks are now the pair the level above has to
            // describe, so recount their lines.
            split.line_count_right = new_pointers.line_total();
            split.line_count_left = pointers.line_total();
            split.bnum_left = memfile.block_nr(id);
            split.bnum_right = memfile.block_nr(new_id);
            split.page_count_left = 1;
            split.page_count_right = 1;
            memfile.put(id, true, false);
            memfile.put(new_id, true, false);
            stack_idx -= 1;
        }

        // Fallen off the bottom of the stack.
        host.fault(Fault::TooManyBlocks);
        self.stack_clear(); // invalidate the stack
        true
    }

    /// The pointer block `id` has room: replace entry `pb_idx` with the two the
    /// split produced, and truncate the stack here.
    fn pointer_add_entry(
        &mut self,
        id: BlockId,
        pb_idx: usize,
        split: &SplitBlocks,
        stack_idx: usize,
        host: &mut impl Host,
    ) {
        let mut pointers = PointerBlock(self.page_mut(id));
        let count = usize::from(pointers.count());
        if pb_idx + 1 < count {
            pointers.move_entries(pb_idx + 1, pb_idx + 2, count - pb_idx - 1);
        }
        pointers.set_count(pointers.count().wrapping_add(1));

        let (bnum, lines, pages) = (
            split.bnum_left,
            split.line_count_left,
            split.page_count_left,
        );
        pointers.set_child(pb_idx, bnum, lines, pages, split.lnum_left);
        let (bnum, lines, pages) = (
            split.bnum_right,
            split.line_count_right,
            split.page_count_right,
        );
        pointers.set_child(pb_idx + 1, bnum, lines, pages, split.lnum_right);

        self.put(id, true);
        self.stack_truncate(stack_idx + 1); // truncate the stack

        if split.lineadd != 0 {
            // Fix the line count in the rest of the blocks on the stack, and
            // then the stack entry itself -- which stays on the stack, so
            // the walk has to stop below it.
            self.lineadd_depth(split.lineadd, stack_idx, host);
            self.stack_add_high(stack_idx, split.lineadd);
        }
    }

    /// Allocate the pointer block that `*id`'s entries will be shared with.
    ///
    /// Block 1 is the root and cannot move, so when *it* fills the tree gains a
    /// level instead: block 1's entries go into a fresh block, block 1 is left
    /// pointing at that one alone, and the new block is what gets split. That can
    /// only happen at the bottom of the stack, and `stack_idx` is bumped so the
    /// loop comes back to block 1 afterwards.
    fn split_pointer_block(&mut self, id: &mut BlockId, stack_idx: &mut c_int) -> BlockId {
        // Where `*id`'s own stack entry is; `stack_idx` moves below.
        let ip = (*stack_idx).cast_unsigned() as usize;
        loop {
            let new_id = new_pointer_block(self.memfile());
            let line_count = self.ml_line_count;
            let memfile = self.memfile();
            if memfile.block_nr(*id) != 1 {
                return new_id;
            }

            // Both blocks are whole pages of the same size, and the new one
            // cannot be block 1.
            let bnum_new = memfile.block_nr(new_id);
            let (root_page, new_page) = memfile.pages_mut(*id, new_id);
            new_page.copy_from_slice(root_page);
            let mut root = PointerBlock(root_page);
            root.set_count(1);
            // Block 1 now holds exactly one entry, and this is it.
            let mut root = PointerBlock(memfile.page_mut(*id));
            root.set_bnum(0, bnum_new);
            root.set_line_count(0, line_count.get());
            root.set_old_lnum(0, LineNr::ONE);
            root.set_page_count(0, 1);
            memfile.put(*id, true, false); // release block 1
            *id = new_id; // the new block is the one to split
            self.stack_set_index(ip, 0);
            *stack_idx += 1; // do block 1 again later
        }
    }

    /// Delete line `lnum`.
    ///
    /// The last line of a memline stays: asked for it, this answers
    /// [`LineError::NoSuchLine`] and the holder puts an empty line in its
    /// place instead.
    pub fn delete(&mut self, lnum: LineNr, host: &mut impl Host) -> Result<(), LineError> {
        if self.ml_line_count == LineNr::ONE {
            return Err(LineError::NoSuchLine);
        }
        host.deleting(lnum);

        // Find the data block holding the line. This also fills the stack
        // with the blocks from the root down, and releases any locked block.
        // Line 0 is line 1's block, where upstream went on to delete whatever
        // index entry -1 -- the block's own header -- said; it is refused.
        if !self.is_open() || lnum < LineNr::ONE {
            return Err(LineError::NoSuchLine);
        }
        let Some(id) = self.find_line(lnum, Action::Delete, host) else {
            return Err(LineError::Broken);
        };

        // Number of index entries in the block before the delete. The +2 (not
        // +1) is because the walk already took one off the block's `high`.
        let count = (self.locked_high() - self.locked_low() + 2).cast_unsigned() as usize;
        let idx = (lnum - self.locked_low()).cast_unsigned() as usize;

        let count_before = self.ml_line_count;
        self.ml_line_count -= 1;

        let data = DataBlock(self.page(id));
        let line_start = data.line_start(idx);
        // The text runs to where the line before it in the block starts, or
        // to the end of the block for its first line.
        let line_size = data.line_end(idx).wrapping_sub(line_start).cast_signed();

        // A line always holds its terminating NL internally, as a NUL, even
        // with 'noeol'.
        debug_assert!(line_size >= 1);
        let text = data.text(
            line_start as usize,
            (line_start as usize + line_size.cast_unsigned() as usize) - 1,
        );
        host.deleted(text, count_before);

        if count == 1 {
            // The block held only this line, so it goes away, and with it the
            // entry pointing at it — and if that empties its pointer block,
            // that one too, up to the root if need be.
            if !self.free_data_block(id, host) {
                return Err(LineError::Broken);
            }
        } else {
            // Move the text of the following lines forward over the deleted
            // one, and their index entries back over its entry.
            let mut data = DataBlock(self.page_mut(id));
            let mut header = data.header();
            let text_start = header.txt_start;
            let size = line_size.cast_unsigned();
            data.move_bytes(
                text_start as usize,
                (text_start + size) as usize,
                (line_start - text_start) as usize,
            );
            data.move_index(idx + 1, idx, count - 1 - idx, size);

            header.free = header.free.wrapping_add(size + INDEX_BYTES);
            header.txt_start = text_start.wrapping_add(size);
            header.line_count -= 1;
            data.set_header(&header);

            // Mark the block dirty, and make sure it reaches the file so a
            // recovery sees the delete.
            self.locked_has_moved();
        }

        self.update_chunks(lnum, line_size, ChunkUpdate::Deleted, host);
        Ok(())
    }

    /// The data block `id` has emptied: free it and unhook it from the pointer
    /// block above, recursing upwards while that empties pointer blocks too.
    ///
    /// Returns false if a block could not be read.
    fn free_data_block(&mut self, id: BlockId, host: &mut impl Host) -> bool {
        // Free the data block; the lines it owes the pointer blocks above it
        // survive it, and are paid below.
        self.memfile().free_block(id);
        let locked_lineadd = self.forget_locked();

        // The stack is invalid until one of the pointer blocks on it survives
        // the unhooking; upstream said so by dropping `ml_stack_top` to zero
        // on the way in and putting it back on the way out, which a `Vec`
        // cannot do without losing the entries it is still reading. The
        // length is only cut once the answer is known.
        let mut stack_idx = self.stack_len();
        while stack_idx > 0 {
            stack_idx -= 1;
            let ip = self.stack_at(stack_idx);
            let idx = ip.ip_index.cast_unsigned() as usize;
            let Some(id) = self.memfile().get(ip.ip_bnum, 1) else {
                self.stack_clear();
                return false;
            };
            let mut pointers = PointerBlock(self.page_mut(id));
            if !pointers.is_pointer() {
                host.fault(Fault::PointerBlockId(4));
                self.put(id, false);
                self.stack_clear();
                return false;
            }
            let count = pointers.count().wrapping_sub(1);
            pointers.set_count(count);
            let count = usize::from(count);
            if count == 0 {
                // This pointer block is empty now too.
                self.memfile().free_block(id);
                continue;
            }

            if count != idx {
                // Move the entries after the deleted one down.
                pointers.move_entries(idx + 1, idx, count - idx);
            }
            self.put(id, true);

            // This block stays on the stack and everything below it is gone.
            self.stack_truncate(stack_idx + 1);
            // Fix the line count in the rest of the blocks on the stack --
            // below this one, which is corrected by hand right after.
            if locked_lineadd != 0 {
                self.lineadd_depth(locked_lineadd, stack_idx, host);
                self.stack_add_high(stack_idx, locked_lineadd);
            }
            return true;
        }
        // Every pointer block on the way up emptied as well.
        self.stack_clear();
        true
    }
}
