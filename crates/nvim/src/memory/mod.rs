//! The editor's side of the allocation family: the [`memory`](::memory)
//! crate's xmalloc family and owned C strings, re-exported, with the host
//! that gives memory back and ends the process when an allocation fails;
//! the fallible reservation that reports `E342` instead; the block pool;
//! and the C library's `memchr` and `qsort_r` over slices.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `memory/` row in docs/perimeter.md.
#![allow(unsafe_code)]

use crate::global_cell::GlobalCell;
use crate::semsg;
use core::ffi::{c_ulong, c_void};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::memfile::mf_release_all;
use crate::message::E_OUTOFMEM;
use crate::message::clear_sb_text;
use crate::message::state::EMSG_SILENT;
use crate::os::libc::size_t;
use crate::startup::{allocation_failed, fallibly, preserve_exit};

pub use ::memory::*;

/// The allocator the owned strings require (see [`Malloc`]), declared here
/// so the allocator shim inlines it into the editor's allocations.
#[global_allocator]
static GLOBAL: Malloc = Malloc;

/// What the allocation family asks of the editor.
static HOST: Host = Host {
    release: try_to_free_memory,
    out_of_memory: || preserve_exit(Some(E_OUTOFMEM)),
    refused: allocation_failed,
};

/// Make the editor the allocation family's host: called first thing in
/// `main`, and by a test harness that wants an allocation failure to give
/// memory back.
pub(crate) fn install_host() {
    install(&HOST);
}

/// Ask the editor to give memory back: drop the scrollback, release
/// memfile blocks, hand the block pool's spare blocks to the allocator. Runs at
/// most once at a time, since everything it calls may allocate.
///
/// # Safety
///
/// It frees the message scrollback, every memfile's cached blocks and the
/// block pool's spare blocks, so no reference into any of them may be live
/// across the call; the allocation paths that call it hold none. A memfile
/// whose memline is lent -- to a walk, or a line of it as a `LineText` -- is
/// passed over, so those may be. Main thread only: those are main-thread
/// state.
unsafe fn try_to_free_memory() {
    static TRYING_TO_FREE: AtomicBool = AtomicBool::new(false);
    if TRYING_TO_FREE.swap(true, Ordering::Relaxed) {
        return;
    }
    clear_sb_text(true);
    mf_release_all();
    free_reuse_blks();
    TRYING_TO_FREE.store(false, Ordering::Relaxed);
}

/// Report an allocation failure, once per process.
fn do_outofmem_msg(size: usize) {
    if DID_OUTOFMEM_MSG.get() {
        return;
    }
    // Message queueing would fail the allocation again; report loudly, once.
    EMSG_SILENT.set(0);
    DID_OUTOFMEM_MSG.set(true);
    // A `size_t` that would not fit a `%lu` is not a size any allocator was
    // ever going to serve, so saturating beats panicking on the OOM path.
    let size = c_ulong::try_from(size).unwrap_or(c_ulong::MAX);
    semsg!("E342: Out of memory!  (allocating {} bytes)", size);
}

/// Where the first `needle` in `hay` is: the C library's `memchr`, whose
/// vectorised search a reader scanning every byte of a file needs -- core's
/// costs several times as much per byte.
pub(crate) fn memchr_in(hay: &[u8], needle: u8) -> Option<usize> {
    // An empty slice's pointer is dangling, and `memchr` is handed a pointer
    // it may dereference whatever the length (Miri holds it to that).
    if hay.is_empty() {
        return None;
    }
    // SAFETY: `hay` is readable for its length; the answer is null or a
    // pointer into it.
    let needle = ::core::ffi::c_int::from(needle);
    let found = unsafe { ::libc::memchr(hay.as_ptr().cast(), needle, hay.len()) };
    (!found.is_null()).then(|| found.addr() - hay.as_ptr().addr())
}

/// Sort `items` with the C library's `qsort`, ordered by `cmp`.
///
/// For the callers whose output shows the order `qsort` leaves equal
/// elements in -- which a Rust sort, stable or not, does not reproduce.
/// glibc's `qsort` is its `qsort_r` with no context, so the order is the
/// same; the context is how the comparison reaches `cmp`.
pub(crate) fn qsort_by<T: Copy, F: FnMut(&T, &T) -> core::cmp::Ordering>(
    items: &mut [T],
    mut cmp: F,
) {
    /// # Safety
    ///
    /// As `qsort_r`'s comparison: `a` and `b` point at two `T`s of the slice
    /// being sorted and `context` at the `F` it was given.
    unsafe extern "C" fn compare<T, F: FnMut(&T, &T) -> core::cmp::Ordering>(
        a: *const c_void,
        b: *const c_void,
        context: *mut c_void,
    ) -> ::core::ffi::c_int {
        // SAFETY: `qsort_r` hands back two elements of the slice and the
        // context it was given, which is the closure below.
        let (a, b, cmp) = unsafe { (&*a.cast::<T>(), &*b.cast::<T>(), &mut *context.cast::<F>()) };
        cmp(a, b) as ::core::ffi::c_int
    }
    if items.len() < 2 {
        return;
    }
    let (base, len, width) = (
        items.as_mut_ptr().cast::<c_void>(),
        items.len(),
        size_of::<T>(),
    );
    // SAFETY: `len` elements of `width` bytes at `base`, which `qsort_r`
    // moves as bytes -- `T: Copy` makes that a valid move -- and the
    // comparison over them with its context.
    unsafe {
        ::libc::qsort_r(
            base,
            len,
            width,
            Some(compare::<T, F>),
            (&raw mut cmp).cast(),
        )
    };
}

/// Grow `bytes` to `len` bytes, zero-filling the new ones, the way
/// upstream's `verbose_try_malloc` allocates: retried once after asking the editor
/// for memory back, and reported to the user when even that did not help.
/// False, with `bytes` unchanged, when the memory could not be had.
pub(crate) fn try_grow_zeroed(bytes: &mut Vec<u8>, len: usize) -> bool {
    let more = len.saturating_sub(bytes.len());
    if !try_reserve_items(bytes, more) {
        return false;
    }
    bytes.resize(len, 0);
    true
}

/// Make room in `items` for `more` items the way upstream's
/// `verbose_try_malloc` allocates: retried once after asking the editor for
/// memory back, and reported to the user (`E342`) when even that did not
/// help. False, with `items` unchanged, when the memory could not be had;
/// the request never ends the process.
pub(crate) fn try_reserve_items<T>(items: &mut Vec<T>, more: usize) -> bool {
    if fallibly(|| items.try_reserve_exact(more)).is_ok() {
        return true;
    }
    // SAFETY: an allocation is what is under way, on the main thread.
    unsafe { try_to_free_memory() };
    if fallibly(|| items.try_reserve_exact(more)).is_ok() {
        return true;
    }
    let bytes = items
        .len()
        .saturating_add(more)
        .saturating_mul(size_of::<T>().max(1));
    do_outofmem_msg(bytes);
    false
}

pub mod blocks;
/// The block pool, re-exported: it is the same allocation family.
pub use blocks::*;
pub(crate) use msgpack::claim as claimed;

pub(crate) static ARENA_ALLOC_COUNT: GlobalCell<size_t> = GlobalCell::new(0 as size_t);
pub(crate) static DID_OUTOFMEM_MSG: GlobalCell<bool> = GlobalCell::new(false);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memchr_finds_the_first_needle_or_none() {
        assert_eq!(memchr_in(b"", b'a'), None);
        assert_eq!(memchr_in(b"abcabc", b'c'), Some(2));
        assert_eq!(memchr_in(b"abc", b'z'), None);
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri cannot call the C library's `qsort_r`")]
    fn qsort_by_sorts_through_the_closure() {
        let mut items = [5u32, 1, 4, 2, 3];
        let mut calls = 0;
        qsort_by(&mut items, |a, b| {
            calls += 1;
            b.cmp(a)
        });
        assert_eq!(items, [5, 4, 3, 2, 1]);
        assert!(calls > 0, "the comparison ran through the context pointer");
    }
}
