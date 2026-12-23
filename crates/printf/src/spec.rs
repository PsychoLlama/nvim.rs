//! Format specifiers: typing them, and the `%N$` positional pass.
//!
//! `format_typeof` reduces a conversion plus its length modifier to one of the
//! `ArgType` classes, and `format_typename` names that class for an error
//! message.  `parse_fmt_types` is the pre-pass positional arguments force: the
//! whole format is walked first to learn each position's type, `adjust_types`
//! recording one and rejecting a position used at two incompatible types.
//!
//! The format is a byte slice and every cursor an offset into it; a read past
//! its end answers the NUL the C string had there ([`byte_at`]), which is what
//! keeps every scan below the C one, step for step.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};

use crate::FormatError;

/// A field width or precision may not exceed 1 MiB.
pub(super) const MAX_ALLOWED_STRING_WIDTH: c_int = 1048576;

/// The byte at `at`, or the terminator past the end.
pub(super) fn byte_at(fmt: &[u8], at: usize) -> u8 {
    fmt.get(at).copied().unwrap_or(0)
}

/// Whether the byte at `at` is a decimal digit.
fn digit_at(fmt: &[u8], at: usize) -> bool {
    byte_at(fmt, at).is_ascii_digit()
}

/// The classes a conversion plus its length modifier reduces to.
///
/// Two uses of one position must agree on it: `%1$d %1$s` names one
/// argument as two different things.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ArgType {
    Unknown,
    Int,
    LongInt,
    LongLongInt,
    SignedSizeT,
    UnsignedInt,
    UnsignedLongInt,
    UnsignedLongLongInt,
    SizeT,
    Pointer,
    Percent,
    Char,
    Str,
    Float,
}

impl ArgType {
    /// The name this class is reported by in `E1502`/`E1504`.
    fn name(self) -> &'static CStr {
        match self {
            ArgType::Int => c"int",
            ArgType::LongInt => c"long int",
            ArgType::LongLongInt => c"long long int",
            ArgType::SignedSizeT => c"signed size_t",
            ArgType::UnsignedInt => c"unsigned int",
            ArgType::UnsignedLongInt => c"unsigned long int",
            ArgType::UnsignedLongLongInt => c"unsigned long long int",
            ArgType::SizeT => c"size_t",
            ArgType::Pointer => c"pointer",
            ArgType::Percent => c"percent",
            ArgType::Char => c"char",
            ArgType::Str => c"string",
            ArgType::Float => c"float",
            ArgType::Unknown => c"unknown",
        }
    }
}

/// The class of the conversion `spec` opens with, length modifier included.
///
/// `spec` starts *inside* a format string, at the first character after the
/// flags/width/precision -- so it may open with a length modifier, and it
/// runs on past the end of the conversion.
fn format_typeof(spec: &[u8]) -> ArgType {
    let mut at = 0;
    // Allowed length modifiers: none, h, l, ll (recorded as 'L'), z.
    let mut length_modifier = 0;
    if matches!(byte_at(spec, at), b'h' | b'l' | b'z') {
        length_modifier = byte_at(spec, at);
        at += 1;
        if length_modifier == b'l' && byte_at(spec, at) == b'l' {
            length_modifier = b'L';
            at += 1;
        }
    }

    // Synonyms, each of which implies a length modifier of its own.
    let (fmt_spec, length_modifier) = match byte_at(spec, at) {
        b'i' => (b'd', length_modifier),
        b'*' => (b'd', b'h'),
        b'D' => (b'd', b'l'),
        b'U' => (b'u', b'l'),
        b'O' => (b'o', b'l'),
        other => (other, length_modifier),
    };

    match fmt_spec {
        b'%' => ArgType::Percent,
        b'c' => ArgType::Char,
        b's' | b'S' => ArgType::Str,
        b'f' | b'F' | b'e' | b'E' | b'g' | b'G' => ArgType::Float,
        b'p' => ArgType::Pointer,
        // `b`/`B` always read the widest unsigned type.
        b'b' | b'B' => ArgType::UnsignedLongLongInt,
        // `d` is the only signed one; `u o x X` are unsigned.
        b'd' => match length_modifier {
            // char and short arguments are promoted to int.
            0 | b'h' => ArgType::Int,
            b'l' => ArgType::LongInt,
            b'L' => ArgType::LongLongInt,
            b'z' => ArgType::SignedSizeT,
            _ => ArgType::Unknown,
        },
        b'u' | b'o' | b'x' | b'X' => match length_modifier {
            0 | b'h' => ArgType::UnsignedInt,
            b'l' => ArgType::UnsignedLongInt,
            b'L' => ArgType::UnsignedLongLongInt,
            b'z' => ArgType::SizeT,
            _ => ArgType::Unknown,
        },
        _ => ArgType::Unknown,
    }
}

/// The name of `spec`'s class, for an error message.
fn format_typename(spec: &[u8]) -> &'static CStr {
    format_typeof(spec).name()
}

/// Where in the format each position was typed: `types[n - 1]` is the offset
/// of the conversion that named argument `n` first, or `None`.
pub(super) type PosTypes = Vec<Option<usize>>;

/// Record that positional argument `arg` (one-based) is used at the type
/// the conversion at `fmt[spec..]` spells, growing `types` to fit and
/// rejecting a position used at two incompatible types.
fn adjust_types<'f>(
    types: &mut PosTypes,
    arg: usize,
    fmt: &'f [u8],
    spec: usize,
) -> Result<(), FormatError<'f>> {
    let Some(slot) = arg.checked_sub(1) else {
        return Err(FormatError::InvalidSpecifier(&fmt[spec.min(fmt.len())..]));
    };
    if types.len() <= slot {
        types.resize(slot + 1, None);
    }

    if let Some(seen) = types[slot] {
        let (was, now) = (&fmt[seen..], &fmt[spec..]);
        let width = |spec: &[u8]| byte_at(spec, 0) == b'*';
        if width(was) || width(now) {
            // One of the two uses this position as a `*` field width, so the
            // *other* one has to be an integer. If both are, there is nothing
            // left to check.
            let other = if width(now) { was } else { now };
            if !matches!(byte_at(other, 0), b'*' | b'd' | b'i') {
                return Err(FormatError::WidthReused(
                    arg,
                    format_typename(was),
                    format_typename(now),
                ));
            }
        } else if format_typeof(now) != format_typeof(was) {
            return Err(FormatError::TypeMismatch(
                arg,
                format_typename(now),
                format_typename(was),
            ));
        }
    }

    types[slot] = Some(spec);
    Ok(())
}

/// The digits at `fmt[start..]`, which is what an overflow quotes.
pub(super) fn digits_at(fmt: &[u8], start: usize) -> &[u8] {
    let digits = fmt.get(start..).unwrap_or_default();
    let len = digits.iter().take_while(|b| b.is_ascii_digit()).count();
    &digits[..len]
}

/// Read the decimal number at `*at`, advancing it past the digits.
///
/// The scan itself stops once the value passes `MAX_ALLOWED_STRING_WIDTH`,
/// so an absurdly long run of digits cannot overflow the accumulator.
/// `checked` then decides between refusing it (quoting the digits from
/// `start`) and clamping. The first byte is taken as a digit unchecked, as
/// the C does: `%$d` reads `'$'` as one, and overflows.
pub(super) fn get_unsigned_int<'f>(
    fmt: &'f [u8],
    start: usize,
    at: &mut usize,
    checked: bool,
) -> Result<usize, FormatError<'f>> {
    const MAX: u32 = MAX_ALLOWED_STRING_WIDTH.cast_unsigned();
    let digit = |b: u8| u32::from(b).wrapping_sub(u32::from(b'0'));
    let mut uj = digit(byte_at(fmt, *at));
    *at += 1;
    while digit_at(fmt, *at) && uj < MAX {
        uj = 10u32
            .wrapping_mul(uj)
            .wrapping_add(digit(byte_at(fmt, *at)));
        *at += 1;
    }
    if uj > MAX {
        if checked {
            return Err(FormatError::TooLarge(digits_at(fmt, start)));
        }
        uj = MAX;
    }
    Ok(uj as usize)
}

/// Walk `fmt` once, recording the type of every `%N$` position.
///
/// `argc` is how many arguments a checked format was handed, which a
/// position may not pass; `None` for a format that is not checked. A format
/// that is refused leaves `types` part-way.
pub(super) fn parse_fmt_types<'f>(
    types: &mut PosTypes,
    fmt: &'f [u8],
    argc: Option<usize>,
) -> Result<(), FormatError<'f>> {
    let checked = argc.is_some();
    // A format may address its arguments positionally (`%2$s`) or in
    // order, never both.
    let mut any_pos = false;
    let mut any_arg = false;
    let mut p = 0;

    macro_rules! check_pos_arg {
        () => {
            if any_pos && any_arg {
                return Err(FormatError::MixedPositions(fmt));
            }
        };
    }
    while p < fmt.len() {
        if fmt[p] != b'%' {
            // Skip to the next conversion in one step.
            p = fmt[p + 1..]
                .iter()
                .position(|&b| b == b'%')
                .map_or(fmt.len(), |at| p + 1 + at);
            continue;
        }

        let pstart = p + 1;
        p += 1; // step over the '%'

        // A leading run of digits followed by '$' is a position.
        let mut pos_arg = None;
        let mut ptype = p;
        while digit_at(fmt, ptype) {
            ptype += 1;
        }
        if byte_at(fmt, ptype) == b'$' {
            if byte_at(fmt, p) == b'0' {
                return Err(FormatError::InvalidSpecifier(fmt)); // a '0' flag before the position
            }
            let uj = get_unsigned_int(fmt, pstart, &mut p, checked)?;
            pos_arg = Some(uj);
            any_pos = true;
            check_pos_arg!();
            p += 1; // step over the '$'
        }

        // Flags. Which ones win over which is the emitter's problem;
        // here they are only skipped.
        while matches!(byte_at(fmt, p), b'0' | b'-' | b'+' | b' ' | b'#' | b'\'') {
            p += 1;
        }

        // Field width, then precision: the same two shapes each time,
        // `*` (an argument, possibly positional) or a literal number.
        let mut arg = p;
        if byte_at(fmt, arg) == b'*' {
            p += 1;
            if digit_at(fmt, p) {
                let uj = get_unsigned_int(fmt, arg + 1, &mut p, checked)?;
                if byte_at(fmt, p) != b'$' {
                    return Err(FormatError::InvalidSpecifier(fmt));
                }
                p += 1;
                any_pos = true;
                check_pos_arg!();
                adjust_types(types, uj, fmt, arg)?;
            } else {
                any_arg = true;
                check_pos_arg!();
            }
        } else if digit_at(fmt, p) {
            // A literal width. Read it only to reject a `$` after it:
            // that would be a position in a place one cannot appear.
            let digstart = p;
            get_unsigned_int(fmt, digstart, &mut p, checked)?;
            if byte_at(fmt, p) == b'$' {
                return Err(FormatError::InvalidSpecifier(fmt));
            }
        }

        if byte_at(fmt, p) == b'.' {
            p += 1;
            arg = p;
            if byte_at(fmt, arg) == b'*' {
                p += 1;
                if digit_at(fmt, p) {
                    let uj = get_unsigned_int(fmt, arg + 1, &mut p, checked)?;
                    if byte_at(fmt, p) != b'$' {
                        return Err(FormatError::InvalidSpecifier(fmt));
                    }
                    any_pos = true;
                    check_pos_arg!();
                    p += 1;
                    adjust_types(types, uj, fmt, arg)?;
                } else {
                    any_arg = true;
                    check_pos_arg!();
                }
            } else if digit_at(fmt, p) {
                let digstart = p;
                get_unsigned_int(fmt, digstart, &mut p, checked)?;
                if byte_at(fmt, p) == b'$' {
                    return Err(FormatError::InvalidSpecifier(fmt));
                }
            }
        }

        if pos_arg.is_some() {
            any_pos = true;
            check_pos_arg!();
            // The recorded type starts after the flags and width, not
            // at the '%': `%1$-8.3f` is typed as `f`, not as `-8.3f`.
            ptype = p;
        }

        // Length modifiers. `format_typeof` re-reads them off `ptype`,
        // so they are only stepped over here.
        if matches!(byte_at(fmt, p), b'h' | b'l' | b'z') {
            let length_modifier = byte_at(fmt, p);
            p += 1;
            if length_modifier == b'l' && byte_at(fmt, p) == b'l' {
                p += 1;
            }
        }

        const KNOWN: &[u8] = b"i*duoDUOxXbBcsSpfFeEgG";
        if KNOWN.contains(&byte_at(fmt, p)) {
            if let Some(pos_arg) = pos_arg {
                adjust_types(types, pos_arg, fmt, ptype)?;
            } else {
                any_arg = true;
                check_pos_arg!();
            }
        } else if pos_arg.is_some() {
            // A position on something that is not a conversion.
            return Err(FormatError::MixedPositions(fmt));
        }

        if p < fmt.len() {
            p += 1; // step over the conversion
        }
    }

    // Every position from 1 to the highest one used must have been
    // typed, and must have an argument behind it.
    for (at, typed_at) in types.iter().enumerate() {
        if typed_at.is_none() {
            return Err(FormatError::SkippedPosition(at + 1, fmt));
        }
        if argc.is_some_and(|argc| at >= argc) {
            return Err(FormatError::PositionOutOfBounds(at + 1, fmt));
        }
    }
    Ok(())
}
