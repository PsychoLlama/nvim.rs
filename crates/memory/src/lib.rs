//! The xmalloc allocation family and the owned C strings built on it
//! ([`ThinCString`], [`XString`]).
//!
//! [`alloc_log`] is how a test asserts an exact allocation sequence: the four
//! `seam_*` wrappers below are this crate's only calls into the platform
//! allocator, and each one logs what it asked for while a recorder is armed.
//! They replaced the `mem_malloc`/`mem_free`/`mem_calloc`/`mem_realloc`
//! function pointers the LuaJIT unit suite used to rebind at runtime, which
//! is why no Rust container may replace an `xmalloc` here and no call may be
//! elided: the *sequence* is observable.
//!
//! Copy helpers whose C originals used `memmove` (`xstrlcat`, which the unit
//! suite calls with `src` pointing into `dst`) keep raw `ptr::copy`; slices
//! must never alias. Helpers that scan for a NUL only construct slices up to
//! the terminator, because the C originals never read past it and the
//! allocation may end there.
//!
//! # Out of memory
//!
//! The crate holds the process's global allocator ([`Malloc`]): libc
//! `malloc`, the same the family bottoms out in, so a `Vec`'s buffer and an
//! `xmalloc` block are interchangeable. A program linking the crate
//! declares it `#[global_allocator]`.
//!
//! What to give back when an allocation fails, and how to end the process
//! when even that did not help, are the program's: it [`install`]s a
//! [`Host`]. Before that (a crate's own tests) nothing is given back and a
//! failure aborts.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `crates/memory/src/` row in docs/perimeter.md.
#![allow(unsafe_code)]

use crate::alloc_log::AllocEvent;
use core::ffi::{CStr, c_char, c_void};
use core::ptr;
use std::sync::OnceLock;

use ::libc::{calloc, free, malloc, realloc};

pub mod alloc_log;
mod allocator;
pub use allocator::Malloc;

// The crate's own tests run on the allocator the owned strings require.
#[cfg(test)]
#[global_allocator]
static TEST_GLOBAL: Malloc = Malloc;
pub mod thin_cstring;
pub mod xstring;

pub use thin_cstring::ThinCString;
pub use xstring::XString;

/// What the allocation family asks of the program it runs in.
#[derive(Debug)]
pub struct Host {
    /// Give memory back (caches, spare blocks) so a failed allocation can be
    /// retried. Runs on the thread that failed to allocate.
    ///
    /// # Safety
    ///
    /// The allocating caller holds no reference into anything this frees:
    /// that is the promise every allocation in this crate asks of its caller.
    pub release: unsafe fn(),
    /// End the process: the allocation failed even after [`release`](Self::release).
    pub out_of_memory: fn() -> !,
    /// The global allocator could not serve `size` bytes. Returning lets
    /// the allocator answer null (a `try_reserve` that asked to fail);
    /// otherwise this ends the process. It may allocate.
    pub refused: fn(size: usize),
}

static HOST: OnceLock<&'static Host> = OnceLock::new();

/// Make `host` the program the allocation family runs in. The first call
/// decides; a later one changes nothing.
pub fn install(host: &'static Host) {
    HOST.get_or_init(|| host);
}

/// The host's [`release`](Host::release), or nothing before one is installed.
///
/// # Safety
///
/// As [`Host::release`].
#[cold]
unsafe fn release_memory() {
    if let Some(host) = HOST.get() {
        // SAFETY: the caller's promise.
        unsafe { (host.release)() };
    }
}

/// The host's [`out_of_memory`](Host::out_of_memory), or an abort before one
/// is installed.
#[cold]
fn out_of_memory() -> ! {
    match HOST.get() {
        Some(host) => (host.out_of_memory)(),
        None => std::process::abort(),
    }
}

/// The four calls below are the whole of this crate's contact with the
/// platform allocator, and the only place [`alloc_log`] observes. Keeping
/// them in one place is what lets a test assert an exact allocation sequence
/// without the recorder being spread through the file.
///
/// # Safety
///
/// As [`try_malloc`].
#[inline]
unsafe fn seam_malloc(size: usize) -> *mut c_void {
    // SAFETY: the platform allocator.
    let ret = unsafe { malloc(size) };
    alloc_log::record(AllocEvent::Malloc { size, ret });
    ret
}

/// As [`seam_malloc`], for `calloc`.
///
/// # Safety
///
/// As [`try_malloc`].
#[inline]
unsafe fn seam_calloc(count: usize, size: usize) -> *mut c_void {
    // SAFETY: the platform allocator.
    let ret = unsafe { calloc(count, size) };
    alloc_log::record(AllocEvent::Calloc { count, size, ret });
    ret
}

/// As [`seam_malloc`], for `realloc`.
///
/// # Safety
///
/// `ptr` is null or an allocation from this crate's family; otherwise as
/// [`try_malloc`].
#[inline]
unsafe fn seam_realloc(ptr: *mut c_void, size: usize) -> *mut c_void {
    // SAFETY: the caller's allocation, handed back to the allocator that
    // made it.
    let ret = unsafe { realloc(ptr, size) };
    alloc_log::record(AllocEvent::Realloc { ptr, size, ret });
    ret
}

/// As [`seam_malloc`], for `free`.
///
/// # Safety
///
/// `ptr` is null or an allocation from this crate's family, not yet freed.
#[inline]
unsafe fn seam_free(ptr: *mut c_void) {
    // SAFETY: the caller's allocation, handed back to the allocator that
    // made it.
    unsafe { free(ptr) };
    alloc_log::record(AllocEvent::Free { ptr });
}

/// `malloc`, retried once after asking the host for memory back. NULL when
/// even that did not help.
///
/// # Safety
///
/// As the host's [`release`](Host::release), which it calls when the first
/// attempt fails: no reference into anything the host gives back may be
/// live across the call. A non-null answer is an
/// allocation of at least `size` bytes the caller owns and frees with
/// [`xfree`].
#[inline]
pub unsafe fn try_malloc(size: usize) -> *mut c_void {
    // A zero-byte malloc may answer NULL, which every caller here reads as
    // failure; upstream rounds up for the same reason.
    let allocated_size = size.max(1);
    // SAFETY: the platform allocator, and the retry after freeing.
    let ret = unsafe { seam_malloc(allocated_size) };
    if !ret.is_null() {
        return ret;
    }
    unsafe { release_memory() };
    unsafe { seam_malloc(allocated_size) }
}

/// `malloc` that never fails: an allocation that cannot be served ends the
/// process through the host's [`out_of_memory`](Host::out_of_memory), which
/// in the editor writes the swapfiles out first.
///
/// Carries the C ABI because tree-sitter takes it as an allocator hook
/// (`ts_set_allocator`), as [`xcalloc`], [`xrealloc`] and [`xfree`] do.
///
/// # Safety
///
/// As [`try_malloc`].
#[inline]
pub unsafe extern "C" fn xmalloc(size: usize) -> *mut c_void {
    // SAFETY: the caller's promise.
    unsafe {
        let ret = try_malloc(size);
        if ret.is_null() {
            out_of_memory();
        }
        ret
    }
}

/// `free`, through the seam. A null pointer is a no-op, as `free`'s is.
///
/// Carries the C ABI as tree-sitter's allocator hook; see [`xmalloc`].
///
/// # Safety
///
/// `ptr` is null or an allocation from this crate's family, not yet freed.
#[inline]
pub unsafe extern "C" fn xfree(ptr: *mut c_void) {
    // SAFETY: the caller's allocation, handed back to the seam that made it.
    unsafe { seam_free(ptr) };
}

/// `calloc` that never fails. The zeroing is load-bearing: callers all over
/// the tree treat a fresh allocation as initialized.
///
/// Carries the C ABI as tree-sitter's allocator hook; see [`xmalloc`].
///
/// # Safety
///
/// As [`try_malloc`].
pub unsafe extern "C" fn xcalloc(count: usize, size: usize) -> *mut c_void {
    // As in `try_malloc`: a zero-sized request must still answer a pointer.
    let (allocated_count, allocated_size) = if count != 0 && size != 0 {
        (count, size)
    } else {
        (1, 1)
    };
    // SAFETY: the platform allocator.
    let ret = unsafe { seam_calloc(allocated_count, allocated_size) };
    if !ret.is_null() {
        return ret;
    }
    // SAFETY: the caller's promise.
    unsafe { xcalloc_retry(allocated_count, allocated_size) }
}

/// [`xcalloc`] after the allocator said no: free what can be freed, try
/// once more, and exit if that fails too.
///
/// Out of line so `xcalloc` stays small enough to inline: with the retry
/// in it, the allocator seam folded in and every list and dict allocation
/// paid a call (evalbench +0.3 %).
///
/// # Safety
///
/// As [`try_malloc`].
#[cold]
#[inline(never)]
unsafe fn xcalloc_retry(count: usize, size: usize) -> *mut c_void {
    // SAFETY: the retry after freeing, and a NUL-terminated static for the
    // exit message.
    unsafe { release_memory() };
    let ret = unsafe { seam_calloc(count, size) };
    if ret.is_null() {
        out_of_memory();
    }
    ret
}

/// `realloc` that never fails.
///
/// # Safety
///
/// `ptr` is null or an allocation from this crate's family; the caller drops
/// it in favour of the result. Otherwise as [`try_malloc`].
pub unsafe extern "C" fn xrealloc(ptr: *mut c_void, size: usize) -> *mut c_void {
    let allocated_size = size.max(1);
    // SAFETY: the caller's allocation, handed to the seam that made it, plus
    // the retry after freeing.
    let ret = unsafe { seam_realloc(ptr, allocated_size) };
    if !ret.is_null() {
        return ret;
    }
    unsafe { release_memory() };
    let ret = unsafe { seam_realloc(ptr, allocated_size) };
    if ret.is_null() {
        out_of_memory();
    }
    ret
}

/// A C string's bytes, terminator excluded.
///
/// # Safety
///
/// `s` is NUL-terminated and stays valid for as long as the result is used.
unsafe fn cbytes<'a>(s: *const c_char) -> &'a [u8] {
    // SAFETY: the caller's promise.
    unsafe { CStr::from_ptr(s) }.to_bytes()
}

/// Copy `len` bytes. The two regions must not overlap -- every caller here
/// is a fresh allocation or a distinct buffer; `xstrlcat` is the one that
/// may alias, and it uses `ptr::copy`.
///
/// # Safety
///
/// `src` is readable and `dst` writable for `len` bytes, and they do not
/// overlap.
#[inline]
unsafe fn copy_bytes(dst: *mut c_void, src: *const c_void, len: usize) {
    // The guard is not hygiene: a zero-length `copy_nonoverlapping` still
    // demands non-null pointers, and several callers here pass a null
    // source with a zero length.
    if len != 0 {
        // SAFETY: the caller's promise.
        unsafe { ptr::copy_nonoverlapping(src.cast::<u8>(), dst.cast::<u8>(), len) };
    }
}

/// Duplicate `len` bytes into a fresh NUL-terminated allocation.
///
/// # Safety
///
/// `data` is readable for `len` bytes; otherwise as [`try_malloc`].
#[inline]
pub unsafe fn xmemdupz(data: *const c_void, len: usize) -> *mut c_void {
    // `len` readable bytes put it at most `isize::MAX`, so the terminator's
    // byte cannot overflow the size.
    // SAFETY: `xmalloc` answers `len + 1` fresh bytes, which cannot overlap
    // the caller's `len` readable ones; the last is the terminator.
    unsafe {
        let ret = xmalloc(len + 1);
        copy_bytes(ret, data, len);
        *ret.cast::<u8>().add(len) = 0;
        ret
    }
}

/// How many source bytes `xstrlcat` copies when appending `slen` bytes at
/// offset `dlen` of a `dsize` buffer, and where the terminator must be
/// written when truncating (the untruncated copy brings its own).
fn lcat_copy(dlen: usize, slen: usize, dsize: usize) -> (usize, Option<usize>) {
    if slen > dsize - dlen - 1 {
        (dsize - dlen - 1, Some(dsize - 1))
    } else {
        (slen + 1, None)
    }
}

/// BSD `strlcat`. The unit suite calls this with `src` pointing into `dst`,
/// so the copy stays a raw memmove.
///
/// # Safety
///
/// `dst` is a NUL-terminated string writable for `dsize` bytes, `src` is
/// NUL-terminated, and `dsize > 0`. The two *may* overlap.
pub unsafe fn xstrlcat(dst: *mut c_char, src: *const c_char, dsize: usize) -> usize {
    debug_assert!(dsize > 0, "dsize > 0");
    // SAFETY: the caller's two NUL-terminated strings. `lcat_copy` bounds
    // the write to `dsize` bytes from `dst`, and the copy may alias.
    let dlen = unsafe { cbytes(dst) }.len();
    debug_assert!(dlen < dsize, "dlen < dsize");
    let slen = unsafe { cbytes(src) }.len();
    let (copy_len, nul_at) = lcat_copy(dlen, slen, dsize);
    unsafe { ptr::copy(src, dst.add(dlen), copy_len) };
    if let Some(nul) = nul_at {
        unsafe { *dst.add(nul) = 0 };
    }
    slen + dlen
}

/// `strdup`, never failing.
///
/// # Safety
///
/// `str` is NUL-terminated; otherwise as [`try_malloc`].
#[inline]
pub unsafe fn xstrdup(str: *const c_char) -> *mut c_char {
    // SAFETY: the caller's NUL-terminated string.
    let len = unsafe { cbytes(str) }.len();
    unsafe { xmemdupz(str.cast::<c_void>(), len) }.cast::<c_char>()
}

/// Duplicate `len` bytes into a fresh allocation, without a terminator.
///
/// # Safety
///
/// `data` is readable for `len` bytes; otherwise as [`try_malloc`].
pub unsafe fn xmemdup(data: *const c_void, len: usize) -> *mut c_void {
    // SAFETY: `xmalloc` answers `len` fresh bytes, which cannot overlap the
    // caller's `len` readable ones.
    unsafe {
        let ret = xmalloc(len);
        copy_bytes(ret, data, len);
        ret
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lcat_copies_source_and_terminator_when_it_fits() {
        // "b" (slen 1) onto "a" (dlen 1) in 3 bytes: copies "b\0".
        assert_eq!(lcat_copy(1, 1, 3), (2, None));
    }

    #[test]
    fn lcat_truncates_to_the_buffer_and_terminates_it() {
        // "defgi" onto "ABC" in 6 bytes: 2 payload bytes, NUL at index 5.
        assert_eq!(lcat_copy(3, 5, 6), (2, Some(5)));
        // No room at all: zero bytes, still re-terminates.
        assert_eq!(lcat_copy(3, 5, 4), (0, Some(3)));
    }
}
