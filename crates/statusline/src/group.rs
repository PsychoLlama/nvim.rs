//! Closing a `%(` `%)`: it disappears when it has nothing to say, and is cut
//! or filled up to its widths otherwise.

#![forbid(unsafe_code)]

use crate::format::Widths;
use crate::items::{Entry, Kind};
use crate::stretch::{Padding, Stretch};
use crate::{Host, Layout};

/// Close the group that entry `at` opened with `widths`.
pub(crate) fn close(
    text: &mut Vec<u8>,
    entries: &mut Vec<Entry>,
    at: usize,
    widths: &Widths,
    layout: &Layout<'_>,
    host: &impl Host,
) {
    let from = entries[at].start;
    if widths.min == 0 && says_nothing(entries, at) {
        text.truncate(from);
        for entry in &mut entries[at + 1..] {
            entry.start = from;
            if matches!(entry.kind, Kind::Highlight(..)) {
                entry.kind = Kind::Off;
            }
        }
    }

    let mut width = host.width(&text[from..]);
    let mut stretch = Stretch {
        text,
        from,
        entries,
        first: at + 1,
        fill: layout.fill,
        width: &mut width,
    };
    if *stretch.width > widths.max {
        stretch.cut(widths.min, widths.max, host);
    } else if *stretch.width < widths.min {
        let padding = if widths.left {
            Padding::Right
        } else {
            Padding::Left
        };
        stretch.widen(widths.min, padding, layout.end());
    }

    // What is around the group is not to use them again.
    for entry in &mut entries[at + 1..] {
        if matches!(entry.kind, Kind::Separator | Kind::CutHere) {
            entry.kind = Kind::Off;
        }
    }
}

/// Is every item in the group that entry `at` opened empty, and the highlight
/// behind it the one in front of it? Text of the format itself goes with them:
/// `%( [%f] %)` is nothing at all when there is no name. A group without
/// items stays.
fn says_nothing(entries: &[Entry], at: usize) -> bool {
    let (before, inside) = (&entries[..at], &entries[at + 1..]);
    let last = |entries: &[Entry]| entries.iter().rev().find_map(Entry::named_highlight);
    let before = last(before).unwrap_or_default();
    !inside.is_empty()
        && !inside.iter().any(|entry| matches!(entry.kind, Kind::Text))
        && last(inside).is_none_or(|highlight| highlight == before)
}
