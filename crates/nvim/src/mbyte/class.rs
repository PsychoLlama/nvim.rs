//! Character classes, and what is printable.
//!
//! A character's *class* is what `w`, `b`, `iw` and friends compare when they
//! decide where a word ends: two adjacent characters belong to the same word
//! exactly when they answer the same class. Three classes have a fixed
//! meaning — blank, punctuation, word — and a fourth, emoji, exists so a run
//! of emoji is one word. Every other answer is the first codepoint of a
//! *script block*, which gives each script its own class without needing a
//! number per script: Hiragana answers `0x3040`, Katakana `0x30a0`, and all
//! the CJK ideograph blocks answer `0x4e00` so they run together.
//!
//! Latin-1 never reaches the table. It is the range `'iskeyword'` lets a user
//! reconfigure, so it is decided by the buffer's own character table instead.
//!
//! Printability is a separate question, asked by `strtrans()` and by the JSON
//! encoder: whether a codepoint has a glyph at all, or is a formatting
//! control, a surrogate half, or a non-character.

#![forbid(unsafe_code)]

use super::*;
use crate::winlayer::Buf;
use core::ffi::c_int;

pub(crate) use unicode::{CLASS_PUNCT, CLASS_WORD, WordSet};

/// Does `c` have a visible glyph? See [`unicode::is_printable`].
pub fn utf_printable(c: Codepoint) -> bool {
    unicode::is_printable(c)
}

/// The character class of `c`, deciding Latin-1 with `chartab`, a buffer's
/// four-word `'iskeyword'` bitmap (`b_chartab`).
///
/// See [`WordSet::class`] for what the answer means.
pub fn utf_class_tab(c: Codepoint, chartab: &[uint64_t; 4]) -> c_int {
    WordSet(*chartab).class(c)
}

/// [`utf_class_tab`] against the current buffer's `'iskeyword'`.
pub fn utf_class(c: Codepoint) -> c_int {
    utf_class_tab(c, &Buf::current().b_chartab())
}

/// The character class of a character whose first byte is `first`, judged
/// against `chartab`; `decode` answers its codepoint, and is only asked when
/// `first` leads a multibyte sequence.
#[inline]
pub(crate) fn class_of(
    first: u8,
    decode: impl FnOnce() -> Codepoint,
    chartab: &[uint64_t; 4],
) -> c_int {
    WordSet(*chartab).class_of(first, decode)
}

/// The class of the first character of `bytes`, judged against `buffer`'s
/// `'iskeyword'`. An empty slice is `CLASS_BLANK`, which is what the pointer
/// form answers at a NUL.
#[inline]
pub fn class_in(bytes: &[u8], buffer: Buf) -> c_int {
    WordSet(buffer.b_chartab()).class_at(bytes)
}

/// `charclass({string})` — the class of the string's first character.
pub fn f_charclass(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    if tv_check_for_string_arg(args, 0).is_err() {
        return;
    }
    let Some(text) = args[0].string_ref() else {
        return;
    };
    result.write_number(VarNumber::from(class_in(text.to_bytes(), Buf::current())));
}
