//! Where a search has been already, so that links and directories that contain
//! themselves cannot make it go in circles, and no file is answered twice.
//!
//! Files compare by identity and not by name. Directories count as different
//! when different wildcards are left to look for below them.

#![forbid(unsafe_code)]

use std::cmp::Ordering;

use filename::is_url;
use unicode::strcmp_ic_in;

/// Do two names mean the same, as far as their text tells? In a URL a
/// separator at the end has a meaning.
pub(crate) fn same_name(ignore_case: bool, a: &[u8], b: &[u8]) -> bool {
    (a.len() == b.len() || !(is_url(a) || is_url(b)))
        && filename::compare(ignore_case, a, b, None) == Ordering::Equal
}

/// How something visited is told from other things.
#[derive(Debug)]
pub(crate) enum Identity<File> {
    File(File),
    Url(Vec<u8>),
}

impl<File: PartialEq> Identity<File> {
    /// What `name` is: a URL by its text, and anything else by what `file`
    /// answers. `None` when there is nothing.
    pub(crate) fn of(name: &[u8], file: impl FnOnce() -> Option<File>) -> Option<Identity<File>> {
        if is_url(name) {
            Some(Identity::Url(name.to_vec()))
        } else {
            file().map(Identity::File)
        }
    }

    fn is(&self, other: &Identity<File>, ignore_case: bool) -> bool {
        match (self, other) {
            (Identity::File(a), Identity::File(b)) => a == b,
            (Identity::Url(a), Identity::Url(b)) => same_name(ignore_case, a, b),
            _ => false,
        }
    }
}

/// What was visited, and the wildcards left then.
#[derive(Debug)]
pub(crate) struct Visited<File>(Vec<(Identity<File>, Vec<u8>)>);

impl<File: PartialEq> Visited<File> {
    /// Note a visit to `what` with `wildcards` left. Is it the first?
    pub(crate) fn add(
        &mut self,
        what: Identity<File>,
        wildcards: &[u8],
        ignore_case: bool,
    ) -> bool {
        let wildcards = without_depths(wildcards);
        let known = self.0.iter().any(|(seen, left)| {
            seen.is(&what, ignore_case) && strcmp_ic_in(ignore_case, left, &wildcards) == 0
        });
        if !known {
            self.0.push((what, wildcards));
        }
        !known
    }
}

/// `wildcards` with the depth after each `**` made the same: how much further
/// down to go does not make it another search.
fn without_depths(wildcards: &[u8]) -> Vec<u8> {
    let mut same = wildcards.to_vec();
    for at in 2..same.len() {
        if same[at - 2..at] == *b"**" {
            same[at] = 1;
        }
    }
    same
}

/// The visits made looking for one name.
#[derive(Debug)]
pub(crate) struct Visits<File> {
    name: Vec<u8>,
    /// Files answered.
    pub(crate) files: Visited<File>,
    /// Directories searched.
    pub(crate) dirs: Visited<File>,
}

/// The visits made for every name looked for. With `'tags'` set to
/// `./**/tags,./**/TAGS,**/tags` the third search goes on with what the first
/// visited, but not the second.
#[derive(Debug)]
pub(crate) struct AllVisits<File>(Vec<Visits<File>>);

impl<File> Default for AllVisits<File> {
    fn default() -> Self {
        AllVisits(Vec::new())
    }
}

impl<File> AllVisits<File> {
    /// Take out the visits made for `name`.
    pub(crate) fn take(&mut self, name: &[u8], ignore_case: bool) -> Visits<File> {
        let known = self
            .0
            .iter()
            .position(|visits| same_name(ignore_case, name, &visits.name));
        match known {
            Some(at) => self.0.swap_remove(at),
            None => Visits {
                name: name.to_vec(),
                files: Visited(Vec::new()),
                dirs: Visited(Vec::new()),
            },
        }
    }

    /// Keep `visits` for a later search for the same name.
    pub(crate) fn keep(&mut self, visits: Visits<File>) {
        self.0.push(visits);
    }
}
