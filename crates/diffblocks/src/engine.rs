//! Comparing two texts.

use crate::{Hunk, Rules, Span};
use core::fmt;
use pos::LineNr;

/// More than this many bytes are not compared.
const MAX_SIZE: usize = 1024 * 1024 * 1023;

/// How texts are compared.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Engine {
    /// What finds the differences.
    pub algorithm: xdiff::Algorithm,
    /// Put a change where the indent is the least, when there is a choice.
    pub indent_heuristic: bool,
    /// What is white space, for [`Rules`].
    pub spaces: xdiff::Spaces,
}

/// The texts are too big to compare.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EngineError;

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the texts are too big to compare")
    }
}

impl core::error::Error for EngineError {}

impl Engine {
    /// The lines that are not the same in two texts. These are written with
    /// [`Rules::write_line`].
    pub fn hunks(&self, rules: Rules, from: &[u8], to: &[u8]) -> Result<Vec<Hunk>, EngineError> {
        if from.len() > MAX_SIZE || to.len() > MAX_SIZE {
            return Err(EngineError);
        }
        let options = xdiff::Options {
            algorithm: self.algorithm,
            indent_heuristic: self.indent_heuristic,
            ignore: xdiff::Ignore {
                whitespace: rules.ignore_white,
                whitespace_change: rules.ignore_white_amount,
                whitespace_at_eol: rules.ignore_white_at_end,
                cr_at_eol: false,
                blank_lines: rules.ignore_blank_lines,
            },
            spaces: self.spaces.clone(),
            anchors: Vec::new(),
        };
        let span = |lines: core::ops::Range<usize>| Span {
            // There are no more lines than `MAX_SIZE`.
            first: LineNr::from_index(lines.start),
            count: i32::try_from(lines.len()).expect("a text of less than 2^31 bytes"),
        };
        let diff = xdiff::diff(from, to, &options).map_err(|_| EngineError)?;
        let hunks = diff.hunks(xdiff::Context::NONE).map(|hunk| Hunk {
            from: span(hunk.before),
            to: span(hunk.after),
        });
        Ok(hunks.collect())
    }
}
