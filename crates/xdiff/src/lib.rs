//! A line diff: git's diff engine (libxdiff), in safe Rust.
//!
//! [`diff`] compares two texts line by line and answers a [`Diff`]: the
//! changes, already slid to where they read best. What a caller wants out of
//! it is one of two things, and both take a [`Context`]:
//!
//! - [`Diff::hunks`] — where each hunk sits in either text, as line ranges;
//! - [`Diff::unified`] — the hunks written out the way `diff -u` writes them.
//!
//! ```
//! use xdiff::{Algorithm, Context, Options};
//!
//! let before = b"one\ntwo\nthree\n";
//! let after = b"one\n2\nthree\nfour\n";
//! let options = Options {
//!     algorithm: Algorithm::Histogram,
//!     ..Options::default()
//! };
//! let diff = xdiff::diff(before, after, &options)?;
//!
//! let hunks: Vec<_> = diff.hunks(Context::NONE).collect();
//! assert_eq!(hunks.len(), 2);
//! assert_eq!((hunks[0].before.clone(), hunks[0].after.clone()), (1..2, 1..2));
//! assert_eq!((hunks[1].before.clone(), hunks[1].after.clone()), (3..3, 3..4));
//!
//! let unified = diff.unified(Context { lines: 1, interhunk: 0 });
//! assert_eq!(
//!     String::from_utf8_lossy(&unified),
//!     "@@ -1,3 +1,4 @@\n one\n-two\n+2\n three\n+four\n"
//! );
//! # Ok::<(), xdiff::Error>(())
//! ```
//!
//! A text is bytes: lines end at `\n`, a last line may go without one, and
//! nothing is assumed about the encoding. Which bytes are *whitespace* — for
//! the [`Ignore`] family and the indent heuristic — is the caller's to say,
//! through [`Spaces`]; the engine itself never asks the C locale.
//!
//! The modules below keep libxdiff's file names (`xdiffi.c` is `xdiffi`, and
//! so on), so the port can be read against its source.
//!
//! Ported from LibXDiff by Davide Libenzi (File Differential Library),
//! Copyright (C) 2003 Davide Libenzi. LibXDiff is LGPL-2.1-or-later, and
//! this port stays under that license (text: licenses/LGPL-2.1.txt); the
//! histogram engine is JGit's, under its own notice (see `xhistogram.rs`).

#![forbid(unsafe_code)]

use core::fmt;
use core::ops::Range;

mod xdiffi;
mod xemit;
mod xhistogram;
mod xpatience;
mod xprepare;
mod xtypes;
mod xutils;

use xtypes::{
    Change, EmitConf, Env, Params, Rules, XDF_HISTOGRAM_DIFF, XDF_IGNORE_BLANK_LINES,
    XDF_IGNORE_CR_AT_EOL, XDF_IGNORE_WHITESPACE, XDF_IGNORE_WHITESPACE_AT_EOL,
    XDF_IGNORE_WHITESPACE_CHANGE, XDF_INDENT_HEURISTIC, XDF_NEED_MINIMAL, XDF_PATIENCE_DIFF,
};

/// How the edit script is found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Algorithm {
    /// Myers' O(ND) algorithm, with the heuristics that keep it fast on
    /// texts that have little in common. The script may not be the shortest.
    #[default]
    Myers,
    /// Myers without the heuristics: the shortest script, however long that
    /// takes.
    Minimal,
    /// Patience diff: anchor on the lines that occur exactly once in both
    /// texts, and recurse between them.
    Patience,
    /// Histogram diff: patience extended to lines that repeat, anchoring on
    /// the rarest.
    Histogram,
}

/// The differences that do not count as differences.
///
/// The four whitespace rules nest — each matches every pair of lines the one
/// after it matches — so when more than one is set the widest applies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Ignore {
    /// All whitespace: `a b` and `ab` are the same line (`diff -w`).
    pub whitespace: bool,
    /// The amount of whitespace: `a b` and `a  b` are the same line, `ab` is
    /// not (`diff -b`). Whitespace at the end of a line is ignored outright.
    pub whitespace_change: bool,
    /// Whitespace at the end of a line.
    pub whitespace_at_eol: bool,
    /// A carriage return right before a line's newline.
    pub cr_at_eol: bool,
    /// Changes whose every line is blank: they open no hunk of their own.
    /// A line is blank when it is empty — or, under any of the four rules
    /// above, nothing but whitespace.
    pub blank_lines: bool,
}

/// Which bytes are whitespace.
///
/// libxdiff asks `isspace(3)`, which answers by the process's locale; this
/// is that answer as a table the caller fills, so the engine holds no
/// opinion and reads no global. [`Spaces::C_LOCALE`] is the default.
#[derive(Clone, PartialEq, Eq)]
pub struct Spaces([bool; 256]);

impl Spaces {
    /// `isspace` in the `"C"` locale: space, and `\t` through `\r`.
    pub const C_LOCALE: Spaces = {
        let mut table = [false; 256];
        table[0x20] = true;
        let mut byte = 0x09;
        while byte <= 0x0d {
            table[byte] = true;
            byte += 1;
        }
        Spaces(table)
    };

    /// The table `is_space` describes, asked once per byte value.
    pub fn from_fn(mut is_space: impl FnMut(u8) -> bool) -> Spaces {
        let mut table = [false; 256];
        for byte in 0..=u8::MAX {
            table[usize::from(byte)] = is_space(byte);
        }
        Spaces(table)
    }

    /// Is `byte` whitespace?
    #[inline]
    pub fn contains(&self, byte: u8) -> bool {
        self.0[usize::from(byte)]
    }
}

impl Default for Spaces {
    fn default() -> Self {
        Spaces::C_LOCALE
    }
}

/// By hand: the members, not 256 booleans.
impl fmt::Debug for Spaces {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set()
            .entries((0..=u8::MAX).filter(|&byte| self.contains(byte)))
            .finish()
    }
}

/// What a [`diff`] is asked for. The default is plain Myers, every byte
/// significant.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub algorithm: Algorithm,
    /// Where a change can sit in more than one place without growing —
    /// adding a function between two others, say — put it where its edges
    /// fall on the least-indented, blank-line-adjacent lines.
    pub indent_heuristic: bool,
    pub ignore: Ignore,
    /// The bytes [`Ignore`]'s whitespace rules and the indent heuristic
    /// treat as whitespace.
    pub spaces: Spaces,
    /// Line prefixes [`Algorithm::Patience`] must not move: a line starting
    /// with one that occurs once in each text is matched to its twin before
    /// anything else is (`git diff --anchored`). The other algorithms do not
    /// read them.
    pub anchors: Vec<Vec<u8>>,
}

impl Options {
    /// libxdiff's `xpparam_t.flags` for these options.
    fn flags(&self) -> u64 {
        let algorithm = match self.algorithm {
            Algorithm::Myers => 0,
            Algorithm::Minimal => XDF_NEED_MINIMAL,
            Algorithm::Patience => XDF_PATIENCE_DIFF,
            Algorithm::Histogram => XDF_HISTOGRAM_DIFF,
        };
        [
            (self.indent_heuristic, XDF_INDENT_HEURISTIC),
            (self.ignore.whitespace, XDF_IGNORE_WHITESPACE),
            (self.ignore.whitespace_change, XDF_IGNORE_WHITESPACE_CHANGE),
            (self.ignore.whitespace_at_eol, XDF_IGNORE_WHITESPACE_AT_EOL),
            (self.ignore.cr_at_eol, XDF_IGNORE_CR_AT_EOL),
            (self.ignore.blank_lines, XDF_IGNORE_BLANK_LINES),
        ]
        .into_iter()
        .filter(|&(on, _)| on)
        .fold(algorithm, |flags, (_, bit)| flags | bit)
    }
}

/// How changes are gathered into hunks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Context {
    /// Unchanged lines shown either side of a hunk. Two changes whose
    /// context would touch or overlap share a hunk.
    pub lines: usize,
    /// Further unchanged lines two hunks may be apart and still be joined
    /// into one (`git diff --inter-hunk-context`).
    pub interhunk: usize,
}

impl Context {
    /// No context: every change is a hunk of its own.
    pub const NONE: Context = Context {
        lines: 0,
        interhunk: 0,
    };

    fn conf(self) -> EmitConf {
        let clamp = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        EmitConf {
            ctxlen: clamp(self.lines),
            interhunkctxlen: clamp(self.interhunk),
        }
    }
}

/// Why a diff could not be made. Both are limits of the histogram engine;
/// Myers and patience do not fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Error {
    /// A text has more lines than the histogram engine can index (2³¹ − 1).
    TooManyLines,
    /// More distinct lines hashed to one slot of the histogram engine's
    /// index than it will chain (64).
    HashChainTooLong,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::TooManyLines => "too many lines for the histogram diff",
            Error::HashChainTooLong => "the histogram diff's line index overflowed",
        })
    }
}

impl std::error::Error for Error {}

/// One hunk: the lines it replaces in the first text and the lines that
/// replace them in the second, as zero-based ranges. Either may be empty —
/// a pure insertion replaces `n..n`, the gap before line `n` — and neither
/// includes context.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Hunk {
    pub before: Range<usize>,
    pub after: Range<usize>,
}

/// Compare `before` and `after`, line by line.
pub fn diff<'a>(before: &'a [u8], after: &'a [u8], options: &Options) -> Result<Diff<'a>, Error> {
    let params = Params {
        rules: Rules {
            flags: options.flags(),
            spaces: &options.spaces,
        },
        anchors: &options.anchors,
    };
    let (env, script) = xdiffi::diff(before, after, &params)?;
    Ok(Diff { env, script })
}

/// The changes between two texts, which it borrows.
#[derive(Debug)]
pub struct Diff<'a> {
    /// Both texts, split into lines.
    env: Env<'a>,
    /// The runs of changed lines, in order.
    script: Vec<Change>,
}

impl<'a> Diff<'a> {
    /// Are the two texts the same, as the [`Options`] compare them?
    ///
    /// A diff whose only changes are [ignored blank lines](Ignore::blank_lines)
    /// is not empty, though it has no hunks.
    pub fn is_empty(&self) -> bool {
        self.script.is_empty()
    }

    /// The hunks, in order.
    pub fn hunks(&self, context: Context) -> Hunks<'_> {
        Hunks(self.groups(context))
    }

    /// The diff in unified format: per hunk an `@@ -l,n +l,n @@` line, then
    /// its lines marked ` `, `-` or `+`. There are no file headers, and an
    /// empty diff is the empty string.
    pub fn unified(&self, context: Context) -> Vec<u8> {
        let groups = self.groups(context);
        let conf = groups.conf.clone();
        let mut out = Vec::new();
        for (first, last) in groups {
            xemit::emit_hunk(&self.env, &self.script, first, last, &conf, &mut out);
        }
        out
    }

    fn groups(&self, context: Context) -> Groups<'_> {
        Groups {
            script: &self.script,
            conf: context.conf(),
            at: 0,
        }
    }
}

/// The script's changes gathered into hunks: each item is the first and last
/// change of one.
#[derive(Clone, Debug)]
struct Groups<'d> {
    script: &'d [Change],
    conf: EmitConf,
    /// The first change not yet in a hunk.
    at: usize,
}

impl Iterator for Groups<'_> {
    type Item = (usize, usize);

    fn next(&mut self) -> Option<(usize, usize)> {
        if self.at >= self.script.len() {
            return None;
        }
        let mut first = self.at;
        let Some(last) = xemit::get_hunk(self.script, &mut first, &self.conf) else {
            // Only ignorable changes were left.
            self.at = self.script.len();
            return None;
        };
        self.at = last + 1;
        Some((first, last))
    }
}

/// [`Diff::hunks`]' iterator.
#[derive(Clone, Debug)]
pub struct Hunks<'d>(Groups<'d>);

impl Iterator for Hunks<'_> {
    type Item = Hunk;

    fn next(&mut self) -> Option<Hunk> {
        let (first, last) = self.0.next()?;
        let (start, end) = (&self.0.script[first], &self.0.script[last]);
        let line = |index: i64| usize::try_from(index).expect("a line index is not negative");
        Some(Hunk {
            before: line(start.i1)..line(end.i1 + end.chg1),
            after: line(start.i2)..line(end.i2 + end.chg2),
        })
    }
}

impl core::iter::FusedIterator for Hunks<'_> {}

#[cfg(test)]
mod tests {
    use super::*;

    const ALGORITHMS: [Algorithm; 4] = [
        Algorithm::Myers,
        Algorithm::Minimal,
        Algorithm::Patience,
        Algorithm::Histogram,
    ];

    fn hunks(before: &[u8], after: &[u8], options: &Options) -> Vec<(Range<usize>, Range<usize>)> {
        diff(before, after, options)
            .expect("a small diff does not fail")
            .hunks(Context::NONE)
            .map(|hunk| (hunk.before, hunk.after))
            .collect()
    }

    fn unified(before: &[u8], after: &[u8], context: Context) -> String {
        let diff = diff(before, after, &Options::default()).expect("a small diff does not fail");
        String::from_utf8(diff.unified(context)).expect("the texts were UTF-8")
    }

    #[test]
    fn equal_texts_have_no_hunks_under_any_algorithm() {
        for algorithm in ALGORITHMS {
            let options = Options {
                algorithm,
                ..Options::default()
            };
            let diff = diff(b"a\nb\n", b"a\nb\n", &options).expect("no failure");
            assert!(diff.is_empty());
            assert_eq!(diff.hunks(Context::NONE).count(), 0);
            assert!(diff.unified(Context::NONE).is_empty());
        }
    }

    #[test]
    fn every_algorithm_finds_the_one_changed_line() {
        for algorithm in ALGORITHMS {
            let options = Options {
                algorithm,
                ..Options::default()
            };
            assert_eq!(
                hunks(b"a\nb\nc\n", b"a\nB\nc\n", &options),
                [(1..2, 1..2)],
                "{algorithm:?}"
            );
        }
    }

    #[test]
    fn an_insertion_replaces_an_empty_range() {
        let options = Options::default();
        assert_eq!(hunks(b"a\nc\n", b"a\nb\nc\n", &options), [(1..1, 1..2)]);
        assert_eq!(hunks(b"a\nb\nc\n", b"a\nc\n", &options), [(1..2, 1..1)]);
        assert_eq!(hunks(b"", b"a\n", &options), [(0..0, 0..1)]);
        assert_eq!(hunks(b"a\n", b"", &options), [(0..1, 0..0)]);
    }

    #[test]
    fn context_joins_the_hunks_it_makes_touch() {
        let before = b"1\n2\n3\n4\n5\n6\n7\n8\n9\n";
        let after = b"1\nB\n3\n4\n5\n6\n7\nH\n9\n";
        let diff = diff(before, after, &Options::default()).expect("no failure");
        let count = |lines, interhunk| diff.hunks(Context { lines, interhunk }).count();
        // Five unchanged lines lie between the two changes.
        assert_eq!(count(0, 0), 2);
        assert_eq!(count(2, 0), 2);
        assert_eq!(count(3, 0), 1);
        assert_eq!(count(2, 1), 1);
        assert_eq!(count(0, 5), 1);
        assert_eq!(count(usize::MAX, usize::MAX), 1);
        // Joined or not, a hunk's ranges never include its context.
        let joined: Vec<_> = diff
            .hunks(Context {
                lines: 3,
                interhunk: 0,
            })
            .collect();
        assert_eq!(
            (joined[0].before.clone(), joined[0].after.clone()),
            (1..8, 1..8)
        );
    }

    #[test]
    fn unified_writes_headers_context_and_the_missing_newline() {
        assert_eq!(
            unified(
                b"a\nb\nc\n",
                b"a\nB\nc",
                Context {
                    lines: 1,
                    interhunk: 0
                }
            ),
            "@@ -1,3 +1,3 @@\n a\n-b\n-c\n+B\n+c\n\\ No newline at end of file\n"
        );
        // An empty side names the line before it, a one-line side no count.
        assert_eq!(
            unified(b"a\n", b"a\nb\n", Context::NONE),
            "@@ -1,0 +2 @@\n+b\n"
        );
        assert_eq!(unified(b"a\n", b"", Context::NONE), "@@ -1 +0,0 @@\n-a\n");
        // More context than there is text is all of the text.
        assert_eq!(
            unified(
                b"a\nb\n",
                b"a\nc\n",
                Context {
                    lines: usize::MAX,
                    interhunk: 0
                }
            ),
            "@@ -1,2 +1,2 @@\n a\n-b\n+c\n"
        );
    }

    #[test]
    fn the_whitespace_rules_nest() {
        let ignoring = |ignore| Options {
            ignore,
            ..Options::default()
        };
        let same = |before: &[u8], after: &[u8], ignore| {
            hunks(before, after, &ignoring(ignore)).is_empty()
        };
        let all = Ignore {
            whitespace: true,
            ..Ignore::default()
        };
        let change = Ignore {
            whitespace_change: true,
            ..Ignore::default()
        };
        let at_eol = Ignore {
            whitespace_at_eol: true,
            ..Ignore::default()
        };
        let cr = Ignore {
            cr_at_eol: true,
            ..Ignore::default()
        };
        assert!(!same(b"a b\n", b"ab\n", Ignore::default()));
        assert!(same(b"a b\n", b"ab\n", all));
        assert!(!same(b"a b\n", b"ab\n", change));
        assert!(same(b"a b\n", b"a \t b  \n", change));
        assert!(same(b"a b\n", b"a b \n", at_eol));
        assert!(!same(b"a b\n", b"a  b\n", at_eol));
        assert!(same(b"a\r\n", b"a\n", cr));
        assert!(!same(b"a \n", b"a\n", cr));
        // Set together, the widest wins.
        assert!(same(
            b"a b\n",
            b"ab\n",
            Ignore {
                whitespace: true,
                cr_at_eol: true,
                ..Ignore::default()
            }
        ));
    }

    #[test]
    fn whitespace_is_what_the_table_says() {
        let underscores = Options {
            ignore: Ignore {
                whitespace: true,
                ..Ignore::default()
            },
            spaces: Spaces::from_fn(|byte| byte == b'_'),
            ..Options::default()
        };
        assert!(hunks(b"a_b\n", b"ab\n", &underscores).is_empty());
        assert_eq!(hunks(b"a b\n", b"ab\n", &underscores), [(0..1, 0..1)]);
    }

    #[test]
    fn the_c_locale_is_isspace() {
        let spaces = Spaces::C_LOCALE;
        for byte in 0..=u8::MAX {
            let expected = matches!(byte, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r');
            assert_eq!(spaces.contains(byte), expected, "{byte:#x}");
        }
        assert_eq!(Spaces::default(), spaces);
        assert_eq!(format!("{spaces:?}"), "{9, 10, 11, 12, 13, 32}");
    }

    #[test]
    fn ignored_blank_lines_open_no_hunk() {
        let options = Options {
            ignore: Ignore {
                blank_lines: true,
                ..Ignore::default()
            },
            ..Options::default()
        };
        let diff = diff(b"a\nb\n", b"a\n\nb\n", &options).expect("no failure");
        assert!(!diff.is_empty());
        assert_eq!(diff.hunks(Context::NONE).count(), 0);
        assert!(
            diff.unified(Context {
                lines: 3,
                interhunk: 0
            })
            .is_empty()
        );
        // A real change beside it still makes one.
        assert_eq!(hunks(b"a\nb\n", b"a\n\nB\n", &options).len(), 1);
    }

    /// The case the heuristic was written for: a block added between two
    /// that open and close the same way. The change can sit one line lower
    /// without growing, and unasked the engine leaves it there, cutting
    /// across both blocks.
    #[test]
    fn the_indent_heuristic_keeps_an_added_block_whole() {
        let before = b"{\n    a\n}\n{\n    c\n}\n";
        let after = b"{\n    a\n}\n{\n    b\n}\n{\n    c\n}\n";
        let with = |indent_heuristic| {
            hunks(
                before,
                after,
                &Options {
                    indent_heuristic,
                    ..Options::default()
                },
            )
        };
        assert_eq!(with(false), [(4..4, 4..7)]);
        assert_eq!(with(true), [(3..3, 3..6)]);
    }

    /// `git diff --anchored`: without the anchor, patience keeps the unique
    /// lines `a`, `b`, `c` in place and moves `anchor`; with it, `anchor`
    /// stays and the others move around it.
    #[test]
    fn an_anchor_pins_its_line_under_patience() {
        let before = b"a\nb\nc\nanchor\n";
        let after = b"anchor\na\nb\nc\n";
        let patience = |anchors: &[&[u8]]| Options {
            algorithm: Algorithm::Patience,
            anchors: anchors.iter().map(|anchor| anchor.to_vec()).collect(),
            ..Options::default()
        };
        assert_eq!(
            hunks(before, after, &patience(&[])),
            [(0..0, 0..1), (3..4, 4..4)]
        );
        assert_eq!(
            hunks(before, after, &patience(&[b"anch"])),
            [(0..3, 0..0), (4..4, 1..4)]
        );
    }

    /// Hunks tile: between two of them, and around them, both texts have the
    /// same number of lines — whatever the algorithm made of the input.
    #[test]
    fn hunks_are_ordered_and_leave_equal_gaps() {
        let before = b"a\nb\nc\nd\na\nb\ne\nf\ng\na\n";
        let after = b"b\nc\nx\na\nb\ne\ne\ng\na\nz\n";
        for algorithm in ALGORITHMS {
            let options = Options {
                algorithm,
                ..Options::default()
            };
            let (mut at_before, mut at_after) = (0, 0);
            for (b, a) in hunks(before, after, &options) {
                assert!(b.start >= at_before && a.start >= at_after, "{algorithm:?}");
                assert_eq!(b.start - at_before, a.start - at_after, "{algorithm:?}");
                (at_before, at_after) = (b.end, a.end);
            }
            assert_eq!(10 - at_before, 10 - at_after, "{algorithm:?}");
        }
    }
}
