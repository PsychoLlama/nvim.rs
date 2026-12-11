//! Character classification and display translation.
//!
//! These tables decide everything here; what is printable below U+0100,
//! and how wide an ASCII byte is drawn, are fixed:
//!
//! - the 'isident' and 'isfname' sets, 256 bits each.
//! - each buffer's `b_chartab`, a 256-bit set built from 'iskeyword'.
//! - `UTF8LEN_TAB` and the `utf_*` classifiers in `mbyte.rs`, for anything
//!   past U+00FF.
//!
//! Nearly every function here runs per character on a parsing or drawing
//! path, which is why every one-line helper is `#[inline(always)]`: the test
//! suites run unoptimised builds in which nothing else is inlined. The text
//! they read is a `&[u8]`.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::ascii::{NL, TAB, ascii_isdigit, ascii_isxdigit};
use crate::cstr;
use crate::mbyte::CaseMap;
use crate::mbyte::Codepoint;
use crate::winlayer::Buf;
use core::ffi::c_int;

use crate::global_cell::GlobalCell;
use crate::mbyte::{UTF8LEN_TAB, char_at, utf_printable};
use crate::option::vars::{BREAKAT_FLAGS, DY_FLAGS, p_isf, p_isi};
use crate::options::OPT_DY_FLAG_UHEX;
use crate::optionstr::OptStringRef;
use crate::os::libc::{uint8_t, uint64_t};
use crate::path::has_wildcard;
use crate::types::Failed;

pub mod display;
pub mod skip;
pub mod str2nr;
pub(crate) use str2nr::atoi;
// Vim's reader of number literals (`vim_str2nr`) lives with the expression
// lexer, its one user below the editor; these are its names here.
pub(crate) use ::vimlexpr::number::read as str2nr_in;
pub use ::vimlexpr::number::{
    Bases as Str2NrBases, Parsed as ParsedNumber, hex2nr, read_within as str2nr_scan,
};
pub mod transchar;

// The display half was split out for size; its callers are spread over three
// dozen modules and name it as `charset::*`.
pub(crate) use display::{
    CHAR_DISPLAY_LEN, CharDisplay, byte_width, mirror_ascii, trans_characters_in, transchar,
    transchar_buf, transchar_byte, transchar_byte_buf, transchar_key, transchar_nonprint_form,
    transstr_into, transstr_owned, vim_strsize_cstr, with_byte_cells,
};
pub use display::{byte2cells, char2cells};
pub use display::{ptr2cells_at, strnsize, strsize, transchar_hex_into};

mod digits;

/// The indent of the cursor's line, in bytes.
pub(crate) fn getwhitecols_curline() -> crate::types::ColNr {
    let win = crate::winlayer::Win::current();
    let mut lines = win.buffer().lines();
    crate::types::ColNr::from_index(skip::white(&lines.line(win.cursor().lnum())))
}

pub(crate) use digits::try_getdigits_at;
pub use digits::{getdigits_at, getdigits_int_at};

/// A set of the 256 byte values, one bit each: what 'iskeyword',
/// 'isfname' and 'isident' each parse into.
pub(crate) type Chartab = [uint64_t; 4];

/// 'isfname'.
static ISF_CHARTAB: GlobalCell<Chartab> = GlobalCell::new([0; 4]);
/// 'isident'.
static ISI_CHARTAB: GlobalCell<Chartab> = GlobalCell::new([0; 4]);

/// Whether `c` is in `chartab`.
#[inline(always)]
fn chartab_has(chartab: &Chartab, c: u8) -> bool {
    chartab[usize::from(c >> 6)] & (1u64 << (c & 0x3f)) != 0
}

/// Put `c` in `chartab`, or take it out.
#[inline(always)]
fn chartab_set(chartab: &mut Chartab, c: u8, on: bool) {
    let bit = 1u64 << (c & 0x3f);
    let word = &mut chartab[usize::from(c >> 6)];
    if on {
        *word |= bit;
    } else {
        *word &= !bit;
    }
}

/// The cell width an unprintable byte is displayed with: four for `<xx>`,
/// two for `^X`. Upstream keeps it as `dy_escape_width`, which 'display'
/// re-derives; the flag it is derived from is read here instead.
#[inline(always)]
fn unprintable_width() -> uint8_t {
    if DY_FLAGS.get() & OPT_DY_FLAG_UHEX != 0 {
        4
    } else {
        2
    }
}

/// The display width of an ASCII byte: printable ones take a cell, the rest
/// are shown escaped.
#[inline(always)]
fn ascii_cells(b: u8, escape_width: uint8_t) -> uint8_t {
    if (b' '..=b'~').contains(&b) {
        1
    } else {
        escape_width
    }
}

/// Rebuild `buffer`'s keyword set from its 'iskeyword' (and 'lisp', which
/// adds `-`). A value that does not parse leaves the set as it was.
pub(crate) fn buf_init_isk_chartab(buffer: Buf) -> Result<(), Failed> {
    let mut chartab: Chartab = [0; 4];
    if buffer.b_p_lisp() != 0 {
        // In Lisp, `-` belongs to a word even when 'iskeyword' omits it.
        chartab_set(&mut chartab, b'-', true);
    }
    let keywords = buffer.read().b_p_isk.bytes().to_vec();
    parse_isopt(&keywords, Some(&mut chartab))?;
    buffer.set_b_chartab(chartab);
    Ok(())
}

/// Rebuild the 'isfname' set. Bytes 0xa0 and up start in it, whatever the
/// option says. A value that does not parse leaves the set as it was.
pub(crate) fn init_isf_chartab() -> Result<(), Failed> {
    let mut chartab: Chartab = [0, 0, 0xFFFF_FFFF_0000_0000, u64::MAX];
    p_isf(|var| parse_isopt(var.to_bytes(), Some(&mut chartab)))?;
    ISF_CHARTAB.set(chartab);
    Ok(())
}

/// Rebuild the 'isident' set. A value that does not parse leaves the set
/// as it was.
pub(crate) fn init_isi_chartab() -> Result<(), Failed> {
    let mut chartab: Chartab = [0; 4];
    p_isi(|var| parse_isopt(var.to_bytes(), Some(&mut chartab)))?;
    ISI_CHARTAB.set(chartab);
    Ok(())
}

/// Rebuild all three sets: the current buffer's keywords, 'isfname' and
/// 'isident'. Errors are ignored, as upstream ignores them.
pub(crate) fn init_chartabs() {
    let _ = buf_init_isk_chartab(Buf::current());
    let _ = init_isf_chartab();
    let _ = init_isi_chartab();
}

/// Whether `var` is a well-formed 'isident'-style option value.
pub fn check_isopt(var: &[u8]) -> Result<(), Failed> {
    parse_isopt(var, None)
}

/// One entry of such an option: a character or a range of them, added to
/// the table or — with a leading `^` — removed from it.
#[derive(Debug)]
struct IsoptEntry {
    tilde: bool,
    /// A lone `@` stands for "every alphabetic character in the locale",
    /// which is the whole 1-255 range filtered by the `mb_is*` predicates.
    alpha_only: bool,
    first: u8,
    last: u8,
}

/// The character an entry begins with: either a decimal number naming a
/// code point, or one (possibly multibyte) character. `at` is left after
/// it.
fn isopt_char(var: &[u8], at: &mut usize) -> c_int {
    let rest = &var[*at..];
    if ascii_isdigit(cstr::byte_at(rest, 0)) {
        let (c, used) = skip::decimal_int(rest);
        *at += used;
        c
    } else {
        *at += crate::mbyte::cluster_len(rest);
        char_at(rest).get()
    }
}

/// Read the entry at `at`, leaving `at` on the next one. `None` means the
/// option value is malformed.
fn next_isopt_entry(var: &[u8], at: &mut usize) -> Option<IsoptEntry> {
    let byte = |i: usize| cstr::byte_at(var, i);
    // A leading `^` removes the range instead of adding it.
    let tilde = byte(*at) == b'^' && byte(*at + 1) != 0;
    if tilde {
        *at += 1;
    }

    let first = isopt_char(var, at);
    let mut last: c_int = -1;
    if byte(*at) == b'-' && byte(*at + 1) != 0 {
        *at += 1;
        last = isopt_char(var, at);
    }

    // Both ends are bytes, the first not NUL; `last` is -1 for no range.
    let Ok(first @ 1..) = u8::try_from(first) else {
        return None;
    };
    let last = if last == -1 {
        None
    } else {
        match u8::try_from(last) {
            Ok(last) if last >= first => Some(last),
            _ => return None,
        }
    };
    let separator = byte(*at);
    if separator != 0 && separator != b',' {
        return None;
    }
    // Past the comma and any spaces after it: `skip_to_option_part`.
    if separator == b',' {
        *at += 1;
    }
    while byte(*at) == b' ' {
        *at += 1;
    }
    // A trailing comma with nothing after it is malformed.
    if separator == b',' && byte(*at) == 0 {
        return None;
    }

    let (alpha_only, first, last) = match last {
        None if first == b'@' => (true, 1, u8::MAX),
        None => (false, first, first),
        Some(last) => (false, first, last),
    };
    Some(IsoptEntry {
        tilde,
        alpha_only,
        first,
        last,
    })
}

/// Apply one entry to `chartab`.
fn apply_isopt_entry(chartab: &mut Chartab, entry: &IsoptEntry) {
    for byte in entry.first..=entry.last {
        // The `mb_` predicates rather than `isalpha`, which misreads the
        // Latin-1 upper half under the C locale.
        let c = Codepoint::from(byte);
        if entry.alpha_only && !c.is_lower() && !c.is_upper() {
            continue;
        }
        chartab_set(chartab, byte, !entry.tilde);
    }
}

/// Walk one 'isident'/'isfname'/'iskeyword' value, applying each
/// comma-separated range to `chartab` -- which is not cleared first. With
/// no table only the syntax is validated; with one, a malformed value may
/// leave it partly written. A NUL in `var` ends it.
pub(crate) fn parse_isopt(var: &[u8], mut chartab: Option<&mut Chartab>) -> Result<(), Failed> {
    let mut at = 0;
    while cstr::byte_at(var, at) != 0 {
        let Some(entry) = next_isopt_entry(var, &mut at) else {
            return Err(Failed);
        };
        if let Some(chartab) = chartab.as_deref_mut() {
            apply_isopt_entry(chartab, &entry);
        }
    }
    Ok(())
}

/// Whether `c` may appear in an identifier ('isident').
pub fn vim_is_ident_char(c: Codepoint) -> bool {
    u8::try_from(c).is_ok_and(|byte| byte > 0 && chartab_has(&ISI_CHARTAB.get(), byte))
}

/// Whether `c` belongs to a word in the current buffer ('iskeyword').
pub fn vim_iswordc(c: Codepoint) -> bool {
    vim_iswordc_buf(c, Buf::current())
}

/// Whether `c` belongs to a word according to the 256-bit set `chartab`.
/// Characters past U+00FF are decided by their Unicode class instead.
#[inline]
pub fn vim_iswordc_tab(c: Codepoint, chartab: &[uint64_t; 4]) -> bool {
    unicode::WordSet(*chartab).contains(c)
}

/// Whether `c` belongs to a word in `buffer`.
pub fn vim_iswordc_buf(c: Codepoint, buffer: Buf) -> bool {
    vim_iswordc_tab(c, &buffer.b_chartab())
}

/// Whether the character at the start of `bytes` belongs to a word in
/// `buffer`. A byte that leads no multibyte sequence is judged as itself.
#[inline]
pub fn is_word_at(bytes: &[u8], buffer: Buf) -> bool {
    let lead = cstr::byte_at(bytes, 0);
    let c = if UTF8LEN_TAB[usize::from(lead)] > 1 {
        char_at(bytes)
    } else {
        Codepoint::from(lead)
    };
    vim_iswordc_buf(c, buffer)
}

/// Whether `c` may appear in a file name ('isfname'). Everything past
/// U+00FF is allowed.
pub fn vim_isfilec(c: Codepoint) -> bool {
    match u8::try_from(c) {
        Ok(byte) => byte > 0 && chartab_has(&ISF_CHARTAB.get(), byte),
        Err(_) => c.get() >= 0x100,
    }
}

/// Like [`vim_isfilec`], but also accepts the separators that may appear in
/// a file name given on a command line.
pub fn vim_is_fname_char(c: Codepoint) -> bool {
    vim_isfilec(c) || matches!(u8::try_from(c), Ok(b',' | b' ' | b'@' | b':'))
}

/// Like [`vim_isfilec`], but also accepts the wildcards a file name pattern
/// may contain.
pub fn vim_isfilec_or_wc(c: Codepoint) -> bool {
    // Upstream's `(char)c`: the wildcard test sees the low byte.
    let low = c.get().to_le_bytes()[0];
    vim_isfilec(c) || c.get() == c_int::from(b']') || has_wildcard(&[low][..usize::from(low != 0)])
}

/// Whether `c` displays as itself. Below U+0100 that is fixed: the C0 and
/// C1 controls and DEL are not, everything else is.
pub fn vim_isprintc(c: Codepoint) -> bool {
    match u8::try_from(c) {
        Ok(byte) => byte > 0 && byte & 0x60 != 0 && byte != 0x7f,
        Err(_) => c.get() >= 0x100 && utf_printable(c),
    }
}
/// Read a Float out of `text`, answering it and how many bytes it consumed.
/// The three named values are recognised ahead of `strtod`, which does not
/// know them in every locale. The float ends where the slice does.
pub(crate) fn string2float_in(text: &[u8]) -> (crate::types::Float, usize) {
    for (name, value) in [
        (&b"inf"[..], f64::INFINITY),
        (b"-inf", f64::NEG_INFINITY),
        (b"nan", f64::NAN),
    ] {
        if text
            .get(..name.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(name))
        {
            return (value, name.len());
        }
    }
    crate::os::cshim::strtod_prefix(text)
}

/// The byte the two hexadecimal digits `text` starts with spell, or -1. The
/// end of the slice reads as a NUL, which is not a digit.
pub fn hexhex_at(text: &[u8]) -> c_int {
    let (high, low) = (cstr::byte_at(text, 0), cstr::byte_at(text, 1));
    if !ascii_isxdigit(high) || !ascii_isxdigit(low) {
        return -1;
    }
    (hex2nr(high) << 4) + hex2nr(low)
}

/// Whether the backslash `text` starts with escapes the byte after it, i.e.
/// whether [`backslash_halved`] would remove it.
pub fn escapes_next(text: &[u8]) -> bool {
    text.first() == Some(&b'\\') && text.get(1).is_some_and(|&next| next != 0)
}

/// Whether `text` holds nothing but white space, up to a line end or a NUL.
pub(crate) fn is_blank_line(text: &[u8]) -> bool {
    matches!(cstr::byte_at(text, skip::white(text)), 0 | b'\r' | b'\n')
}

/// `text` with each backslash that escapes the byte after it removed, up to
/// the first NUL.
pub fn backslash_halved(text: &[u8]) -> Vec<u8> {
    let text = &text[..text.iter().position(|&b| b == 0).unwrap_or(text.len())];
    // Room for a terminator too, for a caller that hands the result to C.
    let mut out = Vec::with_capacity(text.len() + 1);
    // Copied a run at a time: most names hold no backslash at all.
    let mut rest = text;
    while let Some(n) = rest.iter().position(|&b| b == b'\\') {
        out.extend_from_slice(&rest[..n]);
        // A backslash escapes the byte after it, when there is one: no NUL
        // is left in `text` for it to stand before.
        match rest.get(n + 1) {
            Some(&escaped) => {
                out.push(escaped);
                rest = &rest[n + 2..];
            }
            None => {
                out.push(b'\\');
                rest = &[];
            }
        }
    }
    out.extend_from_slice(rest);
    out
}

/// Whether a line may be broken before `c`, per the 'breakat' option.
pub fn vim_isbreak(c: Codepoint) -> bool {
    // Upstream indexes with `(uint8_t)c`: a wider character reads the slot
    // of its low byte.
    BREAKAT_FLAGS.get().has(c.get().to_le_bytes()[0])
}

/// Fill the 'isident' and 'isfname' sets with what a freshly started
/// editor has, for in-crate tests.
///
/// [`init_isi_chartab`] and [`init_isf_chartab`] are the real thing and
/// need the option strings, which the library test harness does not have.
/// This writes the same answers for the defaults: 'isident''s
/// `@,48-57,_,192-255` (`@` being ASCII's letters here), and 'isfname''s
/// preset upper half alone.
///
/// It runs once per test binary and synchronises every caller with the write,
/// so a test that calls it before reading the table is not racing the others.
#[cfg(test)]
pub(crate) fn init_chartab_for_tests() {
    static ONCE: ::std::sync::Once = ::std::sync::Once::new();
    ONCE.call_once(|| {
        let mut isi: Chartab = [0; 4];
        for c in 1..=255u8 {
            if c.is_ascii_alphanumeric() || c == b'_' || c >= 192 {
                chartab_set(&mut isi, c, true);
            }
        }
        ISI_CHARTAB.set(isi);
        ISF_CHARTAB.set([0, 0, 0xFFFF_FFFF_0000_0000, u64::MAX]);
    });
}
