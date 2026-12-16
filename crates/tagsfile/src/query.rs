//! What is searched for.

#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::ops::Range;

/// A name, or a regular expression for one.
#[derive(Debug, Clone)]
pub struct Query {
    text: Vec<u8>,
    is_pattern: bool,
    /// What every match starts with. Empty when that is not known.
    head: Range<usize>,
    /// How much of a name counts (`'taglength'`).
    significant: usize,
}

/// How well a name matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct How {
    /// It matches with case as well.
    pub with_case: bool,
    /// Where it matches the regular expression. `None` when it is the text
    /// of the query, letter by letter.
    pub pattern_at: Option<usize>,
}

impl Query {
    /// Search for `name`. Only `significant` bytes of a name count, if that is
    /// not zero.
    pub fn name(name: &[u8], significant: usize) -> Self {
        let significant = limit(significant);
        Query {
            text: name.to_vec(),
            is_pattern: false,
            head: 0..name.len().min(significant),
            significant,
        }
    }

    /// Search for the regular expression `pattern`, which [`Host`](crate::Host)
    /// matches. `magic` tells what is special in it.
    pub fn pattern(pattern: &[u8], magic: bool, significant: usize) -> Self {
        let significant = limit(significant);
        let start = match pattern {
            [b'^', ..] => 1,
            [b'\\', b'<', ..] => 2,
            _ => 0,
        };
        let special: &[u8] = if magic { b".[~*\\$" } else { b"\\$" };
        let plain = pattern[start..].iter().position(|b| special.contains(b));
        let len = match start {
            // It can match anywhere.
            0 => 0,
            _ => plain.unwrap_or(pattern.len() - start).min(significant),
        };
        Query {
            text: pattern.to_vec(),
            is_pattern: true,
            head: start..start + len,
            significant,
        }
    }

    /// Is there a start to bisect a file with?
    pub fn has_head(&self) -> bool {
        !self.head.is_empty()
    }

    /// Is that start only ASCII?
    pub(crate) fn is_head_ascii(&self) -> bool {
        self.text[self.head.clone()].is_ascii()
    }

    /// Where the names that start like a match are from `name`, in a file that
    /// is sorted, with case folded or not.
    pub(crate) fn order(&self, name: &[u8], folded: bool) -> Ordering {
        let head = &self.text[self.head.clone()];
        let len = self.compared(name);
        let (name, start) = (&name[..len], &head[..len.min(head.len())]);
        let order = if folded {
            // What `sort -f` does.
            let upper = |text: &[u8]| text.to_ascii_uppercase();
            upper(name).cmp(&upper(start))
        } else {
            name.cmp(start)
        };
        order.then(len.cmp(&head.len()))
    }

    /// Can `name` match at all? This is what most lines are rejected with.
    pub(crate) fn may_match(&self, name: &[u8]) -> bool {
        let head = &self.text[self.head.clone()];
        let len = self.compared(name);
        if !self.has_head() {
            return true;
        }
        if !self.is_pattern && len != head.len() {
            return false;
        }
        // The case is looked at later.
        let start = &head[..len.min(head.len())];
        if let ([a, ..], [b, ..]) = (name, start)
            && a.is_ascii()
            && b.is_ascii()
            && !a.eq_ignore_ascii_case(b)
        {
            // Most names end here, without a look at what a character is.
            return false;
        }
        name[..len] == *start || unicode::strnicmp_in(&name[..len], start) == 0
    }

    /// How much of `name` there is to compare with the head.
    fn compared(&self, name: &[u8]) -> usize {
        let len = name.len().min(self.significant);
        if self.is_pattern {
            len.min(self.head.len())
        } else {
            len
        }
    }

    /// Does `name` match? `find` looks for the regular expression, with case
    /// ignored or not. The text of one is tried as a name first.
    pub(crate) fn matches(
        &self,
        name: &[u8],
        ignore_case: bool,
        find: impl Fn(bool) -> Option<usize>,
    ) -> Option<How> {
        let significant = &name[..name.len().min(self.significant)];
        let text = &self.text[..self.text.len().min(self.significant)];
        let with_case = significant == text;
        let is_name = with_case
            || ignore_case
                && significant.len() == text.len()
                && unicode::strnicmp_in(significant, text) == 0;
        if is_name {
            return Some(How {
                with_case,
                pattern_at: None,
            });
        }
        if !self.is_pattern {
            return None;
        }
        let at = find(ignore_case)?;
        Some(How {
            with_case: !ignore_case || find(false).is_some(),
            pattern_at: Some(at),
        })
    }
}

/// No limit is written as zero.
fn limit(significant: usize) -> usize {
    if significant == 0 {
        usize::MAX
    } else {
        significant
    }
}
