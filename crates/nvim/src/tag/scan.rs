//! Scanning the tags files for matches.
//!
//! [`find_tags`] is the entry point every tag lookup goes through: it
//! walks the tags files that apply ([`TagFiles`](super::TagFiles)), has the
//! `tagsfile` crate read each one, and hands back the matching lines grouped
//! by how good a match they are. [`FindTags`] is the state it threads through
//! that and [`collect`](super::collect). [`find_tag_names`] and
//! [`find_help_tag_matches`] are the same search for the two callers that want
//! something other than whole lines.

#![forbid(unsafe_code)]

use super::*;
use crate::cstr;
use crate::guard::Suppress;
use crate::mbyte::{CONV_NONE, CONV_NONE_INIT};
use crate::memory::XString;
use crate::message_fmt::msg_cstr;
use crate::option::vars::P_HLG;
use crate::options::{
    OPT_TC_FLAG_FOLLOWIC, OPT_TC_FLAG_FOLLOWSCS, OPT_TC_FLAG_IGNORE, OPT_TC_FLAG_MATCH,
    OPT_TC_FLAG_SMART,
};
use crate::regexp::{RE_MAGIC, RegMatch};
use crate::search::ignorecase_opt;
use crate::semsg;
use crate::smsg;
use crate::tag::{MT_COUNT, MT_GL_CUR, MT_GL_OTH, MT_IC_OFF, MT_RE_OFF, MT_ST_CUR, MT_ST_OTH};
use crate::winlayer::Buf;
use ::tagsfile::{Entry, Host, How, Options, Query, Scan, Stop};
use core::cell::RefCell;
use core::ffi::{CStr, c_int};
use core::hash::{Hash, Hasher};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;

/// What the names in a tags file are compared with, and how they are read.
#[derive(Debug)]
struct Names {
    /// The compiled pattern, when the caller asked for a regexp.
    regmatch: RefCell<RegMatch>,
    /// Room for a name with the terminator that the regexp engine wants.
    name: RefCell<Vec<u8>>,
    /// The conversion that a file's `!_TAG_FILE_ENCODING` asked for.
    conversion: RefCell<VimConv>,
    /// Insert-mode completion wants to know about keys that are typed.
    is_completion: bool,
}

impl Host for Names {
    fn find(&self, name: &[u8], ignore_case: bool) -> Option<usize> {
        let mut text = self.name.borrow_mut();
        text.clear();
        text.extend_from_slice(name);
        text.push(0);
        let mut regmatch = self.regmatch.borrow_mut();
        regmatch.rm_ic = ignore_case;
        vim_regexec(&mut regmatch, cstr::in_bytes(&text), 0)
            .then(|| regmatch.starts[0].unwrap_or(0))
    }

    fn set_encoding(&self, encoding: &[u8]) -> bool {
        let name = cstr::owned(encoding);
        let mut conversion = self.conversion.borrow_mut();
        let _ = p_enc(|value| conversion.setup(Some(&name), Some(value)));
        conversion.vc_type != CONV_NONE
    }

    fn convert(&self, line: &[u8]) -> Option<Vec<u8>> {
        self.conversion.borrow_mut().convert(line)
    }

    fn interrupted(&self, jumping: bool) -> bool {
        // Check for CTRL-C, more often when jumping around.
        if jumping {
            line_breakcheck();
        } else {
            fast_breakcheck();
        }
        if self.is_completion {
            ins_compl_check_keys(30, false);
        }
        GOT_INT.get() || ins_compl_interrupted()
    }
}

/// One match, as the search keeps it until it hands the list over.
///
/// Two matches are the same match when their keys are equal; the score
/// and the order found take no part in that.
#[derive(Debug)]
pub(crate) struct Found {
    /// When it was found, which orders a bucket.
    seq: usize,
    /// The match itself: `<tags file>NUL<line>` for a whole line, the name
    /// (or a `'showfulltag'` pattern) alone, or `<name>@<lang>` for help.
    pub(crate) key: Vec<u8>,
    /// A help match's heuristic score, which orders the help listing.
    pub(crate) score: Vec<u8>,
    /// The `MT_*` priority the caller is told: the bucket, except for a
    /// `'tagfunc'` answer, which carries its own.
    pub(crate) priority: u8,
}

impl Found {
    pub(crate) fn new(key: Vec<u8>, priority: usize) -> Self {
        Found {
            seq: 0,
            key,
            score: Vec::new(),
            priority: u8::try_from(priority).expect("an MT_* bucket"),
        }
    }
}

impl Hash for Found {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key.hash(state);
    }
}

impl PartialEq for Found {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for Found {}

/// A match [`find_tags`] answered: one line of a tags file — or a
/// `'tagfunc'` answer in that shape — and the file it came from.
#[derive(Clone, Debug)]
pub(crate) struct TagMatch {
    /// The `MT_*` priority it was filed under.
    pub(crate) priority: u8,
    /// `<tags file name>NUL<line>`.
    text: Vec<u8>,
    /// Where the line starts in `text`.
    line_at: usize,
}

impl TagMatch {
    fn new(priority: u8, text: Vec<u8>) -> Self {
        let line_at = cstr::until_nul(&text).len() + 1;
        TagMatch {
            priority,
            text,
            line_at,
        }
    }

    /// The name of the tags file the line came from; empty for a
    /// `'tagfunc'` answer.
    pub(crate) fn tag_fname(&self) -> &[u8] {
        &self.text[..self.line_at - 1]
    }

    /// The line.
    pub(crate) fn line(&self) -> &[u8] {
        &self.text[self.line_at..]
    }

    /// The line, taken apart.
    pub(crate) fn entry(&self) -> Entry<'_> {
        Entry::parse(self.line()).expect("a match is a line with two tabs")
    }
}

/// The matches in one bucket.
type Seen = HashSet<Found>;

/// The state one [`find_tags`] call threads through the readers.
#[derive(Debug)]
pub(crate) struct FindTags {
    /// Stop as soon as the current file is done — enough matches were
    /// found, the file was malformed, or the user interrupted.
    stop_searching: bool,
    /// Ignore case. A file that is sorted with case folded can turn it on.
    ignore_case: bool,
    /// The name of the tags file being read.
    pub(crate) tag_fname: XString,
    /// The `TAG_*` flags the caller passed.
    pub(crate) flags: TagFlags,
    /// Only help tags are wanted.
    pub(crate) help_only: bool,
    /// At least one tags file was opened; otherwise E433.
    did_open: bool,
    /// `MAXCOL` to find every match, otherwise how many are enough.
    mincount: c_int,
    /// Read the file line by line rather than bisecting it.
    linear: bool,
    /// The two-letter language of the tags file being read.
    pub(crate) help_lang: [u8; 2],
    /// How far down `'helplang'` that language is, which is what orders
    /// help matches.
    pub(crate) help_pri: c_int,
    /// The language the pattern's `@xx` suffix asked for, if any.
    help_lang_find: Option<[u8; 2]>,
    /// The current buffer is a `.txt` help file, whose language is "en".
    is_txt: bool,
    /// How many matches have been found, over every bucket.
    match_count: c_int,
    /// The matches, one set per priority.
    found: [Seen; MT_COUNT],
    /// What `'tagfunc'` answered: every one kept, in order, none of them
    /// looked at for duplicates.
    from_tagfunc: Vec<Found>,
    /// How many matches have been offered so far, which orders a bucket.
    seq: usize,
}

impl FindTags {
    /// The state for one search.
    fn new(flags: TagFlags, mincount: c_int) -> Self {
        FindTags {
            stop_searching: false,
            ignore_case: false,
            tag_fname: XString::default(),
            flags,
            help_only: flags.has(TagFlags::HELP),
            did_open: false,
            mincount,
            linear: false,
            help_lang: *b"\0\0",
            help_pri: 0,
            help_lang_find: None,
            is_txt: false,
            match_count: 0,
            found: core::array::from_fn(|_| Seen::default()),
            from_tagfunc: Vec::new(),
            seq: 0,
        }
    }

    /// File `found` under `bucket`, unless an equal one is already there.
    #[inline]
    pub(crate) fn record(&mut self, bucket: usize, mut found: Found) {
        found.seq = self.seq;
        self.seq += 1;
        if self.found[bucket].insert(found) {
            self.match_count += 1;
        }
    }

    /// Which of the sixteen buckets a match belongs in.
    #[inline]
    pub(crate) fn bucket(is_static: bool, is_current: bool, how: &How) -> usize {
        let mut bucket = match (is_static, is_current) {
            (true, true) => MT_ST_CUR,
            (true, false) => MT_ST_OTH,
            (false, true) => MT_GL_CUR,
            (false, false) => MT_GL_OTH,
        };
        if !how.with_case {
            bucket += MT_IC_OFF;
        }
        if how.pattern_at.is_some() {
            bucket += MT_RE_OFF;
        }
        bucket
    }

    /// Work out the language and priority of the help tags file about to
    /// be read, answering false to skip the file entirely.
    fn in_help_init(&mut self) -> bool {
        // "doc/tags-xx" names its language; anything else, and a
        // ".txt" help file, is English.
        self.help_lang = match &self.tag_fname[..] {
            _ if self.is_txt => *b"en",
            [_, .., b'-', a, b] => [*a, *b],
            _ => *b"en",
        };

        // When a language was asked for, skip every other one.
        if let Some(wanted) = self.help_lang_find
            && !wanted.eq_ignore_ascii_case(&self.help_lang)
        {
            return false;
        }

        // For CTRL-] in a help file prefer a match in the same
        // language: a help file for language xx is named "*.xxx".
        let buffer = Buf::current();
        let held = buffer.read();
        let fname = held.name.shown().map_or(&[][..], CStr::to_bytes);
        let flen = fname.len();
        if self.flags.has(TagFlags::KEEP_LANG)
            && self.help_lang_find.is_none()
            && flen > 4
            && fname[flen - 1] == b'x'
            && fname[flen - 4] == b'.'
            && lang_is(&fname[flen - 3..], self.help_lang)
        {
            self.help_pri = 0;
            return true;
        }
        drop(held);

        // Otherwise the position in 'helplang' is the priority.
        self.help_pri = 1;
        let hlg = P_HLG.get();
        let hlg: &[u8] = &hlg;
        let mut at = Some(0);
        while let Some(entry) = at.and_then(|at| hlg.get(at..)).filter(|e| !e.is_empty()) {
            if lang_is(entry, self.help_lang) {
                break;
            }
            self.help_pri += 1;
            at = at
                .zip(entry.iter().position(|&b| b == b','))
                .map(|(at, comma)| at + comma + 1);
        }
        if at.is_none_or(|at| at >= hlg.len()) {
            // Not in 'helplang': sort last, but prefer English.
            self.help_pri += 1;
            if !self.help_lang.eq_ignore_ascii_case(b"en") {
                self.help_pri += 1;
            }
        }
        true
    }

    /// Let `'tagfunc'` answer instead of reading any tags file.
    ///
    /// `None` when there is no `'tagfunc'` to ask, or it declined: the tags
    /// files are read instead. `Some(false)` when it could not be used --
    /// the search then answers no list; `Some(true)` when its tags are in.
    fn apply_tagfunc(&mut self, pat: &CStr, buf_ffname: Option<&CStr>) -> Option<bool> {
        if self.flags.has(TagFlags::NO_TAGFUNC)
            || TAGFUNC_RUNNING.get()
            || !Buf::current().read().b_p_tfu.is_set()
        {
            return None;
        }
        TAGFUNC_RUNNING.set(true);
        // `'tagfunc'` does its own filtering, so every answer is kept
        // and none of them is looked at for duplicates.
        let answer = find_tagfunc_tags(pat, self.flags, buf_ffname);
        TAGFUNC_RUNNING.set(false);
        match answer {
            TagfuncAnswer::Declined => None,
            TagfuncAnswer::Unusable => Some(false),
            TagfuncAnswer::Tags(tags) => {
                self.match_count = c_int::try_from(tags.len()).unwrap_or(c_int::MAX);
                self.from_tagfunc = tags;
                Some(true)
            }
        }
    }

    /// Read every matching tag out of the file named by `tag_fname`.
    fn in_file(&mut self, query: &Query, names: &Names, buf_ffname: Option<&CStr>) {
        // A help tags file for another language is skipped entirely.
        if Buf::current().b_help() && !self.in_help_init() {
            return;
        }

        // A file that does not exist is silently ignored; E433 is
        // given further on, and only when not one was found.
        let Ok(file) = File::open(OsStr::from_bytes(&self.tag_fname)) else {
            return;
        };
        if p_verbose() >= 5 {
            verbose_enter();
            let tag_fname = msg_cstr(self.tag_fname.as_cstr());
            smsg!(0, "Searching tags file {tag_fname}");
            verbose_leave();
        }
        self.did_open = true;

        let options = Options {
            ignore_case: self.ignore_case,
            ignore_folded_case: p_ic() || !self.flags.has(TagFlags::NOIC),
            bisect: !self.linear,
        };
        let mut scan = Scan::new(file, query, options, names);
        loop {
            match scan.next_hit() {
                Ok(Some(hit)) => self.add_match(&hit, buf_ffname),
                Ok(None) => break,
                Err(Stop::Interrupted) => {
                    self.stop_searching = true;
                    break;
                }
                Err(Stop::Malformed { before }) => {
                    let tag_fname = msg_cstr(self.tag_fname.as_cstr());
                    semsg!("E431: Format error in tags file \"{tag_fname}\"");
                    semsg!("Before byte {before}");
                    self.stop_searching = true;
                    break;
                }
            }
            // For completion, stop once there are plenty.
            if self.mincount == TAG_MANY && self.match_count >= TAG_MANY {
                break;
            }
        }
        self.ignore_case = scan.ignores_case();
        if scan.is_unsorted() {
            let tag_fname = msg_cstr(self.tag_fname.as_cstr());
            semsg!("E432: Tags file not sorted: {tag_fname}");
        }

        // Stop searching once enough tags have been found.
        if self.match_count >= self.mincount {
            self.stop_searching = true;
        }
    }

    /// Hand the matches over, best priority first and in the order found
    /// within a priority.
    fn into_found(self) -> Vec<Found> {
        let mut out = self.from_tagfunc;
        out.reserve(usize::try_from(self.match_count).unwrap_or(0));
        for bucket in self.found {
            let start = out.len();
            out.extend(bucket);
            out[start..].sort_unstable_by_key(|found| found.seq);
        }
        out
    }
}

/// Whether `at` starts with the two letters of `lang`, ignoring case.
fn lang_is(at: &[u8], lang: [u8; 2]) -> bool {
    cstr::byte_at(at, 0).eq_ignore_ascii_case(&lang[0])
        && cstr::byte_at(at, 1).eq_ignore_ascii_case(&lang[1])
}

/// Search the tags files that apply for tags matching `pat`, answering the
/// matches in the shape `flags` asks for.
///
/// `None` -- no list, which is not "nothing found" -- when the search could
/// not run: `pat` is a regexp that does not compile (its message
/// suppressed), or `'tagfunc'` could not be used (said by the `'tagfunc'`
/// code when it had something to say: E987, a bad item; a missing function
/// or a failed call is not).
///
/// There is a priority in which a kind of match is recognised:
///
/// 6. a static or global tag fully matching, in the current file;
/// 5. a global tag fully matching, in another file;
/// 4. a static tag fully matching, in another file;
/// 3. a static or global tag matching but for case, in the current file;
/// 2. a global tag matching but for case, in another file;
/// 1. a static tag matching but for case, in another file.
///
/// `flags` is a set of `TagFlags::HELP` (only help tags), `TagFlags::NAMES` (answer
/// only the names), `TagFlags::REGEXP` (`pat` is a regexp), `TagFlags::NOIC` (do not
/// always ignore case), `TagFlags::KEEP_LANG` (keep the help language) and
/// `TagFlags::NO_TAGFUNC` (do not call `'tagfunc'`).
///
/// `mincount` is `MAXCOL` to find every match, otherwise how many are
/// enough. `buf_ffname` is the buffer whose matches take priority; it is the
/// caller's own copy, because `'tagfunc'` may rename the buffer.
fn search(
    pat: &[u8],
    flags: TagFlags,
    mincount: c_int,
    buf_ffname: Option<&CStr>,
) -> Option<Vec<Found>> {
    // Find every match when the caller wants them all, and also for
    // completion, where the count is only a cut-off.
    let findall = mincount == c_int::MAX || mincount == TAG_MANY;
    let has_re = flags.has(TagFlags::REGEXP);
    let noic = flags.has(TagFlags::NOIC);
    // The pattern as the caller gave it, for 'tagcase' and 'tagfunc'.
    let pattern = XString::from_bytes(cstr::until_nul(pat));

    let save_p_ic = p_ic();
    // 'tagcase' decides how case is treated for this search.
    let tagcase = match Buf::current().b_tc_flags() {
        0 => TC_FLAGS.get(),
        local => local,
    };
    if tagcase == OPT_TC_FLAG_IGNORE {
        P_IC.set(true);
    } else if tagcase == OPT_TC_FLAG_MATCH {
        P_IC.set(false);
    } else if tagcase == OPT_TC_FLAG_FOLLOWSCS {
        P_IC.set(ignorecase_opt(&pattern, p_ic(), p_scs()));
    } else if tagcase == OPT_TC_FLAG_SMART {
        P_IC.set(ignorecase_opt(&pattern, true, true));
    } else {
        assert_eq!(
            tagcase, OPT_TC_FLAG_FOLLOWIC,
            "'tagcase' is one of its five values"
        );
    }

    let help_save = Buf::current().b_help();
    if flags.has(TagFlags::HELP) {
        Buf::current().set_b_help(true);
    }

    // In a help buffer a trailing "@xx" names the language wanted.
    let bytes: &[u8] = &pattern;
    let (text, help_lang_find) = if Buf::current().b_help()
        && let [.., b'@', a, b] = bytes
        && a.is_ascii_alphabetic()
        && b.is_ascii_alphabetic()
    {
        (&bytes[..bytes.len() - 3], Some([*a, *b]))
    } else {
        (bytes, None)
    };
    let mut st = FindTags::new(flags, mincount);
    st.help_lang_find = help_lang_find;
    let significant = usize::try_from(p_tl()).unwrap_or(0);
    let query = if has_re {
        Query::pattern(text, p_magic(), significant)
    } else {
        Query::name(text, significant)
    };

    // A pattern that does not compile is the caller's problem, not a
    // message from here.
    let no_emsg = Suppress::emsg_outright();
    let regmatch = has_re.then(|| {
        let flags = if p_magic() { RE_MAGIC } else { 0 };
        RegMatch::compile(XString::from_bytes(text).as_cstr(), flags, false)
    });
    drop(no_emsg);
    let names = match regmatch {
        // It did not compile.
        Some(None) => None,
        regmatch => Some(Names {
            regmatch: RefCell::new(regmatch.flatten().unwrap_or_default()),
            name: RefCell::default(),
            conversion: RefCell::new(CONV_NONE_INIT),
            is_completion: flags.has(TagFlags::INS_COMP),
        }),
    };

    let mut searched = false;
    if let Some(names) = &names {
        // No answer from 'tagfunc': the tag files are searched below.
        let tagfunc = st.apply_tagfunc(pattern.as_cstr(), buf_ffname);
        searched = tagfunc.unwrap_or(false);
        if tagfunc.is_none() {
            // A ".txt" help file keeps "en" as its language.
            if flags.has(TagFlags::KEEP_LANG) && st.help_lang_find.is_none() {
                let buffer = Buf::current();
                let held = buffer.read();
                let fname = held.name.shown().map_or(&[][..], CStr::to_bytes);
                st.is_txt =
                    fname.len() > 4 && fname[fname.len() - 4..].eq_ignore_ascii_case(b".txt");
                drop(held);
            }

            // Ignoring case rules out bisection, so a search that may
            // ignore case reads every file twice: once matching case,
            // and again ignoring it if nothing turned up.
            st.ignore_case = (p_ic() || !noic) && (findall || !query.has_head() || !p_tbs());
            for round in 1..=2 {
                st.linear = !query.has_head() || !p_tbs() || round == 2;

                let mut files = TagFiles::new();
                while let Some(name) = files.next() {
                    st.tag_fname = name;
                    st.in_file(&query, names, buf_ffname);
                    if st.stop_searching {
                        searched = true;
                        break;
                    }
                }
                drop(files);

                if st.stop_searching || st.linear || (!p_ic() && noic) || st.ignore_case {
                    break;
                }
                st.ignore_case = true;
            }

            if !st.stop_searching {
                if !st.did_open && flags.has(TagFlags::VERBOSE) {
                    tag_emsg(c"E433: No tags file");
                }
                searched = true;
            }
        }
    }

    let found = searched.then(|| st.into_found());

    Buf::current().set_b_help(help_save);
    P_IC.set(save_p_ic);
    found
}

/// Search the tags files that apply for tags matching `pat`: the lines
/// that matched, best first, or `None` when the search could not run. See
/// [`search`] for the order, the flags and the `None`; `TagFlags::NAMES` and
/// `TagFlags::HELP` have callers of their own.
pub(crate) fn find_tags(
    pat: &[u8],
    flags: TagFlags,
    mincount: c_int,
    buf_ffname: Option<&CStr>,
) -> Option<Vec<TagMatch>> {
    debug_assert!(!flags.has(TagFlags::NAMES | TagFlags::HELP));
    let found = search(pat, flags, mincount, buf_ffname)?;
    Some(
        found
            .into_iter()
            .map(|found| TagMatch::new(found.priority, found.key))
            .collect(),
    )
}

/// [`find_tags`] for the names alone — and, with `'showfulltag'` during
/// insert-mode completion, each name's search pattern after it.
pub(crate) fn find_tag_names(
    pat: &[u8],
    flags: TagFlags,
    mincount: c_int,
    buf_ffname: Option<&CStr>,
) -> Option<Vec<XString>> {
    let found = search(pat, flags | TagFlags::NAMES, mincount, buf_ffname)?;
    Some(
        found
            .into_iter()
            .map(|found| XString::from_vec(found.key))
            .collect(),
    )
}

/// A help match's two fields: the tag as offered (`{name}@{lang}`) and the
/// heuristic score that orders the listing.
pub(crate) type HelpTagMatch = (Vec<u8>, Vec<u8>);

/// [`find_tags`] of a help pattern: each match as its two fields.
pub(crate) fn find_help_tag_matches(
    pat: &CStr,
    flags: TagFlags,
    mincount: c_int,
) -> Option<Vec<HelpTagMatch>> {
    debug_assert!(flags.has(TagFlags::HELP));
    let found = search(pat.to_bytes(), flags, mincount, None)?;
    Some(
        found
            .into_iter()
            .map(|found| (found.key, found.score))
            .collect(),
    )
}
