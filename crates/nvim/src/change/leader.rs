//! Measuring a 'comments' leader on a line.
//!
//! [`get_leader_len`] answers how many bytes at the start of a line are a
//! comment leader, and [`get_last_leader_offset`] where the *last* leader on a
//! line begins -- the one a trailing `//` comment starts at.
//!
//! Both walk 'comments' item by item. One item is `flags:leader`; a copy of
//! it ([`ComItem`]) holds the two halves on either side of its first `:`.
//!
//! The item that matched is answered as a [`ComFlags`]: where it starts in
//! the current buffer's 'comments' value. Upstream hands back a pointer into
//! the option for the same purpose; an offset is that pointer without the
//! promise that the option is not written in the meantime -- read after a
//! change it names whatever is there now, never freed bytes. Note what
//! [`get_leader_len`] answers for it on failure.

#![forbid(unsafe_code)]

use crate::cstr::byte_at;
use crate::narrow::len_as_int;
use core::ffi::c_int;

use super::*;
use crate::option::split_option_part_with;
use crate::optionstr::OptStringRef;
use crate::winlayer::Buf;

/// A 'comments' item of the current buffer, by the byte offset in the option
/// value at which it starts -- its flag letters come first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ComFlags(usize);

impl ComFlags {
    /// Where the item starts in 'comments'.
    pub(crate) const fn offset(self) -> usize {
        self.0
    }

    /// `f` of the rest of the current buffer's 'comments' from this item on
    /// -- upstream's `char *flags` read as a string. Empty when the option
    /// has since become shorter than the offset.
    pub(crate) fn with_rest<R>(self, f: impl FnOnce(&[u8]) -> R) -> R {
        let buffer = Buf::current();
        let held = buffer.read();
        let com = held.b_p_com.bytes();
        let out = f(com.get(self.0..).unwrap_or_default());
        drop(held);
        out
    }

    /// The item's flag letters: the bytes up to its `:`.
    pub fn letters(self) -> Vec<u8> {
        self.with_rest(|rest| {
            let end = rest.iter().position(|&b| b == b':').unwrap_or(rest.len());
            rest[..end].to_vec()
        })
    }

    /// Whether the item's flag letters contain `flag`; only the current item
    /// is searched -- its `:` ends the letters.
    pub(crate) fn has(self, flag: u8) -> bool {
        self.with_rest(|rest| rest.iter().take_while(|&&b| b != b':').any(|&b| b == flag))
    }

    /// The first byte from the item's start that is one of `stops`, or NUL
    /// when the option ends first.
    pub(crate) fn first_of(self, stops: &[u8]) -> u8 {
        self.with_rest(|rest| {
            rest.iter()
                .copied()
                .find(|b| stops.contains(b))
                .unwrap_or(0)
        })
    }
}

/// One 'comments' item, copied out of the option.
///
/// `COM_MAX_LEN` bytes is upstream's `part_buf`, and the copy is cut to fit
/// it the way `copy_option_part` cuts it: at most `COM_MAX_LEN - 1` bytes.
#[derive(Debug)]
struct ComItem {
    buf: [u8; COM_MAX_LEN],
    len: usize,
    /// Where the first `:` is, or `None` for an item with no `:` at all.
    colon: Option<usize>,
}

impl ComItem {
    fn new() -> ComItem {
        ComItem {
            buf: [0; COM_MAX_LEN],
            len: 0,
            colon: None,
        }
    }

    /// Copy the item at the start of `list` into `self` and step `list` past
    /// it -- and the separator and blanks after it.
    ///
    /// Answers whether the item has a `:`, that is, whether it has a leader.
    fn take(&mut self, list: &mut &[u8]) -> bool {
        let (buf, len) = (&mut self.buf, &mut self.len);
        *len = 0;
        *list = split_option_part_with(list, COM_MAX_LEN, b",", |run| {
            buf[*len..*len + run.len()].copy_from_slice(run);
            *len += run.len();
        });
        self.colon = self.buf[..self.len].iter().position(|&b| b == b':');
        self.colon.is_some()
    }

    /// The item's flag letters: everything before the `:`.
    fn flags(&self) -> &[u8] {
        &self.buf[..self.colon.unwrap_or(self.len)]
    }

    /// The leader text: everything after the `:`.
    fn leader(&self) -> &[u8] {
        self.colon
            .map_or(&[], |colon| &self.buf[colon + 1..self.len])
    }

    /// Whether the item's flag letters contain `flag`.
    fn has(&self, flag: u8) -> bool {
        self.flags().contains(&flag)
    }
}

/// The byte at `at` of `text` as the C's `int`, NUL past its end.
fn at(text: &[u8], at: usize) -> u8 {
    byte_at(text, at)
}

/// How many bytes of white space start at `from`.
fn white_run(text: &[u8], from: usize) -> usize {
    let mut n = 0;
    while ascii_iswhite(c_int::from(at(text, from + n))) {
        n += 1;
    }
    n
}

/// Whether `leader` matches `line` at byte `i`, and how many bytes of it did.
///
/// The comparison is exact, except that a leader *starting* with white space
/// only needs some white space in front of it in the line -- the amount need
/// not match, since a line may mix tabs and spaces.
fn leader_match(line: &[u8], i: usize, leader: &[u8]) -> Option<usize> {
    let mut skip = 0;
    if ascii_iswhite(c_int::from(at(leader, 0))) {
        if i == 0 || !ascii_iswhite(c_int::from(at(line, i - 1))) {
            return None; // missing white space
        }
        skip = white_run(leader, 0);
    }
    let mut j = 0;
    while at(leader, skip + j) != 0 && at(leader, skip + j) == at(line, i + j) {
        j += 1;
    }
    if at(leader, skip + j) != 0 {
        return None; // the leader ran past what the line has
    }
    Some(j)
}

/// Whether the `b` flag is satisfied at `i`: there must be white space or the
/// end of the line after the leader.
fn blank_after(line: &[u8], i: usize) -> bool {
    ascii_iswhite(c_int::from(at(line, i))) || at(line, i) == 0
}

/// [`get_leader_len`] when only the length is wanted.
pub(crate) fn leader_len_of(line: &[u8], backward: bool, include_space: bool) -> usize {
    usize::try_from(get_leader_len(line, backward, include_space).0).unwrap_or(0)
}

/// How many bytes at the start of `line` are a comment leader, 0 for none,
/// and the 'comments' item the scan settled on.
///
/// `backward` is set by the `O` command, which skips items carrying the `O`
/// flag. `include_space` adds the white space after the leader to the answer.
///
/// **The item is answered even when nothing matches.** Every item the scan
/// *tries* is noted (until a nested comment has been found), so after a line
/// with no leader the answer names the last item of 'comments' rather than
/// nothing; `None` means no item was tried at all -- a line that is empty or
/// only white space. Upstream writes its `flags` out-parameter the same way,
/// and `format_lines` reads it in exactly that state -- its `://` test -- so
/// a caller carrying an older answer keeps it on `None`.
pub fn get_leader_len(
    line: &[u8],
    backward: bool,
    include_space: bool,
) -> (c_int, Option<ComFlags>) {
    let buffer = Buf::current();
    let held = buffer.read();
    let com = held.b_p_com.bytes();
    let mut flags = None;
    let mut got_com = false;
    let mut item = ComItem::new();
    // A middle-part match is remembered rather than taken, because it may
    // be a substring of the *end* part, whose flags are the better answer.
    let mut middle_match_len = 0;
    let mut saved_flags = None;

    let mut result = 0;
    let mut i = white_run(line, 0); // leading white space is ignored

    // Repeat to match several nested comment strings.
    while at(line, i) != 0 {
        let mut found_one = false;
        let mut list = com;
        while !list.is_empty() {
            let here = ComFlags(com.len() - list.len());
            if !got_com {
                flags = Some(here); // where this item's flags started
            }
            if !item.take(&mut list) {
                continue; // no ':' in the item: ignore it
            }

            // A middle match is already in hand and this item can neither
            // extend nor end it, so stop and use the middle match.
            if middle_match_len != 0 && !item.has(COM_MIDDLE) && !item.has(COM_END) {
                break;
            }
            // Inside a nested comment, only further nested items count.
            if got_com && !item.has(COM_NEST) {
                continue;
            }
            // The `O` flag means "not for the O command".
            if backward && item.has(COM_NOBACK) {
                continue;
            }

            let Some(j) = leader_match(line, i, item.leader()) else {
                continue;
            };
            if item.has(COM_BLANK) && !blank_after(line, i + j) {
                continue;
            }

            if item.has(COM_MIDDLE) {
                // Keep looking: an end item matching more bytes is the
                // better answer, and carries better flags.
                if middle_match_len == 0 {
                    middle_match_len = j;
                    saved_flags = Some(here);
                }
                continue;
            }
            if middle_match_len != 0 && j > middle_match_len {
                // A longer, and so better, match than the middle one.
                middle_match_len = 0;
            }
            if middle_match_len == 0 {
                i += j;
            }
            found_one = true;
            break;
        }

        if middle_match_len != 0 {
            // Fall back on the middle match, no end item having matched.
            if !got_com {
                flags = saved_flags;
            }
            i += middle_match_len;
            found_one = true;
        }
        if !found_one {
            break;
        }

        result = i;
        i += white_run(line, i);
        if include_space {
            result = i;
        }

        got_com = true;
        // `item` still holds the item that matched: stop unless it nests.
        if !item.has(COM_NEST) {
            break;
        }
    }
    drop(held);
    (len_as_int(result), flags)
}

/// Where the last comment on `line` starts, or -1 if there is none, and the
/// 'comments' item that matched there.
///
/// This is the *trailing* comment question -- `code(); // why` -- so the scan
/// runs backwards from the end of the line. `lower_check_bound` is what stops
/// it: once a leader is found at `i`, no leader can start earlier than the
/// longest overlap any *other* 'comments' item has with it.
///
/// The item is the one that matched last, kept when a later round finds
/// nothing; `None` when nothing ever matched.
///
/// With `skip_first`, an item with the `f` flag is ignored unless it is part
/// of a three-piece comment: such a leader starts a new item, as a list
/// bullet does, rather than continuing a comment.
pub fn get_last_leader_offset(line: &[u8], skip_first: bool) -> (c_int, Option<ComFlags>) {
    // Every byte of the line is tried against every item, so the items are
    // copied out of the option once rather than once per byte.
    let items = {
        let buffer = Buf::current();
        let held = buffer.read();
        let com = held.b_p_com.bytes();
        let mut list = com;
        let mut items = Vec::new();
        while !list.is_empty() {
            let at = ComFlags(com.len() - list.len());
            let mut item = ComItem::new();
            let has_colon = item.take(&mut list);
            // With `skip_first`, a lone `f` item never matches: leave it out
            // here rather than testing its flags at every byte.
            let lone_first = item.has(COM_FIRST)
                && !(item.has(COM_START) || item.has(COM_MIDDLE) || item.has(COM_END));
            if !(skip_first && lone_first) {
                items.push((at, item, has_colon));
            }
        }
        drop(held);
        items
    };
    let mut result = -1;
    let mut found_flags = None;
    let mut lower_check_bound = 0;

    let mut i = line.len();
    loop {
        if i == 0 {
            break;
        }
        i -= 1;
        if i < lower_check_bound {
            break;
        }

        // Scan 'comments' for an item whose leader starts at `i`.
        let found = items.iter().find(|(_, item, has_colon)| {
            // No ':' cannot happen for a well-formed 'comments'.
            if !has_colon {
                return false;
            }
            let Some(j) = leader_match(line, i, item.leader()) else {
                return false;
            };
            if item.has(COM_BLANK) && !blank_after(line, i + j) {
                return false;
            }
            if item.has(COM_MIDDLE) {
                // A middle part only counts when everything in front of it
                // is white space: otherwise C's `*` would look like the
                // middle of a comment wherever it appears.
                let mut k = 0;
                while k <= i && ascii_iswhite(c_int::from(at(line, k))) {
                    k += 1;
                }
                if k < i {
                    return false;
                }
            }
            true
        });
        let Some(&(com_flags, ref item, _)) = found else {
            continue;
        };
        found_flags = Some(com_flags);

        result = len_as_int(i);
        // A nesting comment can have another one in front of it.
        if item.has(COM_NEST) {
            continue;
        }
        lower_check_bound = i;

        // The leader found may be the *tail* of a longer one belonging to
        // another item -- `#` inside `#if`, say. Pull `lower_check_bound`
        // back far enough that the next round can find that longer one.
        let found_leader = item.leader();
        let com_leader = &found_leader[white_run(found_leader, 0)..];
        let len1 = com_leader.len();

        for (flags_save, other, has_colon) in &items {
            // Upstream does not test for a missing ':' here; a
            // well-formed 'comments' always has one.
            if *flags_save == com_flags || !has_colon {
                continue;
            }
            let leader = other.leader();
            let leader = &leader[white_run(leader, 0)..];
            let len2 = leader.len();
            if len2 == 0 {
                continue;
            }

            // Does this item's leader end with a prefix of `com_leader`?
            let mut off = len2.min(i);
            while off > 0 && off + len1 > len2 {
                off -= 1;
                if com_leader.starts_with(&leader[off..]) {
                    lower_check_bound = lower_check_bound.min(i - off);
                }
            }
        }
    }
    (result, found_flags)
}

#[cfg(test)]
mod tests {
    use super::{ComItem, blank_after, leader_match};

    /// The items `take` copies out of `list`, as `(flags, leader, has_colon)`.
    fn items(list: &[u8]) -> Vec<(Vec<u8>, Vec<u8>, bool)> {
        let mut list = list;
        let mut item = ComItem::new();
        let mut out = Vec::new();
        while !list.is_empty() {
            let colon = item.take(&mut list);
            out.push((item.flags().to_vec(), item.leader().to_vec(), colon));
        }
        out
    }

    #[test]
    fn an_item_splits_at_its_first_colon() {
        let got = items(b"s1:/*,mb:*,ex:*/, ://,b:#,noflags,x:a:b");
        let want: Vec<(&[u8], &[u8], bool)> = vec![
            (b"s1", b"/*", true),
            (b"mb", b"*", true),
            (b"ex", b"*/", true),
            // The blanks after a comma are the separator's.
            (b"", b"//", true),
            (b"b", b"#", true),
            (b"noflags", b"", false),
            (b"x", b"a:b", true),
        ];
        let want: Vec<_> = want
            .into_iter()
            .map(|(f, l, c)| (f.to_vec(), l.to_vec(), c))
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn an_item_keeps_an_escaped_comma_and_is_cut_to_the_buffer() {
        assert_eq!(
            items(br"b:a\,b,:c"),
            vec![
                (b"b".to_vec(), b"a,b".to_vec(), true),
                (b"".to_vec(), b"c".to_vec(), true),
            ]
        );
        // `copy_option_part` keeps COM_MAX_LEN - 1 bytes of an item.
        let long = [b"f:".as_slice(), &[b'x'; 80]].concat();
        let got = items(&long);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1.len(), 49 - 2);
    }

    #[test]
    fn a_leader_matches_exactly_or_after_any_white_space() {
        assert_eq!(leader_match(b"// x", 0, b"//"), Some(2));
        assert_eq!(leader_match(b"/ x", 0, b"//"), None);
        // A leader opening with white space wants some in front of it.
        assert_eq!(leader_match(b"\t\t* x", 2, b" *"), Some(1));
        assert_eq!(leader_match(b"* x", 0, b" *"), None);
        // The end of the line ends the comparison.
        assert_eq!(leader_match(b"/", 0, b"//"), None);
        assert!(blank_after(b"# x", 1));
        assert!(blank_after(b"#", 1));
        assert!(!blank_after(b"#x", 1));
    }
}
