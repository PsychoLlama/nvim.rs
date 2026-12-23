//! JSON and msgpack into values, special dictionaries included, and bytes
//! into lists of lines and back.

mod common;

use ::msgpack::Stop;
use apivalue::pack::pack_to_bytes;
use codec::msgpack::Decoder;
use codec::{json, lines, msgpack, special};
use common::{list, serial, text};
use typval::{List, TypVal, tv_list_alloc};

fn unpack(bytes: &[u8]) -> (Result<TypVal, Stop>, usize) {
    let mut data = bytes;
    let value = msgpack::decode(&mut data);
    (value, data.len())
}

/// An array whose element is a string cut off mid-way: the array holds
/// nothing half-written for the failure to trip over.
#[test]
fn a_string_cut_off_inside_an_array_is_incomplete() {
    let _serial = serial();
    for bytes in [
        &[0x93, 0xc4, 0x01][..],
        &[0x92, 0x01, 0xa2, b'a'],
        &[0x91, 0x81, 0xa1],
    ] {
        let (value, _) = unpack(bytes);
        assert_eq!(value.err(), Some(Stop::Pending), "{bytes:x?}");
    }
}

/// One object per call, the rest left in the slice; a byte that is not
/// msgpack is an error and consumes nothing.
#[test]
fn an_object_is_decoded_and_the_rest_left() {
    let _serial = serial();
    let (value, left) = unpack(&[0x92, 0x01, 0xa1, b'x', 0xc0]);
    assert_eq!(left, 1);
    assert_eq!(text(&value.expect("an object")), "[1, 'x']");
    let (value, left) = unpack(&[0xc1, 0x00]);
    assert_eq!((value.err(), left), (Some(Stop::Invalid), 2));
    // A string holding a NUL is a blob; an empty one is still a string.
    let (value, _) = unpack(&[0x92, 0xa3, b'a', 0, b'b', 0xa0]);
    assert_eq!(text(&value.expect("an object")), "[0z610062, '']");
}

/// Thirty-two levels are the limit, a string's bytes counting as one.
#[test]
fn nesting_past_the_depth_limit_is_refused() {
    let _serial = serial();
    let mut deep = vec![0x91; 31];
    deep.push(0x01);
    assert!(unpack(&deep).0.is_ok());
    let mut too_deep = vec![0x91; 32];
    too_deep.push(0x01);
    assert_eq!(unpack(&too_deep).0.err(), Some(Stop::Full));
    let mut string_too_deep = vec![0x91; 31];
    string_too_deep.extend_from_slice(&[0xa1, b'x']);
    assert_eq!(unpack(&string_too_deep).0.err(), Some(Stop::Full));
}

/// The streaming form resumes across slices, tokens split included.
#[test]
fn a_stream_split_anywhere_decodes_the_same() {
    let _serial = serial();
    let whole: &[u8] = &[
        0x82, 0xa1, b'k', 0xcd, 0x01, 0x00, 0xa1, b'l', 0x92, 0xc3, 0xa2, b'h', b'i',
    ];
    for cut in 0..whole.len() {
        let mut decoder = Decoder::new();
        let mut head = &whole[..cut];
        assert!(matches!(decoder.feed(&mut head), Ok(None)), "cut at {cut}");
        assert!(head.is_empty());
        let mut tail = &whole[cut..];
        let value = decoder.feed(&mut tail).expect("valid").expect("whole");
        assert_eq!(
            text(&value),
            "{'k': 256, 'l': [v:true, 'hi']}",
            "cut at {cut}"
        );
    }
}

fn json_text(document: &str) -> String {
    text(&json::decode(document.as_bytes()).expect(document))
}

#[test]
fn json_values_decode_to_their_vimscript_selves() {
    let _serial = serial();
    for (document, value) in [
        (" null ", "v:null"),
        ("[true, false]", "[v:true, v:false]"),
        ("-12", "-12"),
        ("0", "0"),
        ("1.5e-3", "0.0015"),
        ("2E9", "2.0e9"),
        ("1e999", "str2float('inf')"),
        ("-0.0", "-0.0"),
        ("99999999999999999999", "9223372036854775807"),
        (r#""a\u00e9\ud83d\ude00\n""#, "'a\u{e9}\u{1f600}\n'"),
        (r#"{"a": {}, "": []}"#, "{'': [], 'a': {}}"),
    ] {
        assert_eq!(json_text(document), value, "{document}");
    }
    // A string holding a NUL is a Blob.
    assert_eq!(json_text(r#""a\u0000""#), "0z6100");
}

/// A key a Dictionary cannot have, or has already, sends the map back to its
/// `{` to be read as pairs.
#[test]
fn a_json_map_that_is_no_dictionary_becomes_a_special_one() {
    let _serial = serial();
    for (document, pairs) in [
        (r#"{"a": 1, "a": 2}"#, "[['a', 1], ['a', 2]]"),
        (r#"[{"a": {"x": 1, "x": 1}}]"#, ""),
    ] {
        let value = json::decode(document.as_bytes()).expect(document);
        if pairs.is_empty() {
            assert_eq!(
                text(&value),
                "[{'a': {'_TYPE': [], '_VAL': [['x', 1], ['x', 1]]}}]"
            );
            continue;
        }
        assert_eq!(text(&value), format!("{{'_TYPE': [], '_VAL': {pairs}}}"));
        // And the encoder reads it back.
        let again = json::encode(&value, c"test").text.expect("a map");
        assert_eq!(String::from_utf8(again).expect("UTF-8"), document);
    }
}

#[test]
fn json_refusals_quote_the_document_from_where_they_stopped() {
    let _serial = serial();
    for (document, refusal) in [
        ("  ", "E474: Attempt to decode a blank string"),
        ("[1,]", "E474: Trailing comma: ]"),
        ("[1 2]", "E474: Expected comma before list item: ]"),
        ("{1: 2}", "E474: Expected string key: : 2}"),
        ("01", "E474: Leading zeroes are not allowed: 01"),
        ("-", "E474: Missing number after minus sign: -"),
        ("1.", "E474: Missing number after decimal dot: 1."),
        ("1e", "E474: Missing exponent: 1e"),
        ("nul", "E474: Expected null: nul"),
        ("[", "E474: Unexpected end of input: ["),
        ("1 1", "E474: Trailing characters: 1"),
        ("\"\\x\"", "E474: Unknown escape sequence: \\x\""),
    ] {
        let refused = json::decode(document.as_bytes()).expect_err(document);
        assert_eq!(refused.to_string(), refusal, "{document}");
    }
}

/// What msgpack can hold and Vimscript cannot goes there and back.
#[test]
fn special_values_survive_msgpack() {
    let _serial = serial();
    for bytes in [
        // The largest `uint64`.
        &[0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff][..],
        // A map with a Number for a key.
        &[0x81, 0x01, 0xc0],
        // An `ext` of type 5.
        &[0xd5, 0x05, b'a', 0x00],
    ] {
        let (value, left) = unpack(bytes);
        let value = value.expect("valid");
        assert_eq!(left, 0);
        let mut packed = Ok(());
        let again = pack_to_bytes::<()>(|packer| {
            packed = msgpack::encode(packer, &value, c"test");
        });
        assert!(packed.is_ok());
        assert_eq!(again, bytes, "{}", text(&value));
    }
}

/// A special dictionary is told by the list itself, not by what it holds.
#[test]
fn a_type_is_told_by_identity() {
    let _serial = serial();
    for kind in special::Kind::ALL {
        assert_eq!(
            special::kind_of(&special::type_list(kind).read()),
            Some(kind)
        );
    }
    assert_eq!(special::kind_of(&tv_list_alloc(0).read()), None);
}

/// The bytes `lines` holds, read `size` at a time.
fn read_back(lines: &List, size: usize) -> Vec<u8> {
    let mut reader = lines::Reader::new(lines);
    let mut read = Vec::new();
    let mut buf = vec![0; size];
    loop {
        let (progress, len) = reader.read(&mut buf);
        read.extend_from_slice(&buf[..len]);
        if progress.expect("all Strings") == lines::Progress::Drained {
            return read;
        }
    }
}

/// Bytes written in pieces read back whole, whatever the buffer's size.
#[test]
fn lines_give_back_the_bytes_written() {
    let _serial = serial();
    let pieces: [&[u8]; 6] = [b"ab", b"\n", b"", b"c\0d\n\n", b"e", b"\n"];
    let whole = pieces.concat();
    let lines = tv_list_alloc(0);
    for piece in pieces {
        lines::write(&mut lines.edit(), piece);
    }
    assert_eq!(
        text(&TypVal::list(Some(lines.clone()))),
        "['ab', 'c\nd', '', 'e', '']"
    );
    assert_eq!(lines::join(Some(&lines.read())), Some(whole.clone()));

    for size in 1..=whole.len() + 1 {
        assert_eq!(read_back(&lines.read(), size), whole, "{size} at a time");
    }

    let mixed = list(vec![TypVal::string_from(b"a"), TypVal::Number(1)]);
    assert_eq!(lines::join(Some(&mixed.read())), None);
    assert_eq!(lines::join(None), Some(Vec::new()));
}
