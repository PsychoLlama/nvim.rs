//! How many columns a character takes, as far as Unicode says.
//!
//! Unicode settles it for most characters and leaves two families to the
//! renderer: East Asian *ambiguous* characters (narrow in a Western font,
//! wide in a CJK one) and emoji. [`width_class`] says which case a character
//! is, and the host -- which knows its font, its settings and anything it
//! does not print at all -- turns that into a number;
//! [`WidthClass::cells`] is that step for a host with two switches.

#![forbid(unsafe_code)]

use crate::Codepoint;
use crate::utf8proc::{
    UTF8PROC_BOUNDCLASS_EXTENDED_PICTOGRAPHIC, UTF8PROC_BOUNDCLASS_REGIONAL_INDICATOR,
    utf8proc_get_property, utf8proc_property_t,
};

/// Where the emoji blocks start: below it an emoji-like character (a digit,
/// `#`, the copyright sign) is drawn as text unless something says otherwise.
const FIRST_EMOJI_BLOCK: i32 = 0x1f000;

/// What Unicode says about a character's width.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WidthClass {
    /// One column.
    Narrow,
    /// Two columns (East Asian wide and fullwidth).
    Wide,
    /// East Asian ambiguous: one column or two, by the font.
    Ambiguous,
    /// An emoji in the emoji blocks: two columns where emoji are drawn as
    /// pictures, one where they are not.
    Emoji,
}

impl WidthClass {
    /// The columns this class takes, for a host that draws ambiguous
    /// characters wide or not and emoji wide or not.
    #[inline]
    pub fn cells(self, ambiguous_wide: bool, emoji_wide: bool) -> usize {
        match self {
            WidthClass::Narrow => 1,
            WidthClass::Wide => 2,
            WidthClass::Ambiguous => 1 + usize::from(ambiguous_wide),
            WidthClass::Emoji => 1 + usize::from(emoji_wide),
        }
    }
}

/// The width class of `c`. ASCII is narrow; so is anything unassigned.
#[inline]
pub fn width_class(c: Codepoint) -> WidthClass {
    if c.get() < 0x80 {
        return WidthClass::Narrow;
    }
    let prop = utf8proc_get_property(c.get());
    if prop.charwidth == 2 {
        WidthClass::Wide
    } else if prop.ambiguous_width {
        WidthClass::Ambiguous
    } else if c.get() >= FIRST_EMOJI_BLOCK && is_emojilike(prop) {
        WidthClass::Emoji
    } else {
        WidthClass::Narrow
    }
}

/// Is this an emoji as far as clustering is concerned -- a pictograph or a
/// regional indicator? An emoji sequence built out of them is one word, and
/// a flag is two regional indicators that must not be split.
#[inline]
pub fn is_emojilike(prop: &utf8proc_property_t) -> bool {
    let class = i32::from(prop.boundclass);
    class == UTF8PROC_BOUNDCLASS_EXTENDED_PICTOGRAPHIC
        || class == UTF8PROC_BOUNDCLASS_REGIONAL_INDICATOR
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes() {
        let class = |c: char| width_class(Codepoint::from(c));
        assert_eq!(class('a'), WidthClass::Narrow);
        assert_eq!(class('\u{5d0}'), WidthClass::Narrow);
        assert_eq!(class('漢'), WidthClass::Wide);
        assert_eq!(class('±'), WidthClass::Ambiguous);
        assert_eq!(class('\u{1f5e8}'), WidthClass::Emoji);
        // Emoji-like, but below the emoji blocks: text unless VS16 follows.
        assert_eq!(class('\u{2764}'), WidthClass::Narrow);
        assert_eq!(WidthClass::Ambiguous.cells(false, true), 1);
        assert_eq!(WidthClass::Ambiguous.cells(true, true), 2);
        assert_eq!(WidthClass::Emoji.cells(false, false), 1);
    }
}
