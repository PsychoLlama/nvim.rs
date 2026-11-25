//! Vim's integer literals: `42`, `0x2a`, `0b101010`, `0o52`, the bare
//! leading zero of `052`, and `'` as a digit separator.
//!
//! This is the reader behind every number Vim takes out of text (upstream's
//! `vim_str2nr`), which is wider than expressions: `CTRL-A` and `:sort n`
//! read with it too. [`read`] is the form most callers want; [`read_within`]
//! adds the byte bound and the choice of which overflow to report.
//!
//! ```
//! use vimlexpr::number::{self, Bases};
//!
//! let hex = number::read(b"0x2A + 1", Bases::ALL, false);
//! assert_eq!((hex.value, hex.len, hex.prefix), (42, 4, b'x'));
//!
//! // `09` is not octal: a leading zero only counts when every digit is one.
//! assert_eq!(number::read(b"09", Bases::ALL, false).value, 9);
//! assert_eq!(number::read(b"011", Bases::ALL, false).value, 9);
//!
//! // A strict read refuses a number with a letter stuck to it.
//! assert!(number::read(b"12abc", Bases::ALL, true).rejected);
//!
//! let grouped = number::read(b"1'000'000", Bases::QUOTE, false);
//! assert_eq!(grouped.value, 1_000_000);
//! ```
//!
//! Original: `vim_str2nr` in `src/nvim/charset.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

crate::flags::flag_set! {
    /// The bases a read may recognise, plus two behaviour flags.
    ///
    /// Decimal is the *empty* set: it is what a number is when none of the
    /// base flags claims it.
    pub struct Bases: i32;

    /// `0b1010`.
    const BIN = 1;
    /// A leading zero, and every digit below 8.
    const OCT = 2;
    /// `0x2a`.
    const HEX = 4;
    /// `0o52`, the explicit octal prefix, as against [`Self::OCT`]'s bare
    /// leading zero.
    const OOCT = 8;
    /// `'` between digits is a separator, as `printf("%'d")` writes.
    const QUOTE = 16;
    /// Read in the base the other flags name rather than looking for a
    /// prefix. The others must then name exactly one base (or none, for
    /// decimal; the two octal spellings count as one).
    const FORCE = 128;

    /// Every base.
    const ALL = Self::BIN.bits() | Self::OCT.bits() | Self::HEX.bits() | Self::OOCT.bits();
    /// Either octal spelling, which is forced the same way.
    const OCT_ANY = Self::OCT.bits() | Self::OOCT.bits();
}

/// The base of a number literal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Radix {
    /// `0b…`.
    Binary,
    /// `0o…`, or a leading zero.
    Octal,
    /// No prefix.
    Decimal,
    /// `0x…`.
    Hexadecimal,
}

impl Radix {
    /// The multiplier per digit.
    pub fn base(self) -> u64 {
        match self {
            Radix::Binary => 2,
            Radix::Octal => 8,
            Radix::Decimal => 10,
            Radix::Hexadecimal => 16,
        }
    }

    /// The two spellings of this base's `0x`-style prefix letter.
    pub fn prefix(self) -> Option<(u8, u8)> {
        match self {
            Radix::Binary => Some((b'b', b'B')),
            Radix::Octal => Some((b'o', b'O')),
            Radix::Hexadecimal => Some((b'x', b'X')),
            Radix::Decimal => None,
        }
    }

    /// The base a prefix letter [`Parsed::prefix`] reports stands for.
    pub fn of_prefix(prefix: u8) -> Radix {
        match prefix {
            b'x' | b'X' => Radix::Hexadecimal,
            b'b' | b'B' => Radix::Binary,
            b'o' | b'O' | b'0' => Radix::Octal,
            _ => Radix::Decimal,
        }
    }

    /// Whether `byte` may follow a `'` separator in this base.
    fn separator_digit(self, byte: u8) -> bool {
        match self {
            Radix::Binary => matches!(byte, b'0' | b'1'),
            Radix::Octal => matches!(byte, b'0'..=b'7'),
            Radix::Decimal => byte.is_ascii_digit(),
            Radix::Hexadecimal => byte.is_ascii_hexdigit(),
        }
    }

    /// The value of `byte` as a digit in this base, if it is one.
    pub fn digit(self, byte: u8) -> Option<u64> {
        let value = match byte {
            b'0'..=b'9' => u64::from(byte - b'0'),
            b'a'..=b'f' => u64::from(byte - b'a') + 10,
            b'A'..=b'F' => u64::from(byte - b'A') + 10,
            _ => return None,
        };
        (value < self.base()).then_some(value)
    }
}

/// The value of the hexadecimal digit `c`. Anything else is nonsense.
///
/// ```
/// assert_eq!(vimlexpr::number::hex2nr(b'f'), 15);
/// ```
pub fn hex2nr(c: u8) -> i32 {
    match c {
        b'a'..=b'f' => i32::from(c - b'a') + 10,
        b'A'..=b'F' => i32::from(c - b'A') + 10,
        _ => i32::from(c) - i32::from(b'0'),
    }
}

/// Append `digit` to `accumulated`.
///
/// Answers the new value and whether it saturated. Note the bound Vim uses:
/// past the first `/ base` comparison it only rejects the final digit when
/// the base is ten, so an over-long hex, octal or binary literal saturates
/// one digit later than a decimal one would. Preserved, because the
/// saturated value is `u64::MAX` either way and the overflow is reported in
/// both.
fn accumulate(accumulated: u64, digit: u64, radix: Radix) -> (u64, bool) {
    let base = radix.base();
    let fits = accumulated < u64::MAX / base
        || (accumulated == u64::MAX / base && (radix != Radix::Decimal || digit <= u64::MAX % 10));
    if fits {
        (base * accumulated + digit, false)
    } else {
        (u64::MAX, true)
    }
}

/// The signed value reported for an unsigned magnitude, and whether it had
/// to be clamped.
///
/// A negative magnitude past `i64::MAX` clamps to `i64::MIN`; a positive one
/// clamps to `i64::MAX`. Note that `-i64::MIN` itself is over the bound and
/// therefore clamps rather than round-tripping.
fn signed(magnitude: u64, negative: bool) -> (i64, bool) {
    if magnitude > i64::MAX.unsigned_abs() {
        if negative {
            (i64::MIN, true)
        } else {
            (i64::MAX, true)
        }
    } else {
        // At most `i64::MAX`, so the bits are the same number.
        let magnitude = magnitude.cast_signed();
        (if negative { -magnitude } else { magnitude }, false)
    }
}

/// The base a [`Bases::FORCE`] request names, given the flags with `FORCE`
/// and `QUOTE` masked off.
fn forced_radix(what_without_force: Bases) -> Option<Radix> {
    match what_without_force {
        Bases::NONE => Some(Radix::Decimal),
        Bases::HEX => Some(Radix::Hexadecimal),
        Bases::BIN => Some(Radix::Binary),
        // Both octal spellings are forced the same way, together or apart.
        Bases::OCT | Bases::OOCT | Bases::OCT_ANY => Some(Radix::Octal),
        _ => None,
    }
}

/// A cursor over the digits of a number, bounded either by `maxlen` bytes
/// or by the first byte that is not a digit. The end of `text` reads as the
/// NUL a C string would have there.
#[derive(Debug)]
struct Scan<'a> {
    text: &'a [u8],
    at: usize,
    maxlen: i32,
}

impl Scan<'_> {
    #[inline(always)]
    fn consumed(&self) -> i32 {
        i32::try_from(self.at).unwrap_or(i32::MAX)
    }

    /// Whether `offset` more bytes are still within `maxlen`. A `maxlen` of
    /// zero means "to the end of the text".
    #[inline(always)]
    fn within(&self, offset: usize) -> bool {
        self.maxlen == 0 || usize::try_from(self.maxlen).is_ok_and(|max| self.at + offset < max)
    }

    /// The byte `offset` further on.
    #[inline(always)]
    fn at(&self, offset: usize) -> u8 {
        self.text.get(self.at + offset).copied().unwrap_or(0)
    }

    #[inline(always)]
    fn advance(&mut self, n: isize) {
        self.at = self.at.wrapping_add_signed(n);
    }
}

/// What the digit scan found: the prefix letter, the magnitude the digits
/// add up to, and whether accumulating them saturated.
#[derive(Debug)]
struct Scanned {
    pre: u8,
    magnitude: u64,
    overflowed: bool,
}

/// Decide the base of the number at the cursor and read its digits, leaving
/// the cursor on the first byte that is not part of it.
///
/// `None` means `what` forces a base its remaining flags do not name.
fn scan(scan: &mut Scan, what: Bases) -> Option<Scanned> {
    // `pre` is the prefix letter the caller is told about: `0`, `b`, `B`,
    // `o`, `O`, `x` or `X`, and zero for a plain decimal number or a forced
    // base.
    let mut pre = 0;
    let radix = if what.has(Bases::FORCE) {
        // When forcing, the only question is whether there is a prefix to
        // skip; decimal has none.
        let radix = forced_radix(what.without(Bases::FORCE | Bases::QUOTE))?;
        if let Some((lower, upper)) = radix.prefix()
            && scan.within(2)
            && scan.at(0) == b'0'
            && (scan.at(1) == lower || scan.at(1) == upper)
            && radix.digit(scan.at(2)).is_some()
        {
            scan.advance(2);
        }
        radix
    } else if what.has(Bases::ALL)
        && scan.within(1)
        && scan.at(0) == b'0'
        && scan.at(1) != b'8'
        && scan.at(1) != b'9'
    {
        pre = scan.at(1);
        let prefixed = [
            (Bases::HEX, Radix::Hexadecimal, b'x', b'X'),
            (Bases::BIN, Radix::Binary, b'b', b'B'),
            (Bases::OOCT, Radix::Octal, b'o', b'O'),
        ]
        .into_iter()
        .find(|&(flag, base, lower, upper)| {
            what.has(flag)
                && scan.within(2)
                && (pre == upper || pre == lower)
                && base.digit(scan.at(2)).is_some()
        });
        if let Some((_, base, _, _)) = prefixed {
            scan.advance(2);
            base
        } else {
            pre = 0;
            // A leading zero means octal only if every digit that follows is
            // one; `0548` is decimal.
            let mut octal = what.has(Bases::OCT) && matches!(scan.at(1), b'0'..=b'7');
            if octal {
                let mut i = 2;
                while scan.within(i) && scan.at(i).is_ascii_digit() {
                    if scan.at(i) > b'7' {
                        octal = false;
                        break;
                    }
                    i += 1;
                }
            }
            if octal {
                pre = b'0';
                Radix::Octal
            } else {
                Radix::Decimal
            }
        }
    } else {
        Radix::Decimal
    };

    // Accumulate the digits. A quote is only a separator between digits, so
    // it never ends the number by itself.
    let after_prefix = scan.consumed();
    let mut magnitude: u64 = 0;
    let mut overflowed = false;
    while scan.within(0) {
        if what.has(Bases::QUOTE) && scan.consumed() > after_prefix && scan.at(0) == b'\'' {
            scan.advance(1);
            // The bounds test comes first: without it the byte after a
            // trailing quote would be read past `maxlen`.
            if scan.within(0) && radix.separator_digit(scan.at(0)) {
                continue;
            }
            scan.advance(-1);
        }
        let Some(digit) = radix.digit(scan.at(0)) else {
            break;
        };
        let (next, saturated) = accumulate(magnitude, digit, radix);
        magnitude = next;
        overflowed |= saturated;
        scan.advance(1);
    }

    Some(Scanned {
        pre,
        magnitude,
        overflowed,
    })
}

/// What a read found: the number of bytes the number took (zero when there
/// was none, or a strict read rejected it), its value signed and unsigned,
/// and whether the value was clamped.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    /// How many bytes the number took, sign and prefix included.
    pub len: usize,
    /// The prefix letter that named the base (`x`, `b`, `o`, in either
    /// case), `0` for a leading-zero octal, or zero for none.
    pub prefix: u8,
    /// The value, negated by a leading `-` and clamped to an `i64`.
    pub value: i64,
    /// The digits' own value, saturated at `u64::MAX`.
    pub magnitude: u64,
    /// The digits saturated, or the signed value was clamped and the caller
    /// asked to be told.
    pub overflow: bool,
    /// A strict read found a letter or digit after the number: nothing but
    /// `len` (zero) and `overflow` is set.
    pub rejected: bool,
}

/// Read the number `text` starts with, in the bases `what` allows.
///
/// `maxlen` bounds the scan (zero means "to the end of `text`"), and
/// `strict` makes a trailing letter or digit reject the read outright,
/// leaving `len` at zero. `want_signed` says the caller reads the signed
/// value, which is the only case in which clamping it raises `overflow`.
/// The end of `text` reads as a NUL, which ends any number.
///
/// # Panics
///
/// When `what` holds [`Bases::FORCE`] and the rest of it names no single
/// base.
pub fn read_within(
    text: &[u8],
    maxlen: i32,
    what: Bases,
    strict: bool,
    want_signed: bool,
) -> Parsed {
    let negative = text.first() == Some(&b'-');
    let mut cursor = Scan {
        text,
        at: usize::from(negative),
        maxlen,
    };
    let parsed = scan(&mut cursor, what).expect("a forced read names exactly one base");

    // A strict read only accepts a number that ends the string (or fills
    // `maxlen`); anything alphanumeric after it means this was not a number.
    let rejected = strict && cursor.consumed() != maxlen && cursor.at(0).is_ascii_alphanumeric();
    let (value, clamped) = signed(parsed.magnitude, negative);
    let overflow = parsed.overflowed || (clamped && !rejected && want_signed);
    if rejected {
        return Parsed {
            overflow,
            rejected,
            ..Parsed::default()
        };
    }
    Parsed {
        len: cursor.at,
        prefix: parsed.pre,
        value,
        magnitude: parsed.magnitude,
        overflow,
        rejected,
    }
}

/// The number at the start of `text`, read in the bases `what` allows. The
/// end of the slice ends the number; `strict` rejects one followed by a
/// letter or a digit. An empty `text` holds no number.
///
/// # Panics
///
/// As [`read_within`].
pub fn read(text: &[u8], what: Bases, strict: bool) -> Parsed {
    // Zero would mean "to the end", and an empty slice has no first byte to
    // read; neither holds a number.
    let Ok(maxlen @ 1..) = i32::try_from(text.len()) else {
        return Parsed::default();
    };
    read_within(text, maxlen, what, strict, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_are_bounded_by_the_radix() {
        assert_eq!(Radix::Binary.digit(b'1'), Some(1));
        assert_eq!(Radix::Binary.digit(b'2'), None);
        assert_eq!(Radix::Octal.digit(b'7'), Some(7));
        assert_eq!(Radix::Octal.digit(b'8'), None);
        assert_eq!(Radix::Decimal.digit(b'9'), Some(9));
        assert_eq!(Radix::Decimal.digit(b'a'), None);
        assert_eq!(Radix::Hexadecimal.digit(b'f'), Some(15));
        assert_eq!(Radix::Hexadecimal.digit(b'F'), Some(15));
        assert_eq!(Radix::Hexadecimal.digit(b'g'), None);
    }

    #[test]
    fn accumulation_saturates_at_the_unsigned_maximum() {
        assert_eq!(accumulate(0, 1, Radix::Decimal), (1, false));
        assert_eq!(accumulate(12, 3, Radix::Decimal), (123, false));
        assert_eq!(accumulate(0xf, 0xf, Radix::Hexadecimal), (0xff, false));

        // u64::MAX is 18446744073709551615: the last digit that fits is 5.
        let near = u64::MAX / 10;
        assert_eq!(accumulate(near, 5, Radix::Decimal), (u64::MAX, false));
        assert_eq!(accumulate(near, 6, Radix::Decimal), (u64::MAX, true));
        assert_eq!(accumulate(near + 1, 0, Radix::Decimal), (u64::MAX, true));
    }

    #[test]
    fn only_decimal_checks_the_last_digit() {
        // Vim's macro leaves the `% 10` test in place for every base, so a
        // hex literal at exactly MAX/16 accepts any digit and wraps the top
        // bits away rather than saturating. Pinned as it stands.
        let near = u64::MAX / 16;
        assert_eq!(accumulate(near, 15, Radix::Hexadecimal), (u64::MAX, false));
    }

    #[test]
    fn signed_conversion_clamps_at_both_ends() {
        assert_eq!(signed(42, false), (42, false));
        assert_eq!(signed(42, true), (-42, false));
        assert_eq!(signed(i64::MAX.unsigned_abs(), false), (i64::MAX, false));
        assert_eq!(signed(i64::MAX.unsigned_abs() + 1, false), (i64::MAX, true));
        // -(2^63) is representable, but the magnitude is not, so it clamps.
        assert_eq!(signed(i64::MAX.unsigned_abs() + 1, true), (i64::MIN, true));
    }

    #[test]
    fn a_strict_read_only_rejects_alphanumerics() {
        assert!(read(b"12x", Bases::ALL, true).rejected);
        assert!(read(b"0x", Bases::ALL, true).rejected);
        assert!(!read(b"12'", Bases::ALL, true).rejected);
        assert!(!read(b"12-", Bases::ALL, true).rejected);
        assert!(!read(b"12", Bases::ALL, true).rejected);
    }

    #[test]
    fn a_prefix_needs_a_digit_of_its_base_behind_it() {
        // `0x` with no hex digit is the number 0 followed by an `x`.
        let parsed = read(b"0xg", Bases::ALL, false);
        assert_eq!((parsed.value, parsed.len, parsed.prefix), (0, 1, 0));
        let parsed = read(b"0b12", Bases::ALL, false);
        assert_eq!((parsed.value, parsed.len, parsed.prefix), (1, 3, b'b'));
        let parsed = read(b"0o17", Bases::ALL, false);
        assert_eq!((parsed.value, parsed.len, parsed.prefix), (15, 4, b'o'));
        let parsed = read(b"017", Bases::ALL, false);
        assert_eq!((parsed.value, parsed.len, parsed.prefix), (15, 3, b'0'));
    }

    #[test]
    fn forcing_a_base_skips_only_its_own_prefix() {
        let parsed = read(b"0x1f", Bases::HEX | Bases::FORCE, false);
        assert_eq!((parsed.value, parsed.len), (0x1f, 4));
        let parsed = read(b"1f", Bases::HEX | Bases::FORCE, false);
        assert_eq!((parsed.value, parsed.len), (0x1f, 2));
        let parsed = read(b"0x1f", Bases::FORCE, false);
        assert_eq!((parsed.value, parsed.len), (0, 1));
    }

    #[test]
    fn a_bound_ends_the_number_early() {
        let parsed = read_within(b"12345", 3, Bases::ALL, false, true);
        assert_eq!((parsed.value, parsed.len), (123, 3));
        let parsed = read_within(b"-12345", 3, Bases::ALL, false, true);
        assert_eq!((parsed.value, parsed.len), (-12, 3));
    }
}
