//! The UTF-8 codec: bytes to a codepoint and back.
//!
//! This port decodes the *original* UTF-8, up to six bytes, not the four-byte
//! form Unicode settled on in 2003. That is upstream's choice and it shows up
//! everywhere in here: the length tables, `utf_char2len` and `encode_char`
//! all know about five- and six-byte sequences, and a codepoint above
//! `U+10FFFF` round-trips rather than being rejected.
//!
//! Two decoders, deliberately different.
//!
//! - [`char_at`] (upstream's `utf_ptr2char`) is forgiving: given a byte that is not
//!   the start of a valid sequence, or a sequence with a bad continuation
//!   byte, it answers the *first byte's own value*. Nothing is ever an error,
//!   so a caller walking a buffer of arbitrary bytes always gets something.
//! - [`strict_char_at`] (upstream's `utf_ptr2char_info_impl`) is strict: it answers a
//!   **negative** number for a sequence it will not accept, which is how the
//!   header's inlined `utf_ptr2char_info` decides to report a length of one.
//!   It never handles ASCII — its caller must have ruled that out — and its
//!   arithmetic is branch-light on purpose, because it is the decode on the
//!   drawing path.
//!
//! The `utfc_*` spellings count the composing characters that follow a base
//! character as part of it; the plain ones stop at the base.
//!
//! # Two kinds of text
//!
//! Every reader is written once, in [`unicode::text`] and (for the widths)
//! [`cells`](::cells), over a [`Text`]. The
//! slice forms (`char_at`, `cluster_len`, `cells_at`, ...) read a `&[u8]`
//! whose end is the end of the text and in which a NUL is an ordinary byte.
//! The `c_*` forms read the bytes of a C string: the slice's end *or* its
//! first NUL ends the text, which is exactly what upstream's pointer
//! spellings (`utfc_ptr2len`, `utf_head_off`, `mb_string2cells`, ...) read,
//! and they are those spellings' replacements; `tests/unit/mbyte_oracle.rs`
//! holds them to the digests recorded from the pointer forms.
//!
//! The pointer spellings `tests/unit` still reads through (`utf_ptr2char`,
//! `utf_ptr2len`, `utf_ptr2char_info_impl`) live in `harness.rs`, as fronts
//! over [`char_at`], [`char_len`] and [`sequence_value`], so nothing in this
//! family reads through a pointer.

#![forbid(unsafe_code)]

use super::*;
use core::ffi::{CStr, c_int};

/// Sequence length per lead byte, answering **1** for a byte that introduces
/// nothing — so a walk over invalid text always makes progress.
pub static UTF8LEN_TAB: [u8; 256] = lead_byte_lengths(1);

use crate::arabic::arabic_combine;
use crate::narrow::len_as_int;
use ::cells::{WidthRules, width_may_vary_in};
use unicode::text::{
    CBytes, Prefix, Text, char_at_in, char_info_in, cluster_len_in, head_off_in, joins_with,
    next_cluster_in,
};
pub use unicode::{
    GRAPHEME_STATE_INIT, UTF8LEN_TAB_ZERO, char_at, char_info_at, char_len, encode_char,
    is_combining_mark as utf_iscomposing_legacy, is_composing_first as utf_iscomposing_first,
    is_trail_byte as utf_is_trail_byte, lead_byte_lengths, promised_char_len, sequence_value,
    strict_char_at,
};

/// Do `c1` and `c2` belong to one cluster? Unicode's answer
/// (`unicode::joins`), with Arabic's extra rule on top: two letters that a
/// shaper would join are one character here even though Unicode breaks
/// between them. `None` is a walk with no state to carry -- the caller is
/// asking about two characters in isolation.
pub fn iscomposing(c1: Codepoint, c2: Codepoint, state: Option<&mut GraphemeState>) -> bool {
    joins_with(c1, c2, state, arabic_combine)
}

/// The characters of `s`, as `MB_PTR_ADV` steps over them: one item per base
/// character, with any composing characters folded into the step.
///
/// The [`CStr`] spelling of [`clusters`], for a caller that has the string
/// rather than its bytes.
pub fn chars(s: &CStr) -> Clusters<'_> {
    clusters(s.to_bytes())
}

/// The whole grapheme cluster at the start of `bytes`, the bytes of a C
/// string, packed into a `ScreenChar`, and its base codepoint: upstream's
/// `utfc_ptr2schar`. The slice's end or a NUL in it ends the text.
///
/// The cell is empty for a byte that is not a character (the caller displays
/// it) and for the end of the text.
pub fn c_cluster_schar(bytes: &[u8]) -> (ScreenChar, Codepoint) {
    let text = CBytes(bytes);
    let c = char_at_in(text, 0);
    let first_compose = utf_iscomposing_first(c);
    let maxlen = (MAX_SCHAR_SIZE - 1) - usize::from(first_compose);
    let len = cluster_len_in(Prefix::new(text, 0, maxlen), 0, arabic_combine);
    if len == 1 && text.byte(0) >= 0x80 {
        return (ScreenChar::EMPTY, c);
    }
    (pack_cluster(&bytes[..len], first_compose), c)
}

/// The grapheme cluster at the start of `bytes`, the bytes of a C string, as
/// upstream's `utf_ClusterInfo` measures it.
#[derive(Debug)]
pub(crate) struct ClusterCells {
    /// Its length in bytes: one for an invalid byte, 0 at the end.
    pub(crate) len: usize,
    /// The cells it occupies: an unprintable ASCII byte its `^X`/`<xx>`
    /// width, an invalid byte 4.
    pub(crate) cells: c_int,
    /// Its base codepoint, negative for an invalid byte.
    pub(crate) value: i32,
}

/// [`ClusterCells`] of the cluster at the start of `bytes`, the bytes of a C
/// string.
pub(crate) fn c_cluster_cells(bytes: &[u8]) -> ClusterCells {
    let value = c_char_info(bytes, 0).value;
    let (len, cells) = if value < 0 {
        (1, 4)
    } else if value < 0x80 {
        let cells = crate::charset::char2cells(Codepoint::new(value));
        (c_cluster_len(bytes), cells)
    } else {
        (c_cluster_len(bytes), c_cells_at(bytes))
    };
    ClusterCells { len, cells, value }
}

/// Pack a cluster into a `ScreenChar`, prefixing a space when it starts with
/// a composing character: a cell has to have something to compose *onto*,
/// which is why the callers keep a byte of their length budget for it.
fn pack_cluster(cluster: &[u8], first_compose: bool) -> ScreenChar {
    if !first_compose {
        return schar_from_buf(cluster);
    }
    let mut cbuf = [0u8; MAX_SCHAR_SIZE];
    cbuf[0] = b' ';
    cbuf[1..=cluster.len()].copy_from_slice(cluster);
    schar_from_buf(&cbuf[..cluster.len() + 1])
}

/// [`c_cluster_len`] and [`c_cluster_schar`] of the cluster at the start of
/// `bytes`, the bytes of a C string, in one walk: its length (0 at the end),
/// the cell it makes and its base codepoint.
///
/// The cell is the cluster cut to what a `ScreenChar` holds. A cluster that
/// ends a whole sequence's worth short of that limit is the one the capped
/// walk finds too -- nothing either walk reads lies past the limit -- so only
/// a longer one is walked a second time.
#[inline]
pub(crate) fn c_cluster_cell(bytes: &[u8]) -> (usize, ScreenChar, Codepoint) {
    let text = CBytes(bytes);
    let len = cluster_len_in(text, 0, arabic_combine);
    let c = char_at_in(text, 0);
    let first_compose = utf_iscomposing_first(c);
    let maxlen = (MAX_SCHAR_SIZE - 1) - usize::from(first_compose);
    let cell_len = if len + 6 <= maxlen {
        len
    } else {
        cluster_len_in(Prefix::new(text, 0, maxlen), 0, arabic_combine)
    };
    if cell_len == 1 && text.byte(0) >= 0x80 {
        return (len, ScreenChar::EMPTY, c);
    }
    // A cluster never runs past the end of the text it is read from, and
    // `maxlen` left room for the space.
    (len, pack_cluster(&bytes[..cell_len], first_compose), c)
}

/// How many cells the character at the start of `bytes`, the bytes of a C
/// string, occupies: upstream's `utf_ptr2cells`, read the way
/// [`c_cluster_schar`] reads.
pub fn c_cells_at(bytes: &[u8]) -> c_int {
    c_int::from(EditorWidths.cells_in(CBytes(bytes), 0))
}

/// [`c_cells_at`] of the character at byte `at`, without slicing: the
/// per-character walks in `plines` measure in place.
#[inline(always)]
pub(crate) fn c_cells_in(bytes: &[u8], at: usize) -> c_int {
    c_int::from(EditorWidths.cells_in(CBytes(bytes), at))
}

/// The codepoint at byte `at` of the bytes of a C string and the number of
/// bytes it occupies -- an invalid sequence reports a negative value with a
/// length of one: upstream's `utf_ptr2char_info`.
#[inline(always)]
pub fn c_char_info(bytes: &[u8], at: usize) -> CharInfo {
    char_info_in(CBytes(bytes), at)
}

/// Upstream's `utfc_next` over the bytes of a C string: where the character
/// after the cluster at byte `at`, whose base is `cur`, starts, and what it
/// is. At the end of the text that is the NUL past it.
#[inline(always)]
pub fn c_next_cluster(bytes: &[u8], at: usize, cur: CharInfo) -> (usize, CharInfo) {
    next_cluster_in(CBytes(bytes), at, cur, arabic_combine)
}

/// How many bytes the sequence introduced by byte `b` occupies.
pub fn utf_byte2len(b: u8) -> c_int {
    c_int::from(UTF8LEN_TAB[usize::from(b)])
}

/// How many bytes the grapheme cluster at the start of `bytes` occupies --
/// the base character plus every composing character following it -- or 0 if
/// `bytes` is empty.
///
/// The cluster twin of [`char_len`]. The bound the slice carries does the
/// work the pointer form's NUL did, so the answer is never larger than
/// `bytes.len()`; a composing character only partly inside the slice is left
/// out, because the rest of it may still arrive.
///
/// The difference the slice forms all carry applies here too: a NUL is an
/// ordinary byte, one character long, not the end of the string.
#[inline]
pub fn cluster_len(bytes: &[u8]) -> usize {
    cluster_len_in(bytes, 0, arabic_combine)
}

/// [`cluster_len`] of the bytes of a C string: the cluster length the
/// NUL-terminated string `bytes` came from answers -- 0 at a NUL or the end,
/// and a composing character the end interrupts is an invalid byte rather
/// than one still to arrive. For a slice form that stands in for a pointer
/// form byte for byte.
#[inline]
pub fn c_cluster_len(bytes: &[u8]) -> usize {
    cluster_len_in(CBytes(bytes), 0, arabic_combine)
}

/// The display width of the characters that start in the first `len` bytes
/// of `bytes`, the bytes of a C string, a character that starts inside the
/// bound counted whole: upstream's `vim_strnsize`.
#[inline]
pub fn c_display_width(bytes: &[u8], len: c_int) -> c_int {
    let len = usize::try_from(len).unwrap_or(0);
    len_as_int(EditorWidths.display_width_in(CBytes(bytes), len))
}

/// The grapheme clusters of `bytes`, as `(byte offset, codepoint)`.
///
/// The safe spelling of a `while (*p) { c = utf_ptr2char(p); MB_PTR_ADV(p); }`
/// loop, for a caller that has the text rather than a pointer into it. Every
/// byte of `bytes` is visited, an embedded NUL included; [`chars`] is the
/// same walk over a [`CStr`].
#[derive(Debug)]
pub struct Clusters<'a> {
    bytes: &'a [u8],
    /// Byte offset of the next cluster.
    at: usize,
}

/// The grapheme clusters of `bytes`; see [`Clusters`].
pub fn clusters(bytes: &[u8]) -> Clusters<'_> {
    Clusters { bytes, at: 0 }
}

impl Iterator for Clusters<'_> {
    /// The byte offset the cluster starts at, and its base codepoint.
    type Item = (usize, Codepoint);

    fn next(&mut self) -> Option<(usize, Codepoint)> {
        let rest = self.bytes.get(self.at..)?;
        if rest.is_empty() {
            return None;
        }
        let at = self.at;
        self.at = at + cluster_len(rest);
        Some((at, char_at(rest)))
    }
}

/// How many bytes `c` encodes to, as the `int` column arithmetic reads;
/// [`Codepoint::utf8_len`] is the length as a length.
pub fn utf_char2len(c: Codepoint) -> c_int {
    match c.utf8_len() {
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 4,
        5 => 5,
        _ => 6,
    }
}

/// How far back from byte `at` the grapheme cluster covering it starts.
///
/// Composing characters count as part of the character they follow, so this
/// is not just "step back over continuation bytes". `at` may be `text.len()`:
/// a walk that steps one past the last character is asking about the
/// terminator, which is ASCII and starts no cluster.
///
/// The walk stays inside `text` in both directions: a sequence the slice
/// cuts short is an illegal one, and its bytes are their own characters.
pub fn head_off(text: &[u8], at: usize) -> usize {
    head_off_in(text, at, arabic_combine)
}

/// [`head_off`] over the bytes of a C string, which end at their first NUL:
/// upstream's `utf_head_off`.
pub fn c_head_off(bytes: &[u8], at: usize) -> usize {
    head_off_in(CBytes(bytes), at, arabic_combine)
}

/// How many bytes forward from byte `at` of the bytes of a C string the next
/// character starts, when `at` is in the middle of one; 0 at a character
/// start. Upstream's `mb_off_next`.
pub fn c_off_next(bytes: &[u8], at: usize) -> usize {
    let text = CBytes(bytes);
    let back = head_off_in(text, at, arabic_combine);
    if back == 0 {
        return 0;
    }
    cluster_len_in(text, at - back, arabic_combine) - back
}

/// Where the character before byte `at` of the bytes of a C string starts,
/// or `at` itself at the start: upstream's `mb_prevptr`, as an offset.
pub fn c_prev_start(bytes: &[u8], at: usize) -> usize {
    if at == 0 {
        return 0;
    }
    at - 1 - head_off_in(CBytes(bytes), at - 1, arabic_combine)
}

/// Count the characters in `text[..len]`: how many codepoints, and how many
/// UTF-16 code units. The two differ by the surrogate pairs: a character
/// above the BMP is one codepoint but two UTF-16 code units, which is what the
/// LSP-facing callers need.
///
/// **Not a slice walk over `text[..len]`, deliberately.** A sequence `len`
/// cuts short still reports its full length, and is decoded out of the
/// bytes of `text` past `len` -- which is how a four-byte character
/// straddling the cut is still counted as a surrogate pair. Upstream's body
/// does the same.
pub fn utf_lengths(text: &[u8], len: usize) -> (usize, usize) {
    unicode::text::utf_lengths_in(text, len)
}

/// [`utf_lengths`] over the bytes of a C string, which end at their first
/// NUL: upstream's `mb_utflen`.
pub fn c_utf_lengths(bytes: &[u8], len: usize) -> (usize, usize) {
    unicode::text::utf_lengths_in(CBytes(bytes), len)
}

/// The byte offset just past the character at index `index` of `text[..len]`,
/// counted in codepoints or in UTF-16 code units, or `None` if there are
/// fewer. Counted the way [`utf_lengths`] counts.
pub fn utf_index_to_byte(
    text: &[u8],
    len: usize,
    index: usize,
    use_utf16_units: bool,
) -> Option<usize> {
    unicode::text::utf_index_to_byte_in(text, len, index, use_utf16_units)
}

/// [`utf_index_to_byte`] over the bytes of a C string, which end at their
/// first NUL: upstream's `mb_utf_index_to_bytes`.
pub fn c_utf_index_to_byte(
    bytes: &[u8],
    len: usize,
    index: usize,
    use_utf16_units: bool,
) -> Option<usize> {
    unicode::text::utf_index_to_byte_in(CBytes(bytes), len, index, use_utf16_units)
}

/// How many cells the character at the start of `bytes` occupies.
///
/// The answer for an *empty* slice is 1 -- what the pointer form answers at a
/// NUL, because nothing to print still occupies the cell the cursor sits in.
/// The slice is the string, so a sequence it cuts short is an illegal one,
/// drawn as `<xx>`.
#[inline]
pub fn cells_at(bytes: &[u8]) -> c_int {
    c_int::from(EditorWidths.cells_in(bytes, 0))
}

/// [`string_cells`] of the bytes of a C string, as upstream's
/// `mb_string2cells` reads them: a sequence the end cuts short is an invalid
/// byte.
#[inline]
pub fn c_string_cells(bytes: &[u8]) -> usize {
    EditorWidths.string_cells_in(CBytes(bytes), 0)
}

/// `strwidth()` of the bytes of a C string: see [`WidthRules::strwidth_in`].
pub(crate) fn c_strwidth(bytes: &[u8]) -> usize {
    // Every ASCII byte is one cell and nothing composes onto it.
    if bytes.is_ascii() {
        return bytes.len();
    }
    EditorWidths.strwidth_in(CBytes(bytes), 0)
}

/// The total width of `bytes`. A NUL inside the slice is an ordinary
/// (unprintable, `^@`) byte rather than the end of the string.
pub fn string_cells(bytes: &[u8]) -> usize {
    EditorWidths.string_cells_in(bytes, 0)
}

/// How many cells the character at byte `at` of the bytes of a C string
/// occupies, out of a buffer `size` bytes long: upstream's
/// `utf_ptr2cells_len`. A sequence `size` cuts short is decoded out of the
/// bytes past it; see [`WidthRules::partial_cells_in`].
#[inline]
pub fn c_partial_cells_in(bytes: &[u8], at: usize, size: usize) -> c_int {
    c_int::from(EditorWidths.partial_cells_in(CBytes(bytes), at, size))
}

/// The width of exactly the first `size` bytes of `bytes`, a NUL among them
/// an unprintable byte rather than the end: upstream's `mb_string2cells_len`.
/// A sequence `size` cuts short is invalid bytes.
#[inline]
pub fn c_string_cells_len(bytes: &[u8], size: usize) -> usize {
    string_cells(&bytes[..size.min(bytes.len())])
}

/// Might the character at the start of `bytes` be drawn at a width the grid
/// did not predict? An ambiguous-width character answers whatever
/// `'ambiwidth'` currently says, an emoji whatever `'emoji'` says, and a VS-16
/// after any character turns it into an emoji.
pub fn ambiguous_width_at(bytes: &[u8]) -> bool {
    width_may_vary_in(bytes, 0)
}

/// [`ambiguous_width_at`] over the bytes of a C string, which end at their
/// first NUL: upstream's `utf_ambiguous_width`.
pub fn c_ambiguous_width(bytes: &[u8]) -> bool {
    width_may_vary_in(CBytes(bytes), 0)
}
