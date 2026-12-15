//! Blocks of memory that can be parked in a file — the swap file's
//! allocator, and the only thing that ever touches a `.swp` page.
//!
//! A memfile is a sequence of fixed-size pages. Its owner (the editor's
//! memline, a B-tree of lines) asks for a block of one or more pages, fills
//! it, and hands it back; the memfile decides whether that block lives in
//! memory, in the file, or both. Everything above this crate addresses
//! blocks by number and never sees an offset.
//!
//! ```
//! use memfile::{MemFile, Silent};
//!
//! let mut memfile = MemFile::in_memory(Silent);
//! let id = memfile.new_block(false, 1);
//! memfile.page_mut(id)[0] = 7;
//! memfile.put(id, true, false);
//! // Blocks are found again by number: this was the first, so number 0.
//! let again = memfile.get(0, 1).expect("block 0 is in memory");
//! assert_eq!(memfile.page(again)[0], 7);
//! memfile.put(again, false, false);
//! ```
//!
//! # What the owner supplies
//!
//! A memfile says nothing to anyone itself. A failure worth a message goes
//! to the [`Report`] it was made with, at the point it happens;
//! [`MemFile::sync`] asks a closure between blocks whether to stop; and the
//! file is the owner's to close ([`MemFile::into_parts`]), to flush
//! ([`MemFile::file`]) and to name in full ([`SwapName`]).
//!
//! # Block numbers
//!
//! A non-negative block number *is* the page number in the file: block `n`
//! starts at `n * page_size`. Negative numbers are blocks that have never
//! been written, handed out counting down from −1. When such a block finally
//! reaches the file it gets a fresh non-negative number, and the old-to-new
//! mapping is remembered in `mf_trans` until its one reader —
//! [`MemFile::trans_del`] — collects it. That is why a pointer block on disk can
//! still name a negative child: the parent was written first.
//!
//! # What lives where
//!
//! * `used` — every block currently in memory, owned. A block is reached by
//!   a [`BlockId`], a handle that stays good while the block is in memory —
//!   across further [`MemFile::get`]s, across renumbering, across the table
//!   reordering itself — and that names *no* block once it has been freed or
//!   released: using it then is a panic, not a read of whatever took its
//!   place. Callers that hold a block across calls hold the handle, never
//!   the bytes.
//! * `free` — page runs inside the file that no block uses any more, as
//!   a stack. Upstream threads these through the `bh_data` field of the
//!   headers it keeps alive; there is nothing in a free block but its
//!   number and length, so this keeps only that.
//! * `trans` — the negative-to-positive renumbering above.
//!
//! A block's pages are a `Box<[u8]>`, and [`MemFile::page`] and
//! [`MemFile::page_mut`] are how anyone sees them: as bytes, which the
//! owner's typed views read and write field by field. Nothing outside
//! this crate is handed a page's address.
//!
//! # Order is load-bearing
//!
//! `used` iterates in insertion order and removal swaps the last block
//! into the hole — the same dense-array behaviour the khash-derived
//! `PMap(i64)` this replaced had. [`MemFile::sync`] writes blocks in that
//! order (and the order decides which block's bytes fill a gap in the file,
//! so it is visible in the swap file), [`MemFile::get`] moves the block it
//! hands out to the end, and [`MemFile::release_unlocked`] walks the table
//! by index while removing from it.

#![forbid(unsafe_code)]

mod file;
mod report;
mod table;

pub use file::{Access, OpenError, SwapName};
pub use report::{Failure, Report, Silent};
pub use table::BlockId;
use table::{BlockHdr, BlockTable};

use core::cell::Cell;
use core::hash::{BuildHasherDefault, Hasher};
use core::num::NonZeroU64;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU64, Ordering};
use globalcell::Emergency;
use std::collections::HashMap;
use std::ffi::CString;
use std::fs::File;
use std::io::{ErrorKind, Read as _, Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::MetadataExt as _;

/// A swap-file operation that did not complete.
///
/// It carries nothing because there is nothing left to say: every reason
/// worth a message has already gone to the [`Report`] ([`Failure`]).
/// The two silent reasons are the same answer for the same purpose — there
/// is no swap file, so the block cannot go anywhere and the caller must keep
/// it in memory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SwapFailed;

/// Whether a memfile has blocks that are not on disk, and whether they may
/// be written yet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dirty {
    /// Everything is on disk.
    No,
    /// Something is not, and the next sync should write it.
    Yes,
    /// Something is not, but writing it now would put a half-finished
    /// change in the swap file.
    YesNoSync,
}

/// Which dirty blocks a [`MemFile::sync`] writes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    /// The ones that already have a place in the file.
    Filed,
    /// Every one: a memory-only block is given its place first.
    All,
    /// Block zero and nothing else.
    ZeroOnly,
}

/// The block is locked in memory: a caller is holding it.
const BH_LOCKED: u32 = 2;
/// The block has changed since it was last written.
const BH_DIRTY: u32 = 1;

/// Page size to use when the device will not say.
pub const DEFAULT_PAGE_SIZE: u32 = 4096;
/// A device block size outside this range is not believed.
pub const MIN_PAGE_SIZE: u32 = 1048;
/// The largest page a memfile picks for itself.
pub const MAX_PAGE_SIZE: u64 = 50000;

/// A run of pages in the file that no block uses.
#[derive(Debug)]
struct FreeBlock {
    bnum: BlockNr,
    page_count: u32,
}

/// splitmix64's finaliser: a bijection on `u64` after which every input bit
/// reaches every output bit.
const fn splitmix64_mix(x: u64) -> u64 {
    let x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    let x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// Mixes a block number so the top bits — which the hash table probes
/// first — depend on all of it. Block numbers are small and consecutive,
/// which the identity hash spreads badly and SipHash costs too much for.
#[derive(Default, Debug)]
struct BlockNrHasher(u64);

impl Hasher for BlockNrHasher {
    fn write_i64(&mut self, n: i64) {
        self.0 = splitmix64_mix(n.cast_unsigned());
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_i64(
                self.0
                    .cast_signed()
                    .wrapping_mul(31)
                    .wrapping_add(i64::from(b)),
            );
        }
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

type BlockMap<V> = HashMap<BlockNr, V, BuildHasherDefault<BlockNrHasher>>;

/// A memory file: the blocks of one buffer's swap file, and the file.
///
/// Generic over where its failures go ([`Report`]). It is dropped whole,
/// or taken apart by [`MemFile::into_parts`] when the file is the owner's
/// to close.
#[derive(Debug)]
pub struct MemFile<R: Report = Silent> {
    /// Where failures go.
    report: R,
    /// Name of the swap file, as given, or `None` for memory only. Private:
    /// readers go through [`MemFile::fname`], which is all any of them need.
    fname: Option<CString>,
    /// The same name, as a full path. Only [`MemFile::make_name_full`]
    /// ever reads it.
    ffname: Option<CString>,
    /// The open swap file, or `None` for memory only.
    file: Option<File>,
    /// How `file` was opened, for reopening it.
    access: Access,
    /// `file` was lost and should be reopened on the next write.
    reopen_on_write: bool,
    /// Blocks in memory. See the module docs.
    used: BlockTable,
    /// Unused page runs in the file, most recently freed last.
    free: Vec<FreeBlock>,
    /// Negative block number to the file block number it was given.
    trans: BlockMap<BlockNr>,
    /// Highest file block number handed out, plus one.
    blocknr_max: BlockNr,
    /// Lowest memory-only block number handed out, minus one.
    blocknr_min: BlockNr,
    /// How many memory-only block numbers are outstanding.
    neg_count: BlockNr,
    /// How many pages the file holds.
    infile_count: BlockNr,
    /// How many bytes a page is.
    page_size: u32,
    dirty: Dirty,
    /// How many [`MemPin`]s are out on the memfile. While any is, a block a
    /// line was lent from is neither written, nor freed, nor released, and
    /// the memfile is not dropped.
    pins: u32,
    /// How many lines of this memfile's memline are lent out as
    /// borrowed text. While any is, the owner lends the memline
    /// to no walk, so its line cache --
    /// the text the guards point into -- neither refills nor changes, and
    /// the memfile is not dropped. Counted here, in the memfile's own box,
    /// rather than beside the buffer: a buffer's whole value can be swapped
    /// with another's under two edits, and the count has to go wherever the
    /// lent text goes.
    lent_texts: Cell<u32>,
    /// Which memfile this is, for a [`MemPin`] to be checked against: unique
    /// for the run, and moved with the rest of the value, so a memfile
    /// swapped or replaced under a pin is told apart from the pinned one
    /// even at the same address.
    id: NonZeroU64,
    /// The current pin: a block whose `lent_in` equals it is lent. Moves on
    /// each time the last pin goes, which un-lends every block at once.
    lend_epoch: u64,
}

impl<R: Report> Drop for MemFile<R> {
    fn drop(&mut self) {
        // Not a second panic while one unwinds: that one already ends the
        // process.
        if (self.pins != 0 || self.lent_texts.get() != 0) && !std::thread::panicking() {
            lent_page_changed();
        }
    }
}

/// A block a running match holds a line of was about to change or go.
#[cold]
#[inline(never)]
#[track_caller]
fn lent_page_changed() -> ! {
    panic!("a buffer line a running match holds is changed or freed under it");
}

/// One pin on one memfile ([`MemFile::pin`]), given back by
/// [`MemFile::unpin`]: not `Clone`, and made nowhere else, so the memfile's
/// pin count is at least the number of these alive -- what makes a page
/// lent under one ([`MemFile::lend_page`]) stay put for as long as it is
/// borrowed. One dropped without being given back leaves its memfile pinned
/// for good: lent pages are then never changed, and dropping the memfile
/// panics.
#[derive(Debug)]
pub struct MemPin {
    memfile: NonZeroU64,
}

/// A memfile id no memfile has had.
fn next_memfile_id() -> NonZeroU64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NonZeroU64::new(NEXT.fetch_add(1, Ordering::Relaxed)).expect("fewer than 2^64 memfiles")
}

/// A pin used on a memfile other than the one it was taken on.
#[cold]
#[inline(never)]
#[track_caller]
fn pin_of_another_memfile() -> ! {
    panic!("a memfile pin was used on another memfile: the pinned one was swapped or replaced")
}

impl<R: Report> MemFile<R> {
    /// A memory-only memfile, with no swap file: what every memline starts
    /// as (upstream's `mf_open(NULL, 0)`, which cannot fail).
    pub fn in_memory(report: R) -> Box<Self> {
        Box::new(MemFile {
            report,
            fname: None,
            ffname: None,
            file: None,
            access: Access::ReadOnly,
            reopen_on_write: false,
            used: BlockTable::default(),
            free: Vec::new(),
            trans: HashMap::default(),
            blocknr_max: 0,
            blocknr_min: -1,
            neg_count: 0,
            infile_count: 0,
            page_size: DEFAULT_PAGE_SIZE,
            dirty: Dirty::No,
            pins: 0,
            lend_epoch: 1,
            lent_texts: Cell::new(0),
            id: next_memfile_id(),
        })
    }

    /// Open an existing swap file, or create one, as upstream's `mf_open`
    /// with a name.
    ///
    /// # Errors
    /// When the file cannot be opened; nothing goes to `report`.
    pub fn open(name: SwapName, access: Access, report: R) -> Result<Box<Self>, OpenError> {
        let mut memfile = MemFile::in_memory(report);
        memfile.do_open(name, access)?;

        // Match the page size to the device's block size when we can: it
        // makes every read and write a whole number of device blocks.
        let blocksize = memfile.file.as_ref().and_then(|file| file.metadata().ok());
        if let Some(blocksize) = blocksize.map(|metadata| metadata.blksize())
            && (u64::from(MIN_PAGE_SIZE)..=MAX_PAGE_SIZE).contains(&blocksize)
            && let Ok(blocksize) = u32::try_from(blocksize)
        {
            memfile.page_size = blocksize;
        }

        // When recovering, the real page size comes out of block zero later
        // ([`MemFile::set_page_size`]), so the size used here may
        // be too small and the block count is rounded up.
        let size = if memfile.file.is_none() || access == Access::Create {
            0
        } else {
            memfile.file_size()
        };
        memfile.blocknr_max = pages_in_file(size, memfile.page_size);
        memfile.infile_count = memfile.blocknr_max;
        Ok(memfile)
    }

    /// Whether the swap file is open.
    pub fn has_file(&self) -> bool {
        self.file.is_some()
    }

    /// How long the swap file is, or −1 when it cannot be told. Leaves the
    /// file positioned at its end, as upstream's `lseek` did.
    pub fn file_size(&self) -> i64 {
        let end = self
            .file
            .as_ref()
            .and_then(|mut file| file.seek(SeekFrom::End(0)).ok());
        end.and_then(|end| i64::try_from(end).ok()).unwrap_or(-1)
    }

    /// Give a memory-only memfile a swap file, newly created.
    ///
    /// # Errors
    /// When the file cannot be created: the memfile stays memory only.
    pub fn open_file(&mut self, name: SwapName) -> Result<(), OpenError> {
        self.do_open(name, Access::Create)?;
        self.dirty = Dirty::Yes;
        Ok(())
    }

    /// Take the memfile apart, releasing every block: the swap file, still
    /// open, and the name it was given, for the owner to close and to
    /// delete (or not).
    ///
    /// # Panics
    /// While anything has the memfile pinned or a line of it lent.
    #[expect(
        clippy::boxed_local,
        reason = "a memfile lives in the box its constructors made: lent text points into it"
    )]
    pub fn into_parts(mut self: Box<Self>) -> (Option<File>, Option<CString>) {
        (self.file.take(), self.fname.take())
        // Dropping the memfile drops every block it still owns.
    }

    /// The open swap file, for what a memfile does not do to it: `fsync`,
    /// `fchown`.
    pub fn file(&self) -> Option<&File> {
        self.file.as_ref()
    }

    /// Take the swap file away, still open, keeping the blocks and the
    /// name: the first half of deleting it under a live memfile.
    pub fn take_file(&mut self) -> Option<File> {
        self.file.take()
    }

    /// How many bytes a page is.
    pub fn page_size(&self) -> u32 {
        self.page_size
    }

    /// Whether there are blocks the file does not have yet.
    pub fn dirty(&self) -> Dirty {
        self.dirty
    }

    /// Say whether there are blocks the file does not have yet, and whether
    /// a sync may write them.
    pub fn set_dirty(&mut self, state: Dirty) {
        self.dirty = state;
    }

    /// One past the highest file block number handed out.
    pub fn blocknr_max(&self) -> BlockNr {
        self.blocknr_max
    }

    /// Say the file holds `pages` pages, all of them handed out: what the
    /// file's length comes to once block zero of a swap file being
    /// recovered has said the real page size.
    pub fn set_pages_in_file(&mut self, pages: BlockNr) {
        self.blocknr_max = pages;
        self.infile_count = pages;
    }

    /// Set the page size, once block zero of an existing swap file has said
    /// what it really is.
    pub fn set_page_size(&mut self, new_size: u32) {
        self.page_size = new_size;
    }

    /// Allocate a new block of `page_count` pages and lock it.
    ///
    /// `negative` asks for a memory-only block number, which is what data
    /// blocks get: they are written last, so their numbers are handed out last.
    pub fn new_block(&mut self, negative: bool, page_count: u32) -> BlockId {
        let mut block = BlockHdr::new(self.page_size, page_count);
        // Reuse a free run if one is long enough, otherwise take the next
        // number from whichever end this block belongs to.
        if let Some(free) = self.free.last_mut()
            && !negative
            && free.page_count >= page_count
        {
            block.bnum = free.bnum;
            if free.page_count > page_count {
                free.bnum += BlockNr::from(page_count);
                free.page_count -= page_count;
            } else {
                self.free.pop();
            }
        } else if negative {
            block.bnum = self.blocknr_min;
            self.blocknr_min -= 1;
            self.neg_count += 1;
        } else {
            block.bnum = self.blocknr_max;
            self.blocknr_max += BlockNr::from(page_count);
        }

        block.flags = BH_LOCKED | BH_DIRTY; // a new block is always dirty
        self.dirty = Dirty::Yes;
        self.used.insert(block)
    }

    /// Find block `nr`, reading it from the file if it is not in memory, and
    /// lock it. `None` if there is no such block.
    ///
    /// A negative `nr` must go through [`MemFile::trans_del`] first.
    pub fn get(&mut self, nr: BlockNr, page_count: u32) -> Option<BlockId> {
        if nr >= self.blocknr_max || nr <= self.blocknr_min {
            return None;
        }

        // Handing a block out moves it to the end of the sync order.
        let id = match self.used.find(nr) {
            Some(id) => {
                self.used.move_to_end(id);
                id
            }
            None => {
                // Not in memory. Only a block the file holds can be read
                // back; a memory-only one is simply gone.
                if nr < 0 || nr >= self.infile_count || page_count == 0 {
                    return None;
                }
                let mut block = BlockHdr::new(self.page_size, page_count);
                block.bnum = nr;
                self.read(&mut block).ok()?;
                self.used.insert(block)
            }
        };
        self.used.block_mut(id).flags |= BH_LOCKED;
        Some(id)
    }

    /// The block numbered `nr` if it is already in memory.
    ///
    /// Unlike [`MemFile::get`] this neither reads the file, nor locks the
    /// block, nor moves it in the sync order. The owner uses it to amend
    /// block zero where it lies.
    pub fn find(&self, nr: BlockNr) -> Option<BlockId> {
        self.used.find(nr)
    }

    /// The bytes of block `id`: `page_count` pages, starting at the block's
    /// first byte.
    ///
    /// # Panics
    /// When `id` names a block that is no longer in memory.
    #[inline]
    pub fn page(&self, id: BlockId) -> &[u8] {
        &self.used.block(id).data
    }

    /// [`MemFile::page`], writable.
    ///
    /// # Panics
    /// Also when a running match holds a line of the block
    /// ([`MemFile::lend_page`]).
    #[inline]
    #[track_caller]
    pub fn page_mut(&mut self, id: BlockId) -> &mut [u8] {
        self.refuse_if_lent(id);
        &mut self.used.block_mut(id).data
    }

    /// [`MemFile::page`], for a line handed to a running match: the block
    /// counts as lent until the last pin goes ([`MemFile::unpin`]), and
    /// until then [`MemFile::page_mut`], [`MemFile::pages_mut`],
    /// [`MemFile::resize_page`] and [`MemFile::free_block`] refuse it,
    /// [`MemFile::release_unlocked`] keeps it, and dropping the memfile
    /// panics. So the bytes answered stay where they are, unchanged, for as
    /// long as `pin` is out: the bytes are a boxed allocation of their own
    /// (`table.rs`), so an owner may
    /// hand them out for `pin`'s borrow rather than this memfile's.
    ///
    /// # Panics
    /// When `pin` is another memfile's (one compare, always on: this is on
    /// the per-line path of every search).
    #[inline]
    #[track_caller]
    pub fn lend_page(&self, id: BlockId, pin: &MemPin) -> &[u8] {
        if pin.memfile != self.id {
            pin_of_another_memfile();
        }
        let block = self.used.block(id);
        block.lent_in.set(self.lend_epoch);
        &block.data
    }

    /// Pin the memfile: pages lent under the answer stay put until it is
    /// given back ([`MemFile::unpin`]).
    pub fn pin(&mut self) -> MemPin {
        self.pins = self.pins.checked_add(1).expect("fewer than 2^32 pins");
        MemPin { memfile: self.id }
    }

    /// Give back one [`MemFile::pin`]. The last one un-lends every page.
    ///
    /// # Panics
    /// When `pin` is another memfile's.
    #[track_caller]
    pub fn unpin(&mut self, pin: MemPin) {
        if pin.memfile != self.id {
            pin_of_another_memfile();
        }
        self.pins = self.pins.checked_sub(1).expect("an unpin has its pin");
        if self.pins == 0 {
            self.lend_epoch += 1;
        }
    }

    /// Count one more line lent out, answering
    /// the count for the lender to give back when the line is returned.
    #[inline(always)]
    #[track_caller]
    pub fn lend_text(&self) -> NonNull<Cell<u32>> {
        let count = self.lent_texts.get();
        self.lent_texts
            .set(count.checked_add(1).expect("fewer than 2^32 lent lines"));
        NonNull::from(&self.lent_texts)
    }

    /// Whether a line of this memfile's memline is lent out.
    #[inline(always)]
    pub fn has_lent_text(&self) -> bool {
        self.lent_texts.get() != 0
    }

    /// Whether `pin` is on this memfile.
    pub fn is_pinned_by(&self, pin: &MemPin) -> bool {
        pin.memfile == self.id
    }

    /// Drop every pin, as if each holder had let go: only for the emergency
    /// exits, whose frames holding a pin
    /// never resume, so the swap-file sync may write the blocks they lent.
    pub fn abandon_pins(&mut self, _: &Emergency) {
        self.pins = 0;
        self.lent_texts.set(0);
        self.lend_epoch += 1;
    }

    /// Whether anything has the memfile pinned.
    pub fn is_pinned(&self) -> bool {
        self.pins != 0
    }

    /// Whether a running match holds a line of block `id`.
    #[inline]
    fn is_lent(&self, id: BlockId) -> bool {
        self.pins != 0 && self.used.block(id).lent_in.get() == self.lend_epoch
    }

    /// Panic if block `id` is lent: the one check every write or drop of a
    /// block's bytes makes, a compare while nothing is pinned.
    #[inline(always)]
    #[track_caller]
    fn refuse_if_lent(&self, id: BlockId) {
        if self.is_lent(id) {
            lent_page_changed();
        }
    }

    /// Two different blocks' bytes at once, for copying from one into the
    /// other.
    ///
    /// # Panics
    /// When `a` and `b` are the same block, or either is not in memory.
    pub fn pages_mut(&mut self, a: BlockId, b: BlockId) -> (&mut [u8], &mut [u8]) {
        self.refuse_if_lent(a);
        self.refuse_if_lent(b);
        let (a, b) = self.used.block_pair_mut(a, b);
        (&mut a.data, &mut b.data)
    }

    /// Block `id`'s number: its page number in the file, or a negative one
    /// if it has never been written.
    pub fn block_nr(&self, id: BlockId) -> BlockNr {
        self.used.block(id).bnum
    }

    /// How many pages block `id` spans.
    pub fn page_count(&self, id: BlockId) -> u32 {
        self.used.block(id).page_count
    }

    /// Say block `id` changed without taking it out: what the owner does
    /// to block zero before a sync.
    pub fn mark_dirty(&mut self, id: BlockId) {
        self.used.block_mut(id).flags |= BH_DIRTY;
    }

    /// Grow (or shrink) block `id` to `bytes`, keeping what fits: block zero
    /// of a swap file being recovered was read at a guessed page size.
    pub fn resize_page(&mut self, id: BlockId, bytes: usize) {
        self.refuse_if_lent(id);
        let block = self.used.block_mut(id);
        let mut data = vec![0u8; bytes].into_boxed_slice();
        let keep = bytes.min(block.data.len());
        data[..keep].copy_from_slice(&block.data[..keep]);
        block.data = data;
    }

    /// Release a block held by [`MemFile::get`] or [`MemFile::new_block`].
    ///
    /// `dirty` says it was changed and has to reach the file; `infile` asks
    /// for its file block number to be settled now, which recovery needs so
    /// that a block already on disk can name it.
    pub fn put(&mut self, id: BlockId, dirty: bool, infile: bool) {
        let block = self.used.block_mut(id);
        let mut flags = block.flags;
        if flags & BH_LOCKED == 0 {
            self.report.failed(Failure::NotLocked);
        }
        flags &= !BH_LOCKED;
        if dirty {
            flags |= BH_DIRTY;
            if self.dirty != Dirty::YesNoSync {
                self.dirty = Dirty::Yes;
            }
        }
        self.used.block_mut(id).flags = flags;
        if infile {
            self.trans_add(id);
        }
    }

    /// Give up a block for good. Its pages in the file, if it has any, go
    /// back on the free list, and `id` names nothing from here on.
    pub fn free_block(&mut self, id: BlockId) {
        self.refuse_if_lent(id);
        let block = self.used.remove(id);
        let (bnum, page_count) = (block.bnum, block.page_count);
        drop(block);
        if bnum < 0 {
            // Memory-only numbers are never reused, so they do not belong
            // on the free list.
            self.neg_count -= 1;
        } else {
            self.free.push(FreeBlock { bnum, page_count });
        }
    }

    /// Write out the dirty blocks `scope` names, newest first.
    ///
    /// `stop` is asked after each block written (or failed) whether to
    /// leave the rest for later: a key was typed, an interrupt arrived.
    ///
    /// # Errors
    /// When there is no file or a write failed — which on a full disk is
    /// the common case, so after the first failure only blocks that already
    /// have a place in the file are attempted.
    pub fn sync(&mut self, scope: Scope, mut stop: impl FnMut() -> bool) -> Result<(), SwapFailed> {
        if self.file.is_none() {
            self.dirty = Dirty::No;
            return Err(SwapFailed);
        }

        // Last to first, which makes a half-written file likelier to be
        // consistent. The last block is typically early in the table.
        let mut status = Ok(());
        let mut visited = false;
        let mut i = 0;
        while i < self.used.len() {
            let id = self.used.id_at(i);
            let (bnum, block_flags) = {
                let block = self.used.block(id);
                (block.bnum, block.flags)
            };
            visited = true;
            let syncable = (scope == Scope::All || bnum >= 0)
                && block_flags & BH_DIRTY != 0
                && (status.is_ok() || (bnum >= 0 && bnum < self.infile_count));
            if syncable && !(scope == Scope::ZeroOnly && bnum != 0) {
                if self.write(id).is_err() {
                    if status.is_err() {
                        break; // a second failure: give up
                    }
                    status = Err(SwapFailed);
                }
                if stop() {
                    break;
                }
            }
            i += 1;
        }

        // Everything written means nothing is dirty. So does a failure: the
        // flag is cleared to stop us retrying on every keystroke.
        if !visited || status.is_err() {
            self.dirty = Dirty::No;
        }
        status
    }

    /// Mark every block that has a place in the file dirty, so a freshly
    /// created swap file gets all of them.
    pub fn mark_all_dirty(&mut self) {
        for i in 0..self.used.len() {
            let block = self.used.block_mut(self.used.id_at(i));
            if block.bnum > 0 {
                block.flags |= BH_DIRTY;
            }
        }
        self.dirty = Dirty::Yes;
    }

    /// Drop every block nobody holds (locked, or lent to a running match),
    /// writing the dirty ones out first:
    /// what running out of memory does to each memfile. Answers whether
    /// anything was released. A block that is locked — the one a memline
    /// is holding — stays, and so does its handle.
    pub fn release_unlocked(&mut self) -> bool {
        let mut released = false;
        if self.file.is_none() {
            return released; // nowhere to put them
        }
        let mut i = 0;
        while i < self.used.len() {
            let id = self.used.id_at(i);
            let flags = self.used.block(id).flags;
            // A block a running match holds a line of stays, as the locked
            // one does.
            if flags & BH_LOCKED == 0
                && !self.is_lent(id)
                && (flags & BH_DIRTY == 0 || self.write(id).is_ok())
            {
                // Dropping it releases the block's pages.
                drop(self.used.remove(id));
                released = true;
                // Stay at `i`: removal moved another block into this slot
                // (or that was the last one).
            } else {
                i += 1;
            }
        }
        released
    }

    /// Read a block's pages from the file.
    fn read(&mut self, block: &mut BlockHdr) -> Result<(), SwapFailed> {
        let Some(file) = self.file.as_ref() else {
            return Err(SwapFailed); // there is no file to read
        };

        let page_size = self.page_size;
        let offset = BlockNr::from(page_size) * block.bnum;
        if !seek_to(file, offset) {
            self.report.failed(Failure::ReadSeek);
            return Err(SwapFailed);
        }
        let size = block.data.len();
        if read_once(file, &mut block.data) != Some(size) {
            self.report.failed(Failure::Read);
            return Err(SwapFailed);
        }
        Ok(())
    }

    /// Write a block's pages to the file, extending it as needed.
    ///
    /// The file must have no holes, so writing a block past the end first
    /// fills the space in front of it — with the blocks that belong there,
    /// or, where one of those has been freed, with a copy of this block's
    /// bytes as filler.
    fn write(&mut self, id: BlockId) -> Result<(), SwapFailed> {
        if self.file.is_none() && !self.reopen_on_write {
            return Err(SwapFailed); // there is no file and there never was
        }

        // A memory-only block must be given its place in the file first.
        if self.used.block(id).bnum < 0 {
            self.trans_add(id);
        }

        let page_size = self.page_size;
        loop {
            let target = self.used.block(id).bnum;
            let mut nr = target;
            // The block whose bytes go at `nr`: this one, the one that
            // belongs in front of it, or (`None`) filler, because that one
            // was freed.
            let at = if nr > self.infile_count {
                nr = self.infile_count;
                self.used.find(nr)
            } else {
                Some(id)
            };

            let offset = BlockNr::from(page_size) * nr;
            let page_count = at.map_or(1, |at| self.used.block(at).page_count);
            // Upstream lets this wrap, and a line long enough to overflow it
            // would have overflowed the owner's arithmetic first.
            let size = page_size.wrapping_mul(page_count) as usize;

            for attempt in 1..=2 {
                if let Some(mut file) = self.file.as_ref() {
                    if !seek_to(file, offset) {
                        self.report.failed(Failure::WriteSeek);
                        return Err(SwapFailed);
                    }
                    let data = &self.used.block(at.unwrap_or(id)).data;
                    // `write_all` retries a write a signal interrupted, as
                    // upstream's `write_eintr` loop does.
                    if file.write_all(&data[..size.min(data.len())]).is_ok() && size <= data.len() {
                        break;
                    }
                }

                if attempt == 1 {
                    // A swap file on a network drive survives the
                    // connection dropping if we reopen it. The old one is
                    // closed first, and how that went does not matter.
                    self.file = None;
                    self.file = self
                        .fname
                        .as_deref()
                        .and_then(|name| file::open(name, self.access).ok());
                    self.reopen_on_write = self.file.is_none();
                }
                if attempt == 2 || self.file.is_none() {
                    // Usually a full disk. Keep trying in case space turns
                    // up; the report says so only once, until a write
                    // succeeds.
                    self.report.failed(Failure::Write);
                    return Err(SwapFailed);
                }
            }

            self.report.wrote();
            if let Some(at) = at {
                self.used.block_mut(at).flags &= !BH_DIRTY; // a real block, not filler
            }
            if nr + BlockNr::from(page_count) > self.infile_count {
                self.infile_count = nr + BlockNr::from(page_count);
            }
            if nr == target {
                break; // wrote the block we came for
            }
        }

        Ok(())
    }

    /// Give a memory-only block a place in the file, and remember the
    /// renumbering for [`MemFile::trans_del`].
    ///
    /// Cannot fail: a number is always available, and the page run it comes
    /// from is either recycled off the free list or taken past the end of
    /// the file. Upstream returned `OK`/`FAIL` here and never answered
    /// `FAIL`.
    fn trans_add(&mut self, id: BlockId) {
        let (old_bnum, page_count) = {
            let block = self.used.block(id);
            (block.bnum, block.page_count)
        };
        if old_bnum >= 0 {
            return; // already has one
        }

        // Reuse a free run if one is long enough, as `new_block` does.
        let new_bnum;
        if let Some(free) = self.free.last_mut()
            && free.page_count >= page_count
        {
            new_bnum = free.bnum;
            if free.page_count > page_count {
                free.bnum += BlockNr::from(page_count);
                free.page_count -= page_count;
            } else {
                self.free.pop();
            }
        } else {
            new_bnum = self.blocknr_max;
            self.blocknr_max += BlockNr::from(page_count);
        }

        // Refiling moves the block to the end of the order, as taking it
        // out and putting it back did; the handle stays good.
        self.used.renumber(id, new_bnum);
        self.trans.insert(old_bnum, new_bnum);
    }

    /// The file block number a memory-only block was given, consuming the
    /// record of it. Answers `old_nr` unchanged if there is none.
    pub fn trans_del(&mut self, old_nr: BlockNr) -> BlockNr {
        match self.trans.remove(&old_nr) {
            Some(new_bnum) => {
                self.neg_count -= 1;
                new_bnum
            }
            None => old_nr,
        }
    }
}

/// Move `file` to `offset`: whether it is there now. `lseek(fd, offset,
/// SEEK_SET) != offset`, which a negative offset fails as well.
fn seek_to(mut file: &File, offset: i64) -> bool {
    u64::try_from(offset).is_ok_and(|to| file.seek(SeekFrom::Start(to)).is_ok_and(|at| at == to))
}

/// One `read(2)` of `file` into `buf`, retried when a signal interrupts it
/// (which `SIGWINCH` makes routine): how many bytes came, or `None` when the
/// read failed. A short count is the caller's to judge.
fn read_once(mut file: &File, buf: &mut [u8]) -> Option<usize> {
    loop {
        match file.read(buf) {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            answer => return answer.ok(),
        }
    }
}

/// How many `page_size` pages a swap file of `size` bytes holds, rounded up.
/// Zero for an empty file, and for one that was never opened.
fn pages_in_file(size: i64, page_size: u32) -> BlockNr {
    if size <= 0 {
        return 0;
    }
    let page_size = BlockNr::from(page_size);
    assert!(
        page_size > 0 && page_size - 1 <= BlockNr::MAX - size,
        "memfile: swap file too large for its page size"
    );
    (size + page_size - 1) / page_size
}

/// A block number. Non-negative ones are page numbers in the swap file;
/// negative ones name a block that has never been written.
pub type BlockNr = i64;

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn a_lent_page_stays_put_until_the_last_pin_goes() {
        let mut memfile = MemFile::in_memory(Silent);
        let lent = memfile.new_block(false, 1);
        let other = memfile.new_block(false, 1);
        memfile.page_mut(lent)[0] = 7;
        let first = memfile.pin();
        let second = memfile.pin();
        assert_eq!(memfile.lend_page(lent, &first)[0], 7);
        // A block nobody was lent a line of is still written freely ...
        memfile.page_mut(other)[0] = 1;
        // ... and the lent one is lent until the *last* pin goes.
        assert!(memfile.is_lent(lent) && !memfile.is_lent(other));
        memfile.unpin(first);
        assert!(memfile.is_lent(lent));
        memfile.unpin(second);
        assert!(!memfile.is_lent(lent));
        memfile.page_mut(lent)[0] = 8;
        memfile.free_block(lent);
        memfile.put(other, false, false);
        drop(memfile);
    }

    #[test]
    #[should_panic(expected = "used on another memfile")]
    fn a_pin_lends_only_from_its_own_memfile() {
        let mut pinned = MemFile::in_memory(Silent);
        let mut other = MemFile::in_memory(Silent);
        let id = other.new_block(false, 1);
        let pin = pinned.pin();
        // Swapping the two values moves the pin count with the memfile, so
        // the pin must not lend from whatever now sits at its address.
        core::mem::swap(&mut *pinned, &mut *other);
        let _ = pinned.lend_page(id, &pin);
    }

    #[test]
    #[should_panic(expected = "a running match holds")]
    fn writing_a_lent_page_panics() {
        let mut memfile = MemFile::in_memory(Silent);
        let id = memfile.new_block(false, 1);
        let pin = memfile.pin();
        let _ = memfile.lend_page(id, &pin);
        memfile.page_mut(id)[0] = 1;
    }

    #[test]
    #[should_panic(expected = "a running match holds")]
    fn freeing_a_lent_page_panics() {
        let mut memfile = MemFile::in_memory(Silent);
        let id = memfile.new_block(false, 1);
        let pin = memfile.pin();
        let _ = memfile.lend_page(id, &pin);
        memfile.free_block(id);
    }

    #[test]
    fn a_memory_only_memfile_releases_nothing() {
        let mut memfile = MemFile::in_memory(Silent);
        let id = memfile.new_block(false, 1);
        memfile.put(id, true, false);
        // Nowhere to write it, so it has to stay.
        assert!(!memfile.release_unlocked());
        assert_eq!(memfile.find(0), Some(id));
        drop(memfile);
    }

    #[test]
    #[cfg_attr(miri, ignore = "a real swap file: open, lseek and read")]
    fn releasing_memory_keeps_the_locked_block_and_reads_the_rest_back() {
        let dir = std::env::temp_dir().join(format!("nvim-memfile-release-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        let path = dir.join("x.swp");
        let name = CString::new(path.as_os_str().as_bytes()).expect("a path without NUL");
        let name = SwapName {
            full: name.clone(),
            given: name,
        };
        let mut memfile = MemFile::open(name, Access::Create, Silent).expect("a swap file");

        // Three blocks, numbered 0, 1 and 2; the middle one stays held, as
        // the memline's locked data block does while a line is cached.
        let ids: Vec<BlockId> = (0..3u8)
            .map(|n| {
                let id = memfile.new_block(false, 1);
                memfile.page_mut(id)[0] = n + 1;
                id
            })
            .collect();
        memfile.put(ids[0], true, false);
        memfile.put(ids[2], true, false);
        let held = ids[1];
        memfile.page_mut(held)[1] = 42;

        assert!(memfile.release_unlocked());
        // The held block, its handle and its bytes all survive.
        assert_eq!(memfile.find(1), Some(held));
        assert_eq!(&memfile.page(held)[..2], &[2, 42]);
        // The others went to the file and out of memory ...
        assert!(memfile.find(0).is_none());
        assert!(memfile.find(2).is_none());
        // ... and come back from it.
        let back = memfile.get(2, 1).expect("block 2 from the file");
        assert_eq!(memfile.page(back)[0], 3);
        assert_ne!(back, ids[2], "a released handle names nothing");
        memfile.put(back, false, false);
        memfile.put(held, false, false);

        let (file, name) = memfile.into_parts();
        assert!(file.is_some(), "the swap file comes back still open");
        assert_eq!(
            name.as_deref().map(|name| name.to_bytes()),
            Some(path.as_os_str().as_bytes())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
