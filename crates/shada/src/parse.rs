//! Parsing one ShaDa entry's payload.
//!
//! `unpack` has read the entry's type, timestamp and length and handed the
//! bytes over as a [`Cursor`]; the function here for that type turns them
//! into a [`Entry`]. Anything in the payload this Nvim has no field for
//! is collected as extra data, which travels with the entry and is written
//! back out unchanged.

#![forbid(unsafe_code)]

use apivalue::{ApiDict, Integer};
use core::ffi::CStr;
use msgpack::claim::claimed_capacity;
use pos::{ColNr, LineNr};
use std::ffi::CString;
use std::rc::Rc;

use crate::entry::{
    BufferListItem, DEFAULT_POS, DEFAULT_REGISTER, DEFAULT_SEARCH_PATTERN, Entry, EntryData, Extra,
    FileMark, GlobalVar, HistoryItem, Register, default_mark_name, kind, low_byte,
};
use crate::error::{EntryFault, Error, Keyed};
use crate::fields::{BufferFields, MarkFields, RegisterFields};
use crate::unpack::{Cursor, Header, Parsed};
use crate::{BLOB_TAG, SEARCH_HISTORY, Value};

/// The low 32 bits of `n`, wrapping: what C's `(int)` cast keeps, which is
/// what a line or column number in a file is read through.
fn low_int(n: Integer) -> i32 {
    let [a, b, c, d, ..] = n.to_le_bytes();
    i32::from_le_bytes([a, b, c, d])
}

/// A parse failure: the entry is dropped, with what to say about it --
/// `None` for a value msgpack could not step over, which upstream drops
/// without a word.
#[derive(Debug)]
pub(crate) struct Malformed(pub(crate) Option<Error>);

/// The `E575` for an entry at `pos` that says something it cannot.
fn fault(fault: EntryFault, pos: u64) -> Malformed {
    Malformed(Some(Error::Entry(fault, pos)))
}

/// The `E575` for an entry at `pos` whose map did not read as its keyset.
fn keyed(entry: Keyed, pos: u64, why: Option<CString>) -> Malformed {
    Malformed(Some(Error::Keyed(Box::new((entry, pos, why)))))
}

/// A file name, mark name or variable name as C reads it: up to its first
/// NUL.
fn c_string(bytes: &[u8]) -> CString {
    let text = bytes.split(|&b| b == 0).next().unwrap_or(&[]);
    CString::new(text).expect("cut at the first NUL")
}

/// Parse the payload of an entry whose type this Nvim knows.
pub(crate) fn parse_known<V: Value>(
    header: &Header,
    cursor: &mut Cursor,
) -> Result<Entry<V>, Malformed> {
    // Map keys this Nvim does not know, and trailing array elements, are
    // collected here and written back out with the entry.
    let mut extra: Option<Extra> = None;
    let pos = header.fpos;

    // Each parser answers the payload, and how many elements of an array
    // entry are left for `extra` once the ones this Nvim understands have
    // been taken.
    let (data, trailing) = match header.kind {
        kind::HEADER => {
            // Only checked to be well formed, which is what tells a damaged
            // ShaDa file from another file when writing; its contents are
            // for anyone reading the file by hand.
            if cursor.skip() != Parsed::Ok {
                return Err(Malformed(None));
            }
            (EntryData::Header(ApiDict::new()), 0)
        }
        kind::SEARCH_PATTERN => parse_search_pattern(pos, cursor, &mut extra)?,
        kind::CHANGE | kind::JUMP | kind::GLOBAL_MARK | kind::LOCAL_MARK => {
            parse_mark(header, cursor, &mut extra)?
        }
        kind::REGISTER => parse_register(pos, cursor, &mut extra)?,
        kind::HISTORY_ENTRY => parse_history(pos, cursor)?,
        kind::VARIABLE => parse_variable(pos, cursor)?,
        kind::SUB_STRING => parse_sub_string(pos, cursor)?,
        kind::BUFFER_LIST => parse_buffer_list(pos, cursor)?,
        other => unreachable!("shada: entry type {other} is not read here"),
    };

    for _ in 0..trailing {
        let item_start = cursor.rest();
        if cursor.skip() != Parsed::Ok {
            return Err(Malformed(None));
        }
        let used = item_start.len() - cursor.left();
        Extra::push(&mut extra, &item_start[..used]);
    }
    if cursor.left() != 0 {
        return Err(fault(EntryFault::ItemExtraBytes, pos));
    }
    Ok(Entry {
        timestamp: header.timestamp,
        data,
        extra,
    })
}

/// What one parser answers: the payload, and how many array elements are
/// left over for the extra data.
type Parsed2<V> = Result<(EntryData<V>, usize), Malformed>;

/// The last search pattern, as a map of the two-letter `s*` keys.
fn parse_search_pattern<V: Value>(
    pos: u64,
    cursor: &mut Cursor,
    extra: &mut Option<Extra>,
) -> Parsed2<V> {
    let mut it = DEFAULT_SEARCH_PATTERN;
    if let Err(why) = cursor.keydict(&mut it, extra) {
        return Err(keyed(Keyed::SearchPattern, pos, why));
    }
    if it.pat.is_none() {
        return Err(fault(EntryFault::PatternWithoutPattern, pos));
    }
    Ok((EntryData::SearchPattern(it), 0))
}

/// A global mark, local mark, jump or change: all four are the same map.
fn parse_mark<V: Value>(
    header: &Header,
    cursor: &mut Cursor,
    extra: &mut Option<Extra>,
) -> Parsed2<V> {
    let pos = header.fpos;
    let mut it = MarkFields::default();
    if let Err(why) = cursor.keydict(&mut it, extra) {
        return Err(keyed(Keyed::Mark, pos, why));
    }

    let mut name = default_mark_name(header.kind);
    if let Some(n) = it.n {
        if header.kind == kind::JUMP || header.kind == kind::CHANGE {
            return Err(fault(EntryFault::MarkWithN, pos));
        }
        name = low_byte(n).cast_signed();
    }
    let mut mark = DEFAULT_POS;
    if let Some(lnum) = it.l {
        mark.lnum = LineNr::new(low_int(lnum));
    }
    if let Some(col) = it.c {
        mark.col = ColNr::new(low_int(col));
    }
    let Some(fname) = it.f.as_ref().map(|f| c_string(f.as_bytes())) else {
        return Err(fault(EntryFault::MarkWithoutFile, pos));
    };
    if mark.lnum <= LineNr::ZERO {
        return Err(fault(EntryFault::MarkLine, pos));
    }
    if mark.col < ColNr::ZERO {
        return Err(fault(EntryFault::MarkColumn, pos));
    }
    let mark = FileMark { name, mark, fname };
    let data = match header.kind {
        kind::GLOBAL_MARK => EntryData::GlobalMark(mark),
        kind::JUMP => EntryData::Jump(mark),
        kind::LOCAL_MARK => EntryData::LocalMark(mark),
        _ => EntryData::Change(mark),
    };
    Ok((data, 0))
}

/// One register: a name, a motion type, a width and the lines in it.
fn parse_register<V: Value>(
    pos: u64,
    cursor: &mut Cursor,
    extra: &mut Option<Extra>,
) -> Parsed2<V> {
    let mut it = RegisterFields::default();
    if let Err(why) = cursor.keydict(&mut it, extra) {
        return Err(keyed(Keyed::Register, pos, why));
    }
    let contents = it.rc.take().unwrap_or_default();
    if contents.is_empty() {
        return Err(fault(EntryFault::RegisterWithoutContents, pos));
    }
    let mut reg = Register {
        contents,
        ..DEFAULT_REGISTER
    };
    if let Some(is_unnamed) = it.ru {
        reg.is_unnamed = is_unnamed;
    }
    if let Some(motion) = it.rt {
        reg.motion = low_byte(motion);
    }
    if let Some(name) = it.n {
        reg.name = low_byte(name).cast_signed();
    }
    if let Some(width) = it.rw {
        // A negative width wraps, as C's conversion to `size_t` does.
        reg.width = usize::try_from(width.cast_unsigned()).unwrap_or(usize::MAX);
    }
    Ok((EntryData::Register(reg), 0))
}

/// One history line: `[type, text]`, plus a separator for search history.
fn parse_history<V: Value>(pos: u64, cursor: &mut Cursor) -> Parsed2<V> {
    let len = cursor.array().filter(|&len| len >= 2);
    let Some(len) = len else {
        return Err(fault(EntryFault::HistoryNotArray, pos));
    };
    let Some(hist_type) = cursor.integer() else {
        return Err(fault(EntryFault::HistoryType, pos));
    };
    let Some(text) = cursor.string() else {
        return Err(fault(EntryFault::HistoryString, pos));
    };
    let Ok(text) = CString::new(text).map(Rc::<CStr>::from) else {
        return Err(fault(EntryFault::HistoryNul, pos));
    };

    let histtype = low_byte(hist_type);
    let is_search = histtype == SEARCH_HISTORY;
    let mut sep = 0;
    if is_search {
        if len < 3 {
            return Err(fault(EntryFault::SearchHistoryWithoutSeparator, pos));
        }
        let Some(read) = cursor.integer() else {
            return Err(fault(EntryFault::SearchHistorySeparatorType, pos));
        };
        sep = low_byte(read);
    }
    let item = HistoryItem {
        histtype,
        text,
        sep,
    };
    Ok((
        EntryData::HistoryEntry(item),
        len - 2 - usize::from(is_search),
    ))
}

/// One global variable: `[name, value]`, with a trailing type tag when the
/// value is a Blob (which is otherwise indistinguishable from a String).
fn parse_variable<V: Value>(pos: u64, cursor: &mut Cursor) -> Parsed2<V> {
    let Some(len) = cursor.array().filter(|&len| len >= 2) else {
        return Err(fault(EntryFault::VariableNotArray, pos));
    };
    let Some(name) = cursor.string() else {
        return Err(fault(EntryFault::VariableNameType, pos));
    };
    let name = c_string(name);

    let mut is_blob = false;
    let value = if let Some(binval) = cursor.string() {
        if len > 2 {
            if cursor.integer() != Some(BLOB_TAG) {
                return Err(fault(EntryFault::VariableType, pos));
            }
            is_blob = true;
        }
        V::from_string(binval, is_blob)
    } else {
        cursor
            .value()
            .map_err(|_| fault(EntryFault::VariableValue, pos))?
    };
    let var = GlobalVar { name, value };
    Ok((EntryData::Variable(var), len - 2 - usize::from(is_blob)))
}

/// The last `:substitute` replacement string: a one-element array.
fn parse_sub_string<V: Value>(pos: u64, cursor: &mut Cursor) -> Parsed2<V> {
    let Some(len) = cursor.array().filter(|&len| len >= 1) else {
        return Err(fault(EntryFault::SubNotArray, pos));
    };
    let Some(sub) = cursor.string() else {
        return Err(fault(EntryFault::SubType, pos));
    };
    Ok((EntryData::SubString(c_string(sub)), len - 1))
}

/// The buffer list: an array of maps, one per buffer, each a file name and
/// the cursor position in it.
fn parse_buffer_list<V: Value>(pos: u64, cursor: &mut Cursor) -> Parsed2<V> {
    let Some(len) = cursor.array() else {
        return Err(fault(EntryFault::BufferListNotArray, pos));
    };
    // Each item is a map, at least one byte of the entry.
    let mut items = Vec::with_capacity(claimed_capacity(len, cursor.left(), 1));
    for _ in 0..len {
        let mut it = BufferFields::default();
        let mut extra = None;
        if let Err(why) = cursor.keydict(&mut it, &mut extra) {
            return Err(keyed(Keyed::BufferList, pos, why));
        }
        let mut at = DEFAULT_POS;
        if let Some(lnum) = it.l {
            at.lnum = LineNr::new(low_int(lnum));
        }
        if let Some(col) = it.c {
            at.col = ColNr::new(low_int(col));
        }
        let fname = it.f.as_ref().map(|f| c_string(f.as_bytes()));

        let complaint = if at.lnum <= LineNr::ZERO {
            EntryFault::BufferListLine
        } else if at.col < ColNr::ZERO {
            EntryFault::BufferListColumn
        } else if let Some(fname) = fname {
            items.push(BufferListItem {
                pos: at,
                fname,
                extra,
            });
            continue;
        } else {
            EntryFault::BufferListWithoutFile
        };
        return Err(fault(complaint, pos));
    }
    Ok((EntryData::BufferList(items), 0))
}
