//! Looking a name up along `'path'` or `'cdpath'`.
//!
//! [`PathWalk`] puts the editor's side to a `filesearch` walk: it expands
//! environment variables in the name, reads the options, decides whether the
//! name needs them at all, and says when there is nothing.

#![forbid(unsafe_code)]

use super::FileNameOpts;
use crate::cstr;
use crate::env::expand_env_escaped;
use crate::memory::XString;
use crate::message_fmt::{emsg_text, msg_cstr};
use crate::option::vars::P_CDPATH;
use crate::option::{option_parts, split_option_part};
use crate::optionstr::OptString;
use crate::os::fs::FileID;
use crate::path::{MAXPATHL, OnDisk, buffer_path, path_with_url};
use crate::winlayer::Buf;
use ::filesearch::{Kind, Place, Settings, Walk, find_placed, is_placed};
use i18n::tr;
use std::ffi::CStr;

/// The `nth` match (from 1) for `name` along `'path'`, relative to the
/// current buffer's file; reported when there is none and `options` asks
/// for it.
pub(crate) fn find_nth_file_in_path(
    name: &[u8],
    options: FileNameOpts,
    nth: i32,
) -> Option<XString> {
    let rel_fname = Buf::current().read().name.full().map(XString::from_cstr);
    let mut walk = walk_path(name, options, rel_fname.as_ref().map(XString::as_cstr));
    let mut found = walk.next(options);
    for _ in 1..nth {
        if found.is_none() {
            break;
        }
        found = walk.next(options);
    }
    found
}

/// A walk for the files and directories called `name` in `'path'`.
/// `rel_fname` is the file the search is relative to.
pub(crate) fn walk_path(name: &[u8], options: FileNameOpts, rel_fname: Option<&CStr>) -> PathWalk {
    PathWalk::new(name, options, &buffer_path(), Kind::Any, rel_fname)
}

/// Find the directory `name` in `'cdpath'`. `rel_fname` is the file the search
/// is relative to.
pub(crate) fn find_directory_in_path(
    name: &[u8],
    options: FileNameOpts,
    rel_fname: Option<&CStr>,
) -> Option<XString> {
    PathWalk::new(name, options, &P_CDPATH.get(), Kind::Directory, rel_fname).next(options)
}

/// `name` with environment variables expanded.
///
/// With `FileNameOpts::UNESC` every `"\ "` in the result becomes a plain
/// space, so that a name escaped for the command line reaches the file
/// system whole.
fn prepare_name(name: &[u8], options: FileNameOpts) -> XString {
    let expanded = cstr::with_terminated(name, |name| expand_env_escaped(name, None, true, None));
    if !options.has(FileNameOpts::UNESC) {
        return expanded;
    }
    // Change all "\ " to " ".
    let mut name = expanded.to_vec();
    let mut out = 0;
    let mut at = 0;
    while at < name.len() {
        if name[at] == b'\\' && name.get(at + 1) == Some(&b' ') {
            at += 1;
        }
        name[out] = name[at];
        out += 1;
        at += 1;
    }
    name.truncate(out);
    XString::from_vec(name)
}

/// Say that `name` is not there, in the wording the caller earned: a first
/// call has not found it at all, a repeat call has run out.
fn report_missing(first: bool, kind: Kind, name: &CStr) {
    let name = msg_cstr(name);
    emsg_text(match (first, kind == Kind::Directory) {
        (true, true) => tr!("E344: Can't find directory \"{}\" in cdpath", name),
        (true, false) => tr!("E345: Can't find file \"{}\" in path", name),
        (false, true) => tr!("E346: No more directory \"{}\" found in cdpath", name),
        (false, false) => tr!("E347: No more file \"{}\" found in path", name),
    });
}

/// The places that `option`, `'path'` or `'cdpath'`, has for `name`.
fn places(option: &[u8], name: &[u8]) -> Vec<Place> {
    let mut places = Vec::new();
    let mut rest = option;
    while !rest.is_empty() {
        let (entry, after) = split_option_part(rest, MAXPATHL as usize, b" ,");
        rest = after;
        places.push(Place {
            name: name.to_vec(),
            ..Place::from_entry(&entry)
        });
    }
    places
}

/// One name's walk along a search option, resumed once per match: what
/// `findfile()`, `finddir()`, `gf` and `:find` drive.
///
/// The name, the option and the buffer's name are the walk's own copies: user
/// code can run between two matches.
#[derive(Debug)]
pub(crate) struct PathWalk {
    /// The name looked for, environment variables expanded.
    name: XString,
    kind: Kind,
    /// The file the search is relative to; never a URL.
    rel_fname: Option<XString>,
    /// `None` when the name says itself where it is.
    walk: Option<Walk<FileID>>,
    /// Was [`PathWalk::next`] called?
    started: bool,
}

impl PathWalk {
    /// Look for `name` along `option`, the value of `'path'` or `'cdpath'`.
    /// `rel_fname` is the file the search is relative to. Of `options` only
    /// `UNESC` matters here. An empty name finds nothing, and silently.
    pub(crate) fn new(
        name: &[u8],
        options: FileNameOpts,
        option: &[u8],
        kind: Kind,
        rel_fname: Option<&CStr>,
    ) -> Self {
        let name = if name.is_empty() {
            XString::new()
        } else {
            prepare_name(name, options)
        };
        PathWalk {
            walk: (!is_placed(&name)).then(|| Walk::new(places(option, &name))),
            name,
            kind,
            // Do not attempt to search "relative" to a URL. #6009
            rel_fname: rel_fname
                .filter(|rel| !path_with_url(rel))
                .map(XString::from_cstr),
            started: false,
        }
    }

    /// The next match, or `None` when there are no more. With
    /// `FileNameOpts::MESS` that is reported. `FileNameOpts::REL` has a name
    /// that starts with dots looked for next to `rel_fname` first.
    pub(crate) fn next(&mut self, options: FileNameOpts) -> Option<XString> {
        if self.name.is_empty() {
            return None;
        }
        let first = !core::mem::replace(&mut self.started, true);
        let relative_to = self.rel_fname.as_deref();
        let found = match &mut self.walk {
            Some(walk) => {
                let settings = Settings {
                    kind: self.kind,
                    relative_to,
                    suffixes: &suffixes(),
                };
                walk.next(&settings, &OnDisk)
            }
            // Such a name has one match.
            None if first => {
                let settings = Settings {
                    kind: self.kind,
                    relative_to: relative_to.filter(|_| options.has(FileNameOpts::REL)),
                    suffixes: &if self.kind == Kind::Directory {
                        Vec::new()
                    } else {
                        suffixes()
                    },
                };
                find_placed(&self.name, &settings, &OnDisk)
            }
            None => None,
        };
        if found.is_none() && options.has(FileNameOpts::MESS) {
            report_missing(first, self.kind, self.name.as_cstr());
        }
        found.map(XString::from_vec)
    }
}

/// The parts of the current buffer's `'suffixesadd'`.
fn suffixes() -> Vec<Vec<u8>> {
    option_parts(&Buf::current().read().b_p_sua.get()).collect()
}
