//! What the engines ask of whoever owns the text: [`Env`], the character
//! policy a compile and a match both read, and [`Host`], the lines, the
//! positions and the limits of one match.
//!
//! The engines are generic over the host, so each question is a direct
//! call: the ones on the per-character path (is the match interrupted, is
//! this a keyword character) cost what the editor's own reads cost.

#![forbid(unsafe_code)]

use unicode::{Codepoint, WordSet};

use crate::{ColNr, LPos, LineNr};

/// Something a match found wrong that is not the pattern's fault, for the
/// host to say. The match has already given up where it stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The pattern needs more memory than [`Host::max_pattern_kb`].
    OutOfMemory,
    /// The program is not one a compiler wrote.
    Corrupt,
    /// The same, said as an internal error.
    CorruptInternal,
    /// A match was asked for without a program or a line.
    Null,
    /// A `BRACE_LIMITS` node with nothing to limit.
    BraceLimits,
    /// A character class the NFA engine does not know.
    InvalidClass(i64),
}

/// Where the cursor is, as `\%.l`, `\%.c` and `\%.v` compile it in.
#[derive(Debug, Default)]
pub struct CursorAt {
    pub lnum: LineNr,
    /// The byte column, from zero.
    pub col: ColNr,
    /// The last screen column the character under the cursor covers, from
    /// zero.
    pub vcol: ColNr,
}

/// The character policy: what is a keyword, an identifier, a file-name or
/// a printable character, and how case maps. Read while a
/// pattern compiles and while it matches.
pub trait Env: core::fmt::Debug {
    /// The Latin-1 keyword characters ('iskeyword').
    fn words(&self) -> WordSet;
    /// 'isident'.
    fn is_ident(&self, c: Codepoint) -> bool;
    /// 'isfname'.
    fn is_fname(&self, c: Codepoint) -> bool;
    /// 'isprint', and whether a character past Latin-1 has a glyph.
    fn is_print(&self, c: Codepoint) -> bool;
    fn to_upper(&self, c: Codepoint) -> Codepoint;
    fn to_lower(&self, c: Codepoint) -> Codepoint;
    /// Is a backslash in a `[]` collection literal (Vi's 'cpoptions' `l`)?
    fn collection_backslash_literal(&self) -> bool;
    /// The cursor, for a pattern that names it (`\%.l`).
    fn cursor_at(&self) -> CursorAt;
    /// What `~` in a pattern stands for: the text of the last substitute
    /// replacement, or `None` when there has been none.
    fn previous_substitute(&self) -> Option<Vec<u8>>;

    fn is_upper(&self, c: Codepoint) -> bool;
    fn is_lower(&self, c: Codepoint) -> bool;

    /// Do `c1` and `c2`, in that order, make one character where Unicode
    /// puts a cluster boundary between them? A host with a joining rule of
    /// its own (Arabic's lam-alef under 'arabicshape') says so here; one
    /// with none answers `false`. Unicode's own clusters need no answer.
    fn joins(&self, c1: Codepoint, c2: Codepoint) -> bool;
}

/// One match's surroundings: see the module docs.
pub trait Host: Env {
    /// Line `lnum` of the text, its NUL included. It stays where it is for
    /// as long as the host is borrowed.
    fn line(&self, lnum: LineNr) -> &[u8];
    /// How many lines the text has.
    fn line_count(&self) -> LineNr;

    /// The cursor of the window the match runs in, if it runs in one
    /// (`\%#`).
    fn cursor(&self) -> Option<LPos>;
    /// The screen column of byte `col` of `line`, from zero (`\%23v`).
    /// `lnum` is the line's number in a buffer match.
    fn virtual_col(&self, lnum: Option<LineNr>, line: &[u8], col: ColNr) -> ColNr;
    /// The widest a tab can be, which bounds a virtual column.
    fn tabstop(&self) -> i64;
    /// Where mark `name` is (`\%'m`).
    fn mark(&self, name: u8) -> Option<LPos>;
    /// Is byte `col` of buffer line `lnum`, whose text is `line`, inside
    /// the Visual area (`\%V`)? Only a buffer match asks.
    fn in_visual(&self, lnum: LineNr, col: ColNr, line: &[u8]) -> bool;

    /// Has the user interrupted?
    fn interrupted(&self) -> bool;
    /// Give the user the chance to.
    fn breakcheck(&self);
    /// Did the caller bound the match's time?
    fn has_deadline(&self) -> bool;
    /// Has that time passed?
    fn deadline_passed(&self) -> bool;
    /// How much memory one match may use, in KiB ('maxmempattern').
    fn max_pattern_kb(&self) -> i64;
    /// Say what went wrong.
    fn report(&self, problem: Problem);
}
