//! Looking for a file along `'path'`, `'cdpath'` or `'tags'`.
//!
//! A [`Walk`] looks for a name in one [`Place`] after another and answers a
//! match at a time. Beyond plain wildcards, a place understands two things:
//!
//! - `**` is any number of directories down, and `**3` at most three.
//! - After a `;` come the directories an *upward* search stops at: when there
//!   is nothing below the place, the search starts again one directory higher.
//!
//! A name that says itself where it is ([`is_placed`]) is looked for with
//! [`find_placed`] instead.
//!
//! The file system, wildcards, the current directory and the user's CTRL-C
//! are the caller's, behind [`Host`].

#![forbid(unsafe_code)]

mod place;
mod placed;
mod search;
mod visited;

use filename::Disk;

pub use place::Place;
pub use placed::{find_placed, is_placed};

use search::Search;

/// The longest name there is, with room for a NUL after it. A search gives up
/// on a longer one rather than cut it.
const MAX_LEN: usize = 4096;

/// How deep a search goes below one place, whatever its `**` allows.
const MAX_DEPTH: u32 = 100;

/// What there is under a name.
#[derive(Debug)]
pub struct Status<File> {
    /// Which file it is, whatever its name.
    pub file: File,
    /// Is it a directory?
    pub is_directory: bool,
}

/// What a search needs from its surroundings.
pub trait Host: Disk {
    /// What `name` leads to, or `None` when there is nothing.
    fn status(&self, name: &[u8]) -> Option<Status<Self::File>>;

    /// The full name of `name`, or `name` when it has none. A name that is
    /// absolute already is only resolved when `force` is set.
    fn full_name(&self, name: &[u8], force: bool) -> Vec<u8>;

    /// The current directory, unless the system will not say.
    fn current_dir(&self) -> Option<Vec<u8>>;

    /// The directories that `patterns` match, all in one list.
    fn expand(&self, patterns: &[&[u8]]) -> Vec<Vec<u8>>;

    /// Does case make no difference in a file name?
    fn ignore_case(&self) -> bool;

    /// Look whether the user wants to stop. Asked at every directory.
    fn interrupted(&self) -> bool;

    /// A place was passed over, and why.
    fn refused(&self, why: Refused);
}

/// Why a place cannot be searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Its name is too long.
    TooLong,
    /// Something other than a separator follows a `**`.
    AfterStars,
}

/// What a search accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Anything but a directory.
    File,
    /// Only a directory.
    Directory,
    /// Both.
    Any,
}

impl Kind {
    fn accepts<File>(self, status: &Status<File>) -> bool {
        match self {
            Kind::File => !status.is_directory,
            Kind::Directory => status.is_directory,
            Kind::Any => true,
        }
    }
}

/// How to look. It may change between one match and the next.
#[derive(Debug)]
pub struct Settings<'a> {
    /// What to accept.
    pub kind: Kind,
    /// The file that a place starting with `./` is relative to. Without one it
    /// is relative to the current directory.
    pub relative_to: Option<&'a [u8]>,
    /// What to try after the name when the name alone is not there:
    /// `'suffixesadd'`.
    pub suffixes: &'a [Vec<u8>],
}

/// The places left to look in, and the search in the present one.
///
/// It goes from place to place with the list of files already answered, so a
/// file is answered once however many places lead to it.
#[derive(Debug)]
pub struct Walk<File> {
    places: std::vec::IntoIter<Place>,
    search: Search<File>,
    /// Is `search` in the middle of a place?
    searching: bool,
}

impl<File: PartialEq> Walk<File> {
    /// A walk over `places`, in their order.
    pub fn new(places: Vec<Place>) -> Walk<File> {
        Walk {
            places: places.into_iter(),
            search: Search::default(),
            searching: false,
        }
    }

    /// The next match, or `None` when there are no more.
    pub fn next(
        &mut self,
        settings: &Settings<'_>,
        host: &impl Host<File = File>,
    ) -> Option<Vec<u8>> {
        loop {
            if self.searching {
                if let Some(found) = self.search.next(settings, host) {
                    return Some(found);
                }
                self.searching = false;
            }
            let Some(place) = self.places.next() else {
                self.search = Search::default();
                return None;
            };
            match self.search.start(&place, settings.relative_to, host) {
                Ok(()) => self.searching = true,
                Err(why) => {
                    // What was visited goes with it, as upstream has it.
                    self.search = Search::default();
                    if let Some(why) = why {
                        host.refused(why);
                    }
                }
            }
        }
    }
}

/// `name` is a URL, or absolute.
fn is_full(name: &[u8]) -> bool {
    filename::is_url(name) || filename::is_absolute(name)
}

/// Add a separator to `name` unless it ends in one.
fn end_with_separator(name: &mut Vec<u8>) {
    if !name.last().is_some_and(|&b| filename::is_separator(b)) {
        name.push(filename::SEPARATOR);
    }
}

/// Append `suffix` to `name`, as much of it as there is room for.
fn push_suffix(name: &mut Vec<u8>, suffix: &[u8]) {
    let room = (MAX_LEN - 1).saturating_sub(name.len());
    name.extend_from_slice(&suffix[..suffix.len().min(room)]);
}
