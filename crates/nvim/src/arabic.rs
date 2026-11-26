//! When Arabic is shaped: 'arabicshape' set and 'termbidi' not. The shaping
//! itself, and which characters it joins, is `unicode::arabic`.

#![forbid(unsafe_code)]

use crate::mbyte::Codepoint;
use crate::option::vars::{p_arshape, p_tbidi};
use unicode::arabic::{is_lam_alef, shape};

/// Do `one` and `two` combine into a lam-alef ligature?
///
/// The characters first: every cluster step of every text walk asks this,
/// and only a lam before an alef needs the options read.
pub(crate) fn arabic_combine(one: Codepoint, two: Codepoint) -> bool {
    is_lam_alef(one, two) && p_arshape() && !p_tbidi()
}

/// Shape codepoint `c` (with combining char `*c1`) based on its neighbors.
/// Only called when Arabic is being shaped (`grid::line`), which is what
/// makes a lam and its alef one character here.
pub(crate) fn arabic_shape(
    c: Codepoint,
    c1: &mut Codepoint,
    prev_c: Codepoint,
    prev_c1: Codepoint,
    next_c: Codepoint,
) -> Codepoint {
    shape(c, c1, prev_c, prev_c1, next_c)
}
