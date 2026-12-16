//! Matching brackets in the current buffer, by the user's options: what `%`
//! and its neighbours ask of the [`bracket`] crate.

#![forbid(unsafe_code)]

use ::bracket::{Limits, Rules, Target};

use super::*;
use crate::mbyte::Codepoint;
use crate::normal::defs::MotionType;
use crate::option::cpo_has;
use crate::option::defs::CpoFlag;
use crate::optionstr::OptString;
use crate::winlayer::{Buf, Win};

impl ::bracket::Text for Buf {
    #[inline(always)]
    fn line(&self, lnum: LineNr) -> impl core::ops::Deref<Target = [u8]> {
        self.lend(lnum)
    }

    fn line_count(&self) -> LineNr {
        (*self).line_count()
    }

    // Out of line: another crate could inline the body otherwise, and the cell
    // it reads would be exported.
    #[inline(never)]
    fn interrupted(&self) -> bool {
        GOT_INT.get()
    }

    fn poll(&self) -> bool {
        line_breakcheck();
        GOT_INT.get()
    }
}

/// Find the match for the bracket `initc` around the cursor, or with NUL for
/// the one at or after the cursor.
pub fn findmatch(op: Option<&mut OpArg>, initc: Codepoint) -> Option<Pos> {
    let target = if initc == Codepoint::NUL {
        Target::Here
    } else {
        Target::Bracket(initc)
    };
    findmatchlimit(op, target, &Limits::default())
}

/// Find the other half of `target` from the cursor.
///
/// `op` is only ever written to: it takes whole lines when the match is an
/// `#if`'s.
pub fn findmatchlimit(op: Option<&mut OpArg>, target: Target, limits: &Limits) -> Option<Pos> {
    let buffer = Buf::current();
    let cursor = Win::current().w_cursor();
    // A copy: looking for CTRL-C on the way may change the buffer.
    let pairs = buffer.read().b_p_mps.get();
    let found = ::bracket::find_match(&buffer, cursor, target, limits, &bracket_rules(&pairs));
    if found.linewise
        && let Some(op) = op
    {
        op.motion_type = MotionType::LineWise;
    }
    found.at
}

/// The options in force in the current window and buffer, whose 'matchpairs'
/// is `pairs`.
pub(crate) fn bracket_rules(pairs: &[u8]) -> Rules<'_> {
    Rules {
        pairs,
        lisp: Buf::current().b_p_lisp() != 0,
        right_to_left: Win::current().wo_rl() != 0,
        count_quoted: cpo_has(CpoFlag::MATCH),
        count_escaped: cpo_has(CpoFlag::MATCHBSL),
    }
}

/// The byte column a `//` comment starts at on `line`, if it has one; with
/// 'lisp' set, a `;` comment.
pub fn check_linecomment(line: &[u8]) -> Option<usize> {
    ::bracket::lexical::line_comment(line, Buf::current().b_p_lisp() != 0)
}

/// Whether line `lnum` is empty or holds nothing but white space.
pub fn linewhite(lnum: LineNr) -> bool {
    let mut lines = Lines::current();
    let line = lines.line(lnum);
    skip::white(&line) == line.len()
}
