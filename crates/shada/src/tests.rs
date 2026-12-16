//! The reader and the writer against each other, and the keyset reader
//! against foreign bytes, with no editor behind them: what `parse` makes of
//! a payload and what `pack` makes of an entry are pure, which is what lets
//! these run under Miri. A variable's value is a stand-in ([`Plain`]).
//!
//! The hand-built entries are spelled the way the writer spells them (its
//! key order, its widths), so reading one and packing it again has to give
//! the same bytes back -- extra keys and elements included.

#![forbid(unsafe_code)]

use super::fields::{MarkFields, RegisterFields};
use super::unpack::Cursor;
use super::*;
use apivalue::ApiString;
use std::ffi::CString;

/// A variable's value with no editor behind it: the msgpack it arrived
/// as, or the string or Blob its bytes were.
#[derive(Debug, PartialEq, Eq)]
enum Plain {
    Packed(Vec<u8>),
    String(Vec<u8>),
    Blob(Vec<u8>),
    /// A value the caller cannot encode.
    Unwritable,
}

impl Value for Plain {
    fn unpack(bytes: &mut &[u8]) -> Result<Self, Stop> {
        let start = *bytes;
        msgpack::skip(bytes)?;
        Ok(Plain::Packed(start[..start.len() - bytes.len()].to_vec()))
    }

    fn from_string(bytes: &[u8], is_blob: bool) -> Self {
        if is_blob {
            Plain::Blob(bytes.to_vec())
        } else {
            Plain::String(bytes.to_vec())
        }
    }

    fn is_blob(&self) -> bool {
        matches!(self, Plain::Blob(_))
    }

    fn pack(&self, _name: &CStr) -> Result<Vec<u8>, Unwritable> {
        match self {
            Plain::Packed(bytes) => Ok(bytes.clone()),
            Plain::String(bytes) | Plain::Blob(bytes) => {
                let mut out = Packer::default();
                out.bin(bytes);
                Ok(out.take())
            }
            Plain::Unwritable => Err(Unwritable),
        }
    }
}

type Entry = super::Entry<Plain>;
type EntryData = super::EntryData<Plain>;

/// One entry: kind, timestamp 7, and a fixint length.
fn entry(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = vec![
        kind,
        7,
        u8::try_from(payload.len()).expect("a short payload"),
    ];
    out.extend_from_slice(payload);
    out
}

/// Every entry `bytes` holds, every kind wanted.
fn read_all(bytes: &[u8]) -> Vec<Entry> {
    let mut source: Source<'_> = Source::Bytes {
        data: bytes,
        read: 0,
    };
    let mut found = Vec::new();
    loop {
        match source.next_entry(ReadKinds::MAX, 0) {
            Ok(entry) => found.push(entry),
            Err(status) => {
                assert!(matches!(status, ReadStatus::Finished), "{status:?}");
                return found;
            }
        }
    }
}

/// The entries packed again, as the writer would.
fn pack_all(entries: &[Entry]) -> Vec<u8> {
    let mut out = Packer::default();
    for entry in entries {
        assert_eq!(pack_entry(&mut out, entry, 0), WriteStatus::Successful);
    }
    out.take()
}

/// Each kind the reader keeps, with a key or element it has no field for
/// (the `compatibility_spec` cases): a search pattern's `sX`, a
/// replacement's trailing value, the marks' `mX` and a `<C-a>` name, a
/// register of type 10 with `rX`, a buffer list item's `bX`, a history line
/// of type 10 and a search one with a trailing value, and a kind-100 item.
fn foreign_file() -> Vec<u8> {
    let mut file = Vec::new();
    file.extend(entry(2, b"\x82\xa2sp\xc4\x03pat\xa2sX\xc3"));
    file.extend(entry(3, b"\x92\xc4\x01r\xc3"));
    file.extend(entry(7, b"\x83\xa1f\xc4\x02/x\xa1n\x01\xa2mX\xc3"));
    file.extend(entry(8, b"\x83\xa1f\xc4\x02/x\xa1l\x05\xa2mX\xc3"));
    file.extend(entry(10, b"\x83\xa1f\xc4\x02/x\xa1n\x61\xa2mX\xc3"));
    file.extend(entry(
        11,
        b"\x84\xa1f\xc4\x02/x\xa1l\x02\xa1c\x03\xa2mX\xc3",
    ));
    file.extend(entry(
        5,
        b"\x84\xa2rc\x91\xc4\x01x\xa1n\x61\xa2rt\x0a\xa2rX\xc3",
    ));
    file.extend(entry(9, b"\x91\x83\xa1f\xc4\x02/b\xa1l\x03\xa2bX\xc3"));
    file.extend(entry(4, b"\x93\x0a\xc4\x01h\xc3"));
    file.extend(entry(4, b"\x94\x01\xc4\x01s\x2f\xc3"));
    file.extend(entry(100, b"\x91\x01"));
    file
}

#[test]
fn foreign_entries_round_trip_byte_for_byte() {
    let file = foreign_file();
    let entries = read_all(&file);
    let kinds: Vec<u64> = entries.iter().map(Entry::kind).collect();
    assert_eq!(kinds, [2, 3, 7, 8, 10, 11, 5, 9, 4, 4, 100]);
    // Every one but the buffer list (whose item holds it) and the unknown
    // item (which is all payload) kept one extra item.
    let extras: Vec<u32> = entries
        .iter()
        .map(|e| e.extra.as_ref().map_or(0, Extra::items))
        .collect();
    assert_eq!(extras, [1, 1, 1, 1, 1, 1, 1, 0, 1, 1, 0]);
    assert_eq!(pack_all(&entries), file);
}

#[test]
fn what_the_parser_reads_out_of_each_kind() {
    let entries = read_all(&foreign_file());
    let EntryData::GlobalMark(mark) = &entries[2].data else {
        panic!("a global mark");
    };
    assert_eq!(
        (mark.name, mark.mark.lnum.get(), mark.fname.as_c_str()),
        (1, 1, c"/x")
    );
    let EntryData::Register(reg) = &entries[6].data else {
        panic!("a register");
    };
    assert_eq!(
        (reg.name, reg.motion, reg.contents.len()),
        (b'a'.cast_signed(), 10, 1)
    );
    let EntryData::BufferList(list) = &entries[7].data else {
        panic!("a buffer list");
    };
    assert_eq!(
        list[0].extra.as_ref().map(Extra::bytes),
        Some(&b"\xa2bX\xc3"[..])
    );
    let item = entries[9].data.history();
    assert_eq!((item.histtype, &*item.text, item.sep), (1, c"s", b'/'));
    assert_eq!(entries.iter().map(|e| e.timestamp).max(), Some(7));
}

#[test]
fn widths_the_writer_keeps() {
    let mut out = Packer::default();
    let reg = Register {
        name: b'q'.cast_signed(),
        motion: 2,
        contents: vec![ApiString::from_bytes(&[b'y'; 255])],
        is_unnamed: true,
        width: 300_000_000,
    };
    let entry = Entry::new(300_000_000, EntryData::Register(reg));
    pack_entry(&mut out, &entry, 0);
    let bytes = out.take();
    // The kind, then the timestamp past 2^28 as a uint64.
    assert_eq!(bytes[..10], [5, 0xcf, 0, 0, 0, 0, 0x11, 0xe1, 0xa3, 0]);
    // A 255-byte line steps up to bin16.
    let at = bytes.windows(3).position(|w| w == [0xc5, 0, 255]);
    assert!(at.is_some(), "{bytes:x?}");
    // The width, past 2^28, is a uint64 too.
    let at = bytes.windows(4).position(|w| w == *b"\xa2rw\xcf");
    assert!(at.is_some(), "{bytes:x?}");
    // And the whole entry reads back as itself.
    assert_eq!(pack_all(&read_all(&bytes)), bytes);
}

#[test]
fn the_keyset_reader_names_what_is_wrong() {
    fn mark(bytes: &[u8]) -> Result<(), Option<CString>> {
        let mut it = MarkFields::default();
        Cursor::new(bytes).keydict(&mut it, &mut None)
    }
    fn register(bytes: &[u8]) -> Result<(), Option<CString>> {
        let mut it = RegisterFields::default();
        Cursor::new(bytes).keydict(&mut it, &mut None)
    }
    let says = |text: &CStr| Err(Some(text.to_owned()));
    assert_eq!(mark(b"\x91\x01"), says(c"is not a dict"));
    assert_eq!(
        mark(b"\x81\x01\x01"),
        says(c"has key value which is not a string")
    );
    assert_eq!(mark(b"\x81\xa0\x01"), says(c"has empty key"));
    assert_eq!(
        mark(b"\x82\xa1f\xc4\x00\xa1f\xc4\x00"),
        says(c"duplicate key")
    );
    assert_eq!(
        mark(b"\x81\xa1l\xc4\x01x"),
        says(c"has l key value which is not an integer")
    );
    assert_eq!(
        mark(b"\x81\xa1f\x01"),
        says(c"has f key value which is not a binary")
    );
    assert_eq!(
        register(b"\x81\xa2ru\x01"),
        says(c"has ru key value which is not a boolean")
    );
    assert_eq!(
        register(b"\x81\xa2rc\x01"),
        says(c"has rc key with non-array value")
    );
    assert_eq!(
        register(b"\x81\xa2rc\x91\x01"),
        says(c"has rc array with non-binary value")
    );
    // A value under a key nobody knows that is not msgpack at all: no reason.
    assert_eq!(mark(b"\x81\xa2zz\xc1"), Err(None));
    // A known key's string whose bytes are not all there is not a string.
    assert_eq!(
        mark(b"\x81\xa1f\xd9\x05ab"),
        says(c"has f key value which is not a binary")
    );
}

#[test]
fn unknown_keys_are_kept_in_order() {
    let mut it = MarkFields::default();
    let mut extra = None;
    let bytes = b"\x84\xa2zz\x01\xa1f\xc4\x01x\xa2yy\x92\x01\x02\xa1l\x03";
    assert_eq!(Cursor::new(bytes).keydict(&mut it, &mut extra), Ok(()));
    assert_eq!(it.l, Some(3));
    let extra = extra.expect("two unknown keys");
    assert_eq!(extra.items(), 2);
    assert_eq!(extra.bytes(), b"\xa2zz\x01\xa2yy\x92\x01\x02");
}

#[test]
fn a_variable_is_the_callers_value() {
    // A value, a string, and a Blob with its tag and a trailing element.
    let mut file = entry(6, b"\x92\xc4\x01v\x92\x01\x02");
    file.extend(entry(6, b"\x92\xc4\x01s\xc4\x02hi"));
    file.extend(entry(6, b"\x94\xc4\x01b\xc4\x02\x00\x01\x0a\xc3"));
    let entries = read_all(&file);
    let values: Vec<&Plain> = entries
        .iter()
        .map(|entry| match &entry.data {
            EntryData::Variable(var) => &var.value,
            other => panic!("a variable, not kind {}", other.kind()),
        })
        .collect();
    assert_eq!(
        values,
        [
            &Plain::Packed(b"\x92\x01\x02".to_vec()),
            &Plain::String(b"hi".to_vec()),
            &Plain::Blob(vec![0, 1]),
        ]
    );
    assert_eq!(pack_all(&entries), file);

    // A value with no encoding costs its entry, not the file.
    let unwritable = Entry::new(
        7,
        EntryData::Variable(GlobalVar {
            name: c"u".to_owned(),
            value: Plain::Unwritable,
        }),
    );
    let mut out = Packer::default();
    assert_eq!(pack_entry(&mut out, &unwritable, 0), WriteStatus::IgnError);
    assert!(out.bytes().is_empty());

    // A value that is not msgpack is that entry's fault.
    let mut source: Source<'_> = Source::Bytes {
        data: &entry(6, b"\x92\xc4\x01v\xc1"),
        read: 0,
    };
    assert_eq!(
        source.next_entry::<Plain>(ReadKinds::MAX, 0).map(|_| ()),
        Err(ReadStatus::Malformed(Some(Error::Entry(
            EntryFault::VariableValue,
            0
        ))))
    );
}

/// An error says what upstream says, the input's own reason inside it.
#[test]
fn an_error_is_its_message() {
    assert_eq!(
        Error::Read(c"i/o error").to_string(),
        "E886: System error while reading ShaDa file: i/o error"
    );
    assert_eq!(
        Error::Entry(EntryFault::MarkLine, 12).to_string(),
        "E575: Error while reading ShaDa file: mark entry at position 12 has invalid line number"
    );
    let keyed = |why: Option<CString>| Error::Keyed(Box::new((Keyed::Register, 3, why)));
    assert_eq!(
        keyed(None).to_string(),
        "E575: Error while reading ShaDa file: register entry at position 3 [NULL]"
    );
}
