//! Positions in text, as Vim counts them: [`LineNr`] is a 1-based line
//! number and [`ColNr`] a 0-based byte column, each its own type so that
//! one is never passed for the other; [`LPos`] pairs them, and [`Pos`] adds
//! the offset into a character that 'virtualedit' needs.
//!
//! ```
//! use pos::{ColNr, LPos, LineNr};
//!
//! let here = LPos { lnum: LineNr::new(3), col: ColNr::new(4) };
//! let there = LPos { lnum: LineNr::new(3), col: ColNr::new(10) };
//! assert!(here.col < there.col);
//! assert_eq!(there.col - here.col, 6);

#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::ffi::c_int;
use core::fmt;
use core::num::TryFromIntError;
use core::ops::{Add, AddAssign, Sub, SubAssign};

/// `PartialOrd` and `Ord` over the bare number, every method forced inline.
///
/// The derives answer `<` through `partial_cmp` and `cmp`, each a call in a
/// debug build -- four calls for one integer compare -- and the suites run
/// a debug build: written out, a comparison of two positions costs what
/// comparing two `int`s does. A release build inlines either spelling.
macro_rules! ordered_by_number {
    ($ty:ty) => {
        impl PartialOrd for $ty {
            #[inline(always)]
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
            #[inline(always)]
            fn lt(&self, other: &Self) -> bool {
                self.0 < other.0
            }
            #[inline(always)]
            fn le(&self, other: &Self) -> bool {
                self.0 <= other.0
            }
            #[inline(always)]
            fn gt(&self, other: &Self) -> bool {
                self.0 > other.0
            }
            #[inline(always)]
            fn ge(&self, other: &Self) -> bool {
                self.0 >= other.0
            }
        }

        impl Ord for $ty {
            #[inline(always)]
            fn cmp(&self, other: &Self) -> Ordering {
                self.0.cmp(&other.0)
            }
            #[inline(always)]
            fn max(self, other: Self) -> Self {
                if other.0 >= self.0 { other } else { self }
            }
            #[inline(always)]
            fn min(self, other: Self) -> Self {
                if other.0 < self.0 { other } else { self }
            }
        }
    };
}

ordered_by_number!(ColNr);
ordered_by_number!(LineNr);

/// `colnr_T`: a column in a line — a byte index into the line's text, or a
/// virtual (screen) column, 0 for the first.
///
/// A newtype rather than C's `int`, so a column cannot be mistaken for a
/// line, a width or a count. Moving along a line is `+`/`-` with an `i32`
/// count, and the distance between two columns is `ColNr - ColNr`, an `i32`;
/// nothing adds two columns. A line's length is a `ColNr` too: it is the
/// column of the NUL that ends the line.
///
/// Two values are not columns, and what each stands for is the caller's:
/// [`NONE`](Self::NONE) (`-1`) is "no column" or "not yet known", and
/// [`MAX`](Self::MAX) (`MAXCOL`) is "the end of the line" or "unbounded".
///
/// `#[repr(transparent)]` over `c_int`, so the structs that carry one keep their layout.
#[repr(transparent)]
#[derive(Copy, Clone, PartialEq, Eq, Hash, Default)]
pub struct ColNr(c_int);

impl ColNr {
    /// The first column.
    pub const ZERO: Self = Self(0);

    /// `MAXCOL`: past any column a line can have; "to the end of the line".
    pub const MAX: Self = Self(c_int::MAX);

    /// `-1`: no column, or one not looked up yet.
    pub const NONE: Self = Self(-1);

    /// The column numbered `n`.
    #[inline(always)]
    pub const fn new(n: i32) -> Self {
        Self(n)
    }

    /// The number, as C's `int`.
    #[inline(always)]
    pub const fn get(self) -> i32 {
        self.0
    }

    /// Whether this is [`NONE`](Self::NONE).
    #[inline(always)]
    pub const fn is_none(self) -> bool {
        self.0 == -1
    }

    /// The column as an index into the line's bytes (or a screen row's
    /// cells).
    ///
    /// Debug builds assert that this is a column (not negative).
    #[allow(
        clippy::cast_sign_loss,
        reason = "asserted non-negative; the release build keeps C's conversion"
    )]
    #[inline(always)]
    pub fn as_usize(self) -> usize {
        debug_assert!(self.0 >= 0, "column {} has no index", self.0);
        self.0 as usize
    }

    /// The column at byte index `index`.
    ///
    /// # Panics
    /// If the index does not fit in a `c_int`.
    #[inline]
    pub fn from_index(index: usize) -> Self {
        c_int::try_from(index)
            .map(Self)
            .unwrap_or_else(|_| panic!("column index {index} past MAXCOL"))
    }

    /// The column at byte offset `offset` into a line, unchecked: the
    /// offset's low 32 bits, as upstream's `(colnr_T)(p - line)`.
    ///
    /// This narrows a `usize` to `c_int` without a check. That is sound
    /// for an offset into a line, because a line holds at most `MAXCOL`
    /// (`c_int::MAX`) bytes, so every offset into one (its NUL included)
    /// fits. It is for the per-position conversions of a hot walk, where a
    /// checked narrow costs in the loop; anything else takes
    /// [`from_index`](Self::from_index), which panics instead.
    ///
    /// Debug builds assert that the offset fits.
    #[inline(always)]
    pub fn from_line_offset(offset: usize) -> Self {
        debug_assert!(
            c_int::try_from(offset).is_ok(),
            "offset {offset} is past any line"
        );
        let [a, b, c, d, ..] = offset.to_le_bytes();
        Self(c_int::from_le_bytes([a, b, c, d]))
    }

    /// `count` columns on, stopping at [`MAX`](Self::MAX) rather than
    /// wrapping.
    #[inline(always)]
    pub const fn saturating_add(self, count: i32) -> Self {
        Self(self.0.saturating_add(count))
    }

    /// `count` columns back, stopping at `c_int::MIN` rather than wrapping.
    #[inline(always)]
    pub const fn saturating_sub(self, count: i32) -> Self {
        Self(self.0.saturating_sub(count))
    }
}

impl Add<i32> for ColNr {
    type Output = Self;

    #[inline(always)]
    fn add(self, count: i32) -> Self {
        Self(self.0 + count)
    }
}

impl Sub<i32> for ColNr {
    type Output = Self;

    #[inline(always)]
    fn sub(self, count: i32) -> Self {
        Self(self.0 - count)
    }
}

/// How many columns `other` is before `self`.
impl Sub for ColNr {
    type Output = i32;

    #[inline(always)]
    fn sub(self, other: Self) -> i32 {
        self.0 - other.0
    }
}

impl AddAssign<i32> for ColNr {
    #[inline(always)]
    fn add_assign(&mut self, count: i32) {
        self.0 += count;
    }
}

impl SubAssign<i32> for ColNr {
    #[inline(always)]
    fn sub_assign(&mut self, count: i32) {
        self.0 -= count;
    }
}

impl From<ColNr> for i32 {
    #[inline(always)]
    fn from(col: ColNr) -> Self {
        col.0
    }
}

impl From<ColNr> for i64 {
    #[inline(always)]
    fn from(col: ColNr) -> Self {
        Self::from(col.0)
    }
}

impl From<ColNr> for f64 {
    #[inline(always)]
    fn from(col: ColNr) -> Self {
        Self::from(col.0)
    }
}

/// The column as a `usize`, for a length or an offset, if it is not
/// negative.
impl TryFrom<ColNr> for usize {
    type Error = TryFromIntError;

    #[inline(always)]
    fn try_from(col: ColNr) -> Result<Self, Self::Error> {
        Self::try_from(col.0)
    }
}

/// An API `Integer` or a Vimscript `Number` as a column, if it is one
/// `c_int` can hold.
impl TryFrom<i64> for ColNr {
    type Error = TryFromIntError;

    #[inline(always)]
    fn try_from(n: i64) -> Result<Self, Self::Error> {
        c_int::try_from(n).map(Self)
    }
}

/// A byte length or index as a column, if `c_int` can hold it.
impl TryFrom<usize> for ColNr {
    type Error = TryFromIntError;

    #[inline(always)]
    fn try_from(n: usize) -> Result<Self, Self::Error> {
        c_int::try_from(n).map(Self)
    }
}

impl fmt::Display for ColNr {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// The bare number, as the alias printed.
impl fmt::Debug for ColNr {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

/// `linenr_T`: a line number in a buffer, 1 for the first line.
///
/// A newtype rather than C's `int32_t`, so a line cannot be mistaken for a
/// column, a count or a window number. Moving along lines is `+`/`-` with an
/// `i32` count, and the distance between two lines is `LineNr - LineNr`, an
/// `i32`; nothing adds two line numbers.
///
/// [`ZERO`](Self::ZERO) is not a line. What it stands for is the caller's:
/// "no line" in a mark or a cached position, "before the first line" in
/// `:0`, `appended_lines(0, ..)` and an `:append` target. The newtype keeps
/// the value, not a reading of it.
///
/// `#[repr(transparent)]` over `i32`, so the structs that carry one keep their layout.
#[repr(transparent)]
#[derive(Copy, Clone, PartialEq, Eq, Hash, Default)]
pub struct LineNr(i32);

impl LineNr {
    /// 0: no line, or the position before the first one.
    pub const ZERO: Self = Self(0);

    /// The first line.
    pub const ONE: Self = Self(1);

    /// `MAXLNUM`: one past any line a buffer can have; what `$` in an open
    /// range and a deleted mark resolve to.
    pub const MAX: Self = Self(i32::MAX);

    /// The line numbered `n`.
    #[inline(always)]
    pub const fn new(n: i32) -> Self {
        Self(n)
    }

    /// The number, as C's `int32_t`.
    #[inline(always)]
    pub const fn get(self) -> i32 {
        self.0
    }

    /// Whether this is [`ZERO`](Self::ZERO).
    #[inline(always)]
    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }

    /// The line's 0-based index into a list of the buffer's lines.
    ///
    /// Debug builds assert that this is a line (at least 1).
    #[allow(
        clippy::cast_sign_loss,
        reason = "asserted positive; the release build keeps C's conversion"
    )]
    #[inline(always)]
    pub fn index(self) -> usize {
        debug_assert!(self.0 >= 1, "line {} has no index", self.0);
        (self.0 - 1) as usize
    }

    /// The line at 0-based `index`.
    ///
    /// # Panics
    /// If the line number does not fit in an `i32`.
    #[inline]
    pub fn from_index(index: usize) -> Self {
        i32::try_from(index)
            .ok()
            .and_then(|i| i.checked_add(1))
            .map(Self)
            .unwrap_or_else(|| panic!("line index {index} past MAXLNUM"))
    }

    /// The line after this one.
    #[inline(always)]
    pub const fn next(self) -> Self {
        Self(self.0 + 1)
    }

    /// The line before this one.
    #[inline(always)]
    pub const fn prev(self) -> Self {
        Self(self.0 - 1)
    }

    /// `count` lines on, or `None` past `i32`.
    #[inline(always)]
    pub const fn checked_add(self, count: i32) -> Option<Self> {
        match self.0.checked_add(count) {
            Some(n) => Some(Self(n)),
            None => None,
        }
    }

    /// `count` lines back, stopping at `i32::MIN` rather than wrapping.
    #[inline(always)]
    pub const fn saturating_sub(self, count: i32) -> Self {
        Self(self.0.saturating_sub(count))
    }

    /// The lines from this one through `last`, in order: `first..=last` for
    /// a type `Range` cannot step.
    pub fn through(self, last: Self) -> impl DoubleEndedIterator<Item = Self> + Clone {
        (self.0..=last.0).map(Self)
    }

    /// The lines from this one up to, not including, `end`.
    pub fn up_to(self, end: Self) -> impl DoubleEndedIterator<Item = Self> + Clone {
        (self.0..end.0).map(Self)
    }

    /// `count` lines on, stopping at [`MAX`](Self::MAX) rather than wrapping.
    #[inline(always)]
    pub const fn saturating_add(self, count: i32) -> Self {
        Self(self.0.saturating_add(count))
    }
}

impl Add<i32> for LineNr {
    type Output = Self;

    #[inline(always)]
    fn add(self, count: i32) -> Self {
        Self(self.0 + count)
    }
}

impl Sub<i32> for LineNr {
    type Output = Self;

    #[inline(always)]
    fn sub(self, count: i32) -> Self {
        Self(self.0 - count)
    }
}

/// How many lines `other` is before `self`.
impl Sub for LineNr {
    type Output = i32;

    #[inline(always)]
    fn sub(self, other: Self) -> i32 {
        self.0 - other.0
    }
}

impl AddAssign<i32> for LineNr {
    #[inline(always)]
    fn add_assign(&mut self, count: i32) {
        self.0 += count;
    }
}

impl SubAssign<i32> for LineNr {
    #[inline(always)]
    fn sub_assign(&mut self, count: i32) {
        self.0 -= count;
    }
}

impl From<LineNr> for i32 {
    #[inline(always)]
    fn from(lnum: LineNr) -> Self {
        lnum.0
    }
}

impl From<LineNr> for i64 {
    #[inline(always)]
    fn from(lnum: LineNr) -> Self {
        Self::from(lnum.0)
    }
}

impl From<LineNr> for f64 {
    #[inline(always)]
    fn from(lnum: LineNr) -> Self {
        Self::from(lnum.0)
    }
}

/// The number as a `usize`, for a length or a capacity, if it is not
/// negative.
impl TryFrom<LineNr> for usize {
    type Error = TryFromIntError;

    #[inline(always)]
    fn try_from(lnum: LineNr) -> Result<Self, Self::Error> {
        Self::try_from(lnum.0)
    }
}

/// An API `Integer` or a Vimscript `Number` as a line number, if it is one
/// `i32` can hold.
impl TryFrom<i64> for LineNr {
    type Error = TryFromIntError;

    #[inline(always)]
    fn try_from(n: i64) -> Result<Self, Self::Error> {
        i32::try_from(n).map(Self)
    }
}

/// A count of lines as the last line number, if `i32` can hold it.
impl TryFrom<usize> for LineNr {
    type Error = TryFromIntError;

    #[inline(always)]
    fn try_from(n: usize) -> Result<Self, Self::Error> {
        i32::try_from(n).map(Self)
    }
}

impl fmt::Display for LineNr {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// The bare number, as the alias printed.
impl fmt::Debug for LineNr {
    #[inline]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}
#[derive(Copy, Clone, Default, PartialEq, Eq, Debug)]
pub struct LPos {
    pub lnum: LineNr,
    pub col: ColNr,
}
#[derive(Copy, Clone, Default, PartialEq, Eq, Debug)]
pub struct Pos {
    pub lnum: LineNr,
    pub col: ColNr,
    pub coladd: i32,
}

impl Pos {
    /// The zeroed position: line 0 is before the first line, so it names
    /// no position at all.
    pub const NOWHERE: Self = Self {
        lnum: LineNr::ZERO,
        col: ColNr::ZERO,
        coladd: 0,
    };

    /// Whether this comes strictly before `other` in the text.
    #[inline]
    pub fn is_before(self, other: Pos) -> bool {
        (self.lnum, self.col, self.coladd) < (other.lnum, other.col, other.coladd)
    }

    /// The same position moved to `col`, for the read-modify-write of a
    /// position held in a cell.
    #[inline]
    pub fn with_col(self, col: ColNr) -> Pos {
        Pos { col, ..self }
    }

    /// The same position moved to `lnum`.
    #[inline]
    pub fn with_lnum(self, lnum: LineNr) -> Pos {
        Pos { lnum, ..self }
    }
}
