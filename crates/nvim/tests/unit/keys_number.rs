//! The `keys` crate reads the number in `<Char-65>` with a reader of its
//! own, so that it need not depend on the editor's `vim_str2nr`. Upstream
//! reads it with `vim_str2nr(.., STR2NR_ALL, .., strict = true)`, and this
//! is the differential between the two: the same length and the same
//! magnitude over every text here.

use std::ffi::c_int;

use neovim::charset::{Str2NrBases, str2nr_scan};

/// What the editor's `str2nr_in(text, ALL, true)` answers: the scan bounded
/// by the text's own length, an empty text holding no number.
fn editor_reader(text: &[u8]) -> (usize, u64) {
    let Ok(maxlen @ 1..) = c_int::try_from(text.len()) else {
        return (0, 0);
    };
    let parsed = str2nr_scan(text, maxlen, Str2NrBases::ALL, true, true);
    (parsed.len, parsed.magnitude)
}

/// Numbers in every shape the reader distinguishes: each prefix in both
/// cases, with and without a digit of its base after it; the leading zero
/// that is and is not octal; the bounds of 64 bits in each base; a sign.
const NUMBERS: &[&str] = &[
    "",
    "0",
    "00",
    "7",
    "65",
    "0065",
    "08",
    "09",
    "07",
    "017",
    "0177",
    "0178",
    "0187",
    "01777777777777777777777",
    "02000000000000000000000",
    "0x",
    "0X",
    "0x0",
    "0x41",
    "0X41",
    "0xg",
    "0xff",
    "0xFF",
    "0xffffffffffffffff",
    "0x10000000000000000",
    "0xfffffffffffffffff",
    "0b",
    "0B",
    "0b0",
    "0b1",
    "0B101",
    "0b2",
    "0b102",
    "0b1111111111111111111111111111111111111111111111111111111111111111",
    "0b10000000000000000000000000000000000000000000000000000000000000000",
    "0o",
    "0O",
    "0o7",
    "0O17",
    "0o8",
    "0o18",
    "0o1777777777777777777777",
    "0o2000000000000000000000",
    "0o7777777777777777777777",
    "4294967295",
    "4294967296",
    "4294967361",
    "9223372036854775807",
    "9223372036854775808",
    "18446744073709551615",
    "18446744073709551616",
    "18446744073709551619",
    "184467440737095516150",
    "99999999999999999999999999",
    "-",
    "-0",
    "-5",
    "-0x41",
    "-017",
    "-0b11",
    "-18446744073709551616",
    "--5",
    "+5",
    "1'000",
    "x",
    "x41",
    "b1",
    "o7",
];

/// What may follow a number: nothing, the `>` that closes the name, the
/// letters and digits a strict parse refuses, and bytes that merely end it.
const TAILS: &[&[u8]] = &[
    b"",
    b">",
    b">x",
    b"x",
    b"X",
    b"g",
    b"z",
    b"_",
    b"-",
    b"-1",
    b" ",
    b" 1",
    b"8",
    b"9",
    b"a",
    b"f",
    b"\0",
    b"\x001",
    b"\xc3\xa9",
    b"'",
    b"'1",
    b".5",
];

#[test]
fn the_char_number_reader_agrees_with_str2nr() {
    let mut checked = 0;
    for number in NUMBERS {
        for tail in TAILS {
            let mut text = number.as_bytes().to_vec();
            text.extend_from_slice(tail);
            // Every suffix as well, so that each shape is also met in the
            // middle of its text.
            for from in 0..=text.len() {
                let text = &text[from..];
                assert_eq!(
                    keys::char_number_at(text),
                    editor_reader(text),
                    "{:?}",
                    text.escape_ascii().to_string()
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 10_000, "the corpus shrank: {checked}");
}

/// Every text of up to four bytes over an alphabet of what the reader
/// looks at.
#[test]
fn the_char_number_reader_agrees_on_every_short_text() {
    let alphabet = b"0179xXbBoOaf-> \0";
    let mut text = Vec::new();
    let mut checked = 0;
    for len in 0..=4 {
        let mut index = vec![0usize; len];
        loop {
            text.clear();
            text.extend(index.iter().map(|&i| alphabet[i]));
            assert_eq!(
                keys::char_number_at(&text),
                editor_reader(&text),
                "{:?}",
                text.escape_ascii().to_string()
            );
            checked += 1;
            let Some(at) = index.iter().rposition(|&i| i + 1 < alphabet.len()) else {
                break;
            };
            index[at] += 1;
            index[at + 1..].fill(0);
        }
    }
    assert_eq!(checked, 1 + 16 + 16 * 16 + 16 * 16 * 16 + 16 * 16 * 16 * 16);
}
