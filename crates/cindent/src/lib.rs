//! Where a line of C starts: Vim's 'cindent'.
//!
//! The answer comes from the lines *above* the one asked about, by the
//! user's [`Rules`] -- 'cinoptions' parsed into [`Amounts`], and the options
//! that say what a word, a comment or a label is. The lines are whatever
//! implements [`Text`].
//!
//! A [`Scan`] holds a cursor of its own, and everything here that says "the
//! cursor" means that one. [`Scan::indent`] answers the column, and
//! [`Scan::reindents`] whether a typed key asks for it ('cinkeys').
//!
//! | module | what |
//! | --- | --- |
//! | `rules` | the options, and what one line is made of |
//! | `amounts` | 'cinoptions' |
//! | `recog`, `label`, `decl`, `cpp`, `comment`, `paren` | what a line, or a place in it, is |
//! | `engine` | which context encloses the line |
//! | `incomment`, `inparen`, `inblock` + `lookfor`, `toplevel` | the answer for each |
//! | `keys` | 'cinkeys' |

#![forbid(unsafe_code)]

use core::ops::Deref;

use bracket::lexical::{is_pos_in_string, string_end_at};
use bracket::{Direction, Limits, Target};
use keys::Key;
use pos::{ColNr, LPos, LineNr, Pos};
use unicode::{Codepoint, WordSet};

mod amounts;
mod comment;
mod cpp;
mod decl;
mod engine;
mod inblock;
mod incomment;
mod inparen;
mod keys_option;
mod label;
mod lookfor;
mod paren;
mod recog;
mod rules;
mod toplevel;

pub use amounts::{Amounts, amounts_fit};
pub use keys_option::When;
pub use rules::Rules;

use comment::{starts_comment, starts_line_comment};
use cpp::BaseClassCache;
use engine::Line;
use inblock::{BlockScan, Brace, Step};
use lookfor::LookFor;
use recog::ends_in_backslash;
use rules::{byte_at, is_white, next_option_part, white, white_from};

/// The lines, and how they look on the screen.
pub trait Text: bracket::Text {
    /// The screen column byte `col` of line `lnum` is shown at.
    fn column(&self, lnum: LineNr, col: ColNr) -> i32;

    /// How many screen columns the white space line `lnum` starts with takes.
    fn indent(&self, lnum: LineNr) -> i32;

    /// How many screen columns `text` takes.
    fn width(&self, text: &[u8]) -> i32;
}

/// A place in the text, and the questions asked about it.
#[derive(Debug)]
pub struct Scan<'a, T: ?Sized> {
    text: &'a T,
    rules: &'a Rules<'a>,
    /// What is asked about. Moves during a question, and is put back.
    cursor: Pos,
}

impl<'a, T: Text + ?Sized> Scan<'a, T> {
    /// Ask about `cursor` in `text`.
    pub fn new(text: &'a T, rules: &'a Rules<'a>, cursor: Pos) -> Self {
        Self {
            text,
            rules,
            cursor,
        }
    }

    /// Whether `line` starts with one of the [keywords](Rules::keywords).
    pub fn starts_with_keyword(&self, line: &[u8]) -> bool {
        self.rules.starts_with_keyword(line)
    }

    /// Line `lnum`, the first one for 0. Let it go before another is asked
    /// for.
    fn line(&self, lnum: LineNr) -> impl Deref<Target = [u8]> + use<'a, T> {
        self.text.line(lnum.max(LineNr::ONE))
    }

    /// The indent of the cursor's line.
    fn indent_here(&self) -> i32 {
        self.text.indent(self.cursor.lnum)
    }

    /// Whether line `lnum` is empty or holds nothing but white space.
    fn linewhite(&self, lnum: LineNr) -> bool {
        self.line(lnum).iter().all(|&byte| is_white(byte))
    }

    /// The other half of `target` from the cursor.
    fn find_other_half(&self, target: Target, limits: &Limits) -> Option<Pos> {
        bracket::find_match(self.text, self.cursor, target, limits, &self.rules.brackets).at
    }
}
