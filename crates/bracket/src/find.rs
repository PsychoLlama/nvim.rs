//! The walk from a position to the other half of what is there.

#![forbid(unsafe_code)]

use core::ffi::c_int;
use core::ops::Deref;

use pos::{ColNr, LineNr, Pos};
use unicode::arabic::is_lam_alef;
use unicode::text::{CBytes, cluster_len_in, head_off_in};
use unicode::{Codepoint, char_at};

use crate::Text;
use crate::lexical::{byte_at, line_comment, raw_string_ends};
use crate::plan::{Goal, Plan, find_directive, make_plan};

/// The length of the cluster at the start of `bytes`.
pub(crate) fn cluster_len(bytes: &[u8]) -> usize {
    cluster_len_in(bytes, 0, is_lam_alef)
}

/// The length of the cluster at the start of `bytes`, 0 at a NUL.
pub(crate) fn c_cluster_len(bytes: &[u8]) -> usize {
    cluster_len_in(CBytes(bytes), 0, is_lam_alef)
}

/// How far back from byte `at` the cluster covering it starts.
fn head_off(line: &[u8], at: usize) -> usize {
    head_off_in(line, at, is_lam_alef)
}

/// Which way to look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Backward,
    Forward,
}

/// What to find the match of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// Whatever is at the position, or the first bracket after it on its
    /// line: a bracket, the end of a comment, or a preprocessor directive.
    Here,
    /// The unmatched partner of this bracket around the position.
    Bracket(Codepoint),
    /// The other end of the `/* */` comment around the position. A comment
    /// that ends before it is in the way, unless `past_others`.
    Comment { past_others: bool },
    /// The start of the raw string around the position, `R"delim(`.
    /// Backwards only.
    RawString,
    /// The `#if`, `#else` or `#endif` around the position.
    Directive,
}

/// How far to look, and where not to.
#[derive(Clone, Debug, Default)]
pub struct Limits {
    /// The way to look for what does not say itself: a comment's end or a
    /// directive.
    pub direction: Option<Direction>,
    /// Stop at a `{` or `}` in the first column.
    pub stop_at_block: bool,
    /// A bracket in a comment does not count. The position must not be in a
    /// block comment.
    pub skip_comments: bool,
    /// How many lines to look through; no limit at 0.
    pub max_lines: i64,
}

/// The user's options a match depends on.
#[derive(Clone, Debug)]
pub struct Rules<'a> {
    /// `'matchpairs'`: `(:),{:}`.
    pub pairs: &'a [u8],
    /// `'lisp'`: comments start with a `;`, and `#\(` is not a bracket.
    pub lisp: bool,
    /// `'rightleft'`.
    pub right_to_left: bool,
    /// `'cpoptions'` has `%`: a bracket in quotes counts.
    pub count_quoted: bool,
    /// `'cpoptions'` has `M`: a bracket after a backslash counts.
    pub count_escaped: bool,
}

/// What [`find_match`] came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// Where the match is, if there is one.
    pub at: Option<Pos>,
    /// What was looked for is a directive: an operator takes whole lines.
    pub linewise: bool,
}

/// The byte `off` bytes away from byte column `col`, as the pointer walk
/// read it.
///
/// Past the end of the line is its terminator, which is what stopped every
/// forward test. Before the start of the line is the one place this is not
/// the pointer's answer: the C read the byte before the line, and every
/// caller guards against reaching that, so answering NUL keeps the guards
/// honest and takes the read out of the language.
#[inline(always)]
pub(crate) fn at_col(line: &[u8], col: usize, off: isize) -> u8 {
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
pub(crate) fn backslash_count(line: &[u8], col: usize) -> usize {
    let mut count = 0;
    let mut col = col;
    while let Some(prev) = prev_col(line, col).filter(|&prev| byte_at(line, prev) == b'\\') {
        count += 1;
        col = prev;
    }
    count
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
struct Walk<'a, T: ?Sized> {
    lnum: LineNr,
    col: usize,
    /// The walk asks for its line at every step; upstream keeps a pointer
    /// instead and re-derives it at each line boundary and after anything
    /// that may have released it, which is the bookkeeping this replaces.
    text: &'a T,
    /// Where the search began.
    start: Pos,
    backwards: bool,
    lisp: bool,
    /// Where a `//` (or Lisp `;`) comment starts on this line, if one does.
    comment_col: Option<usize>,
    /// The start position is inside a Lisp comment, so the match has to
    /// be inside it too.
    lispcomm: bool,
    /// [`Limits::skip_comments`]: matches inside comments do not count.
    skip_comments: bool,
    /// Inside a `/* */` comment, with `skip_comments`.
    in_block_comment: bool,
    /// Lines stepped over so far, against `max_lines`.
    traveled: c_int,
    max_lines: i64,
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

impl<'a, T: Text + ?Sized> Walk<'a, T> {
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
    fn line(&self) -> impl Deref<Target = [u8]> + use<'a, T> {
        self.text.line(self.lnum)
    }

    /// Look for a line comment on the walk's line.
    fn find_comment(&mut self) {
        self.comment_col = line_comment(&self.text.line(self.lnum), self.lisp);
    }

    /// Step one character backwards, answering false at the start of the
    /// buffer, when the travel limit is reached, or on an interrupt.
    fn step_back(&mut self, in_comment: bool) -> bool {
        // The character to match is inside a comment; don't look
        // outside it.
        if self.lispcomm && self.comment_col.is_none_or(|comment| self.col < comment) {
            return false;
        }
        if self.col != 0 {
            let col = self.col - 1;
            self.col = col - head_off(&self.text.line(self.lnum), col);
            return true;
        }
        // At the start of the line, go to the previous one.
        if self.lnum == LineNr::ONE {
            return false; // start of file
        }
        self.lnum -= 1;
        self.traveled += 1;
        if self.max_lines > 0 && i64::from(self.traveled) > self.max_lines {
            return false;
        }
        let len = self.line().len();
        self.col = len; // on the trailing NUL
        self.do_quotes = -1;
        if self.text.poll() {
            return false;
        }
        // Does this line hold a single-line comment?
        if in_comment || self.lisp || self.skip_comments {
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
    /// buffer, when the travel limit is reached, or on an interrupt.
    fn step_forward(&mut self) -> bool {
        let col = self.col;
        let line = self.text.line(self.lnum);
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
        if self.lnum == self.text.line_count() || self.lispcomm {
            return false;
        }
        self.lnum += 1;
        // Upstream compares the count *before* the increment here and
        // *after* it when going backwards; preserved.
        let before = self.traveled;
        self.traveled += 1;
        if self.max_lines != 0 && i64::from(before) > self.max_lines {
            return false;
        }
        self.col = 0;
        self.do_quotes = -1;
        if self.text.poll() {
            return false;
        }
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
    fn comment_step(&mut self, goal: &Goal) -> Step {
        let col = self.col;
        let comment_col = self.comment_col;
        // The four bytes around the walk's column, and whether a raw string
        // opens there: all the step looks at, read before the line is let
        // go (the raw-string scan below reads other lines).
        let (near, raw_opens) = {
            let line = self.text.line(self.lnum);
            let near = [-2, -1, 0, 1].map(|off| at_col(&line, col, off));
            let raw_opens = goal.raw_string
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

        if goal.comment_dir == Some(Direction::Forward) {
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
        if goal.raw_string {
            let opens = raw_opens;
            if opens {
                // A possible start of a raw string. Now that the
                // delimiter is known, check whether it ends before
                // where the search started, or before the previously
                // found raw-string start.
                let end = if self.count > 0 {
                    self.match_pos
                } else {
                    self.start
                };
                // The scan below reads every line between the two
                // positions out of the same cache, which is what used to
                // release `linep`.
                let start = self.pos();
                if !raw_string_ends(self.text, &start, &end) {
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
            } else if goal.ignore_cend {
                return Step::Next;
            }
            return Step::Nothing;
        }
        Step::Next
    }

    /// Keep `in_block_comment` up to date, for [`Limits::skip_comments`]: backwards an
    /// end marker enters a comment, forwards a start marker does. A marker
    /// inside a `//` comment (or, per the caller, a string) is not one.
    fn track_block_comment(&mut self) {
        let col = self.col;
        let before_line_comment = self.comment_col.is_none_or(|comment| col < comment);
        let line = self.text.line(self.lnum);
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
            let line = self.text.line(self.lnum);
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
        let continued = self.text.line(self.lnum - 1).last() == Some(&b'\\');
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
        let line = self.text.line(self.lnum);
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
    fn match_char(&mut self, goal: &Goal, rules: &Rules<'_>) -> Step {
        let col = self.col;
        let c = {
            let line = self.text.line(self.lnum);
            char_at(&line[col.min(line.len())..])
        };
        if c == Codepoint::NUL {
            // At the end of a line without a trailing backslash,
            // reset inquote.
            if col == 0 || at_col(&self.text.line(self.lnum), col, -1) != b'\\' {
                self.inquote = false;
                self.start_in_quotes = Some(false);
            }
            return Step::Next;
        }
        if c == b'"' {
            // A quote preceded by an odd number of backslashes is
            // ignored.
            if self.do_quotes != 0 {
                let line = self.text.line(self.lnum);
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
            && !rules.count_quoted
            && goal.initc != b'\''
            && goal.findc != b'\''
            && self.skip_char_constant()
        {
            return Step::Next;
        }

        // For Lisp skip over backslashed (), {} and [] — actually
        // over "#\(" and friends.
        if self.lisp
            && is_one_of(b"(){}[]", c)
            && col > 1
            && check_prevcol(&self.text.line(self.lnum), col, b'\\')
            && check_prevcol(&self.text.line(self.lnum), col - 1, b'#')
        {
            return Step::Next;
        }

        // With `skip_comments`, a match inside a comment does not count.
        if self.skip_comments
            && (self.in_block_comment || self.comment_col.is_some_and(|comment| col >= comment))
        {
            return Step::Next;
        }

        // Check for a match outside of quotes, and inside of quotes
        // when the start position is inside quotes too.
        if (!self.inquote || self.start_in_quotes == Some(true))
            && (c.get() == goal.initc.get() || c.get() == goal.findc.get())
        {
            // Only accept a match when 'M' is in 'cpo', or when the
            // escaping is what it was at the start.
            if rules.count_escaped
                || (backslash_count(&self.text.line(self.lnum), col) & 1 != 0) == goal.match_escaped
            {
                if c.get() == goal.initc.get() {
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

/// Whether `c` is one of the characters of `set`.
fn is_one_of(set: &[u8], c: Codepoint) -> bool {
    u8::try_from(c).is_ok_and(|byte| set.contains(&byte))
}

/// Find the other half of `target`, from `from`.
///
/// With [`Target::Here`] the answer is for the first thing at or after `from`
/// on its line that has one; otherwise for what encloses `from`.
pub fn find_match<T: Text + ?Sized>(
    text: &T,
    from: Pos,
    target: Target,
    limits: &Limits,
    rules: &Rules<'_>,
) -> Found {
    let mut pos = Pos { coladd: 0, ..from };
    let plan = make_plan(
        target,
        limits.direction,
        &mut pos,
        &text.line(from.lnum),
        rules,
    );
    match plan {
        Plan::Nothing => Found {
            at: None,
            linewise: false,
        },
        Plan::Directive(direction) => Found {
            at: find_directive(text, pos, direction, target == Target::Directive),
            linewise: true,
        },
        Plan::Walk(goal) => Found {
            at: walk(text, from, pos, goal, limits, rules),
            linewise: false,
        },
    }
}

/// Walk from `pos` to the `goal`.
fn walk<T: Text + ?Sized>(
    text: &T,
    start: Pos,
    pos: Pos,
    mut goal: Goal,
    limits: &Limits,
    rules: &Rules<'_>,
) -> Option<Pos> {
    if text.interrupted() {
        return None;
    }
    let lisp = rules.lisp; // engage Lisp-specific hacks ;)

    // This is just guessing: with 'rightleft' set, look for the
    // matching paren or brace in the other direction.
    if rules.right_to_left && is_one_of(b"()[]{}<>", goal.initc) {
        goal.backwards = !goal.backwards;
    }

    let mut walk = Walk {
        lnum: pos.lnum,
        col: pos.col.as_usize(),
        text,
        start,
        backwards: goal.backwards,
        lisp,
        comment_col: None,
        lispcomm: false,
        skip_comments: limits.skip_comments,
        in_block_comment: false,
        traveled: 0,
        max_lines: limits.max_lines,
        do_quotes: -1,
        inquote: false,
        start_in_quotes: None,
        count: 0,
        match_pos: Pos::default(),
    };

    // Backward search: does this line hold a single-line comment?
    if (walk.backwards && goal.comment_dir.is_some()) || lisp || walk.skip_comments {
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

    loop {
        // Go to the next position. inc() and dec() would do, but they
        // are much slower.
        let moved = if walk.backwards {
            walk.step_back(goal.comment_dir.is_some())
        } else {
            walk.step_forward()
        };
        if !moved {
            break;
        }

        if walk.skip_comments && goal.comment_dir.is_none() && !walk.inquote {
            walk.track_block_comment();
        }

        // With `stop_at_block`, stop at a '{' or '}' in column 0. The line is
        // read only once the column and the flag both say so; the walk
        // steps a character at a time and this is per step.
        if walk.col == 0 && limits.stop_at_block {
            let first = byte_at(&walk.line(), 0);
            if matches!(first, b'{' | b'}') {
                if goal.findc == first && walk.count == 0 {
                    return Some(walk.pos()); // match!
                }
                break; // out of scope
            }
        }

        if goal.comment_dir.is_some() {
            match walk.comment_step(&goal) {
                Step::Next => continue,
                Step::Found(pos) => return Some(pos),
                Step::Nothing => return None,
            }
        }

        // With smart matching ('cpoptions' without '%'), braces
        // inside quotes are ignored.
        if rules.count_quoted {
            walk.do_quotes = 0;
        } else if walk.do_quotes == -1 {
            walk.count_quotes();
        }
        if walk.start_in_quotes.is_none() {
            walk.start_in_quotes = Some(false);
        }

        match walk.match_char(&goal, rules) {
            Step::Next => continue,
            Step::Found(pos) => return Some(pos),
            Step::Nothing => return None,
        }
    }

    if goal.comment_dir == Some(Direction::Backward) && walk.count > 0 {
        return Some(walk.match_pos);
    }
    None // never found it
}
