//! Matching brackets.
//!
//! [`findmatchlimit`] is the walk `%` and its neighbours share: from a
//! position it looks for the other half of a `'matchpairs'` pair, a
//! `#if`/`#endif` partner, or the end of a C comment or raw string. What
//! it has to get right is everything that makes a bracket *not* count —
//! a `//` or Lisp `;` comment ([`check_linecomment`]), a string, an
//! escaping backslash, a raw-string delimiter ([`find_rawstring_end`]) —
//! and the `'cpoptions'` flags `%` and `M` that switch those rules off.

#![forbid(unsafe_code)]

use super::*;
use crate::charset::skip;
use crate::cstr::byte_at;
use crate::mbyte::Codepoint;
use crate::mbyte::{c_cluster_len, char_at};
use crate::normal::defs::MotionType;
use crate::option::cpo_has;
use crate::option::defs::CpoFlag;
use crate::optionstr::OptStringRef;
use crate::search::{BACKWARD, FORWARD};
use crate::search::{FM_BACKWARD, FM_BLOCKSTOP, FM_FORWARD, FM_SKIPCOMM};
use crate::strings::has_char;
use crate::winlayer::{Buf, LineText, Win};
use core::ffi::c_int;

/// Find the match for the bracket under the cursor.
pub fn findmatch(op: Option<&mut OpArg>, initc: Codepoint) -> Option<Pos> {
    findmatchlimit(op, initc, 0, 0)
}

/// Find the matching paren or brace, if it is within `maxtravel` lines of
/// the cursor. A `maxtravel` of 0 means "search until falling off the
/// edge of the file".
///
/// `initc` is the character to find a match for; NUL means the character
/// at or after the cursor. Four values are special: `'*'` looks for the
/// other end of a `/* */` comment, `'/'` does the same but ignores a
/// comment end, `'#'` looks for a preprocessor directive, and `'R'` looks
/// for the start of a raw string `R"delim(text)delim"` (backwards only).
///
/// `flags` is `FM_BACKWARD`/`FM_FORWARD` (which way to look, for the
/// `'/'`, `'*'` and `'#'` forms), `FM_BLOCKSTOP` (stop at a `{` or `}`
/// in column 0) and `FM_SKIPCOMM` (skip over comments; the cursor must
/// start outside a block comment).
///
/// `op` is only ever written to — `op.motion_type`, for the linewise
/// `#if` case — and all but four of the callers have no operator to
/// offer, which is why it is an `Option` and not a pointer.
pub fn findmatchlimit(
    op: Option<&mut OpArg>,
    initc: Codepoint,
    flags: c_int,
    maxtravel: int64_t,
) -> Option<Pos> {
    find_match(op, initc, flags, maxtravel)
}

// ---------------------------------------------------------------------
// Deciding what to look for.
// ---------------------------------------------------------------------

/// The byte `off` bytes away from byte column `col`, as the pointer walk
/// read it.
///
/// Past the end of the line is its terminator, which is what stopped every
/// forward test. Before the start of the line is the one place this is not
/// the pointer's answer: the C read the byte before the line, and every
/// caller guards against reaching that, so answering NUL keeps the guards
/// honest and takes the read out of the language.
fn at_col(line: &[u8], col: usize, off: isize) -> u8 {
    col.checked_add_signed(off).map_or(0, |i| byte_at(line, i))
}

/// The byte column of the character before `line[col]`; `None` at the
/// start of the line. Handles multi-byte characters.
fn prev_col(line: &[u8], col: usize) -> Option<usize> {
    let col = col.checked_sub(1)?;
    Some(if col > 0 {
        col - head_off(line, col)
    } else {
        col
    })
}

/// Whether the character before `line[col]` is `ch`.
fn check_prevcol(line: &[u8], col: usize, ch: u8) -> bool {
    prev_col(line, col).is_some_and(|prev| byte_at(line, prev) == ch)
}

/// How many backslashes immediately precede `line[col]`.
///
/// An odd number means the character there is escaped. `'cpoptions'` "M"
/// switches the whole idea off, and both callers check that first.
fn backslash_count(line: &[u8], col: usize) -> usize {
    let mut count = 0;
    let mut col = col;
    while let Some(prev) = prev_col(line, col).filter(|&prev| byte_at(line, prev) == b'\\') {
        count += 1;
        col = prev;
    }
    count
}

/// Look `*initc` up in `'matchpairs'`.
///
/// `'matchpairs'` is `"x:y,x:y"`. On a hit, `*findc` becomes the opposite
/// character and `*backwards` the direction to look in; with `switchit`
/// the roles are swapped, which is how `%` on a closing bracket comes to
/// look backwards for the opening one. Everything is left alone when the
/// character is not in the option.
fn find_mps_values(target: &mut Target, switchit: bool) {
    let (initc, findc) = (&mut target.initc, &mut target.findc);
    let backwards = &mut target.backwards;
    let buf = Buf::current();
    let held = buf.read();
    let mps = held.b_p_mps.bytes();
    // The walk reads the value as the C string it is: the end is a NUL.
    let char_from = |i: usize| char_at(mps.get(i..).unwrap_or_default());
    let len_from = |i: usize| c_cluster_len(mps.get(i..).unwrap_or_default());
    let mut ptr = 0;
    while ptr < mps.len() {
        // The opening half of this pair.
        if char_from(ptr).get() == (*initc).get() {
            let other = char_from(ptr + len_from(ptr) + 1);
            if switchit {
                *findc = *initc;
                *initc = other;
                *backwards = true;
            } else {
                *findc = other;
                *backwards = false;
            }
            return;
        }
        // The closing half.
        let prev = ptr;
        ptr += len_from(ptr) + 1;
        if char_from(ptr).get() == (*initc).get() {
            if switchit {
                *findc = *initc;
                *initc = char_from(prev);
                *backwards = false;
            } else {
                *findc = char_from(prev);
                *backwards = true;
            }
            return;
        }
        ptr += len_from(ptr);
        if byte_at(mps, ptr) == b',' {
            ptr += 1;
        }
    }
    drop(held);
}

/// What the walk is looking for, once `initc` and the text under the
/// cursor have been interpreted.
#[derive(Debug)]
struct Target {
    /// The character that opens; NUL when looking for a comment end.
    initc: Codepoint,
    /// The character that closes.
    findc: Codepoint,
    backwards: bool,
    /// Which way a comment end is being looked for; 0 when the target is
    /// a bracket pair.
    comment_dir: c_int,
    /// `[/` ignores running backwards into a `*/`: for that command any
    /// comment will do.
    ignore_cend: bool,
    /// `'R'`: the target is a raw-string start.
    raw_string: bool,
    /// Whether the bracket the walk started on was itself escaped; only a
    /// match with the same escaping counts.
    match_escaped: bool,
}

/// What interpreting `initc` decided to do.
#[derive(Debug)]
enum Plan {
    /// Walk the buffer looking for this target.
    Walk(Target),
    /// Walk lines looking for a `#if`/`#else`/`#endif` partner, in this
    /// direction.
    Hash(c_int),
    /// There is nothing to look for.
    Nothing,
}

/// Interpret `initc` and, when it is NUL, the text under the cursor.
///
/// May move `pos` — onto the other half of a `/*` or `*/`, or forward
/// along the line to the first bracket after the cursor.
///
/// `line` has to be the line `pos` is on for the answer to mean anything,
/// but that is a correctness claim and not a memory one: a mismatched
/// pair reads the wrong bytes of a slice it still owns, and every read
/// here is bounds-checked.
fn make_plan(
    op: Option<&mut OpArg>,
    initc: Codepoint,
    dir: c_int,
    pos: &mut Pos,
    line: &[u8],
    cpo_match: bool,
    cpo_bsl: bool,
) -> Plan {
    let mut target = Target {
        initc,
        findc: Codepoint::NUL,
        backwards: false,
        comment_dir: 0,
        ignore_cend: false,
        raw_string: false,
        match_escaped: false,
    };

    // '/' and '*' are special cases: look for the start or end of a
    // comment. When '/' is used, running backwards into a "*/" is
    // ignored, because for the "[*" command any comment will do.
    if initc == b'/' || initc == b'*' || initc == b'R' {
        target.comment_dir = dir;
        target.ignore_cend = initc == b'/';
        target.backwards = dir != FORWARD;
        target.raw_string = initc == b'R';
        target.initc = Codepoint::NUL;
        return Plan::Walk(target);
    }

    if initc != b'#' && initc != 0 {
        // A given character: look it up in the table.
        find_mps_values(&mut target, true);
        if dir != 0 {
            target.backwards = dir != FORWARD;
        }
        if target.findc == 0 {
            return Plan::Nothing;
        }
        return Plan::Walk(target);
    }

    // Either initc is '#', or no initc was given and something under
    // or near the cursor has to be matched.
    let mut hash_dir = if initc == b'#' { dir } else { 0 };
    if initc != b'#' {
        // Only check for the special things when 'cpo' has no '%'.
        if !cpo_match {
            let white = skip::white(line);
            let col = pos.col.as_usize();
            let at = |off: isize| at_col(line, col, off);
            if byte_at(line, white) == b'#' && pos.col <= ColNr::from_index(white) {
                // Are we before or at #if, #else etc.?
                let word = after_hash(line, white);
                if word.starts_with(b"if") || word.starts_with(b"endif") || word.starts_with(b"el")
                {
                    hash_dir = 1;
                }
            } else if at(0) == b'/' {
                // Are we on a comment?
                if at(1) == b'*' {
                    target.comment_dir = FORWARD;
                    target.backwards = false;
                    pos.col += 1;
                } else if pos.col > ColNr::ZERO && at(-1) == b'*' {
                    target.comment_dir = BACKWARD;
                    target.backwards = true;
                    pos.col -= 1;
                }
            } else if at(0) == b'*' {
                if at(1) == b'/' {
                    target.comment_dir = BACKWARD;
                    target.backwards = true;
                } else if pos.col > ColNr::ZERO && at(-1) == b'/' {
                    target.comment_dir = FORWARD;
                    target.backwards = false;
                }
            }
        }

        // Not on a comment or on the # at the start of a line: look
        // for a brace anywhere on this line at or after the cursor.
        if hash_dir == 0 && target.comment_dir == 0 {
            // Beyond the end of the line, use its last character.
            if pos.col.as_usize() >= line.len() && pos.col != ColNr::ZERO {
                pos.col -= 1;
            }
            loop {
                let rest = &line[pos.col.as_usize().min(line.len())..];
                target.initc = char_at(rest);
                if target.initc == 0 {
                    break;
                }
                find_mps_values(&mut target, false);
                if target.findc != 0 {
                    break;
                }
                pos.col = ColNr::from_index(pos.col.as_usize() + cluster_len(rest));
            }
            if target.findc == 0 {
                // No brace in the line; maybe use "  #if" then.
                if !cpo_match && byte_at(line, skip::white(line)) == b'#' {
                    hash_dir = 1;
                } else {
                    return Plan::Nothing;
                }
            } else if !cpo_bsl {
                target.match_escaped = backslash_count(line, pos.col.as_usize()) & 1 != 0;
            }
        }
    }

    if hash_dir == 0 {
        return Plan::Walk(target);
    }

    // Look for a matching #if, #else, #elif or #endif.
    if let Some(op) = op {
        op.motion_type = MotionType::LineWise; // linewise for this case only
    }
    if initc != b'#' {
        let word = after_hash(line, skip::white(line));
        hash_dir = if word.starts_with(b"if") || word.starts_with(b"el") {
            1
        } else if word.starts_with(b"endif") {
            -1
        } else {
            return Plan::Nothing;
        };
    }
    Plan::Hash(hash_dir)
}

/// The directive name after the `#` at `hash`: one byte on, then white
/// space skipped.
fn after_hash(line: &[u8], hash: usize) -> &[u8] {
    let rest = &line[(hash + 1).min(line.len())..];
    &rest[skip::white(rest)..]
}

/// Walk lines looking for the `#if`/`#else`/`#endif` that partners the
/// one the cursor is on.
fn find_hash_match(mut pos: Pos, hash_dir: c_int, initc: Codepoint) -> Option<Pos> {
    let mut count = 0;
    pos.col = ColNr::ZERO;
    let mut lines = Lines::current();
    while !GOT_INT.get() {
        if hash_dir > 0 {
            if pos.lnum == Buf::current().line_count() {
                break;
            }
        } else if pos.lnum == LineNr::ONE {
            break;
        }
        pos.lnum += hash_dir;
        line_breakcheck(); // check for CTRL-C typed
        let line = lines.line(pos.lnum);
        let white = skip::white(&line);
        if byte_at(&line, white) != b'#' {
            continue;
        }
        pos.col = ColNr::from_index(white);
        let word = after_hash(&line, white);
        if hash_dir > 0 {
            if word.starts_with(b"if") {
                count += 1;
            } else if word.starts_with(b"el") {
                if count == 0 {
                    return Some(pos);
                }
            } else if word.starts_with(b"endif") {
                if count == 0 {
                    return Some(pos);
                }
                count -= 1;
            }
        } else if word.starts_with(b"if") {
            if count == 0 {
                return Some(pos);
            }
            count -= 1;
        } else if initc == b'#' && word.starts_with(b"el") {
            if count == 0 {
                return Some(pos);
            }
        } else if word.starts_with(b"endif") {
            count += 1;
        }
        drop(line);
    }
    None
}

// ---------------------------------------------------------------------
// The walk itself.
// ---------------------------------------------------------------------

/// What looking at one position decided.
#[derive(Debug)]
enum Step {
    /// Look at the next position.
    Next,
    /// The match is here.
    Found(Pos),
    /// Give up: there is no match at all.
    Nothing,
}

/// Everything the walk carries from one position to the next.
///
/// The position is a line and a *byte* column: the walk steps over the
/// line's bytes, and a [`Pos`] is built only for an answer.
#[derive(Debug)]
struct Walk {
    lnum: LineNr,
    col: usize,
    /// The buffer's line cache. The walk reads its line out of it at every
    /// step; upstream keeps a pointer instead and re-derives it at each
    /// line boundary and after anything that may have released it, which
    /// is the bookkeeping this replaces.
    lines: Lines,
    backwards: bool,
    lisp: bool,
    /// Where a `//` (or Lisp `;`) comment starts on this line, if one does.
    comment_col: Option<usize>,
    /// The start position is inside a Lisp comment, so the match has to
    /// be inside it too.
    lispcomm: bool,
    /// `FM_SKIPCOMM`: matches inside comments do not count.
    skip_comments: bool,
    /// Inside a `/* */` comment, with `skip_comments`.
    in_block_comment: bool,
    /// Lines stepped over so far, against `maxtravel`.
    traveled: c_int,
    maxtravel: int64_t,
    /// Whether quoted text on this line can be skipped: -1 = not counted
    /// yet, 0 = no (an odd number of quotes, or `'cpo'` has `%`),
    /// 1 = yes.
    do_quotes: c_int,
    inquote: bool,
    /// Whether the *start* position was inside quotes; `None` until the
    /// first line has been counted.
    start_in_quotes: Option<bool>,
    /// Nesting depth, and where the innermost `/*` was found.
    count: c_int,
    match_pos: Pos,
}

impl Walk {
    /// Where the walk stands, as a position.
    fn pos(&self) -> Pos {
        Pos {
            lnum: self.lnum,
            col: ColNr::from_index(self.col),
            coladd: 0,
        }
    }

    /// The position `back` bytes before the walk's.
    fn pos_before(&self, back: usize) -> Pos {
        Pos {
            lnum: self.lnum,
            col: ColNr::from_index(self.col - back),
            coladd: 0,
        }
    }

    /// The line the walk is on.
    fn line(&mut self) -> LineText<'_> {
        self.lines.line(self.lnum)
    }

    /// Look for a line comment on the walk's line.
    fn find_comment(&mut self) {
        self.comment_col = check_linecomment(&self.lines.line(self.lnum));
    }

    /// Step one character backwards, answering false at the start of the
    /// buffer or when the travel limit is reached.
    fn step_back(&mut self, comment_dir: c_int) -> bool {
        // The character to match is inside a comment; don't look
        // outside it.
        if self.lispcomm && self.comment_col.is_none_or(|comment| self.col < comment) {
            return false;
        }
        if self.col != 0 {
            let col = self.col - 1;
            self.col = col - head_off(&self.lines.line(self.lnum), col);
            return true;
        }
        // At the start of the line, go to the previous one.
        if self.lnum == LineNr::ONE {
            return false; // start of file
        }
        self.lnum -= 1;
        self.traveled += 1;
        if self.maxtravel > 0 && int64_t::from(self.traveled) > self.maxtravel {
            return false;
        }
        let len = self.line().len();
        self.col = len; // on the trailing NUL
        self.do_quotes = -1;
        line_breakcheck();
        // Does this line hold a single-line comment?
        if comment_dir != 0 || self.lisp || self.skip_comments {
            self.find_comment();
        }
        if let Some(comment) = self.comment_col
            && (self.lisp || (self.skip_comments && !self.in_block_comment && self.col > comment))
        {
            self.col = comment; // skip the comment
        }
        true
    }

    /// Step one character forwards, answering false at the end of the
    /// buffer or when the travel limit is reached.
    fn step_forward(&mut self) -> bool {
        let col = self.col;
        let line = self.lines.line(self.lnum);
        let at_end = col >= line.len()
            // For Lisp don't look for a match inside a comment.
            || (self.lisp && self.comment_col == Some(col));
        if !at_end {
            self.col += cluster_len(&line[col..]);
            return true;
        }
        drop(line);
        // End of file, or the line is exhausted and the comment with
        // it — then don't look for a match out in the code.
        if self.lnum == Buf::current().line_count() || self.lispcomm {
            return false;
        }
        self.lnum += 1;
        // Upstream compares the count *before* the increment here and
        // *after* it when going backwards; preserved.
        let before = self.traveled;
        self.traveled += 1;
        if self.maxtravel != 0 && int64_t::from(before) > self.maxtravel {
            return false;
        }
        self.col = 0;
        self.do_quotes = -1;
        line_breakcheck();
        if self.lisp || self.skip_comments {
            // In the new line.
            self.find_comment();
        }
        true
    }

    /// Look at one position while hunting for the other end of a comment
    /// or of a raw string.
    ///
    /// Comments do not nest, and quotes inside them are ignored.
    fn comment_step(&mut self, target: &Target) -> Step {
        let col = self.col;
        let comment_col = self.comment_col;
        // The four bytes around the walk's column, and whether a raw string
        // opens there: all the step looks at, read before the line is let
        // go (the raw-string scan below reads other lines).
        let (near, raw_opens) = {
            let line = self.lines.line(self.lnum);
            let near = [-2, -1, 0, 1].map(|off| at_col(&line, col, off));
            let raw_opens = target.raw_string
                && col != 0
                && near[1] == b'R'
                && near[2] == b'"'
                && line[(col + 1).min(line.len())..].contains(&b'(');
            drop(line);
            (near, raw_opens)
        };
        let at = |off: isize| match off {
            -2 => near[0],
            -1 => near[1],
            0 => near[2],
            _ => near[3],
        };

        if target.comment_dir == FORWARD {
            if at(0) == b'*' && at(1) == b'/' {
                self.col += 1;
                return Step::Found(self.pos());
            }
            return Step::Next;
        }

        // Searching backwards. A comment may contain "/*" or "//",
        // and may start or end with "/*/". Ignore a "/*" after "//"
        // and after "*".
        if col == 0 {
            return Step::Next;
        }
        if target.raw_string {
            let opens = raw_opens;
            if opens {
                // A possible start of a raw string. Now that the
                // delimiter is known, check whether it ends before
                // where the search started, or before the previously
                // found raw-string start.
                let end = if self.count > 0 {
                    self.match_pos
                } else {
                    Win::current().w_cursor()
                };
                // The scan below reads every line between the two
                // positions out of the same cache, which is what used to
                // release `linep`.
                let start = self.pos();
                if !find_rawstring_end(&mut self.lines, &start, &end) {
                    self.count += 1;
                    self.match_pos = self.pos_before(1);
                }
            }
            return Step::Next;
        }
        if at(-1) == b'/'
            && at(0) == b'*'
            && (col == 1 || at(-2) != b'*')
            && comment_col.is_none_or(|comment| col < comment)
        {
            self.count += 1;
            self.match_pos = self.pos_before(1);
        } else if at(-1) == b'*' && at(0) == b'/' {
            if self.count > 0 {
                return Step::Found(self.match_pos);
            } else if col > 1 && at(-2) == b'/' && comment_col.is_none_or(|comment| col <= comment)
            {
                return Step::Found(self.pos_before(2));
            } else if target.ignore_cend {
                return Step::Next;
            }
            return Step::Nothing;
        }
        Step::Next
    }

    /// Keep `in_block_comment` up to date, for `FM_SKIPCOMM`: backwards an
    /// end marker enters a comment, forwards a start marker does. A marker
    /// inside a `//` comment (or, per the caller, a string) is not one.
    fn track_block_comment(&mut self) {
        let col = self.col;
        let before_line_comment = self.comment_col.is_none_or(|comment| col < comment);
        let line = self.lines.line(self.lnum);
        let at = |off: isize| at_col(&line, col, off);
        if self.backwards {
            if !self.in_block_comment
                && col > 0
                && at(-1) == b'*'
                && at(0) == b'/'
                && before_line_comment
            {
                self.in_block_comment = true;
            } else if self.in_block_comment && col > 0 && at(-1) == b'/' && at(0) == b'*' {
                self.in_block_comment = false;
            }
        } else if !self.in_block_comment && at(0) == b'/' && at(1) == b'*' && before_line_comment {
            self.in_block_comment = true;
        } else if self.in_block_comment && col > 0 && at(-1) == b'*' && at(0) == b'/' {
            self.in_block_comment = false;
        }
        drop(line);
    }

    /// Count the quotes on the current line, deciding whether quoted text
    /// on it can be skipped at all.
    ///
    /// Braces inside quotes are ignored, but only when the line holds an
    /// even number of quotes — with an odd count there is no telling
    /// which half to ignore. A line ending in a backslash continues the
    /// string onto the next one, which is what rescues the odd case.
    /// Complicated, isn't it?
    ///
    /// Only called with `do_quotes == -1`, which is also where the count
    /// starts: after N quotes it holds `N - 1`, so masking with 1 answers
    /// "the count was even".
    fn count_quotes(&mut self) {
        // A walk that never reaches the start position leaves
        // `at_start` at -1, i.e. *true*. Upstream.
        let mut at_start = self.do_quotes;
        let stop = self.col + usize::from(self.backwards);
        {
            let line = self.lines.line(self.lnum);
            // Count the quotes, skipping \" and '"'. Watch out for "\\".
            let mut at = 0usize;
            while at < line.len() {
                if at == stop {
                    at_start = self.do_quotes & 1;
                }
                if line[at] == b'"'
                    && (at == 0 || line[at - 1] != b'\'' || byte_at(&line, at + 1) != b'\'')
                {
                    self.do_quotes += 1;
                }
                if line[at] == b'\\' && byte_at(&line, at + 1) != 0 {
                    at += 1;
                }
                at += 1;
            }
            self.do_quotes &= 1; // 1 with an even number of quotes

            if self.do_quotes != 0 {
                return;
            }
            // An uneven count: check this line and the previous one for a
            // trailing '\'.
            self.inquote = false;
            if line.last() == Some(&b'\\') {
                self.do_quotes = 1;
                if self.start_in_quotes.is_none() {
                    self.inquote = at_start != 0;
                    if self.inquote {
                        self.start_in_quotes = Some(true);
                    }
                } else if self.backwards {
                    self.inquote = true;
                }
            }
        }
        if self.lnum <= LineNr::ONE {
            return;
        }
        // The line above is a second read of the same cache, so the borrow
        // above has to be over -- which is the whole of what upstream's
        // "ml_get() keeps only one line; get linep back" was about.
        let continued = self.lines.line(self.lnum - 1).last() == Some(&b'\\');
        if continued {
            self.do_quotes = 1;
            if self.start_in_quotes.is_none() {
                self.inquote = at_start != 0;
                if self.inquote {
                    self.start_in_quotes = Some(true);
                }
            } else if !self.backwards {
                self.inquote = true;
            }
        }
    }

    /// Skip over a single-quoted character constant: `'x'` or `'\x'`.
    ///
    /// Careful with a lone single quote, as in "jon's". Things like
    /// `'\233'` and `'\x3f'` are not skipped — there is never a brace in
    /// them. Answers whether the position moved.
    fn skip_char_constant(&mut self) -> bool {
        let col = self.col;
        let line = self.lines.line(self.lnum);
        let at = |off: isize| at_col(&line, col, off);
        if self.backwards {
            if col > 1 {
                if at(-2) == b'\'' {
                    self.col -= 2;
                    return true;
                }
                if at(-2) == b'\\' && col > 2 && at(-3) == b'\'' {
                    self.col -= 3;
                    return true;
                }
            }
        } else if at(1) != 0 {
            // Forward search.
            if at(1) == b'\\' && at(2) != 0 && at(3) == b'\'' {
                self.col += 3;
                return true;
            }
            if at(2) == b'\'' {
                self.col += 2;
                return true;
            }
        }
        false
    }

    /// Look at the character under the walk and decide whether it is the
    /// match, keeping the "am I inside a string?" state up to date.
    fn match_char(&mut self, target: &Target, cpo_match: bool, cpo_bsl: bool) -> Step {
        let col = self.col;
        let c = {
            let line = self.lines.line(self.lnum);
            char_at(&line[col.min(line.len())..])
        };
        if c == Codepoint::NUL {
            // At the end of a line without a trailing backslash,
            // reset inquote.
            if col == 0 || at_col(&self.lines.line(self.lnum), col, -1) != b'\\' {
                self.inquote = false;
                self.start_in_quotes = Some(false);
            }
            return Step::Next;
        }
        if c == b'"' {
            // A quote preceded by an odd number of backslashes is
            // ignored.
            if self.do_quotes != 0 {
                let line = self.lines.line(self.lnum);
                let backslashes = line[..col]
                    .iter()
                    .rev()
                    .take_while(|&&b| b == b'\\')
                    .count();
                drop(line);
                if backslashes & 1 == 0 {
                    self.inquote = !self.inquote;
                    self.start_in_quotes = Some(false);
                }
            }
            return Step::Next;
        }
        // Skipping a character constant does not apply when the quote
        // itself is what is being matched.
        if c == b'\''
            && !cpo_match
            && target.initc != b'\''
            && target.findc != b'\''
            && self.skip_char_constant()
        {
            return Step::Next;
        }

        // For Lisp skip over backslashed (), {} and [] — actually
        // over "#\(" and friends.
        if Buf::current().b_p_lisp() != 0
            && has_char(c"(){}[]", c)
            && col > 1
            && check_prevcol(&self.lines.line(self.lnum), col, b'\\')
            && check_prevcol(&self.lines.line(self.lnum), col - 1, b'#')
        {
            return Step::Next;
        }

        // With FM_SKIPCOMM, a match inside a comment does not count.
        if self.skip_comments
            && (self.in_block_comment || self.comment_col.is_some_and(|comment| col >= comment))
        {
            return Step::Next;
        }

        // Check for a match outside of quotes, and inside of quotes
        // when the start position is inside quotes too.
        if (!self.inquote || self.start_in_quotes == Some(true))
            && (c.get() == target.initc.get() || c.get() == target.findc.get())
        {
            // Only accept a match when 'M' is in 'cpo', or when the
            // escaping is what it was at the start.
            if cpo_bsl
                || (backslash_count(&self.lines.line(self.lnum), col) & 1 != 0)
                    == target.match_escaped
            {
                if c.get() == target.initc.get() {
                    self.count += 1;
                } else {
                    if self.count == 0 {
                        return Step::Found(self.pos());
                    }
                    self.count -= 1;
                }
            }
        }
        Step::Next
    }
}

/// The body of [`findmatchlimit`], answering the position by value.
fn find_match(
    op: Option<&mut OpArg>,
    initc: Codepoint,
    flags: c_int,
    maxtravel: int64_t,
) -> Option<Pos> {
    let mut pos = Win::current().w_cursor();
    pos.coladd = 0;
    let mut lines = Lines::current();
    let lisp = Buf::current().b_p_lisp() != 0; // engage Lisp-specific hacks ;)

    // vi compatible matching, and "don't recognise backslashes".
    let cpo_match = cpo_has(CpoFlag::MATCH);
    let cpo_bsl = cpo_has(CpoFlag::MATCHBSL);

    // Direction to search when initc is '/', '*' or '#'.
    let dir = if flags & FM_BACKWARD != 0 {
        BACKWARD
    } else if flags & FM_FORWARD != 0 {
        FORWARD
    } else {
        0
    };

    let plan = {
        let line = lines.line(pos.lnum);
        make_plan(op, initc, dir, &mut pos, &line, cpo_match, cpo_bsl)
    };
    let mut target = match plan {
        Plan::Nothing => return None,
        Plan::Hash(hash_dir) => return find_hash_match(pos, hash_dir, initc),
        Plan::Walk(target) => target,
    };

    // This is just guessing: with 'rightleft' set, look for the
    // matching paren or brace in the other direction.
    if Win::current().wo_rl() != 0 && has_char(c"()[]{}<>", target.initc) {
        target.backwards = !target.backwards;
    }

    let mut walk = Walk {
        lnum: pos.lnum,
        col: pos.col.as_usize(),
        lines,
        backwards: target.backwards,
        lisp,
        comment_col: None,
        lispcomm: false,
        skip_comments: flags & FM_SKIPCOMM != 0,
        in_block_comment: false,
        traveled: 0,
        maxtravel,
        do_quotes: -1,
        inquote: false,
        start_in_quotes: None,
        count: 0,
        match_pos: Pos::default(),
    };

    // Backward search: does this line hold a single-line comment?
    if (walk.backwards && target.comment_dir != 0) || lisp || walk.skip_comments {
        walk.find_comment();
    }
    if lisp && walk.comment_col.is_some_and(|comment| walk.col > comment) {
        walk.lispcomm = true; // find the match inside this comment
    }
    // Skip the `//` comment part at the starting position.
    if let Some(comment) = walk
        .comment_col
        .filter(|&c| walk.skip_comments && walk.backwards && walk.col > c)
    {
        walk.col = comment;
    }

    while !GOT_INT.get() {
        // Go to the next position. inc() and dec() would do, but they
        // are much slower.
        let moved = if walk.backwards {
            walk.step_back(target.comment_dir)
        } else {
            walk.step_forward()
        };
        if !moved {
            break;
        }

        if walk.skip_comments && target.comment_dir == 0 && !walk.inquote {
            walk.track_block_comment();
        }

        // With FM_BLOCKSTOP, stop at a '{' or '}' in column 0. The line is
        // read only once the column and the flag both say so; the walk
        // steps a character at a time and this is per step.
        if walk.col == 0 && flags & FM_BLOCKSTOP != 0 {
            let first = c_int::from(byte_at(&walk.line(), 0));
            if first == '{' as c_int || first == '}' as c_int {
                if first == target.findc.get() && walk.count == 0 {
                    return Some(walk.pos()); // match!
                }
                break; // out of scope
            }
        }

        if target.comment_dir != 0 {
            match walk.comment_step(&target) {
                Step::Next => continue,
                Step::Found(pos) => return Some(pos),
                Step::Nothing => return None,
            }
        }

        // With smart matching ('cpoptions' without '%'), braces
        // inside quotes are ignored.
        if cpo_match {
            walk.do_quotes = 0;
        } else if walk.do_quotes == -1 {
            walk.count_quotes();
        }
        if walk.start_in_quotes.is_none() {
            walk.start_in_quotes = Some(false);
        }

        match walk.match_char(&target, cpo_match, cpo_bsl) {
            Step::Next => continue,
            Step::Found(pos) => return Some(pos),
            Step::Nothing => return None,
        }
    }

    if target.comment_dir == BACKWARD && walk.count > 0 {
        return Some(walk.match_pos);
    }
    None // never found it
}
