//! Closing a `%(...%)` group.
//!
//! A group is remembered as one item holding the width the `%(` asked for and
//! the offset the text starts at; everything between it and the matching `%)`
//! has already been written. Closing it is three decisions, in this order:
//! is the group empty enough to erase, is it too wide, is it too narrow. The
//! last two are [`fill::truncate`] and [`fill::expand`] over the group's own
//! items, so a `%<` or `%=` inside it acts within it; once the group is
//! closed they are switched off, so the finished line does not act on them
//! again (444d0b8b6c).
//!
//! Original: `src/nvim/statusline.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::narrow::as_index;
use core::ffi::c_int;

use super::fill::{self, Padding, Stretch, Widen};
use super::{Fill, Kind, StlScratch, strsize_at};

/// Close the innermost open group, answering where the write cursor ends up.
///
/// `end` is the last byte of the output buffer the expander may write before.
pub(super) fn close(
    s: &mut StlScratch,
    out: &mut [u8],
    pos: usize,
    end: usize,
    groupdepth: &mut c_int,
    fill: &Fill,
) -> usize {
    *groupdepth -= 1;
    let gi = s.groupitems[as_index(*groupdepth)];
    // A `%{%...%}` result is not checked for balance, so the innermost
    // open scope may be a highlight scope; this `%)` then closes nothing.
    if s.items[gi].kind != Kind::Group {
        return pos;
    }
    let start = s.items[gi].start;

    // How wide the group is. The write cursor is NUL-terminated first so
    // that measuring it works.
    out[pos] = 0;
    let mut pos = pos;
    let mut group_len = strsize_at(out, start);

    if s.curitem > gi + 1 && s.items[gi].minwid == 0 && erase_if_empty(s, gi, start) {
        pos = start;
        group_len = 0;
        out[pos] = 0;
    }

    let maxwid = s.items[gi].maxwid;
    let minwid = s.items[gi].minwid;
    // A negative width says left-aligned, which pads behind.
    let padding = if minwid < 0 {
        Padding::Right
    } else {
        Padding::Left
    };
    let minwid = minwid.saturating_abs();

    let mut st = Stretch {
        startitem: gi + 1,
        curitem: s.curitem,
        start,
        pos,
    };
    if group_len > maxwid {
        // Too wide: cut it, at its own `%<` if it has one.
        fill::truncate(s, out, &mut group_len, minwid, maxwid, fill, &mut st);
        s.curitem = st.curitem;
    } else if minwid > group_len {
        // Too narrow: widen it, at its own `%=` if it has one.
        let goal = Widen {
            target: minwid,
            padding,
            room: end - st.pos,
        };
        fill::expand(s, out, &mut group_len, goal, fill, &mut st);
    }

    // The group has acted on its separators and truncation marks; the
    // groups around it and the finished line must not act on them again.
    for item in &mut s.items[gi + 1..s.curitem] {
        if matches!(item.kind, Kind::Separate | Kind::Trunc) {
            item.kind = Kind::Disabled;
        }
    }
    st.pos
}

/// Whether the group is to be erased: every item in it came out empty and
/// the highlight in force did not change across it. Erasing it disables the
/// highlights it asked for.
///
/// This deletes any literal text in the group too, which is the whole point:
/// `%( [%f] %)` should leave nothing behind when there is no file name.
fn erase_if_empty(s: &mut StlScratch, gi: usize, start: usize) -> bool {
    // The highlight in force where the group starts is whichever one the
    // nearest preceding highlight item set -- including one an *outer*
    // expansion set, since the items are one shared stack.
    let mut group_start_userhl = 0;
    let mut group_end_userhl = 0;
    for n in (0..gi).rev() {
        let item = &s.items[n];
        if matches!(item.kind, Kind::Highlight | Kind::HighlightCombining) {
            group_end_userhl = item.minwid;
            group_start_userhl = group_end_userhl;
            break;
        }
    }

    // Walk forward for a Normal item, which is text and stops the erasure.
    let mut n = gi + 1;
    while n < s.curitem {
        let item = &s.items[n];
        if item.kind == Kind::Normal {
            break;
        }
        if matches!(item.kind, Kind::Highlight | Kind::HighlightCombining) {
            group_end_userhl = item.minwid;
        }
        n += 1;
    }
    if n != s.curitem || group_start_userhl != group_end_userhl {
        return false;
    }

    for n in gi + 1..s.curitem {
        // Do not keep the highlighting the erased group asked for.
        if matches!(s.items[n].kind, Kind::Highlight | Kind::HighlightCombining) {
            s.items[n].kind = Kind::Disabled;
        }
        // A tab page label inside it collapses onto what follows.
        if s.items[n].kind == Kind::TabPage {
            s.items[n].start = start;
        }
    }
    true
}
