//! The crate through its public surface: built-in descriptions, the
//! database search, and the parameter interpreter over real capabilities.

use std::path::PathBuf;

use terminfo::{
    Builtin, Cap, Description, Entry, Error, ExpandError, KeyCap, NumCap, Param, StrCap, expand,
    expand_into,
};

/// Spot checks in terms the capability names make readable, so a checksum
/// failure in the crate's own tests has something to be diffed against.
#[test]
fn well_known_capabilities_are_where_they_should_be() {
    let cap = |term: &str, name: &str| -> Option<Vec<u8>> {
        let cap = Cap::ALL
            .iter()
            .find(|cap| cap.name() == name)
            .unwrap_or_else(|| panic!("no capability {name}"));
        Entry::builtin(term).get(*cap).map(<[u8]>::to_vec)
    };

    assert_eq!(
        cap("xterm-256color", "cursor_address").unwrap(),
        b"\x1b[%i%p1%d;%p2%dH"
    );
    assert_eq!(
        cap("xterm-256color", "set_cursor_style").unwrap(),
        b"\x1b[%p1%d q"
    );
    assert_eq!(cap("linux", "clear_screen").unwrap(), b"\x1b[H\x1b[J");
    // The `ansi` fallback has no alternate screen and no italics.
    assert_eq!(cap("nothing-like-this", "enter_ca_mode"), None);
    assert_eq!(cap("nothing-like-this", "enter_italics_mode"), None);
    assert_eq!(cap("nothing-like-this", "carriage_return").unwrap(), b"\r");
}

#[test]
fn descriptions_agree_with_their_keys() {
    let xterm = Entry::builtin("xterm");
    let key = |key: KeyCap| xterm.key(key).map(|seq| (seq, xterm.shifted_key(key)));
    assert_eq!(
        key(KeyCap::Left),
        Some((&b"\x1bOD"[..], Some(&b"\x1b[1;2D"[..])))
    );
    assert_eq!(
        key(KeyCap::Right),
        Some((&b"\x1bOC"[..], Some(&b"\x1b[1;2C"[..])))
    );
    assert_eq!(key(KeyCap::Backspace), Some((&b"\x08"[..], None)));
    // F1 is the first function key, not the zeroth.
    assert_eq!(xterm.function_key(1), Some(&b"\x1bOP"[..]));
}

/// Every description has to survive being used: no capability that the
/// interpreter refuses.
#[test]
fn every_capability_expands() {
    let params: Vec<Param> = (1..=9).map(Param::Num).collect();
    for description in Builtin::ALL {
        let entry = description.entry();
        for &cap in Cap::ALL {
            let Some(seq) = entry.get(cap) else { continue };
            let mut buf = [0u8; 1024];
            assert!(
                expand_into(seq, &params, &mut buf).is_ok(),
                "{}: {} would not expand",
                description.name(),
                cap.name()
            );
        }
    }
}

/// A handful of the descriptions' own capabilities, expanded.
#[test]
fn expansion_of_real_capabilities() {
    let run = |cap: &[u8], nums: &[i64]| {
        let params: Vec<Param> = nums.iter().copied().map(Param::Num).collect();
        String::from_utf8(expand(cap, &params).unwrap()).unwrap()
    };

    assert_eq!(run(b"\x1b[%i%p1%d;%p2%dH", &[0, 0]), "\x1b[1;1H");
    assert_eq!(run(b"\x1b[%i%p1%d;%p2%dH", &[23, 79]), "\x1b[24;80H");
    assert_eq!(run(b"\x1b[%p1%dX", &[5]), "\x1b[5X");
    assert_eq!(run(b"\x1b[%p1%d q", &[2]), "\x1b[2 q");
    // xterm's `set_a_foreground`, which picks one of three encodings.
    let setaf = b"\x1b[%?%p1%{8}%<%t3%p1%d%e%p1%{16}%<%t9%p1%{8}%-%d%e38;5;%p1%d%;m";
    assert_eq!(run(setaf, &[3]), "\x1b[33m");
    assert_eq!(run(setaf, &[9]), "\x1b[91m");
    assert_eq!(run(setaf, &[200]), "\x1b[38;5;200m");
}

/// The interpreter refuses rather than truncating, which is what lets a
/// caller flush and retry into an empty buffer.
#[test]
fn expansion_that_does_not_fit_fails() {
    let mut buf = [0u8; 8];
    assert_eq!(
        expand_into(b"\x1b[%i%p1%d;%p2%dH", &[Param::Num(10)], &mut buf),
        Err(ExpandError::NoRoom)
    );
}

/// Descriptions are static data; asking twice hands back the same one.
#[test]
fn lookup_is_stable() {
    let first = Builtin::for_term("xterm-256color");
    let second = Builtin::for_term("xterm-kitty");
    assert!(std::ptr::eq(first, second));
}

/// A compiled description: `test|Test terminal`, 80 columns, 24 lines, 256
/// colours, `bce`, `cr`, a left key with its shifted form, a shifted
/// right key with no unshifted one, F1 to F3, and the extensions `Tc`
/// (boolean), `Smulx` and `Se` (strings).
fn compiled() -> Vec<u8> {
    let names = b"test|Test terminal\0";
    let mut bools = vec![0u8; 29];
    bools[28] = 1;
    let mut nums = [0xffffu16; 14];
    nums[0] = 80;
    nums[2] = 24;
    nums[13] = 256;

    let mut table = Vec::new();
    let mut offs = vec![0xffffu16; 211];
    let mut put = |index: usize, seq: &[u8]| {
        offs[index] = u16::try_from(table.len()).unwrap();
        table.extend_from_slice(seq);
        table.push(0);
    };
    put(2, b"\r");
    put(79, b"\x1bOD");
    put(201, b"\x1b[1;2D");
    put(210, b"\x1b[1;2C");
    put(66, b"\x1bOP");
    put(68, b"\x1bOQ");
    put(69, b"\x1bOR");

    let mut out = Vec::new();
    let word = |out: &mut Vec<u8>, n: usize| {
        out.extend_from_slice(&u16::try_from(n).unwrap().to_le_bytes());
    };
    for n in [
        0o432,
        names.len(),
        bools.len(),
        nums.len(),
        offs.len(),
        table.len(),
    ] {
        word(&mut out, n);
    }
    out.extend_from_slice(names);
    out.extend_from_slice(&bools);
    if out.len() % 2 == 1 {
        out.push(0);
    }
    for n in nums.iter().chain(&offs) {
        out.extend_from_slice(&n.to_le_bytes());
    }
    out.extend_from_slice(&table);
    if out.len() % 2 == 1 {
        out.push(0);
    }

    // One extended boolean, two extended strings: values first, then a name
    // for each capability.
    let ext_table = b"\x1b[4:%p1%dm\0\x1b[2 q\0Tc\0Smulx\0Se\0";
    for n in [1, 0, 2, 3, ext_table.len()] {
        word(&mut out, n);
    }
    out.extend_from_slice(&[1, 0]);
    for n in [0usize, 11, 0, 3, 9] {
        word(&mut out, n);
    }
    out.extend_from_slice(ext_table);
    out
}

#[test]
fn a_description_is_read_by_capability() {
    let description = Description::from_bytes(&compiled()).unwrap();
    let names: Vec<_> = description.names().collect();
    assert_eq!(names, [&b"test"[..], b"Test terminal"]);
    assert_eq!(description.number(NumCap::MAX_COLORS), Some(256));
    assert_eq!(description.number(NumCap::from_index(1).unwrap()), None);
    assert_eq!(
        description.string(StrCap::CARRIAGE_RETURN),
        Some(&b"\r"[..])
    );
    assert_eq!(description.string(StrCap::CLR_EOL), None);
    assert!(description.ext_boolean(b"Tc"));
    assert!(!description.ext_boolean(b"RGB"));
    assert_eq!(description.ext_string(b"Se"), Some(&b"\x1b[2 q"[..]));
    assert_eq!(description.ext_string(b"Ss"), None);
    assert_eq!(
        Description::from_bytes(b"not terminfo").err(),
        Some(Error::Malformed)
    );
}

#[test]
fn an_entry_is_the_working_subset_of_a_description() {
    let entry = Entry::from(&Description::from_bytes(&compiled()).unwrap());
    assert!(entry.back_color_erase());
    assert!(entry.truecolor());
    assert!(!entry.extended_underline());
    assert_eq!(
        (entry.max_colors(), entry.lines(), entry.columns()),
        (256, 24, 80)
    );
    assert_eq!(entry.get(Cap::CarriageReturn), Some(&b"\r"[..]));
    assert_eq!(entry.get(Cap::ClrEol), None);
    assert_eq!(
        entry.get(Cap::SetUnderlineStyle),
        Some(&b"\x1b[4:%p1%dm"[..])
    );
    assert_eq!(entry.get(Cap::ResetCursorStyle), Some(&b"\x1b[2 q"[..]));
    assert_eq!(entry.get(Cap::SetCursorStyle), None);
    assert_eq!(entry.key(KeyCap::Left), Some(&b"\x1bOD"[..]));
    assert_eq!(entry.shifted_key(KeyCap::Left), Some(&b"\x1b[1;2D"[..]));
    // A shifted key is only read beside its unshifted one.
    assert_eq!(entry.key(KeyCap::Right), None);
    assert_eq!(entry.shifted_key(KeyCap::Right), None);
    assert_eq!(entry.function_key(1), Some(&b"\x1bOP"[..]));
    assert_eq!(entry.function_key(2), Some(&b"\x1bOQ"[..]));
    assert_eq!(entry.function_key(3), Some(&b"\x1bOR"[..]));
    assert_eq!(entry.function_key(4), None);

    // A description that says nothing of its size or colours.
    let mut bare = vec![0u8; 0];
    for n in [0o432u16, 2, 0, 0, 0, 0] {
        bare.extend_from_slice(&n.to_le_bytes());
    }
    bare.extend_from_slice(b"x\0");
    let entry = Entry::from(&Description::from_bytes(&bare).unwrap());
    assert_eq!(
        (entry.max_colors(), entry.lines(), entry.columns()),
        (-1, -1, -1)
    );
}

/// A description on disk, found by its file and refused by a bad name.
#[test]
fn a_description_is_read_from_a_file() {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("nvim-terminfo-test-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("t")).unwrap();
    let path = dir.join("t/test");
    std::fs::write(&path, compiled()).unwrap();
    let description = Description::from_path(&path).unwrap();
    assert_eq!(description.number(NumCap::COLUMNS), Some(80));
    assert_eq!(
        Description::from_path(dir.join("t/absent")).err(),
        Some(Error::NotFound)
    );

    std::fs::remove_dir_all(&dir).unwrap();

    for name in ["", ".hidden", "a/b", "a\0b"] {
        assert_eq!(Description::from_term(name).err(), Some(Error::InvalidName));
        assert_eq!(Entry::from_database(name).err(), Some(Error::InvalidName));
    }
}
