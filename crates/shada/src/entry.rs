//! What a ShaDa file holds: the entries, their kinds and their defaults.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_char};
use std::ffi::CString;
use std::rc::Rc;

use apivalue::{ApiDict, ApiString};
use pos::{ColNr, LineNr, Pos};

use crate::MOTION_CHARWISE;
use crate::fields::SearchPattern;

/// When an entry was made: seconds since the epoch, as the file holds it.
pub type Timestamp = u64;

/// A ShaDa entry's extra data: the map keys or array elements of an entry
/// that this Nvim has no field for, kept as the msgpack they arrived as so
/// that the next write can put them back verbatim.
///
/// `items` counts the keys (each with its value) or elements; `bytes` is
/// their encodings, back to back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extra {
    items: u32,
    bytes: Vec<u8>,
}

impl Extra {
    /// Extra data of `items` items encoded as `bytes`.
    pub fn from_parts(items: u32, bytes: Vec<u8>) -> Extra {
        Extra { items, bytes }
    }

    /// How many keys or elements this holds.
    pub fn items(&self) -> u32 {
        self.items
    }

    /// Their encodings, back to back.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Append one more item's encoding, starting the extra data on the
    /// first one.
    pub fn push(extra: &mut Option<Extra>, item: &[u8]) {
        let extra = extra.get_or_insert_with(|| Extra::from_parts(0, Vec::new()));
        extra.items += 1;
        extra.bytes.extend_from_slice(item);
    }
}

/// What a ShaDa file holds, by the number the format writes for each kind.
pub mod kind {
    pub const HEADER: u64 = 1;
    pub const SEARCH_PATTERN: u64 = 2;
    pub const SUB_STRING: u64 = 3;
    pub const HISTORY_ENTRY: u64 = 4;
    pub const REGISTER: u64 = 5;
    pub const VARIABLE: u64 = 6;
    pub const GLOBAL_MARK: u64 = 7;
    pub const JUMP: u64 = 8;
    pub const BUFFER_LIST: u64 = 9;
    pub const LOCAL_MARK: u64 = 10;
    pub const CHANGE: u64 = 11;
    /// The largest kind this Nvim knows. Anything above it is an unknown
    /// entry, kept only to be written back out.
    pub const LAST: u64 = CHANGE;
}

/// Which kinds of entry a read wants, one bit per kind (`1 << kind`), plus
/// one for the kinds this Nvim does not know.
pub type ReadKinds = u32;

/// The bit for one known kind.
pub const fn want(kind: u64) -> ReadKinds {
    1 << kind
}

/// Entries of a kind this Nvim does not know.
pub const WANT_UNKNOWN: ReadKinds = 1 << 12;
/// The kinds no `'shada'` setting turns off: the two patterns and the jump
/// list.
pub const WANT_ALWAYS: ReadKinds =
    want(kind::SEARCH_PATTERN) | want(kind::SUB_STRING) | want(kind::JUMP);

/// The low byte of `n`: what C keeps when it stores a wider integer in a
/// `char`, which is what the file's names, motions and history types are.
pub fn low_byte(n: impl Into<i64>) -> u8 {
    n.into().to_le_bytes()[0]
}

/// How writing went.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WriteStatus {
    Successful,
    /// The old file turned out not to be ShaDa, so it is left alone.
    ReadNotShada,
    /// The file could not be written.
    Error,
    /// One entry could not be written; the rest of the file is still good.
    IgnError,
}

/// One ShaDa entry: when it was made, what it holds, and the extra data it
/// carried that this Nvim has no field for.
#[derive(Debug)]
pub struct Entry<V> {
    pub timestamp: Timestamp,
    pub data: EntryData<V>,
    pub extra: Option<Extra>,
}

impl<V> Entry<V> {
    /// An empty slot: what a merger's arrays are filled with.
    pub const MISSING: Self = Entry {
        timestamp: 0,
        data: EntryData::Missing,
        extra: None,
    };

    /// An entry with no extra data.
    pub fn new(timestamp: Timestamp, data: EntryData<V>) -> Self {
        Entry {
            timestamp,
            data,
            extra: None,
        }
    }

    /// Which kind of entry this is — the number the format writes for it.
    /// An unknown entry answers the kind it arrived as.
    pub fn kind(&self) -> u64 {
        self.data.kind()
    }

    /// Whether this is an empty slot.
    pub fn is_missing(&self) -> bool {
        matches!(self.data, EntryData::Missing)
    }
}

/// One entry's payload, and by which variant it is, the kind of entry.
#[derive(Debug)]
pub enum EntryData<V> {
    /// No entry at all: an empty slot in a merger's arrays.
    Missing,
    Header(ApiDict),
    SearchPattern(SearchPattern),
    /// The last `:substitute` replacement string.
    SubString(CString),
    HistoryEntry(HistoryItem),
    Register(Register),
    Variable(GlobalVar<V>),
    GlobalMark(FileMark),
    Jump(FileMark),
    BufferList(Vec<BufferListItem>),
    LocalMark(FileMark),
    Change(FileMark),
    /// An entry of a kind this Nvim does not know, kept byte for byte so
    /// that writing the file back does not lose it.
    Unknown(UnknownItem),
}

impl<V> EntryData<V> {
    /// The number the format writes for this kind of entry.
    pub fn kind(&self) -> u64 {
        match self {
            EntryData::Missing => 0,
            EntryData::Header(_) => kind::HEADER,
            EntryData::SearchPattern(_) => kind::SEARCH_PATTERN,
            EntryData::SubString(_) => kind::SUB_STRING,
            EntryData::HistoryEntry(_) => kind::HISTORY_ENTRY,
            EntryData::Register(_) => kind::REGISTER,
            EntryData::Variable(_) => kind::VARIABLE,
            EntryData::GlobalMark(_) => kind::GLOBAL_MARK,
            EntryData::Jump(_) => kind::JUMP,
            EntryData::BufferList(_) => kind::BUFFER_LIST,
            EntryData::LocalMark(_) => kind::LOCAL_MARK,
            EntryData::Change(_) => kind::CHANGE,
            EntryData::Unknown(item) => item.kind,
        }
    }

    /// The mark a global mark, local mark, jump or change entry carries.
    pub fn filemark(&self) -> &FileMark {
        match self {
            EntryData::GlobalMark(mark)
            | EntryData::Jump(mark)
            | EntryData::LocalMark(mark)
            | EntryData::Change(mark) => mark,
            other => unreachable!("shada: entry type {} carries no mark", other.kind()),
        }
    }

    /// [`Self::filemark`], to write to.
    pub fn filemark_mut(&mut self) -> &mut FileMark {
        match self {
            EntryData::GlobalMark(mark)
            | EntryData::Jump(mark)
            | EntryData::LocalMark(mark)
            | EntryData::Change(mark) => mark,
            other => unreachable!("shada: entry type {} carries no mark", other.kind()),
        }
    }

    /// The line a history entry carries.
    pub fn history(&self) -> &HistoryItem {
        match self {
            EntryData::HistoryEntry(item) => item,
            other => unreachable!("shada: entry type {} is not a history entry", other.kind()),
        }
    }
}

/// One buffer of the buffer list: its file and where its cursor was.
#[derive(Debug)]
pub struct BufferListItem {
    pub pos: Pos,
    pub fname: CString,
    pub extra: Option<Extra>,
}

/// An entry of a kind this Nvim does not know.
#[derive(Debug)]
pub struct UnknownItem {
    /// The kind it arrived as.
    pub kind: u64,
    /// Its payload, as it arrived.
    pub contents: Vec<u8>,
}

/// One global variable.
#[derive(Debug)]
pub struct GlobalVar<V> {
    pub name: CString,
    pub value: V,
}

/// One register: its name, how it is put back, and its lines.
#[derive(Debug)]
pub struct Register {
    pub name: c_char,
    /// The `rt` byte as the file holds it: a reader may find any value.
    pub motion: u8,
    pub contents: Vec<ApiString>,
    pub is_unnamed: bool,
    /// The width of a blockwise register; 0 for the other two.
    pub width: usize,
}

/// One history line.
#[derive(Debug)]
pub struct HistoryItem {
    pub histtype: u8,
    /// Shared with the history table when the line is the editor's own.
    pub text: Rc<CStr>,
    /// The character the search was started with; search history only.
    pub sep: u8,
}

/// A global mark, local mark, jump or change.
#[derive(Debug)]
pub struct FileMark {
    /// The mark's letter; NUL for a jump or a change.
    pub name: c_char,
    pub mark: Pos,
    pub fname: CString,
}

/// Where a mark the file does not place sits: line 1, column 0.
pub const DEFAULT_POS: Pos = Pos {
    lnum: LineNr::ONE,
    col: ColNr::ZERO,
    coladd: 0,
};

/// What a search-pattern entry's fields default to. A pattern is magic and
/// was the last one used unless the file says otherwise. Only `pat` starts
/// out unset: a search-pattern entry that names no pattern is malformed, and
/// `None` is how the parser sees that.
pub const DEFAULT_SEARCH_PATTERN: SearchPattern = SearchPattern {
    magic: Some(true),
    smartcase: Some(false),
    has_line_offset: Some(false),
    place_cursor_at_end: Some(false),
    is_last_used: Some(true),
    is_substitute_pattern: Some(false),
    highlighted: Some(false),
    search_backward: Some(false),
    offset: Some(0),
    pat: None,
};

/// What a register entry defaults to: charwise, unnamed, no width.
pub(crate) const DEFAULT_REGISTER: Register = Register {
    name: 0,
    motion: MOTION_CHARWISE,
    contents: Vec::new(),
    is_unnamed: false,
    width: 0,
};

/// The name a mark entry of this kind has when the file does not give one:
/// a jump and a change have none, while a global or local mark the file does
/// not name is the `"` one.
pub(crate) const fn default_mark_name(kind: u64) -> c_char {
    match kind {
        kind::GLOBAL_MARK | kind::LOCAL_MARK => b'"'.cast_signed(),
        _ => 0,
    }
}
