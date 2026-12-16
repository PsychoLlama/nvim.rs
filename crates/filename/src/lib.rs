//! File names as text.
//!
//! - Where the parts of a name are: [`tail_start`] and its neighbours.
//! - What kind of name it is: [`is_url`], [`is_absolute`], [`has_extension`].
//! - [`compare`], [`relative_start`], [`append`] and [`shortened`].
//! - [`simplified`], which takes `.`, `..` and repeated separators out. It is
//!   the only one that asks the file system anything, through [`Disk`].
//!
//! A name is bytes without a NUL. Positions are byte indexes into it.
//!
//! Upstream walks names a character at a time. Scanning bytes finds the same
//! separators: `/` is ASCII, which is never part of a longer character.

#![forbid(unsafe_code)]

mod compare;
mod parts;
mod simplify;

use unicode::arabic::is_lam_alef;
use unicode::text::{cluster_len_in, head_off_in};

pub use compare::{compare, relative_start};
pub use parts::{
    TooLong, append, directory_end, follows_separator, has_drive_letter, has_extension, head_len,
    is_absolute, is_list_separator, is_separator, is_url, next_component_start, program_name,
    shortened, tail_start, tail_start_with_separators,
};
pub use simplify::{Disk, simplified};

/// The path separator.
pub const SEPARATOR: u8 = b'/';

/// The length of the cluster at the start of `bytes`.
fn cluster_len(bytes: &[u8]) -> usize {
    cluster_len_in(bytes, 0, is_lam_alef)
}

/// How far back from byte `at` the cluster covering it starts.
fn head_off(bytes: &[u8], at: usize) -> usize {
    head_off_in(bytes, at, is_lam_alef)
}
