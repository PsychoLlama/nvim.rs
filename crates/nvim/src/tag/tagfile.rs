//! Which files hold the tags.
//!
//! [`TagFiles`] walks the `'tags'` option one name at a time, expanding
//! wildcards, following `./` relative to the current file and, in a help
//! buffer, visiting every `doc/tags` in `'runtimepath'` instead.
//! [`expand_tag_fname`] is the other half of `'tagrelative'`: it turns a
//! file name a tags file mentions into one the editor can open.

#![forbid(unsafe_code)]

use super::*;
use crate::cmdexpand::defs::ExpandContext;
use crate::cmdexpand::{WildMode, WildOpts};
use crate::cstr;
use crate::option::defs::CpoFlag;
use crate::option::vars::{P_HF, P_TAGS};
use crate::option::{cpo_has, split_option_part};
use crate::optionstr::{OptString, local_or_global};
use crate::os::fs::FileID;
use crate::path::{MAXPATHL, OnDisk, simplify_filename, tail_start};
use crate::runtime::{RuntimeOpts, do_in_runtimepath_visit};
use crate::winlayer::Buf;
use ::filesearch::{Kind, Place, Settings, Walk};
use core::ffi::CStr;

/// The tags files that apply to the current buffer, in the order they are
/// searched.
///
/// A help buffer takes its tags from every `doc/tags` and `doc/tags-??` in
/// `'runtimepath'` — a completely different list — so which half of this
/// runs is decided once, when the walk starts.
///
/// (Upstream re-reads `CURBUF->b_help` on every call but only initialises
/// on the first, so a buffer that stopped being a help buffer part-way
/// through a walk would dereference a NULL `'tags'` copy. Deciding once
/// is the same behaviour without the crash.)
#[derive(Debug)]
pub(crate) enum TagFiles {
    /// The files in `'runtimepath'`.
    Help(HelpTags),
    /// A walk along a copy of `'tags'`: autocommands may change the option
    /// without telling us.
    Listed(Walk<FileID>),
}

/// The help tags files, once `'runtimepath'` has been walked for them.
#[derive(Debug)]
pub(crate) struct HelpTags {
    found: Vec<XString>,
    /// How many have been answered. One past the end means the
    /// `'helpfile'` fallback has been answered too.
    at: usize,
}

impl TagFiles {
    /// Start a walk over the tags files for the current buffer.
    pub(crate) fn new() -> Self {
        if Buf::current().b_help() {
            return TagFiles::Help(HelpTags::collect());
        }
        let tags = local_or_global(&Buf::current().read().b_p_tags, P_TAGS).get();
        TagFiles::Listed(Walk::new(places(&tags)))
    }

    /// The next tags file to read, or `None` when there are no more.
    ///
    /// The name is not checked for existence in a help buffer; elsewhere
    /// it is one the search just found.
    pub(crate) fn next(&mut self) -> Option<XString> {
        match self {
            TagFiles::Help(help) => help.next(),
            TagFiles::Listed(walk) => {
                // With "d" in 'cpoptions' "./" is the current directory, not
                // that of the current file.
                let file = if cpo_has(CpoFlag::DOTTAG) {
                    None
                } else {
                    Buf::current().read().name.full().map(XString::from_cstr)
                };
                let settings = Settings {
                    kind: Kind::File,
                    relative_to: file.as_deref(),
                    suffixes: &[],
                };
                walk.next(&settings, &OnDisk).map(XString::from_vec)
            }
        }
    }
}

/// The places `'tags'` names. The last component of an entry is the name to
/// look for.
fn places(tags: &[u8]) -> Vec<Place> {
    let mut places = Vec::new();
    let mut rest = tags;
    while !rest.is_empty() {
        // Cut where upstream's `copy_option_part` into a `MAXPATHL` buffer
        // cuts it.
        let (entry, after) = split_option_part(rest, MAXPATHL as usize - 1, b" ,");
        rest = after;
        let mut place = Place::from_entry(&entry);
        place.name = place.dir.split_off(tail_start(&place.dir));
        places.push(place);
    }
    places
}

impl HelpTags {
    /// Find every `doc/tags` and `doc/tags-??` in `'runtimepath'`.
    fn collect() -> Self {
        let mut found: Vec<XString> = Vec::new();
        do_in_runtimepath_visit(
            c"doc/tags doc/tags-??",
            RuntimeOpts::ALL,
            &mut |fnames: &[&CStr], all: bool| {
                for name in fnames {
                    found.push(simplified(name.to_bytes()));
                    if !all {
                        break;
                    }
                }
                !fnames.is_empty()
            },
        );
        HelpTags { found, at: 0 }
    }

    fn next(&mut self) -> Option<XString> {
        if let Some(name) = self.found.get(self.at) {
            self.at += 1;
            return Some(name.clone());
        }
        // Nothing more in 'runtimepath': use 'helpfile' if it exists and
        // has not been used yet, with "help.txt" replaced by "tags".
        if self.at > self.found.len() {
            return None;
        }
        self.at += 1;
        // A copy: the name is built out of it below.
        let helpfile = P_HF.get();
        let hf = &*helpfile;
        if hf.is_empty() {
            return None;
        }
        // Upstream copies it into a `MAXPATHL` buffer with four bytes
        // held back for "tags"; the truncation is kept.
        let hf = &hf[..hf.len().min(MAXPATHL as usize - c"tags".count_bytes() - 1)];
        let name = simplified(&[&hf[..tail_start(hf)], b"tags".as_slice()].concat());
        // Avoid answering a name 'runtimepath' already gave us.
        (!self.found.iter().any(|f| *f == name)).then_some(name)
    }
}

/// [`simplify_filename`], in a string of the editor's.
fn simplified(name: &[u8]) -> XString {
    XString::from_vec(simplify_filename(name))
}

/// The name of the file a tags file's entry points at, as the editor can
/// open it.
///
/// With `expand`, wildcards and environment variables in `fname` are
/// expanded first — but never a backtick, which would run a shell command.
/// With `'tagrelative'` set (and always in a help buffer), a relative name
/// is taken relative to the tags file's own directory rather than to the
/// current one.
pub(crate) fn expand_tag_fname(fname: &[u8], tag_fname: &[u8], expand: bool) -> XString {
    // Expand the file name (for environment variables) when needed.
    // Backticks are disallowed: they could run arbitrary shell
    // commands. This is not needed for tags file names themselves.
    let expanded = if expand && has_wildcard(fname) && !fname.contains(&b'`') {
        let mut xpc = Expand::new();
        xpc.context = ExpandContext::Files;
        let options = WildOpts::LIST_NOTFOUND | WildOpts::SILENT;
        let pattern = cstr::owned(fname);
        expand_one(
            &mut xpc,
            Some(&pattern),
            None,
            options,
            WildMode::ExpandFree,
        )
    } else {
        None
    };
    let fname = expanded.as_deref().unwrap_or(fname);

    // The tags file's own directory, empty when it has none.
    let dir = &tag_fname[..tail_start(tag_fname)];

    if (p_tr() || Buf::current().b_help())
        && !cstr::with_terminated(fname, vim_is_abs_name)
        && !dir.is_empty()
    {
        // Translate names like "src/a/../b/file.c" into "src/b/file.c".
        let room = MAXPATHL as usize - dir.len() - 1;
        simplified(&[dir, &fname[..fname.len().min(room)]].concat())
    } else {
        XString::from_bytes(fname)
    }
}
