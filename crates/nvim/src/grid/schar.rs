#![forbid(unsafe_code)]

//! The editor's glyphs: the one [`Glyphs`] table every screen cell shares.
//!
//! What a cell holds is the [`cells`] crate's [`Glyph`](cells::Glyph), which
//! the editor calls a `ScreenChar`. One of up to four bytes holds its text;
//! a longer one is a place in the table here, so the readers of it look at
//! the glyph first and go to the table only when they must.

use super::*;
use crate::mbyte::Codepoint;
use crate::mbyte::{c_cells_at, char_at};
use cells::Glyphs;
use core::ffi::CStr;

/// Largest glyph in bytes, including the terminating NUL.
pub const MAX_SCHAR_SIZE: usize = cells::MAX_GLYPH_SIZE;

/// Room for any glyph and its NUL: [`MAX_SCHAR_SIZE`] plus one.
///
/// [`schar_from_buf`] refuses a glyph of `MAX_SCHAR_SIZE` bytes in a debug
/// build only, as upstream's `assert()` does, so a release build can intern
/// one -- and then its NUL needs the byte past `MAX_SCHAR_SIZE`. Upstream's
/// scratch buffers are `MAX_SCHAR_SIZE` long and would be overrun by one.
pub(crate) const SCHAR_BUF_SIZE: usize = MAX_SCHAR_SIZE + 1;

/// A scratch buffer a glyph is copied out into.
pub(crate) type SCharBuf = [u8; SCHAR_BUF_SIZE];

/// The glyphs that do not fit in a cell.
///
/// Interning can grow the table, so it is reached a call at a time and a
/// text read out of it is copied or measured inside the borrow.
static GLYPHS: GlobalCell<Glyphs> = GlobalCell::new(Glyphs::new());

/// The glyph for the whole of `str`.
pub fn schar_from_str(str: &CStr) -> ScreenChar {
    schar_from_buf(str.to_bytes())
}

/// The glyph for `buf`; see [`Glyphs::intern`] for what it may hold.
///
/// The short form is inline and the table lookup is not: `win_line` reaches
/// this once per cell, and whether the inliner kept it whole there used to
/// swing with edits nowhere near the screen code (scrbench +1.2 %).
#[inline]
pub fn schar_from_buf(buf: &[u8]) -> ScreenChar {
    match ScreenChar::inline(buf) {
        Some(glyph) => glyph,
        None => schar_from_cache(buf),
    }
}

/// [`schar_from_buf`]'s long form: intern the glyph in the table.
#[inline(never)]
fn schar_from_cache(buf: &[u8]) -> ScreenChar {
    GLYPHS.with_mut(|glyphs| glyphs.intern(buf))
}

/// Empty the table when it is close to running out of places.
///
/// Normally only called from `update_screen`. A true answer means every
/// screen buffer now holds stale glyphs and the caller must `UPD_CLEAR`.
pub fn schar_cache_clear_if_full() -> bool {
    let full = GLYPHS.with(Glyphs::is_nearly_full);
    if full {
        schar_cache_clear();
    }
    full
}

/// Empty the table.
///
/// Every interned `ScreenChar` still held becomes stale: it reads as whatever
/// is at its place now, or as the empty glyph past the end.
pub fn schar_cache_clear() {
    decor_check_invalid_glyphs();
    GLYPHS.with_mut(Glyphs::clear);

    // The char options kept their original strings, so their parsed
    // ScreenChar values can be regenerated against the clean table. Cell
    // widths have not changed, so this cannot fail.
    if check_chars_options().is_err() {
        std::process::abort();
    }
}

/// Copy `sc` into `buf` and terminate it, answering the byte length.
pub(crate) fn schar_copy(buf: &mut SCharBuf, sc: ScreenChar) -> size_t {
    let mut rest: &mut [u8] = buf;
    let len = schar_get_adv(&mut rest, sc);
    rest[0] = b'\0';
    len
}

/// The bytes of `sc`, without a terminator: [`schar_copy`] into `buf`,
/// answered as the part of it they fill.
pub(crate) fn schar_text(sc: ScreenChar, buf: &mut SCharBuf) -> &[u8] {
    let len = schar_copy(buf, sc);
    &buf[..len]
}

/// [`schar_text`] into an owned buffer, for a caller that keeps the text.
pub(crate) fn schar_bytes(sc: ScreenChar) -> Vec<u8> {
    schar_text(sc, &mut [0; SCHAR_BUF_SIZE]).to_vec()
}

/// Copy `sc` to the front of `buf_out` and advance it past the bytes,
/// writing no terminator -- for building a string out of several glyphs.
/// Answers the byte length.
///
/// # Panics
/// When `buf_out` has less room than the glyph needs. Upstream writes up to
/// [`MAX_SCHAR_SIZE`] bytes wherever it is pointed.
#[inline(always)]
pub fn schar_get_adv(buf_out: &mut &mut [u8], sc: ScreenChar) -> size_t {
    let Some(text) = sc.inline_text() else {
        return schar_get_adv_cached(buf_out, sc);
    };
    // At most four bytes, copied one by one: a variable-length
    // `copy_from_slice` is a `memcpy` call per cell.
    let out = core::mem::take(buf_out);
    for (dst, &byte) in out[..text.len()].iter_mut().zip(text) {
        *dst = byte;
    }
    *buf_out = &mut out[text.len()..];
    text.len()
}

/// [`schar_get_adv`] into `buf` at `at`, for a buffer whose bytes past the
/// glyph are scratch: an inline glyph is stored as its four bytes at once --
/// the ones past its end are the glyph's NUL padding, which the caller
/// overwrites or never reads -- so a cell costs no copy. Answers the glyph's
/// byte length.
#[inline(always)]
pub(crate) fn schar_put_scratch(buf: &mut [u8], at: usize, sc: ScreenChar) -> size_t {
    if let (Some(text), Some(bytes)) = (sc.inline_text(), sc.inline_bytes())
        && let Some(dst) = buf.get_mut(at..at + 4)
    {
        dst.copy_from_slice(&bytes);
        return text.len();
    }
    schar_get_adv(&mut &mut buf[at..], sc)
}

/// [`schar_get_adv`] of a glyph in the table.
#[inline(never)]
fn schar_get_adv_cached(buf_out: &mut &mut [u8], sc: ScreenChar) -> size_t {
    let out = core::mem::take(buf_out);
    let len = with_text(sc, |text| {
        out[..text.len()].copy_from_slice(text);
        text.len()
    });
    *buf_out = &mut out[len..];
    len
}

/// `f` over the text of `sc`, which is in the table.
#[inline]
fn with_text<R>(sc: ScreenChar, f: impl FnOnce(&[u8]) -> R) -> R {
    GLYPHS.with(|glyphs| f(glyphs.text(&sc)))
}

// The readers of an interned glyph are out of line, private and not generic:
// a `pub` or `#[inline]` body that names `GLYPHS` (through `with_text`) can
// be shipped to another crate, which exports the cell and sends every access
// through the GOT (`just state-exports`).

/// Byte length of the interned `sc`.
#[inline(never)]
fn cached_len(sc: ScreenChar) -> size_t {
    with_text(sc, <[u8]>::len)
}

/// Screen cells of the interned `sc`.
#[inline(never)]
fn cached_cells(sc: ScreenChar) -> c_int {
    with_text(sc, c_cells_at)
}

/// First byte of the interned `sc`.
#[inline(never)]
fn cached_first_byte(sc: ScreenChar) -> u8 {
    with_text(sc, |text| text.first().copied().unwrap_or(0))
}

/// First codepoint of the interned `sc`.
#[inline(never)]
fn cached_first_codepoint(sc: ScreenChar) -> Codepoint {
    with_text(sc, char_at)
}

/// Byte length of `sc`.
pub fn schar_len(sc: ScreenChar) -> size_t {
    sc.inline_text().map_or_else(|| cached_len(sc), <[u8]>::len)
}

/// Screen cells `sc` occupies.
#[inline]
pub fn schar_cells(sc: ScreenChar) -> c_int {
    // Hot path: an ASCII character is one cell.
    if sc.as_ascii().is_some() {
        return 1;
    }
    match sc.inline_text() {
        Some(text) => c_cells_at(text),
        None => cached_cells(sc),
    }
}

/// First raw UTF-8 byte of `sc`, NUL for the empty glyph.
pub(crate) fn schar_get_first_byte(sc: ScreenChar) -> u8 {
    match sc.inline_bytes() {
        Some([first, ..]) => first,
        None => cached_first_byte(sc),
    }
}

/// The first codepoint of `sc`, NUL for the empty glyph.
#[inline]
pub fn schar_get_first_codepoint(sc: ScreenChar) -> c_int {
    // Hot path: an inline ASCII glyph is its own codepoint.
    if let Some(c) = sc.as_ascii() {
        return c_int::from(c);
    }
    match sc.inline_text() {
        Some(text) => char_at(text).get(),
        None => cached_first_codepoint(sc).get(),
    }
}

/// Replace each Arabic character in `buf` with its contextual form, which
/// depends on the characters either side of it.
pub fn line_do_arabic_shape(buf: &mut [ScreenChar]) {
    GLYPHS.with_mut(|glyphs| glyphs.shape_arabic(buf));
}
