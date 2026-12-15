//! The maps four kinds of entry are, and which key fills which field.
//!
//! A search pattern, a mark, a register and a buffer-list item each travel
//! as a map of one- or two-letter keys. Each has a struct here whose fields
//! are all optional — a reader sees which keys the file gave — and a
//! [`Fields`] table from key to field, which is what the one map reader
//! (`Cursor::keydict`) walks.

#![forbid(unsafe_code)]

use apivalue::{ApiString, Integer};

/// One field of a map, borrowed to be filled.
#[derive(Debug)]
pub(crate) enum Slot<'a> {
    Boolean(&'a mut Option<bool>),
    Integer(&'a mut Option<Integer>),
    String(&'a mut Option<ApiString>),
    Strings(&'a mut Option<Vec<ApiString>>),
}

/// A map with named fields.
pub(crate) trait Fields {
    /// The field `key` names and its number among the map's fields, or
    /// `None` for a key this Nvim has no field for.
    fn field(&mut self, key: &[u8]) -> Option<(usize, Slot<'_>)>;
}

/// The last search pattern and the flags it was used with. Every flag
/// travels under a two-letter `s*` key, named beside it.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct SearchPattern {
    /// Wire key: `sm`.
    pub magic: Option<bool>,
    /// Wire key: `sc`.
    pub smartcase: Option<bool>,
    /// Wire key: `sl`.
    pub has_line_offset: Option<bool>,
    /// Wire key: `se`.
    pub place_cursor_at_end: Option<bool>,
    /// Wire key: `su`.
    pub is_last_used: Option<bool>,
    /// Wire key: `ss`.
    pub is_substitute_pattern: Option<bool>,
    /// Wire key: `sh`.
    pub highlighted: Option<bool>,
    /// Wire key: `sb`.
    pub search_backward: Option<bool>,
    /// Wire key: `so`.
    pub offset: Option<Integer>,
    /// Wire key: `sp`.
    pub pat: Option<ApiString>,
}

impl Fields for SearchPattern {
    fn field(&mut self, key: &[u8]) -> Option<(usize, Slot<'_>)> {
        Some(match key {
            b"sb" => (0, Slot::Boolean(&mut self.search_backward)),
            b"sc" => (1, Slot::Boolean(&mut self.smartcase)),
            b"se" => (2, Slot::Boolean(&mut self.place_cursor_at_end)),
            b"sh" => (3, Slot::Boolean(&mut self.highlighted)),
            b"sl" => (4, Slot::Boolean(&mut self.has_line_offset)),
            b"sm" => (5, Slot::Boolean(&mut self.magic)),
            b"so" => (6, Slot::Integer(&mut self.offset)),
            b"sp" => (7, Slot::String(&mut self.pat)),
            b"ss" => (8, Slot::Boolean(&mut self.is_substitute_pattern)),
            b"su" => (9, Slot::Boolean(&mut self.is_last_used)),
            _ => return None,
        })
    }
}

/// A global mark, local mark, jump or change as its map: a name, a line, a
/// column and a file.
#[derive(Default, Debug)]
pub(crate) struct MarkFields {
    pub(crate) n: Option<Integer>,
    pub(crate) l: Option<Integer>,
    pub(crate) c: Option<Integer>,
    pub(crate) f: Option<ApiString>,
}

impl Fields for MarkFields {
    fn field(&mut self, key: &[u8]) -> Option<(usize, Slot<'_>)> {
        Some(match key {
            b"c" => (0, Slot::Integer(&mut self.c)),
            b"f" => (1, Slot::String(&mut self.f)),
            b"l" => (2, Slot::Integer(&mut self.l)),
            b"n" => (3, Slot::Integer(&mut self.n)),
            _ => return None,
        })
    }
}

/// A register as its map: its lines, whether it is the unnamed one, its
/// motion type, its name and a blockwise register's width.
#[derive(Default, Debug)]
pub(crate) struct RegisterFields {
    pub(crate) rc: Option<Vec<ApiString>>,
    pub(crate) ru: Option<bool>,
    pub(crate) rt: Option<Integer>,
    pub(crate) n: Option<Integer>,
    pub(crate) rw: Option<Integer>,
}

impl Fields for RegisterFields {
    fn field(&mut self, key: &[u8]) -> Option<(usize, Slot<'_>)> {
        Some(match key {
            b"n" => (0, Slot::Integer(&mut self.n)),
            b"rc" => (1, Slot::Strings(&mut self.rc)),
            b"rt" => (2, Slot::Integer(&mut self.rt)),
            b"ru" => (3, Slot::Boolean(&mut self.ru)),
            b"rw" => (4, Slot::Integer(&mut self.rw)),
            _ => return None,
        })
    }
}

/// One buffer of the buffer list as its map: a line, a column and a file.
#[derive(Default, Debug)]
pub(crate) struct BufferFields {
    pub(crate) l: Option<Integer>,
    pub(crate) c: Option<Integer>,
    pub(crate) f: Option<ApiString>,
}

impl Fields for BufferFields {
    fn field(&mut self, key: &[u8]) -> Option<(usize, Slot<'_>)> {
        Some(match key {
            b"c" => (0, Slot::Integer(&mut self.c)),
            b"f" => (1, Slot::String(&mut self.f)),
            b"l" => (2, Slot::Integer(&mut self.l)),
            _ => return None,
        })
    }
}
