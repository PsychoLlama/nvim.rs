//! When Arabic is shaped: 'arabicshape' set and 'termbidi' not. The shaping
//! itself, and which characters it joins, is `unicode::arabic`.

#![forbid(unsafe_code)]

use crate::mbyte::Codepoint;
use crate::option::vars::{p_arshape, p_tbidi};
use unicode::arabic::is_lam_alef;

/// Do `one` and `two` combine into a lam-alef ligature?
///
/// The characters first: every cluster step of every text walk asks this,
/// and only a lam before an alef needs the options read.
pub(crate) fn arabic_combine(one: Codepoint, two: Codepoint) -> bool {
    is_lam_alef(one, two) && p_arshape() && !p_tbidi()
}
