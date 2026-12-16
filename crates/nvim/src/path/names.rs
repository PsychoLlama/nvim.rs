//! File names as the editor holds them: the parts of a C string, and the
//! questions 'fileignorecase' or the file system has a say in. What the text
//! of a name says is [`::filename`]'s.

#![forbid(unsafe_code)]

use crate::cstr;
use crate::memory::XString;
use core::ffi::c_int;
use std::ffi::CStr;

use super::*;
use crate::path::MAXPATHL;

/// The tail of `fname`: everything past its last path separator, so
/// `"dir/file.txt"` gives `"file.txt"` and `"dir/"` gives `""`.
pub fn path_tail(fname: &CStr) -> &CStr {
    cstr::suffix(fname, tail_start(fname.to_bytes()))
}

/// Everything from the start of the executable's name in a
/// `"path/to/exe [args]"` invocation on, its arguments included.
pub fn invocation_path_tail(invocation: &CStr) -> &CStr {
    cstr::suffix(invocation, program_name(invocation.to_bytes()).start)
}

/// The executable's name alone in a `"path/to/exe [args]"` invocation:
/// what [`invocation_path_tail`] starts with, without the arguments.
pub fn invocation_program_name(invocation: &CStr) -> &[u8] {
    let bytes = invocation.to_bytes();
    &bytes[program_name(bytes)]
}

/// Does the directory `fname` names exist? A name with no directory part
/// counts as existing.
pub fn dir_of_file_exists(fname: &[u8]) -> bool {
    let tail = tail_start_with_separators(fname);
    if tail == 0 {
        return true;
    }
    cstr::with_terminated(&fname[..tail], dir_exists)
}

/// Compare two file names, honouring `'fileignorecase'`: [`pathcmp`], so a
/// trailing separator makes no difference (a directory buffer's name ends in
/// one). Each ends at its end or its first NUL. Zero is upstream's
/// `path_equal(s1, s2, kPathCmpLiteral)`.
///
/// Not exact — it knows nothing about maximum name lengths or `"../dir"`,
/// and the file system may fold case by some other rule.
///
/// In a URI a trailing slash is significant, so URIs of different lengths
/// always differ.
pub fn path_fnamecmp(fname1: &[u8], fname2: &[u8]) -> c_int {
    let (a, b) = (cstr::until_nul(fname1), cstr::until_nul(fname2));
    if a.len() != b.len() && (is_url(a) || is_url(b)) {
        return if a < b { -1 } else { 1 };
    }
    pathcmp(a, b, None)
}

/// [`pathcmp`] over at most `len` bytes of `fname1`: one trailing separator
/// makes no difference, and a separator sorts first.
pub fn path_fnamencmp(fname1: &[u8], fname2: &[u8], len: usize) -> c_int {
    pathcmp(fname1, fname2, Some(len))
}

/// Join `fname1` and `fname2`, with a path separator between them if `sep`
/// is set and one is needed.
pub fn concat_fnames(fname1: &[u8], fname2: &[u8], sep: bool) -> XString {
    let mut joined = XString::with_capacity(fname1.len() + fname2.len() + 1);
    joined.push_bytes(fname1);
    if sep && !fname1.is_empty() && !follows_separator(fname1, fname1.len()) {
        joined.push_byte(SEPARATOR);
    }
    joined.push_bytes(fname2);
    joined
}

/// Add a path separator to `name` unless it ends in one already.
///
/// Answers false, having done nothing, only when there is no room for the
/// separator within [`MAXPATHL`].
pub fn add_pathsep(name: &mut Vec<u8>) -> bool {
    if name.is_empty() || follows_separator(name, name.len()) {
        return true;
    }
    // The separator and the NUL after it.
    if name.len() + 2 > MAXPATHL as usize {
        return false;
    }
    name.push(SEPARATOR);
    true
}

/// Is `fname` a URL rather than a file path? `"deno:/a"` and
/// `"fugitive:///a"` are; `"C:/a"` (a drive letter) and `"mailto:a"` are
/// not.
pub fn path_with_url(fname: &CStr) -> bool {
    is_url(fname.to_bytes())
}

/// Does `path` end in `extension`, ignoring the dot and honouring
/// `'fileignorecase'`?
pub fn path_with_extension(path: &CStr, extension: &CStr) -> bool {
    has_extension(p_fic(), path.to_bytes(), extension.to_bytes())
}

/// Is `name` a full (absolute) path name, or a URL?
pub fn vim_is_abs_name(name: &CStr) -> bool {
    path_with_url(name) || path_is_absolute(name)
}

/// Is `fname` an absolute path? `~` counts: it names the home directory.
pub fn path_is_absolute(fname: &CStr) -> bool {
    is_absolute(fname.to_bytes())
}
