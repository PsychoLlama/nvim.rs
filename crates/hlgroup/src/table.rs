//! The group table: names, ids, and the links between them.
//!
//! Every highlight group is an entry in one `Vec`, and its id is that entry's
//! index plus one; 0 is the id no group has, which callers read as "no
//! highlight". [`Groups::check`] is the way in -- it interns a name, adding a
//! group if it is new -- and [`Groups::find`]/[`Groups::name`] are the two
//! directions of the lookup.
//!
//! A group's names are leaked `CStr`s: upstream kept them in an arena that is
//! never freed, because a group, once added, is never removed.

#![forbid(unsafe_code)]

use core::ffi::CStr;
use std::collections::HashMap;
use std::ffi::CString;
use std::hash::{BuildHasherDefault, DefaultHasher};

use crate::error::NameError;
use crate::group::{Group, Origin};
use crate::{MAX_HL_ID, MAX_SYN_NAME};

/// Small keys, never iterated, so a fixed-seed hasher is enough and is
/// constructible in a `static`.
type Ids = HashMap<&'static CStr, i32, BuildHasherDefault<DefaultHasher>>;

/// The groups in id order, and the lookup from uppercased name to id.
#[derive(Debug)]
pub struct Groups<O> {
    entries: Vec<Group<O>>,
    ids: Ids,
}

/// What [`Groups::check`] did.
#[derive(Debug)]
pub struct Checked {
    /// The group's id, or why the name could not be added.
    pub id: Result<i32, NameError>,
    /// Why parents of an `@nested.group` could not be added, outermost
    /// first. The child is added without one, as upstream does, and the
    /// caller says why, before anything about the child.
    pub parent_refused: Vec<NameError>,
}

impl<O: Origin> Default for Groups<O> {
    fn default() -> Self {
        Self::new()
    }
}

impl<O: Origin> Groups<O> {
    /// No groups.
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            ids: HashMap::with_hasher(BuildHasherDefault::new()),
        }
    }

    /// The number of groups, which is also the highest id.
    pub fn len(&self) -> i32 {
        i32::try_from(self.entries.len()).expect("the table holds at most MAX_HL_ID groups")
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The index of id `id`, if it names a group.
    fn index(&self, id: i32) -> Option<usize> {
        let index = usize::try_from(id.checked_sub(1)?).ok()?;
        (index < self.entries.len()).then_some(index)
    }

    /// The group with id `id`, if there is one.
    pub fn get(&self, id: i32) -> Option<&Group<O>> {
        self.index(id).map(|at| &self.entries[at])
    }

    /// The group with id `id`.
    ///
    /// # Panics
    /// If `id` names no group: the caller had it from this table.
    pub fn group(&self, id: i32) -> &Group<O> {
        self.get(id).expect("a group id the table gave out")
    }

    /// The group with id `id`, to change.
    ///
    /// # Panics
    /// If `id` names no group: the caller had it from this table.
    pub fn group_mut(&mut self, id: i32) -> &mut Group<O> {
        let at = self.index(id).expect("a group id the table gave out");
        &mut self.entries[at]
    }

    /// The name of the group with id `id`, or `""` for an id that names none.
    pub fn name(&self, id: i32) -> &'static CStr {
        self.get(id).map_or(c"", |group| group.name)
    }

    /// The id of the group `name` spells, ignoring case, or 0. An over-long
    /// name cannot have been added, so it cannot be found either.
    pub fn find(&self, name: &[u8]) -> i32 {
        if name.is_empty() || name.len() > MAX_SYN_NAME {
            return 0;
        }
        let key = upper_key(name);
        self.ids.get(key.as_c_str()).copied().unwrap_or(0)
    }

    /// The id of the group `name` spells, adding it if it does not exist yet.
    ///
    /// `printable` says whether a byte of a name may be shown, which the
    /// editor's `'isprint'` decides. `.` and `@` are allowed because
    /// treesitter capture names use them; a `@nested.group` also records
    /// `@nested` as its parent, adding that too, so that a cleared child can
    /// fall back to it.
    pub fn check(&mut self, name: &[u8], printable: &impl Fn(u8) -> bool) -> Checked {
        if name.len() > MAX_SYN_NAME {
            return Checked {
                id: Err(NameError::TooLong),
                parent_refused: Vec::new(),
            };
        }
        match self.find(name) {
            0 => self.insert(name, printable),
            id => Checked {
                id: Ok(id),
                parent_refused: Vec::new(),
            },
        }
    }

    /// Adds a group named `name`; see [`Self::check`].
    fn insert(&mut self, name: &[u8], printable: &impl Fn(u8) -> bool) -> Checked {
        let refused = |why| Checked {
            id: Err(why),
            parent_refused: Vec::new(),
        };
        for &byte in name {
            if !printable(byte) {
                return refused(NameError::Unprintable);
            }
            if !byte.is_ascii_alphanumeric() && !matches!(byte, b'_' | b'.' | b'@' | b'-') {
                return refused(NameError::InvalidChar);
            }
        }

        let mut parent = 0;
        let mut parent_refused = Vec::new();
        if name.len() > 1
            && name[0] == b'@'
            && let Some(at) = name.iter().rposition(|&b| b == b'.')
        {
            // It can add a group of its own, so it happens before this one is
            // appended.
            let checked = self.check(&name[..at], printable);
            parent_refused = checked.parent_refused;
            match checked.id {
                Ok(id) => parent = id,
                Err(why) => parent_refused.push(why),
            }
        }

        if self.len() >= MAX_HL_ID {
            return Checked {
                id: Err(NameError::TooManyGroups),
                parent_refused,
            };
        }

        let group = Group::new(intern(name), intern(&name.to_ascii_uppercase()), parent);
        if self.entries.is_empty() {
            // 265 builtin groups, always used, plus some room.
            self.entries.reserve(300);
        }
        let name_u = group.name_u;
        self.entries.push(group);
        let id = self.len();
        self.ids.insert(name_u, id);
        Checked {
            id: Ok(id),
            parent_refused,
        }
    }

    /// The next group on `id`'s chain: the one it links to, or for a cleared
    /// `@nested.group` its parent. `None` when `id` carries its own
    /// attributes.
    ///
    /// The chain is followed one step at a time because the editor puts a
    /// namespace's own links in front of each step, and a namespace can run
    /// code that defines groups.
    pub fn next_in_chain(&self, id: i32) -> Option<i32> {
        let group = self.group(id);
        if group.link > 0 && group.link <= self.len() {
            Some(group.link)
        } else if group.cleared && group.parent > 0 {
            Some(group.parent)
        } else {
            None
        }
    }

    /// Replaces the entries from `keep` on with `count` all-zero scratch
    /// ones, to be given ids, and so attributes, for a moment; see
    /// [`Group::with_difference`].
    pub fn open_scratch(&mut self, keep: i32, count: usize) {
        let keep = usize::try_from(keep).expect("a count of groups");
        self.entries.truncate(keep);
        self.entries.resize(keep + count, Group::ZEROED);
    }

    /// Gives the scratch entries back.
    pub fn close_scratch(&mut self, keep: i32) {
        self.entries
            .truncate(usize::try_from(keep).expect("a count of groups"));
    }
}

/// Leaks `name` as a `&'static CStr`, as upstream's never-freed arena did.
fn intern(name: &[u8]) -> &'static CStr {
    let owned = CString::new(name).expect("group names carry no NUL");
    Box::leak(owned.into_boxed_c_str())
}

/// The key a group is looked up by: its name, ASCII-uppercased.
///
/// A NUL inside `name` truncates, which is what upstream's
/// `vim_memcpy_up` + `map_get(cstr_t, ...)` pair amounts to -- the copy keeps
/// every byte but the hash stops at the first NUL. Such a name is refused
/// by [`Groups::check`] anyway, so this only affects a failed lookup.
fn upper_key(name: &[u8]) -> CString {
    let mut key = name.to_ascii_uppercase();
    key.truncate(key.iter().position(|&b| b == 0).unwrap_or(key.len()));
    CString::new(key).expect("truncated at the first NUL")
}
