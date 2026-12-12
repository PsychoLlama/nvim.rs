//! Making a stretch of the line a given width: cutting it when it came out
//! too long, spreading the slack when it came out short.
//!
//! The same two passes serve a closing `%(...%)` group and the finished
//! line: a group truncates to its maximum width and expands to its minimum,
//! the line truncates and expands to `maxwidth`. Each pass reads only the
//! items of its own stretch -- `startitem..curitem` -- so a `%<` or `%=` is
//! scoped to the innermost group around it (upstream's `stl_truncate` and
//! `stl_expand`, 444d0b8b6c). Both move text that the recorded items point
//! into, so both fix up the item offsets as they go.
//!
//! Original: `src/nvim/statusline.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use crate::cstr;
use crate::narrow::as_index;

use super::{Fill, Kind, StlScratch, cells_at, char_len_at, strsize_at};

/// Where the slack goes when the stretch has no `%=` of its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Padding {
    /// Nowhere: the finished line is left short.
    None,
    /// In front: a right-aligned group.
    Left,
    /// Behind: a left-aligned group.
    Right,
}

/// The stretch of the line one pass works on.
#[derive(Debug)]
pub(super) struct Stretch {
    /// The first item of the stretch.
    pub startitem: usize,
    /// One past its last item. Truncating from the right forgets the items
    /// past the cut by lowering it.
    pub curitem: usize,
    /// Where the stretch's text starts in the output buffer.
    pub start: usize,
    /// Where it ends: the write cursor, which holds a NUL on entry.
    pub pos: usize,
}

/// Cut the stretch down to fewer than `maxwid` cells, at its `%<` if it has
/// one and at its first item otherwise, then fill up to `minwid` for half a
/// double-width character.
///
/// `width` is the stretch's width on entry and on return. The stretch is
/// NUL-terminated on return.
pub(super) fn truncate(
    s: &mut StlScratch,
    out: &mut [u8],
    width: &mut c_int,
    minwid: c_int,
    maxwid: c_int,
    fill: &Fill,
    st: &mut Stretch,
) {
    let minwid = minwid.min(maxwid);
    // Where to cut: the `%<` item if the stretch has one, the first item
    // otherwise, and the start of the stretch when there are no items.
    let mut item_idx = st.startitem;
    let mut trunc = if st.startitem == st.curitem {
        st.start
    } else {
        match (st.startitem..st.curitem).find(|&i| s.items[i].kind == Kind::Trunc) {
            Some(i) => {
                item_idx = i;
                s.items[i].start
            }
            None => s.items[st.startitem].start,
        }
    };

    if *width - strsize_at(out, trunc) >= maxwid {
        // Everything before the cut is already too wide, so cut the *end*
        // off instead: walk forward to the last character that fits.
        trunc = st.start;
        *width = 0;
        loop {
            let cells = cells_at(out, trunc);
            if *width + cells >= maxwid {
                break;
            }
            // Only advance when the next character fits.
            *width += cells;
            trunc += char_len_at(out, trunc);
        }

        // Forget any item that starts past the cut.
        if let Some(i) = (st.startitem..st.curitem).find(|&i| s.items[i].start > trunc) {
            for j in i..st.curitem {
                if s.items[j].kind == Kind::ClickFunc {
                    let _ = s.take_cmd(s.items[j].cmd);
                    s.items[j].cmd = 0;
                }
            }
            st.curitem = i;
        }

        out[trunc] = b'>';
        st.pos = trunc + 1;
    } else {
        // How many bytes to remove from the cut point.
        let mut trunc_len = 0usize;
        while *width >= maxwid {
            *width -= cells_at(out, trunc + trunc_len);
            trunc_len += char_len_at(out, trunc + trunc_len);
        }

        // Close the gap, keeping the NUL, and mark the cut with a `<`.
        let trunc_end = trunc + trunc_len;
        out.copy_within(trunc_end..=st.pos, trunc + 1);
        st.pos -= trunc_end - (trunc + 1);
        out[trunc] = b'<';

        // Move the items back, less the byte the `<` took; anything inside
        // the removed run collapses onto the `<`.
        for item in &mut s.items[item_idx..st.curitem] {
            if item.start >= trunc_end {
                item.start = (item.start + 1).wrapping_sub(trunc_len);
            } else {
                item.start = trunc;
            }
        }
    }

    // Fill up for half a double-width character.
    loop {
        *width += 1;
        if *width >= minwid {
            break;
        }
        st.pos = fill.put(out, st.pos);
    }
    out[st.pos] = 0;
}

/// How far [`expand`] widens a stretch, and how.
#[derive(Debug)]
pub(super) struct Widen {
    /// The width in cells the stretch grows to.
    pub target: c_int,
    /// Where the slack goes when the stretch has no `%=` separator.
    pub padding: Padding,
    /// How many bytes of fill the output has room for.
    pub room: usize,
}

/// Widen the stretch to `goal.target` cells, spreading the slack over its
/// `%=` separators, or by `goal.padding` when it has none. No more fill is
/// written than `goal.room` bytes hold.
///
/// The stretch is NUL-terminated on entry; a separator moves the terminator
/// along, padding does not write one.
pub(super) fn expand(
    s: &mut StlScratch,
    out: &mut [u8],
    width: &mut c_int,
    goal: Widen,
    fill: &Fill,
    st: &mut Stretch,
) {
    let Widen {
        target,
        padding,
        room,
    } = goal;
    let fill_len = fill.len();
    // The caller widens only a stretch narrower than its target.
    let added_cells = as_index(target - *width).min(room / fill_len);
    let added_bytes = added_cells * fill_len;

    let items = &mut s.items[st.startitem..st.curitem];
    let separators = items.iter().filter(|it| it.kind == Kind::Separate).count();
    if let Some(standard_spaces) = added_cells.checked_div(separators) {
        // Every separator but the last gets an equal share; the last one
        // takes whatever the division left over.
        let final_spaces = added_cells - standard_spaces * (separators - 1);
        let mut left = separators;
        let mut moved = 0usize;
        for item in items {
            item.start += moved;
            if item.kind != Kind::Separate {
                continue;
            }
            left -= 1;
            let dislocation = if left > 0 {
                standard_spaces
            } else {
                final_spaces
            } * fill_len;
            moved += dislocation;

            // Shift the rest of the stretch right, NUL included, and fill
            // the gap.
            let start = item.start;
            let seploc = start + dislocation;
            let len = cstr::in_bytes(&out[start..]).to_bytes().len();
            out.copy_within(start..=start + len, seploc);
            let mut at = start;
            while at < seploc {
                at = fill.put(out, at);
            }
        }
        *width += c_int::try_from(added_cells).expect("fewer cells than the target");
        st.pos += added_bytes;
        return;
    }

    match padding {
        Padding::None => {}
        Padding::Right => {
            for _ in 0..added_cells {
                st.pos = fill.put(out, st.pos);
            }
            *width += c_int::try_from(added_cells).expect("fewer cells than the target");
        }
        Padding::Left => {
            // Move the stretch right and fill the space in front of it.
            out.copy_within(st.start..st.pos, st.start + added_bytes);
            let mut at = st.start;
            for _ in 0..added_cells {
                at = fill.put(out, at);
            }
            for item in &mut s.items[st.startitem..st.curitem] {
                item.start += added_bytes;
            }
            *width += c_int::try_from(added_cells).expect("fewer cells than the target");
            st.pos += added_bytes;
        }
    }
}
