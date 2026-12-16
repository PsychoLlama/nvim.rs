//! File names: taking them apart, putting them together, and expanding them.
//!
//! The parent holds the two ends of the job. [`simplify_filename`] is the
//! canonicaliser — it removes `.`, `..` and duplicate separators from a name
//! in place, asking the file system before it strips anything that a symlink
//! could make a lie. [`vim_full_name`] and its neighbours are the other end:
//! making a name absolute, which is what everything that compares or stores
//! a name wants first.
//!
//! The children carry the rest: [`names`] the pure text of a name,
//! [`compare`] the comparisons, [`unique`] the shortenings, [`glob`] the
//! file-system walk of one pattern, and [`expand`] the list-level expansion
//! a command line asks for.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::cstr;
use crate::memory::XString;
use crate::os::env::{ENV_SEPCHAR, getenv_owned};
use core::ffi::c_int;
use std::ffi::CStr;

use crate::ascii::PATHSEPSTR;
use crate::cmdexpand::globpath;
use crate::eval::eval_to_string;
use crate::ex_docmd::eval_vars;
use crate::fileio::match_file_list;
use crate::global_cell::GlobalCell;
use crate::input::state::GOT_INT;
use crate::option::vars::{p_fic, p_wig};
use crate::os::fs::{Directory, FileID};
use crate::os::fs::{
    can_execute, dir_exists, dirname_within, file_info, link_info, os_closedir,
    os_file_is_readable, os_scandir, os_scandir_next, realpath,
};
use crate::os::input::os_breakcheck;
use crate::regexp::vim_regexec;
use crate::shell::{get_cmd_output, shell_expand_wildcards};
use crate::types::Failed;

// The carve of the transpiled module; see each child's docs.
mod names;
pub use self::names::*;
mod compare;
pub use self::compare::*;
mod unique;
pub use self::unique::*;
mod glob;
pub use self::glob::*;
mod expand;
pub use self::expand::*;
pub(crate) use ::filename::{
    SEPARATOR, append as append_path, directory_end, follows_separator, has_drive_letter, head_len,
    is_list_separator, is_separator as is_path_separator, shortened, tail_start,
    tail_start_with_separators,
};
use ::filename::{has_extension, is_absolute, is_url, program_name, relative_start};

crate::flag_set! {
    /// What a wildcard expansion should look for, and what it should do with
    /// what it finds — upstream's `EW_*` family, the `flags` argument
    /// [`expand_wildcards`] and everything under it thread.
    pub struct ExpandFlags;

    /// Include directories in the matches.
    const DIR = 1;
    /// Include plain files in the matches.
    const FILE = 2;
    /// Answer a pattern that matched nothing as itself, rather than failing.
    const NOTFOUND = 4;
    /// Append a path separator to every directory answered.
    const ADDSLASH = 8;
    /// Keep the matches `'wildignore'` and `'suffixes'` would drop.
    const KEEPALL = 16;
    /// Do not report a failure to the user.
    const SILENT = 32;
    /// Only executables, and only together with [`Self::FILE`].
    const EXEC = 64;
    /// Search `'path'` as well as the pattern's own directory.
    const PATH = 128;
    /// Match without regard to case, whatever `'fileignorecase'` says.
    const ICASE = 256;
    /// Do not report a pattern that could not be expanded at all.
    const NOERROR = 512;
    /// The pattern is a literal name, not a wildcard.
    const NOTWILD = 1024;
    /// Leave `$var` alone when escaping the pattern for the shell.
    const KEEPDOLLAR = 2048;
    /// Answer a dangling symbolic link as a match.
    const ALLLINKS = 4096;
    /// Look the pattern up in `$PATH`, as `:!` would.
    const SHELLCMD = 8192;
    /// Answer `.` and `..` as matches.
    const DODOT = 16384;
    /// Answer OK for a pattern that expanded to nothing at all.
    const EMPTYOK = 32768;
    /// Do not expand environment variables in the pattern.
    const NOTENV = 65536;
    /// Search `'cdpath'` rather than `'path'`.
    const CDPATH = 131072;
    /// Do not let CTRL-C out of the `**` walk.
    const NOBREAK = 262144;
}
pub const EQUAL_FILE_NAMES: FileComparison = 7;
pub const ONE_FILE_MISSING: FileComparison = 6;
pub const BOTH_FILES_MISSING: FileComparison = 4;
pub const DIFFERENT_FILES: FileComparison = 2;
/// `path_full_compare` result bit meaning "the same file".
pub const EQUAL_FILES: FileComparison = 1;
pub const MAXSUFLEN: c_int = 30;

/// The full path of `fname`, in a string the caller owns — or a copy of
/// `fname` itself when it cannot be made absolute.
pub fn full_name_save(fname: &CStr, force: bool) -> XString {
    match vim_full_name(fname, MAXPATHL as usize, force) {
        Ok(full) => XString::from_vec(full),
        Err(_) => XString::from_cstr(fname),
    }
}

/// [`full_name_save`] for a name that may already be absolute, in which case
/// it is only copied.
pub fn save_abs_path(name: &CStr) -> XString {
    if path_is_absolute(name) {
        XString::from_cstr(name)
    } else {
        full_name_save(name, true)
    }
}

/// The file system, as [`::filename::simplified`] and a file search ask it.
pub(crate) struct OnDisk;

impl ::filename::Disk for OnDisk {
    type File = FileID;

    fn exists(&self, name: &[u8]) -> bool {
        cstr::with_terminated(name, link_info).is_some()
    }

    fn file(&self, name: &[u8]) -> Option<FileID> {
        cstr::with_terminated(name, file_info).map(|info| info.id())
    }
}

/// `name` in its simplest form: no `"."` components, no repeated separators,
/// and no `".."` that the file system agrees may come off.
pub fn simplify_filename(name: &[u8]) -> Vec<u8> {
    ::filename::simplified(name, &OnDisk)
}

/// `bytes` cut to fit a `size`-byte buffer with its NUL — what `xstrlcpy`
/// leaves there.
fn truncated(bytes: &[u8], size: usize) -> &[u8] {
    &bytes[..bytes.len().min(size.saturating_sub(1))]
}

/// Append `bytes` to `buf`, as far as a `size`-byte buffer with its NUL has
/// room — what `xstrlcat` leaves there.
fn push_truncated(buf: &mut Vec<u8>, bytes: &[u8], size: usize) {
    let room = size.saturating_sub(1).saturating_sub(buf.len());
    buf.extend_from_slice(&bytes[..bytes.len().min(room)]);
}

/// The full path of `fname`, made to fit a buffer of `len` bytes.
///
/// `Ok` holds the absolute path — or `fname` unchanged when it is a URL.
/// `Err` holds what upstream's buffer is left with when there is no full
/// path: `fname` itself, cut to fit. `force` asks for the expansion even
/// when `fname` is already absolute.
pub fn vim_full_name(fname: &CStr, len: usize, force: bool) -> Result<Vec<u8>, Vec<u8>> {
    let name = fname.to_bytes();
    if name.len() > len.saturating_sub(1) {
        return Err(truncated(name, len).to_vec());
    }
    if path_with_url(fname) {
        return Ok(name.to_vec());
    }
    // Something failed: use the file name.
    path_to_absolute(name, len, force).map_err(|Failed| name.to_vec())
}

/// The full resolved path of `fname`, in a string the caller owns.
///
/// A name that looks absolute may still hold a `"dir/../subdir"`, a symlink
/// or a doubled separator; this resolves all of those.
pub fn fix_fname(fname: &CStr) -> XString {
    full_name_save(fname, true)
}

/// The absolute name of the directory `directory` — relative to the current
/// one — made to fit a buffer of `len` bytes.
pub fn path_full_dir_name(directory: &CStr, len: usize) -> Result<Vec<u8>, Failed> {
    if directory.is_empty() {
        return dirname_within(len).map_err(|_| Failed);
    }
    if let Some(real) = realpath(directory) {
        return Ok(truncated(&real, len).to_vec());
    }
    // The path does not exist (yet). An absolute one fails, and the
    // caller uses it as it is.
    if path_is_absolute(directory) {
        return Err(Failed);
    }
    // A relative one is taken from the current directory.
    let old_dir = dirname_within(MAXPATHL as usize).map_err(|_| Failed)?;
    let mut buffer = truncated(&old_dir, len).to_vec();
    append_path(&mut buffer, directory.to_bytes(), len).map_err(|_| Failed)?;
    Ok(buffer)
}

/// The full path of `fname`, made to fit a buffer of `len` bytes. What
/// [`vim_full_name`] and [`fix_fname`] are built on: it resolves the
/// directory part and appends the name to it.
///
/// `force` asks for the expansion even when `fname` is already absolute.
/// `fname` is no longer than `len - 1`.
fn path_to_absolute(fname: &[u8], len: usize, force: bool) -> Result<Vec<u8>, Failed> {
    let mut buf = Vec::new();
    // Where the part appended to the directory starts.
    let mut end_of_path = 0;

    // Expand it if forced, or if it is not an absolute path.
    if force || !is_absolute(fname) {
        let mut sep = fname.iter().rposition(|&b| b == b'/');
        if sep.is_none() && fname == b".." {
            // A ".." with no separator in it names a directory too.
            sep = Some(2);
        }
        // What the name is relative to: everything up to and including its
        // last separator.
        let mut relative_directory: &[u8] = b"";
        if let Some(mut at) = sep {
            let at_sep = |at: usize| is_path_separator(cstr::byte_at(fname, at));
            if at_sep(at) && fname[at + 1..] == *b".." {
                // For "/path/dir/.." include the "/..".
                at += 3;
            }
            relative_directory = &fname[..(at + 1).min(fname.len())];
            end_of_path = if at_sep(at) { at + 1 } else { at };
        }
        buf = path_full_dir_name(&cstr::owned(relative_directory), len)?;
    }
    append_path(&mut buf, &fname[end_of_path.min(fname.len())..], len).map_err(|_| Failed)?;
    Ok(buf)
}

/// Guess the full path Nvim was started from, given the `argv0` it was
/// invoked by, cut to fit a buffer of `bufsize` bytes.
///
/// An absolute name is taken as it is, one holding a separator is taken from
/// the current directory, and a bare name is looked for along `$PATH`.
pub fn path_guess_exepath(argv0: &CStr, bufsize: usize) -> Vec<u8> {
    let name = argv0.to_bytes();
    let path = getenv_owned(c"PATH");
    let Some(path) = path.filter(|_| !path_is_absolute(argv0)) else {
        return truncated(name, bufsize).to_vec();
    };
    if name.first() == Some(&b'.') || name.contains(&b'/') {
        // Relative to the current directory.
        let mut buf = dirname_within(MAXPATHL as usize)
            .map(|dir| truncated(&dir, bufsize).to_vec())
            .unwrap_or_default();
        push_truncated(&mut buf, PATHSEPSTR.to_bytes(), bufsize);
        push_truncated(&mut buf, name, bufsize);
        return buf;
    }
    // Search $PATH for a plausible location.
    for dir in path.split(|&b| b == ENV_SEPCHAR) {
        if dir.is_empty() {
            break;
        }
        if dir.len() < MAXPATHL as usize {
            let mut candidate = dir.to_vec();
            push_truncated(&mut candidate, PATHSEPSTR.to_bytes(), MAXPATHL as usize);
            push_truncated(&mut candidate, name, MAXPATHL as usize);
            if can_execute(&cstr::owned(&candidate), false) {
                return truncated(&candidate, bufsize).to_vec();
            }
        }
    }
    // Not found in $PATH; fall back on argv0.
    truncated(name, bufsize).to_vec()
}

/// `os_defs.h`'s floor for [`MAXPATHL`]. Upstream raises `MAXPATHL` to
/// `PATH_MAX` where that is larger; this port does not, so the two are equal
/// and both names are kept because the transpiled code uses both.
pub const DEFAULT_MAXPATHL: ::core::ffi::c_int = 4096;

/// The longest path the editor will build, and the size of every scratch
/// buffer it builds one in (`NameBuff` among them). One copy for the tree;
/// the places that index with it say `MAXPATHL as usize`.
pub const MAXPATHL: ::core::ffi::c_int = DEFAULT_MAXPATHL;

/// The wildcards to escape in an expanded `$VAR` whose result goes on to
/// wildcard expansion, so that a value holding them is taken literally.
#[cfg(windows)]
pub(crate) const PATH_ESC_WILDCARDS: &[u8] = b"*?[";
#[cfg(not(windows))]
pub(crate) const PATH_ESC_WILDCARDS: &[u8] = b"*?[{";
