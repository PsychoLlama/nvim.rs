//! Strings by number, for what attributes hold an index of.

use core::ffi::CStr;
use core::hash::BuildHasherDefault;
use std::collections::HashMap;
use std::ffi::CString;
use std::hash::DefaultHasher;

/// Strings numbered from 0 in the order they came. The same string gets the
/// same number.
#[derive(Debug, Default)]
pub(crate) struct Names {
    names: Vec<CString>,
    ids: HashMap<CString, i32, BuildHasherDefault<DefaultHasher>>,
}

impl Names {
    pub(crate) const fn new() -> Self {
        Self {
            names: Vec::new(),
            ids: HashMap::with_hasher(BuildHasherDefault::new()),
        }
    }

    pub(crate) fn insert(&mut self, name: &CStr) -> i32 {
        if let Some(&id) = self.ids.get(name) {
            return id;
        }
        let id = i32::try_from(self.names.len()).expect("fewer than 2^31 names");
        self.names.push(name.to_owned());
        self.ids.insert(name.to_owned(), id);
        id
    }

    pub(crate) fn get(&self, id: i32) -> Option<&CStr> {
        let name = self.names.get(usize::try_from(id).ok()?)?;
        Some(name)
    }

    pub(crate) fn clear(&mut self) {
        self.names.clear();
        self.ids.clear();
    }
}
