//! Names taken apart, compared, joined and simplified.

use std::collections::HashMap;

use filename::{
    Disk, TooLong, append, compare, directory_end, next_component_start, relative_start, shortened,
    simplified, tail_start_with_separators,
};

#[test]
fn the_parts_of_a_name_start_where_its_separators_say() {
    let with_sep = |s: &str| s[tail_start_with_separators(s.as_bytes())..].to_string();
    assert_eq!(with_sep("directory///file.txt"), "///file.txt");
    assert_eq!(with_sep(""), "");
    assert_eq!(with_sep("some/directory/"), "/");
    assert_eq!(with_sep("/file.txt"), "file.txt", "a leading one is cut");
    assert_eq!(with_sep("/"), "");
    assert_eq!(with_sep("file.txt"), "file.txt");

    let next = |s: &str| s[next_component_start(s.as_bytes())..].to_string();
    assert_eq!(next("some/directory/file.txt"), "directory/file.txt");
    assert_eq!(next("file.txt"), "", "nothing follows a name with no sep");
    for (name, end) in [
        ("a/b/c/", 3),
        ("a/b/c", 3),
        ("a//b", 1),
        ("a", 0),
        ("/a", 0),
    ] {
        assert_eq!(directory_end(name.as_bytes()), end, "{name}");
    }
}

/// Joining two names, which adds exactly one separator and only where one is
/// needed.
#[test]
fn appending_to_a_path_adds_a_separator_only_where_one_is_missing() {
    let join = |head: &str, tail: &str, room: usize| {
        let mut path = head.as_bytes().to_vec();
        let result = append(&mut path, tail.as_bytes(), room);
        (result, String::from_utf8(path).expect("text"))
    };

    assert_eq!(
        join("path1", "path2", 100),
        (Ok(()), "path1/path2".to_string())
    );
    assert_eq!(
        join("path1/", "path2", 100),
        (Ok(()), "path1/path2".to_string())
    );
    assert_eq!(join("", "/path2", 7), (Ok(()), "/path2".to_string()));
    assert_eq!(
        join("path1", "", 6),
        (Ok(()), "path1".to_string()),
        "no tail"
    );
    assert_eq!(
        join("path1", ".", 6),
        (Ok(()), "path1".to_string()),
        "no dot"
    );
    // Eleven bytes is one short of "path1/path2" plus its terminator.
    assert_eq!(join("path1/", "path2", 11).0, Err(TooLong));
}

/// Upstream's `test/unit/path_spec.lua` cases, plus the two rules that came
/// with f0a0182285: case is folded with `utf_fold`, and without `ignore_case`
/// the names compare byte for byte.
#[test]
fn a_comparison_folds_case_only_when_asked_and_bounds_by_the_first_name() {
    #[track_caller]
    fn cmp(ic: bool, a: &str, b: &str, maxlen: usize) -> i32 {
        compare(ic, a.as_bytes(), b.as_bytes(), Some(maxlen)) as i32
    }

    assert_eq!(cmp(false, "foo/bar", "foo/bar", 7), 0);
    assert_eq!(cmp(false, "foobar", "foo/bar", 7), 1);
    assert_eq!(cmp(false, "foo/bar", "foobar", 7), -1);
    assert_ne!(cmp(false, "foo/bar", "foo/baz", 7), 0);
    assert_eq!(
        cmp(false, "foo/bar", "foo/baz", 6),
        0,
        "maxlen cuts before the difference"
    );
    assert_eq!(cmp(false, "foo", "foo/", 4), 0, "one trailing separator");
    assert_ne!(cmp(false, "/", "//", 2), 0);
    assert_ne!(cmp(false, "foo", "foo//", 5), 0);
    assert_ne!(cmp(false, "foo/", "foo//", 5), 0);

    assert_ne!(cmp(false, "Foo", "foo", 9), 0);
    assert_eq!(cmp(true, "Foo", "foo", 9), 0);
    // `utf_fold` keeps ß and İ as they are, where `mb_toupper` matched ß
    // with ẞ.
    assert_ne!(cmp(true, "fo\u{df}", "fo\u{1e9e}", 9), 0);
    assert_ne!(cmp(true, "fo\u{130}", "foi", 9), 0);
    // Folded, '_' (0x5f) sorts before 'a' (0x61); upper-cased it sorted
    // after 'A' (0x41).
    assert_eq!(cmp(true, "_b", "a", 9), -1);
    // Without `ic` composing characters are bytes like any other; with it
    // they go with their base and are not compared.
    assert_ne!(cmp(false, "e\u{301}", "e\u{300}", 9), 0);
    assert_eq!(cmp(true, "e\u{301}", "e\u{300}", 9), 0);
}

#[test]
fn shortening_a_directory_keeps_the_first_characters_of_each_component() {
    #[track_caller]
    fn shorten(name: &str, keep: usize) -> String {
        String::from_utf8(shortened(name.as_bytes(), keep)).expect("text")
    }

    assert_eq!(shorten("~/foo/../.bar/fname", 1), "~/f/../.b/fname");
    assert_eq!(shorten("~/foo/../.bar/fname", 2), "~/fo/../.ba/fname");
    assert_eq!(shorten("fname", 1), "fname");
    assert_eq!(shorten("", 1), "");
    assert_eq!(shorten("/a/bb/ccc/name", 1), "/a/b/c/name");
    // A character is kept whole, however many bytes it takes.
    assert_eq!(shorten("/\u{4e2d}\u{6587}/name", 1), "/\u{4e2d}/name");
    assert_eq!(shorten("/e\u{301}x/name", 1), "/e\u{301}/name");
}

#[test]
fn a_name_is_relative_to_a_directory_it_is_under() {
    let relative = |ignore_case, name: &str, dir: &str| {
        relative_start(ignore_case, name.as_bytes(), dir.as_bytes())
            .map(|at| name[at..].to_string())
    };
    assert_eq!(relative(false, "/a/b/c", "/a"), Some("b/c".into()));
    assert_eq!(relative(false, "/a//b", "/a"), Some("b".into()));
    assert_eq!(relative(false, "/ab/c", "/a"), None);
    assert_eq!(relative(false, "/a", "/a"), None);
    assert_eq!(relative(false, "/a", "/"), Some("a".into()));
    assert_eq!(relative(false, "/A/b", "/a"), None);
    assert_eq!(relative(true, "/A/b", "/a"), Some("b".into()));
}

/// A disk with these names on it, and which file each is.
struct Files(HashMap<&'static str, u32>);

impl Disk for Files {
    type File = u32;

    fn exists(&self, name: &[u8]) -> bool {
        self.file(name).is_some()
    }

    fn file(&self, name: &[u8]) -> Option<u32> {
        let name = str::from_utf8(name).expect("text");
        self.0.get(name).copied()
    }
}

#[test]
fn dots_and_repeated_separators_come_out() {
    let nothing = Files(HashMap::new());
    for (name, want) in [
        ("", ""),
        ("a/./b", "a/b"),
        ("a//b/", "a/b/"),
        ("./a", "./a"),
        ("./", "./"),
        (".", "."),
        ("a/.", "a"),
        ("/.", "/"),
        ("//a", "//a"),
        ("///a", "/a"),
        ("/..", "/"),
        ("/../a", "/a"),
        ("../a", "../a"),
        ("./../a", "../a"),
        ("a/..", "."),
        ("a/../", ""),
        ("a/b/..", "a"),
        ("a/../b", "b"),
        ("/a/../../b", "/b"),
        ("a...b/..c", "a...b/..c"),
    ] {
        let simple = simplified(name.as_bytes(), &nothing);
        assert_eq!(str::from_utf8(&simple), Ok(want), "{name}");
    }
}

#[test]
fn a_link_keeps_the_parent_after_it() {
    let disk = Files(HashMap::from([
        (".", 1),
        ("dir", 2),
        ("dir/..", 1),
        ("dir/../", 1),
        ("link", 3),
        ("link/../", 9),
        ("file", 4),
    ]));
    let simple = |name: &str| String::from_utf8(simplified(name.as_bytes(), &disk)).expect("text");
    assert_eq!(simple("dir/../a"), "a");
    assert_eq!(simple("link/../a"), "link/../a");
    // `file/..` means nothing, and nothing after it is touched either.
    assert_eq!(simple("file/../a/../b"), "file/../a/../b");
}
