//! Deciding whether two names mean the same file.
//!
//! [`path_full_compare`] is the one with an answer for every case: same file,
//! different files, one missing, both missing — resolving both names and
//! consulting the file system when it has to. [`pathcmp`] is the text-only
//! comparison that sorts and matches names, treating a path separator as
//! less than any other byte so `"foo/bar"` sorts before `"foo-bar"`.
//! [`path_fix_case`] replaces a name's last component with the spelling the
//! file system actually uses, which is what makes completion look right on a
//! case-insensitive volume.

#![forbid(unsafe_code)]

use crate::cstr;
use crate::env::expand_env_within;
use core::ffi::c_int;
use std::ffi::CStr;

use super::*;
use crate::os::fs::{file_id, link_info};
use crate::path::MAXPATHL;

/// Compare two file names, by identity where the file system can say and by
/// name where it cannot.
///
/// Answers [`EQUAL_FILES`], [`DIFFERENT_FILES`], [`ONE_FILE_MISSING`],
/// [`BOTH_FILES_MISSING`], or — when neither file exists, `checkname` is set
/// and their full paths agree — [`EQUAL_FILE_NAMES`]. With `expandenv`, `s1`
/// has its environment variables expanded first.
pub fn path_full_compare(s1: &CStr, s2: &CStr, checkname: bool, expandenv: bool) -> FileComparison {
    let expanded1 = if expandenv {
        // Upstream's buffer is `MAXPATHL` bytes and so is its bound.
        expand_env_within(s1, MAXPATHL as usize + 1)
    } else {
        let s1 = s1.to_bytes();
        s1[..s1.len().min(MAXPATHL as usize - 1)].to_vec()
    };
    let expanded1 = cstr::owned(&expanded1);

    let id1 = file_id(&expanded1);
    let id2 = file_id(s2);
    match (id1, id2) {
        (None, None) => {
            // With no id from the file system the names are all there is.
            if checkname {
                let full = |name: &CStr| {
                    vim_full_name(name, MAXPATHL as usize, false).unwrap_or_else(|name| name)
                };
                if path_fnamecmp(&full(&expanded1), &full(s2)) == 0 {
                    return EQUAL_FILE_NAMES;
                }
            }
            BOTH_FILES_MISSING
        }
        (Some(id1), Some(id2)) if id1 == id2 => EQUAL_FILES,
        (Some(_), Some(_)) => DIFFERENT_FILES,
        _ => ONE_FILE_MISSING,
    }
}

/// Rewrite the last component of `name` with the spelling the file system
/// holds, when the two differ only in case.
///
/// Nothing happens unless a directory entry matches case-insensitively, is
/// the same byte length — a longer name would not fit where this one is —
/// and turns out to be the same file.
pub fn path_fix_case(name: &mut [u8]) {
    let Some(file_info) = cstr::with_terminated(name, link_info) else {
        return;
    };

    // Open the directory the file is in.
    let mut dir = Directory::default();
    let head = match name.iter().rposition(|&b| b == b'/') {
        None => {
            if !os_scandir(&mut dir, c".") {
                return;
            }
            0
        }
        Some(at) => {
            if !cstr::with_terminated(&name[..at], |dir_name| os_scandir(&mut dir, dir_name)) {
                return;
            }
            at + 1
        }
    };

    while let Some(entry) = os_scandir_next(&mut dir) {
        let entry = entry.to_bytes();
        // Only names that differ in case and are the same byte length.
        // TODO(upstream): accept a different length name.
        if !name[head..].eq_ignore_ascii_case(entry) {
            continue;
        }
        // Then check it really is this file, and not a second one whose
        // name happens to fold to the same thing.
        let mut newname = name[..head].to_vec();
        newname.extend_from_slice(entry);
        newname.truncate(MAXPATHL as usize);
        let same = cstr::with_terminated(&newname, link_info)
            .is_some_and(|info| info.same_file_as(&file_info));
        if same {
            let entry = entry.to_vec();
            name[head..].copy_from_slice(&entry);
            break;
        }
    }
    os_closedir(&mut dir);
}

/// Are `f1` and `f2` in the same directory? `f1` may be a short name; `f2`
/// must be a full path.
pub fn same_directory(f1: &CStr, f2: &CStr) -> bool {
    let full = vim_full_name(f1, MAXPATHL as usize, false).unwrap_or_else(|name| name);
    let head = tail_with_sep_index(&full);
    let head2 = tail_with_sep_index(f2.to_bytes());
    head == head2 && pathcmp(&full, f2.to_bytes(), Some(head)) == 0
}

/// Compare the file names `p` and `q`, over at most `maxlen` bytes of `p`,
/// with `'fileignorecase'` deciding case: [`path_cmp`].
pub fn pathcmp(p: &[u8], q: &[u8], maxlen: Option<usize>) -> c_int {
    path_cmp(p_fic(), p, q, maxlen)
}

/// The character at the start of `s` as a path comparison sees it, and how
/// many bytes it takes: a path separator is `/`, and with `ic` a character
/// is case-folded and takes its composing characters with it (they are not
/// compared); otherwise each byte stands for itself. Upstream's
/// `path_fold_char`. `s` ends at its end, which reads as NUL.
fn path_fold_char(ic: bool, s: &[u8]) -> (c_int, usize) {
    let Some(&first) = s.first() else {
        return (0, 0);
    };
    if vim_ispathsep_nocolon(c_int::from(first)) {
        return (c_int::from(b'/'), 1);
    }
    if ic {
        (char_at(s).fold().get(), cluster_len(s))
    } else {
        (c_int::from(first), 1)
    }
}

/// Compare the file names `p` and `q` as text, like `strncmp`, over at most
/// `maxlen` bytes of `p`; each ends at its end or its first NUL. Upstream's
/// `path_cmp`, which makes no file system calls.
///
/// - With `ic` characters compare by their case fold, otherwise byte for
///   byte.
/// - One trailing separator is ignored: `"foo"` equals `"foo/"`, but not
///   `"foo//"`.
/// - A separator sorts before any other character: `"foo/bar"` comes before
///   `"foobar"`.
///
/// Answers zero when they are equal, otherwise a value whose sign says
/// which sorts first.
pub fn path_cmp(ic: bool, p: &[u8], q: &[u8], maxlen: Option<usize>) -> c_int {
    let (p, q) = (cstr::until_nul(p), cstr::until_nul(q));
    let maxlen = maxlen.unwrap_or(usize::MAX);
    // Byte for byte, an equal byte folds equal and steps one: skip the common
    // prefix in one go. Buffer-name lookups compare long shared directories.
    let common = if ic {
        0
    } else {
        p.iter()
            .zip(q)
            .take(maxlen)
            .take_while(|(a, b)| a == b)
            .count()
    };
    let (mut at_p, mut at_q) = (common, common);
    let (mut c1, mut c2) = (0, 0);
    let mut len = common;
    while len < maxlen {
        let (step_p, step_q);
        (c1, step_p) = path_fold_char(ic, &p[at_p..]);
        (c2, step_q) = path_fold_char(ic, &q[at_q..]);
        if c1 == 0 || c2 == 0 || c1 != c2 {
            break;
        }
        at_p += step_p;
        at_q += step_q;
        len += step_p;
    }

    if (c1 == 0 && c2 == 0) || len >= maxlen {
        return 0;
    }
    if c1 != 0 && c2 != 0 {
        if vim_ispathsep(c1) {
            return -1;
        }
        if vim_ispathsep(c2) {
            return 1;
        }
        return c1 - c2;
    }

    // One name ran out: the other matches with a single trailing separator,
    // but not "//" or ":/".
    let (rest_of, at) = if c1 == 0 { (q, at_q) } else { (p, at_p) };
    let rest = &rest_of[at..];
    if rest.len() == 1
        && vim_ispathsep_nocolon(c_int::from(rest[0]))
        && len > 0
        && !after_pathsep(rest_of, at)
    {
        return 0;
    }
    if c1 == 0 { -1 } else { 1 }
}

pub type FileComparison = ::core::ffi::c_uint;
