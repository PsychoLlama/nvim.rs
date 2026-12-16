//! Places to look in, and taking one apart.
//!
//! A place is a fixed directory and the wildcards below it. The byte after a
//! `**` in the wildcards is the number of directories it may still go down, so
//! they are awful to print: `**3` is `**` and a byte holding 3.

#![forbid(unsafe_code)]

use filename::{follows_separator, is_separator, tail_start};

use crate::{Host, MAX_LEN, Refused, end_with_separator, is_full};

/// How many directories `**` goes down when it does not say.
const DEFAULT_STAR_DEPTH: u8 = 30;

/// Where to look for what.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// The directory to start in, wildcards and all.
    pub dir: Vec<u8>,
    /// The name to look for, taken as it is.
    pub name: Vec<u8>,
    /// The directories an upward search stops at, separated by `;`. An empty
    /// one means all the way to the top. `None` is no upward search.
    pub stop_at: Option<Vec<u8>>,
}

impl Place {
    /// `entry` of an option, taken apart at its first `;` that has no
    /// backslash before it. The name to look for is empty yet.
    pub fn from_entry(entry: &[u8]) -> Place {
        let mut dir = Vec::with_capacity(entry.len());
        let mut at = 0;
        while at < entry.len() && entry[at] != b';' {
            let escaped = entry[at] == b'\\' && entry.get(at + 1) == Some(&b';');
            at += usize::from(escaped);
            dir.push(entry[at]);
            at += 1;
        }
        Place {
            dir,
            name: Vec::new(),
            stop_at: entry
                .get(at + 1..)
                .map(<[u8]>::to_vec)
                .filter(|_| at < entry.len()),
        }
    }
}

/// A [`Place`] made ready to search.
#[derive(Debug, Default)]
pub(crate) struct Start {
    /// Where the search starts. An upward search shortens it a component at a
    /// time.
    pub(crate) dir: Vec<u8>,
    /// The fixed part between that and the wildcards.
    pub(crate) fixed: Vec<u8>,
    /// The wildcards.
    pub(crate) wildcards: Vec<u8>,
    /// Where an upward search stops.
    pub(crate) stop_at: Option<Vec<Vec<u8>>>,
    /// The first directory to look in.
    pub(crate) first: Vec<u8>,
}

/// Take `place` apart. An error without a reason is nothing to tell the user.
pub(crate) fn prepare(
    place: &Place,
    relative_to: Option<&[u8]>,
    host: &impl Host,
) -> Result<Start, Option<Refused>> {
    let (dir, rest) = starting_dir(&place.dir, relative_to, host).ok_or(None)?;
    let stars = rest.iter().position(|&b| b == b'*').unwrap_or(rest.len());
    let mut start = Start {
        dir: Vec::new(),
        fixed: rest[..stars].to_vec(),
        wildcards: encode_wildcards(&rest[stars..])?,
        stop_at: place.stop_at.as_deref().map(|dirs| stop_dirs(dirs, host)),
        first: Vec::new(),
    };
    // An absolute place starts in its own fixed part.
    start.dir = dir.unwrap_or_else(|| core::mem::take(&mut start.fixed));
    start.find_first(stars < rest.len(), host)?;
    Ok(start)
}

/// Where a place that is not absolute starts, and what is left of it. `./`
/// means the directory of `relative_to`; anything else starts in the current
/// directory. `None` when that cannot be told.
fn starting_dir<'a>(
    place: &'a [u8],
    relative_to: Option<&[u8]>,
    host: &impl Host,
) -> Option<(Option<Vec<u8>>, &'a [u8])> {
    if let Some(file) = relative_to
        && place.first() == Some(&b'.')
        && place.get(1).is_none_or(|&b| is_separator(b))
    {
        let dir = &file[..tail_start(file)];
        let dir = if is_full(file) || dir.len() + 1 >= MAX_LEN {
            dir.to_vec()
        } else {
            host.full_name(dir, false)
        };
        return Some((Some(dir), place.get(2..).unwrap_or_default()));
    }
    if is_full(place) {
        return Some((None, place));
    }
    Some((Some(host.current_dir()?), place))
}

/// The directories to stop at, from what follows a `;`.
fn stop_dirs(dirs: &[u8], host: &impl Host) -> Vec<Vec<u8>> {
    let first = dirs.iter().take_while(|&&b| b == b';').count();
    let mut rest = &dirs[first..];
    let mut stops = Vec::new();
    loop {
        let len = rest.iter().position(|&b| b == b';');
        let stop = &rest[..len.unwrap_or(rest.len())];
        stops.push(
            if !rest.is_empty() && !is_full(rest) && stop.len() + 1 < MAX_LEN {
                // All of the rest, not just this one: a relative directory
                // with another after it is resolved wrongly, in upstream too.
                host.full_name(rest, !stop.is_empty())
            } else {
                stop.to_vec()
            },
        );
        let Some(len) = len else {
            return stops;
        };
        rest = &rest[len + 1..];
    }
}

/// `wildcards` with the number after each `**` as one byte. `**0` is taken
/// out altogether.
fn encode_wildcards(wildcards: &[u8]) -> Result<Vec<u8>, Option<Refused>> {
    let mut encoded = Vec::with_capacity(wildcards.len() + 1);
    let mut rest = wildcards;
    while let Some(&byte) = rest.first() {
        if encoded.len() + 5 >= MAX_LEN {
            return Err(Some(Refused::TooLong));
        }
        let Some(after) = rest.strip_prefix(b"**") else {
            encoded.push(byte);
            rest = &rest[1..];
            continue;
        };
        let (depth, after) = number(after);
        match depth {
            Some(0) => {}
            Some(depth @ 1..=254) => {
                encoded.extend_from_slice(&[b'*', b'*', depth.to_le_bytes()[0]]);
            }
            _ => encoded.extend_from_slice(&[b'*', b'*', DEFAULT_STAR_DEPTH]),
        }
        if after.first().is_some_and(|&b| !is_separator(b)) {
            return Err(Some(Refused::AfterStars));
        }
        rest = after;
    }
    Ok(encoded)
}

/// The number `text` starts with and what follows it, read as C's `strtol`
/// does: blanks and a sign may come first, and one too large is the largest.
fn number(text: &[u8]) -> (Option<i64>, &[u8]) {
    let blanks = text
        .iter()
        .take_while(|b| b.is_ascii_whitespace() || **b == 0x0b)
        .count();
    let signed = matches!(text.get(blanks), Some(b'+' | b'-'));
    let from = blanks + usize::from(signed);
    let digits = text[from..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if digits == 0 {
        return (None, text);
    }
    let value = text[from..from + digits].iter().fold(0_i64, |value, b| {
        value.saturating_mul(10).saturating_add(i64::from(b - b'0'))
    });
    let negative = signed && text[blanks] == b'-';
    (
        Some(if negative { -value } else { value }),
        &text[from + digits..],
    )
}

impl Start {
    /// Work out the first directory to look in: all of the fixed part when
    /// that is one. Otherwise the last component of it is the start of a
    /// pattern if the place has `wildcards`, and moves in front of them.
    fn find_first(&mut self, wildcards: bool, host: &impl Host) -> Result<(), Option<Refused>> {
        if self.dir.len() + self.fixed.len() + 3 >= MAX_LEN {
            return Err(Some(Refused::TooLong));
        }
        self.first = self.dir.clone();
        end_with_separator(&mut self.first);

        let whole = [&self.first[..], &self.fixed].concat();
        if host.status(&whole).is_some_and(|s| s.is_directory) {
            if !self.fixed.is_empty() {
                self.first = whole;
                end_with_separator(&mut self.first);
            }
            return Ok(());
        }

        let tail = tail_start(&self.fixed);
        let mut kept = self.fixed.len();
        if tail > 0 {
            kept = tail - 1;
            // Going up through ".." and on from there is not wanted.
            if self.fixed[..kept] == *b".." || (kept > 2 && self.fixed.starts_with(b"../")) {
                return Err(None);
            }
            self.first.extend_from_slice(&self.fixed[..kept]);
            // Asked about the whole fixed part, not the piece just added:
            // upstream's test.
            if !follows_separator(&self.fixed, self.fixed.len()) {
                self.first.push(filename::SEPARATOR);
            }
        }
        if wildcards {
            self.wildcards
                .splice(..0, self.fixed[kept..].iter().copied());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_cut_at_its_first_plain_semicolon() {
        let cut = |entry: &str| {
            let place = Place::from_entry(entry.as_bytes());
            let text = |bytes: Vec<u8>| String::from_utf8(bytes).expect("text");
            (text(place.dir), place.stop_at.map(text))
        };
        assert_eq!(cut("a/b"), ("a/b".into(), None));
        assert_eq!(cut("a;"), ("a".into(), Some(String::new())));
        assert_eq!(cut("a;b;c"), ("a".into(), Some("b;c".into())));
        assert_eq!(cut(r"a\;b;c"), ("a;b".into(), Some("c".into())));
        assert_eq!(cut(r"a\b"), (r"a\b".into(), None));
    }

    #[test]
    fn the_number_after_stars_becomes_a_byte() {
        let encode = |wildcards: &str| encode_wildcards(wildcards.as_bytes());
        assert_eq!(encode("*"), Ok(b"*".to_vec()));
        assert_eq!(encode("**"), Ok(b"**\x1e".to_vec()));
        assert_eq!(encode("**3/x*"), Ok(b"**\x03/x*".to_vec()));
        assert_eq!(encode("**76"), Ok(b"**L".to_vec()));
        assert_eq!(encode("**0/x"), Ok(b"/x".to_vec()));
        for too_much in ["**255", "**99999999999999999999", "**-3"] {
            assert_eq!(encode(too_much), Ok(b"**\x1e".to_vec()), "{too_much}");
        }
        assert_eq!(encode("**x"), Err(Some(Refused::AfterStars)));
        assert_eq!(encode(&"*/".repeat(3000)), Err(Some(Refused::TooLong)));
    }
}
