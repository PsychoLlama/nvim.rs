#![forbid(unsafe_code)]

//! The names of the symbolic keys.
//!
//! Ported from libtermkey, Copyright (c) 2007-2011 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libtermkey-LICENSE.txt.

use crate::key::Sym;

/// Every symbol's name, in [`Sym::ALL`]'s order. Upstream built the same
/// list at construction time into a heap array that only ever held these
/// entries, behind a "NONE" at symbol 0 and beside an "UNKNOWN" for every
/// number off the list; a [`Sym`] is always one of these, so neither has
/// anything left to name.
static KEY_NAMES: [&str; 59] = [
    "Backspace",
    "Tab",
    "Enter",
    "Escape",
    "Space",
    "DEL",
    "Up",
    "Down",
    "Left",
    "Right",
    "Begin",
    "Find",
    "Insert",
    "Delete",
    "Select",
    "PageUp",
    "PageDown",
    "Home",
    "End",
    "Cancel",
    "Clear",
    "Close",
    "Command",
    "Copy",
    "Exit",
    "Help",
    "Mark",
    "Message",
    "Move",
    "Open",
    "Options",
    "Print",
    "Redo",
    "Reference",
    "Refresh",
    "Replace",
    "Restart",
    "Resume",
    "Save",
    "Suspend",
    "Undo",
    "KP0",
    "KP1",
    "KP2",
    "KP3",
    "KP4",
    "KP5",
    "KP6",
    "KP7",
    "KP8",
    "KP9",
    "KPEnter",
    "KPPlus",
    "KPMinus",
    "KPMult",
    "KPDiv",
    "KPComma",
    "KPPeriod",
    "KPEquals",
];

pub(crate) fn name(sym: Sym) -> &'static str {
    KEY_NAMES[sym.index()]
}

/// Rewrite a camel-cased name as lower case with spaces: "PageUp" becomes
/// "page up". A capital only starts a new word when a lower-case letter came
/// before it, so "KP0" stays one word and "KPEnter" becomes "kpenter".
pub(crate) fn spaced_lowercase(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_lower = false;
    for ch in name.chars() {
        if ch.is_ascii_uppercase() && prev_lower {
            out.push(' ');
        }
        prev_lower = ch.is_ascii_lowercase();
        out.push(ch.to_ascii_lowercase());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_symbol_is_named_at_its_own_place() {
        assert_eq!(KEY_NAMES.len(), Sym::ALL.len());
        assert_eq!(name(Sym::Backspace), "Backspace");
        assert_eq!(name(Sym::Space), "Space");
        assert_eq!(name(Sym::Up), "Up");
        assert_eq!(name(Sym::Suspend), "Suspend");
        assert_eq!(name(Sym::KpEquals), "KPEquals");
        // A symbol is named after its variant, give or take the spelling of
        // the keypad's prefix and of DEL.
        for &sym in Sym::ALL {
            let variant = format!("{sym:?}");
            assert!(
                name(sym).eq_ignore_ascii_case(&variant),
                "{variant} is named {}",
                name(sym)
            );
        }
    }

    #[test]
    fn every_name_is_distinct_and_none_is_a_prefix_of_another() {
        let mut sorted = KEY_NAMES.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), KEY_NAMES.len(), "two symbols share a name");
        // Upstream resolved a name by taking the first entry that prefixed the
        // text, so a name that prefixed a later one would have shadowed it.
        // Nothing depends on that any more, but a table where it could happen
        // is a table where two spellings mean one key.
        for (sym, name) in KEY_NAMES.iter().enumerate() {
            let shadowed = KEY_NAMES.iter().position(|other| other.starts_with(name));
            assert_eq!(shadowed, Some(sym), "{name:?} prefixes an earlier name");
        }
    }

    #[test]
    fn camel_case_becomes_lower_case_words() {
        assert_eq!(spaced_lowercase("PageUp"), "page up");
        assert_eq!(spaced_lowercase("Up"), "up");
        assert_eq!(spaced_lowercase("KP0"), "kp0");
        assert_eq!(spaced_lowercase("KPEnter"), "kpenter");
        assert_eq!(spaced_lowercase("DEL"), "del");
    }
}
