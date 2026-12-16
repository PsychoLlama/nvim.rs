//! Comparing names, and naming a file from a directory above it.

#![forbid(unsafe_code)]

use core::cmp::Ordering;

use unicode::{Codepoint, char_at};

use crate::{SEPARATOR, cluster_len, follows_separator, is_separator};

/// The character `name` starts with as a comparison sees it, and how many
/// bytes it takes; `None` at the end. With `ignore_case` a character is
/// case-folded and takes its composing characters with it (they are not
/// compared); otherwise each byte stands for itself.
fn folded(ignore_case: bool, name: &[u8]) -> Option<(Codepoint, usize)> {
    let &first = name.first()?;
    Some(if ignore_case && !is_separator(first) {
        (char_at(name).fold(), cluster_len(name))
    } else {
        (Codepoint::byte(first), 1)
    })
}

/// Compare the names `p` and `q`, over at most `max_len` bytes of `p`.
///
/// - With `ignore_case` characters compare by their case fold, otherwise byte
///   for byte.
/// - One trailing separator is ignored: `"foo"` equals `"foo/"`, but not
///   `"foo//"`.
/// - A separator sorts before any other character: `"foo/bar"` comes before
///   `"foobar"`.
pub fn compare(ignore_case: bool, p: &[u8], q: &[u8], max_len: Option<usize>) -> Ordering {
    let max_len = max_len.unwrap_or(usize::MAX);
    // Byte for byte, an equal byte folds equal and steps one: skip the common
    // prefix in one go. Buffer-name lookups compare long shared directories.
    let common = if ignore_case {
        0
    } else {
        p.iter()
            .zip(q)
            .take(max_len)
            .take_while(|(a, b)| a == b)
            .count()
    };
    let (mut at_p, mut at_q) = (common, common);
    // One name ran out where the other goes on: the rest must be a single
    // separator after something that is not one.
    let only_separator = |name: &[u8], at: usize| {
        name[at..] == [SEPARATOR] && at > 0 && !follows_separator(name, at)
    };
    while at_p < max_len {
        match (
            folded(ignore_case, &p[at_p..]),
            folded(ignore_case, &q[at_q..]),
        ) {
            (None, None) => break,
            (None, Some(_)) if only_separator(q, at_q) => break,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) if only_separator(p, at_p) => break,
            (Some(_), None) => return Ordering::Greater,
            (Some((a, step_a)), Some((b, step_b))) if a == b => {
                at_p += step_a;
                at_q += step_b;
            }
            (Some((a, _)), Some(_)) if a == SEPARATOR => return Ordering::Less,
            (Some(_), Some((b, _))) if b == SEPARATOR => return Ordering::Greater,
            (Some((a, _)), Some((b, _))) => return a.get().cmp(&b.get()),
        }
    }
    Ordering::Equal
}

/// Where the part of `name` starts that names it from the directory `dir`, or
/// `None` when it is not under it. `dir` has no separator at its end, unless
/// it is the root.
pub fn relative_start(ignore_case: bool, name: &[u8], dir: &[u8]) -> Option<usize> {
    let len = dir.len();
    // A byte compare first: the common case, and `compare` folds case a
    // character at a time.
    if name.get(..len) != Some(dir) && compare(ignore_case, dir, name, Some(len)).is_ne() {
        return None;
    }
    // Everything is under the root.
    if dir == [SEPARATOR] {
        return Some(len);
    }
    // Without a separator here, the last directory of `name` is merely longer
    // than that of `dir`.
    let separators = name
        .get(len..)?
        .iter()
        .take_while(|&&b| is_separator(b))
        .count();
    (separators > 0).then_some(len + separators)
}
