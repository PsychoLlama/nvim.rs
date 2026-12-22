//! Vim's mapping tables.
//!
//! A [`MapTables`] holds one scope's mappings -- the editor has a global
//! one and one per buffer -- in [`MAX_MAPHASH`] buckets hashed on the
//! first byte of the left-hand side, and its abbreviations on one list.
//! A [`MapBlock`] is one mapping. The two halves of a `<C-H>`-style pair
//! (the simplified spelling and the one as typed) name each other as
//! [`MapTwin`]s, by id: nothing holds an address into a table, because a
//! mapping can be deleted under anything that lets user code run.
//!
//! The crate also owns the walks that change a table: defining over an
//! existing left-hand side or removing one ([`Request`]), clearing a mode
//! ([`MapTables::clear_mode`]), and moving an entry between buckets when
//! its modes change.
//!
//! What a mapping *does* is the editor's: its callback, where it was
//! defined and how its right-hand side may be remapped are types the
//! editor supplies through [`Payload`]. Parsing `:map`, listing, the
//! typeahead's matching and the eval/API views stay there.

#![forbid(unsafe_code)]

use core::ffi::c_int;
use core::fmt::Debug;

mod entry;
mod table;

pub use self::entry::*;
pub use self::table::*;

/// The editor's types a mapping carries.
pub trait Payload: Debug {
    /// A callback a mapping runs instead of inserting its right-hand side.
    /// Shared by the two halves of a pair, and released when the last one
    /// lets go.
    type Callback: Debug;
    /// Where a mapping was defined.
    type Origin: Copy + Debug;
    /// How far a mapping's right-hand side may be mapped again.
    type Remap: Copy + Debug;
    /// The mode bits whose mappings hash on the left-hand side's first byte
    /// itself; the others hash on it with the top bit flipped.
    const NORMAL_SIDE: c_int;
}

/// How many hash buckets a table has.
pub const MAX_MAPHASH: usize = 256;

/// Which bucket a mapping in `mode` whose left-hand side starts with byte
/// `first` belongs in.
///
/// Insert- and Cmdline-side mappings hash on the byte with its top bit
/// flipped, which keeps them mostly out of the Normal-side buckets.
#[inline]
pub fn map_hash<P: Payload>(mode: c_int, first: u8) -> usize {
    usize::from(if mode & P::NORMAL_SIDE != 0 {
        first
    } else {
        first ^ 0x80
    })
}

/// Whether two keys agree as far as the shorter of the two: the
/// `strncmp(a, b, MIN(alen, blen))` every listing and `:unmap` match uses.
#[inline]
pub fn agrees(a: &[u8], b: &[u8]) -> bool {
    let minlen = a.len().min(b.len());
    a[..minlen] == b[..minlen]
}
