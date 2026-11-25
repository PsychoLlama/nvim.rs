//! Decoding a single- or double-quoted string literal into the value its
//! node holds, and logging the highlighting of every escape it contains.
//!
//! The decoders work on the literal's body as a byte slice and build the
//! value's `Vec`; upstream wrote straight into an allocated buffer, after a
//! first pass that measured how big it had to be. That measuring pass
//! survives for the double-quoted form alone, and only because upstream
//! makes a *decision* on it: an estimate of zero means the node gets no
//! value at all, whatever the decoder would go on to produce.

#![forbid(unsafe_code)]

use keys::{KsBytes, ParseFlags as KeyFlags, translate_key};
use unicode::{Codepoint, MB_MAXCHAR, cluster_len, encode_char};

use crate::highlight::Group;
use crate::input::{Input, Position};
use crate::number::hex2nr;
use crate::token::{Token, TokenKind};

/// One escape of a string literal: where it is in the line, how long it is
/// there and in the decoded value, and whether the decoder understood it.
#[derive(Debug)]
struct StringShift {
    start: usize,
    orig_len: usize,
    escape_not_known: bool,
}

/// Which stretch of a quoted string a highlight group names.
#[derive(Clone, Copy, Debug)]
enum Part {
    /// The quotes themselves.
    Quote,
    /// The stretches between the escapes.
    Body,
    /// An escape the decoder understood.
    Escape,
    /// An escape the decoder did not understand.
    UnknownEscape,
}

/// The highlight group naming `part` of a string in double (`is_double`) or
/// single quotes. A single-quoted string's only escape is `''`, and it has
/// none the decoder does not know.
fn group(part: Part, is_double: bool) -> Group {
    match (part, is_double) {
        (Part::Quote, true) => Group::DoubleQuote,
        (Part::Quote, false) => Group::SingleQuote,
        (Part::Body, true) => Group::DoubleQuotedBody,
        (Part::Body, false) => Group::SingleQuotedBody,
        (Part::Escape, true) => Group::DoubleQuotedEscape,
        (Part::Escape, false) => Group::SingleQuotedQuote,
        (Part::UnknownEscape, true) => Group::DoubleQuotedUnknownEscape,
        (Part::UnknownEscape, false) => {
            unreachable!("a single-quoted string has no unknown escape")
        }
    }
}

/// Append the whole character at the start of `rest` -- composing marks
/// included -- and answer how many bytes it took.
///
/// Upstream measures with a walk to the line's NUL, which may look past the
/// literal's closing quote; `rest` is therefore the rest of the *line*, not
/// of the literal. Nothing is appended for a NUL, and the caller's outer
/// scan is what makes progress from there.
fn copy_one_char(out: &mut Vec<u8>, rest: &[u8]) -> usize {
    // `cluster_len` reads a NUL as an ordinary one-byte character, because a
    // slice's end is its own; upstream stops at one, so that case is spelled
    // out here rather than left to the measurement.
    if rest.first().is_none_or(|&byte| byte == 0) {
        return 0;
    }
    let len = cluster_len(rest);
    out.extend_from_slice(&rest[..len]);
    len
}

/// Append the UTF-8 encoding of `code`.
fn append_char(out: &mut Vec<u8>, code: Codepoint) {
    let mut buf = [0u8; MB_MAXCHAR];
    let len = encode_char(code, &mut buf);
    out.extend_from_slice(&buf[..len]);
}

/// A decoded literal: its value, its escapes when the caller highlights,
/// and the columns of the `\<Char-…>` escapes whose number is unusable.
#[derive(Debug, Default)]
struct Decoded {
    value: Vec<u8>,
    shifts: Vec<StringShift>,
    bad_keys: Vec<usize>,
}

/// The bytes a single-quoted literal stands for: its body with every doubled
/// `''` collapsed to one, plus the shift log the highlighter needs.
///
/// The lexer only closes such a literal at a quote that is *not* doubled, so
/// every quote the body contains is the first of a pair.
fn decode_single(body: &[u8], col: usize, colors: bool) -> Decoded {
    let mut out = Vec::with_capacity(body.len());
    let mut shifts = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let Some(offset) = body[i..].iter().position(|&byte| byte == b'\'') else {
            out.extend_from_slice(&body[i..]);
            break;
        };
        let quote = i + offset;
        out.extend_from_slice(&body[i..=quote]);
        if colors {
            shifts.push(StringShift {
                start: col + 1 + quote,
                orig_len: 2,
                escape_not_known: false,
            });
        }
        i = quote + 2;
    }
    Decoded {
        value: out,
        shifts,
        bad_keys: Vec::new(),
    }
}

/// How many bytes upstream reserves for a double-quoted literal's value.
///
/// It is an over-estimate in three places, all deliberate: a `\<…>` reserves
/// five bytes beyond the escape's own length because computing the real one
/// would mean resolving the key twice, a `\u…` counts one digit short, and an
/// escape ending a run of octal digits is stepped over. The decoder's output
/// is what the node finally reports; this answer only decides whether there
/// is a value at all.
fn reserve_for_double(body: &[u8]) -> usize {
    let mut size = body.len();
    let mut i = 0;
    while i < body.len() {
        if body[i] == b'\\' && i + 1 < body.len() {
            i += 1;
            if i + 1 == body.len() {
                size = size.wrapping_sub(1);
                break;
            }
            match body[i] {
                // A `\<x>` occupies at least four bytes and produces up to
                // nine (six for the character and three for a modifier).
                b'<' => size = size.wrapping_add(5),
                // Hexadecimal: always one byte out, at least three in.
                b'x' | b'X' => {
                    size = size.wrapping_sub(1);
                    if body[i + 1].is_ascii_hexdigit() {
                        size = size.wrapping_sub(1);
                        if i + 2 < body.len() && body[i + 2].is_ascii_hexdigit() {
                            size = size.wrapping_sub(1);
                        }
                    }
                }
                // Unicode: a one-digit `\u` escape stands for one byte, two
                // fewer than it occupies; a four-digit one for three bytes,
                // three fewer; the widest `\U` for six bytes, four fewer.
                b'u' | b'U' => {
                    let esc_start = i;
                    let mut digits: usize = if body[i] == b'u' { 4 } else { 8 };
                    let mut code: i32 = 0;
                    i += 1;
                    while i + 1 < body.len() && digits != 0 && body[i + 1].is_ascii_hexdigit() {
                        digits -= 1;
                        i += 1;
                        code = (code << 4) + hex2nr(body[i]);
                    }
                    // `esc_start - 1` is the backslash and `i` the byte after
                    // the last one consumed, so the escape occupies
                    // `i - (esc_start - 1)` bytes and stands for the length
                    // of its character's encoding.
                    let occupied = (i - (esc_start - 1)).cast_signed();
                    let stands_for = Codepoint::new(code).utf8_len().cast_signed();
                    size = size.wrapping_sub((occupied - stands_for).cast_unsigned());
                    i -= 1;
                }
                // Octal: always one byte out, at least two in.
                b'0'..=b'7' => {
                    size = size.wrapping_sub(1);
                    i += 1;
                    if (b'0'..=b'7').contains(&body[i]) {
                        size = size.wrapping_sub(1);
                        i += 1;
                        if i < body.len() && (b'0'..=b'7').contains(&body[i]) {
                            size = size.wrapping_sub(1);
                            i += 1;
                        }
                    }
                }
                _ => size = size.wrapping_sub(1),
            }
        }
        i += 1;
    }
    size
}

/// The bytes a double-quoted literal stands for, plus the shift log.
///
/// `tail` is the line from the byte after the opening quote onwards, of which
/// the first `body_len` bytes are the literal's body; the two escapes that
/// copy a character through measure it against the whole line, as upstream
/// does.
fn decode_double(tail: &[u8], body_len: usize, col: usize, colors: bool) -> Decoded {
    let body = &tail[..body_len];
    let mut out = Vec::with_capacity(body_len);
    let mut shifts = Vec::new();
    let mut bad_keys = Vec::new();
    let mut i = 0;
    while i < body.len() {
        let Some(offset) = body[i..].iter().position(|&byte| byte == b'\\') else {
            out.extend_from_slice(&body[i..]);
            break;
        };
        let escape = i + offset;
        out.extend_from_slice(&body[i..escape]);
        i = escape + 1;
        if i == body.len() {
            out.push(b'\\');
            break;
        }
        let mut unknown = false;
        match body[i] {
            b'b' => {
                out.push(0x08);
                i += 1;
            }
            b'e' => {
                out.push(0x1b);
                i += 1;
            }
            b'f' => {
                out.push(0x0c);
                i += 1;
            }
            b'n' => {
                out.push(b'\n');
                i += 1;
            }
            b'r' => {
                out.push(b'\r');
                i += 1;
            }
            b't' => {
                out.push(b'\t');
                i += 1;
            }
            b'"' => {
                out.push(b'"');
                i += 1;
            }
            b'\\' => {
                out.push(b'\\');
                i += 1;
            }
            b'x' | b'X' | b'u' | b'U' => {
                if i + 1 < body.len() && body[i + 1].is_ascii_hexdigit() {
                    let is_hex = body[i] == b'x' || body[i] == b'X';
                    let mut digits: usize = match body[i] {
                        b'x' | b'X' => 2,
                        b'u' => 4,
                        _ => 8,
                    };
                    let mut code: i32 = 0;
                    while i + 1 < body.len() && digits != 0 && body[i + 1].is_ascii_hexdigit() {
                        digits -= 1;
                        i += 1;
                        code = (code << 4) + hex2nr(body[i]);
                    }
                    i += 1;
                    if is_hex {
                        out.push(u8::try_from(code).expect("two hex digits"));
                    } else {
                        append_char(&mut out, Codepoint::new(code));
                    }
                } else {
                    unknown = true;
                    out.push(body[i]);
                    i += 1;
                }
            }
            // Octal: `\1`, `\12`, `\123`. The accumulator is a byte, so a
            // fourth digit's worth of value simply falls off the top.
            b'0'..=b'7' => {
                let mut byte = body[i] - b'0';
                i += 1;
                if i < body.len() && (b'0'..=b'7').contains(&body[i]) {
                    byte = (byte << 3) + (body[i] - b'0');
                    i += 1;
                    if i < body.len() && (b'0'..=b'7').contains(&body[i]) {
                        byte = (byte << 3) + (body[i] - b'0');
                        i += 1;
                    }
                }
                out.push(byte);
            }
            // A special key, e.g. `\<C-W>`.
            b'<' => {
                let mut flags = KeyFlags::KEYCODE | KeyFlags::IN_STRING;
                if body.get(i + 1) != Some(&b'*') {
                    flags |= KeyFlags::SIMPLIFY;
                }
                let key =
                    translate_key(&body[i..], flags, KsBytes::Verbatim).unwrap_or_else(|_| {
                        // `<Char->` with no usable number: no key, like any
                        // other name this does not know. Vim also complains.
                        bad_keys.push(col + 1 + escape);
                        None
                    });
                match key {
                    Some((key, consumed)) => {
                        out.extend_from_slice(key.as_bytes());
                        i += consumed;
                    }
                    None => {
                        unknown = true;
                        i += copy_one_char(&mut out, &tail[i..]);
                    }
                }
            }
            _ => {
                unknown = true;
                i += copy_one_char(&mut out, &tail[i..]);
            }
        }
        if colors {
            shifts.push(StringShift {
                start: col + 1 + escape,
                orig_len: i - escape,
                escape_not_known: unknown,
            });
        }
    }
    Decoded {
        value: out,
        shifts,
        bad_keys,
    }
}

/// A string literal as the parser takes it: its value, `None` where
/// upstream allocated no buffer at all, and where its bad key escapes are.
#[derive(Debug)]
pub(crate) struct Literal {
    pub(crate) value: Option<Vec<u8>>,
    pub(crate) bad_keys: Vec<Position>,
}

/// Decode the literal `token` covers, and record how every byte of it is
/// highlighted.
///
/// `token` must be a string token `input` produced.
pub(crate) fn parse_quoted_string(
    input: &mut Input<'_>,
    token: Token,
    is_invalid: bool,
) -> Literal {
    let (is_double, closed) = match token.kind {
        TokenKind::DoubleQuotedString { closed } => (true, closed),
        TokenKind::SingleQuotedString { closed } => (false, closed),
        _ => unreachable!("only a string token is decoded"),
    };
    let closed = usize::from(closed);
    let line = input
        .line(token.start.line)
        .expect("a token comes from a line of the input");
    let colors = input.highlight_count().is_some();
    let mut highlight = |start: Position, len: usize, part: Part| {
        input.highlight(start, len, group(part, is_double), is_invalid);
    };

    // Everything between the quotes: the token less its opening quote and,
    // when the lexer found one, its closing quote.
    let body_len = token.len - closed - 1;
    let tail = &line[token.start.col + 1..];

    highlight(token.start, 1, Part::Quote);

    // `capacity` is what upstream allocates and zero means it allocates
    // nothing: for a single-quoted literal that is exactly the decoded
    // length, for a double-quoted one the reserve measured up front, which
    // the decision to skip the decode entirely also rests on.
    let (decoded, capacity) = if is_double {
        let reserved = reserve_for_double(&tail[..body_len]);
        if reserved == 0 {
            (Decoded::default(), 0)
        } else {
            (
                decode_double(tail, body_len, token.start.col, colors),
                reserved,
            )
        }
    } else {
        let decoded = decode_single(&tail[..body_len], token.start.col, colors);
        let capacity = decoded.value.len();
        (decoded, capacity)
    };

    if colors {
        let mut next_col = token.start.col + 1;
        for shift in &decoded.shifts {
            if shift.start > next_col {
                highlight(
                    token.start.at_col(next_col),
                    shift.start - next_col,
                    Part::Body,
                );
            }
            highlight(
                token.start.at_col(shift.start),
                shift.orig_len,
                if shift.escape_not_known {
                    Part::UnknownEscape
                } else {
                    Part::Escape
                },
            );
            next_col = shift.start + shift.orig_len;
        }
        if next_col - token.start.col < token.len - closed {
            highlight(
                token.start.at_col(next_col),
                token.start.col + token.len - closed - next_col,
                Part::Body,
            );
        }
    }

    if closed != 0 {
        highlight(token.start.shifted(token.len - 1), 1, Part::Quote);
    }
    Literal {
        value: (capacity != 0).then_some(decoded.value),
        bad_keys: decoded
            .bad_keys
            .into_iter()
            .map(|col| token.start.at_col(col))
            .collect(),
    }
}
