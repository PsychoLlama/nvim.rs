//! Files searched, and lines taken apart.

use std::cell::{Cell, RefCell};
use std::io::Cursor;

use tagsfile::{Entry, Host, Options, Query, Scan, Stop};

/// Its regular expressions are text with `^` in front or `$` behind.
#[derive(Default)]
struct Page {
    pattern: String,
    /// How many lines were read, and how many may be.
    read: Cell<usize>,
    stop_at: Option<usize>,
    encoding: RefCell<String>,
}

impl Host for Page {
    fn find(&self, name: &[u8], ignore_case: bool) -> Option<usize> {
        let fold = |text: &str| {
            if ignore_case {
                text.to_lowercase()
            } else {
                text.to_string()
            }
        };
        let name = fold(std::str::from_utf8(name).expect("text"));
        let pattern = fold(&self.pattern);
        let (start, pattern) = match pattern.strip_prefix('^') {
            Some(pattern) => (true, pattern),
            None => (false, &*pattern),
        };
        let (end, pattern) = match pattern.strip_suffix('$') {
            Some(pattern) => (true, pattern),
            None => (false, pattern),
        };
        name.match_indices(pattern)
            .map(|(at, _)| at)
            .find(|&at| (!start || at == 0) && (!end || at + pattern.len() == name.len()))
    }

    fn set_encoding(&self, encoding: &[u8]) -> bool {
        *self.encoding.borrow_mut() = String::from_utf8_lossy(encoding).into_owned();
        encoding == b"rot"
    }

    fn convert(&self, line: &[u8]) -> Option<Vec<u8>> {
        let swap = |b: &u8| match b {
            b'x' => b'y',
            b'y' => b'x',
            b => *b,
        };
        Some(line.iter().map(swap).collect())
    }

    fn interrupted(&self, _: bool) -> bool {
        self.read.set(self.read.get() + 1);
        self.stop_at.is_some_and(|stop| self.read.get() > stop)
    }
}

const BISECT: Options = Options {
    ignore_case: false,
    ignore_folded_case: false,
    bisect: true,
};

const READ: Options = Options {
    bisect: false,
    ..BISECT
};

/// The lines that match, less what is behind the file.
fn found(text: &str, query: &str, options: Options) -> Vec<String> {
    let (page, query) = asked(query);
    let mut scan = Scan::new(Cursor::new(text), &query, options, &page);
    let mut found = Vec::new();
    while let Some(hit) = scan.next_hit().expect("a whole file") {
        let text = |text: &[u8]| String::from_utf8(text.to_vec()).expect("text");
        found.push(format!("{} {}", text(hit.entry.name), text(hit.entry.file)));
    }
    found
}

/// A query is a regular expression when it has something of one in it.
fn asked(query: &str) -> (Page, Query) {
    let page = Page {
        pattern: query.to_string(),
        ..Page::default()
    };
    let query = if query.contains(['^', '$']) {
        Query::pattern(query.as_bytes(), true, 0)
    } else {
        Query::name(query.as_bytes(), 0)
    };
    (page, query)
}

/// A file with every name in `names`, its number for the file.
fn file(header: &str, names: &[String]) -> String {
    let lines = names.iter().enumerate().map(|(number, name)| {
        let more = "y".repeat(number * 37 % 1500);
        format!("{name}\t{number}\t/^{more}$/;\"\tf\n")
    });
    header.to_string() + &lines.collect::<String>()
}

/// Names that share their starts, some more than once.
fn names() -> Vec<String> {
    let mut names = Vec::new();
    for number in 0..250_u32 {
        let name = format!("{:b}", number * number % 611);
        names.push(name.replace('1', "a").replace('0', "B"));
        if number % 7 == 0 {
            names.push(format!("_{number}"));
            names.push(format!("Aab{}", number % 5));
        }
    }
    names
}

#[test]
fn bisecting_finds_what_reading_finds() {
    let mut names = names();
    names.sort();
    let text = file("!_TAG_FILE_SORTED\t1\t//\n", &names);
    for name in &names {
        for query in [name.clone(), format!("^{name}"), format!("^{name}$")] {
            let all = found(&text, &query, READ);
            assert!(!all.is_empty(), "{query}");
            assert_eq!(found(&text, &query, BISECT), all, "{query}");
        }
    }
    for query in ["A", "zz", "0", "~", "aaaaaaaaaaaaaaa", "^Aab", "^b", "^a"] {
        assert_eq!(
            found(&text, query, BISECT),
            found(&text, query, READ),
            "{query}"
        );
    }
}

#[test]
fn bisecting_with_case_folded() {
    let mut names = names();
    names.sort_by_key(|name| name.to_ascii_uppercase());
    let text = file("!_TAG_FILE_SORTED\t2\t//\n", &names);
    for ignore in [false, true] {
        let bisect = Options {
            ignore_folded_case: ignore,
            ..BISECT
        };
        let read = Options {
            ignore_case: ignore,
            ..READ
        };
        for name in &names {
            for query in [name.to_lowercase(), format!("^{name}")] {
                let (some, all) = (found(&text, &query, bisect), found(&text, &query, read));
                assert_eq!(some, all, "{query} {ignore}");
            }
        }
    }
}

#[test]
fn bisecting_reads_few_lines() {
    let names: Vec<_> = (0..20_000).map(|number| format!("t{number:05}")).collect();
    let text = file("", &names);
    let (page, query) = asked("t12345");
    let mut scan = Scan::new(Cursor::new(&text), &query, BISECT, &page);
    assert!(scan.next_hit().expect("a whole file").is_some());
    assert!(scan.next_hit().expect("a whole file").is_none());
    assert!(!scan.is_unsorted());
    assert!(page.read.get() < 40, "{}", page.read.get());
}

#[test]
fn a_file_that_is_not_sorted() {
    // The last lines sort in front of the others.
    let lines = |letter| (0..99).map(move |n| format!("{letter}{n:02}\tfile\t1\n"));
    let text: String = lines('c').chain(lines('m')).chain(lines('b')).collect();
    let (page, query) = asked("x");
    let mut scan = Scan::new(Cursor::new(&text), &query, BISECT, &page);
    while scan.next_hit().expect("a whole file").is_some() {}
    assert!(scan.is_unsorted());
    // Few lines are read, up to one that is behind the matches.
    let text = "ten\tf\t3\nsix\tf\t2\nfirst\tf\t1\n";
    assert_eq!(found(text, "ten", BISECT), ["ten f"]);
    assert_eq!(found(text, "first", BISECT), [""; 0]);
    // When it says so, that is known.
    let text = format!("!_TAG_FILE_SORTED\t0\t//\n{text}");
    assert_eq!(found(&text, "first", BISECT), ["first f"]);
}

#[test]
fn how_well_it_matches() {
    let text = "Name\tf\t1\nname\tf\t1\nrename\tf\t1\n";
    let options = Options {
        ignore_case: true,
        ..READ
    };
    let hows = |query: &str| {
        let (page, query) = asked(query);
        let mut scan = Scan::new(Cursor::new(text), &query, options, &page);
        let mut hows = Vec::new();
        while let Some(hit) = scan.next_hit().expect("a whole file") {
            hows.push((hit.how.with_case, hit.how.pattern_at));
        }
        hows
    };
    assert_eq!(hows("name"), [(false, None), (true, None)]);
    assert_eq!(
        hows("name$"),
        [(false, Some(0)), (true, Some(0)), (true, Some(2))]
    );
}

#[test]
fn only_the_start_of_a_name_may_count() {
    let text = "longer\tf\t1\nlongest\tf\t1\nlot\tf\t1\n";
    for options in [READ, BISECT] {
        let query = Query::name(b"longing", 4);
        let page = Page::default();
        let mut scan = Scan::new(Cursor::new(text), &query, options, &page);
        for name in ["longer", "longest"] {
            let hit = scan.next_hit().expect("a whole file").expect("a tag");
            assert_eq!(hit.entry.name, name.as_bytes());
        }
        assert_eq!(scan.next_hit(), Ok(None));
    }
}

#[test]
fn the_header_names_an_encoding() {
    let text = "!_TAG_FILE_ENCODING\trot\t//\na\tf\t1\nyy\tf\t1\n";
    assert_eq!(found(text, "xx", READ), ["xx f"]);
    assert_eq!(found(text, "yy", READ), [""; 0]);
}

#[test]
fn the_header_has_no_tags() {
    for sorted in [0, 1, 2] {
        let text = format!("!_TAG_FILE_SORTED\t{sorted}\t//\n!_TAG_X\tx\t//\na\tf\t1\n");
        assert_eq!(found(&text, "^!_T", BISECT), [""; 0]);
    }
}

#[test]
fn letters_that_sort_does_not_fold() {
    let text = "!_TAG_FILE_SORTED\t2\t//\n\u{c9}a\tf\t1\n\u{c9}b\tf\t1\n\u{e9}a\tg\t1\n";
    let options = Options {
        ignore_folded_case: true,
        ..BISECT
    };
    assert_eq!(found(text, "\u{e9}a", options), ["\u{c9}a f", "\u{e9}a g"]);
    assert_eq!(found(text, "\u{e9}a", BISECT), ["\u{e9}a g"]);
}

#[test]
fn line_ends_and_blank_lines() {
    let text = "a\tf\t1\r\n\r\n \t\nb\tf\t2";
    assert_eq!(found(text, "b", BISECT), ["b f"]);
    let (page, query) = asked("a");
    let mut scan = Scan::new(Cursor::new(text), &query, READ, &page);
    let hit = scan.next_hit().expect("a whole file").expect("a tag");
    assert_eq!(hit.line, b"a\tf\t1");
    let mut scan = Scan::new(Cursor::new("a\tf\t1\0\t2\n"), &query, READ, &page);
    let hit = scan.next_hit().expect("a whole file").expect("a tag");
    assert_eq!(hit.line, b"a\tf\t1");
}

#[test]
fn where_it_stops() {
    let scan = |text: &str, stop_at, options| {
        let (mut page, query) = asked("c");
        page.stop_at = stop_at;
        let mut scan = Scan::new(Cursor::new(text.to_string()), &query, options, &page);
        scan.next_hit().map(|hit| hit.is_some())
    };
    let malformed = |before| Err(Stop::Malformed { before });
    assert_eq!(scan("a\tf\t1\nb\nc\tf\t1\n", None, READ), malformed(8));
    assert_eq!(scan("a\tf\t1\nc\tf\n", None, READ), malformed(10));
    assert_eq!(
        scan("a\tf\t1\nc\tf\t1\n", Some(1), READ),
        Err(Stop::Interrupted)
    );
    assert_eq!(
        scan("a\tf\t1\nc\tf\t1\n", Some(1), BISECT),
        Err(Stop::Interrupted)
    );
    assert_eq!(scan("a\tf\t1\nc\tf\t1\n", None, BISECT), Ok(true));
    assert_eq!(scan("", None, BISECT), Ok(false));
}

#[test]
fn a_line_taken_apart() {
    let details = |rest: &'static str| {
        let details = Entry {
            rest: rest.as_bytes(),
            ..Entry::default()
        }
        .details();
        let text = |text: &[u8]| String::from_utf8_lossy(text).into_owned();
        let fields = details.named_fields();
        let fields: Vec<_> = fields
            .map(|(name, value)| format!("{}={}", text(name), text(value)))
            .collect();
        (
            text(details.command),
            details.kind().map(text),
            details.line,
            fields.join(" "),
        )
    };
    let d = |command: &str, kind: Option<&str>, line, fields: &str| {
        let kind = kind.map(str::to_string);
        (command.to_string(), kind, line, fields.to_string())
    };
    assert_eq!(details("12"), d("12", None, None, ""));
    assert_eq!(details("12;\"\tf"), d("12", Some("f"), None, ""));
    assert_eq!(
        details("/^a\\/;\"\\[x/]$/;\"\tkind:func\tfile:\tline:7\tin:a b"),
        d("/^a\\/;\"\\[x/]$/", Some("func"), Some(7), "line=7 in=a b")
    );
    assert_eq!(
        details("/x/;3;?y?;\"\tf"),
        d("/x/;3;?y?", Some("f"), None, "")
    );
    assert_eq!(details("/open;\"\tf"), d("/open;\"\tf", None, None, ""));
    assert_eq!(
        details("call X()|;\"\tf"),
        d("call X()", Some("f"), None, "")
    );
    assert_eq!(
        details("call X();\"\tf"),
        d("call X();\"\tf", None, None, "")
    );
    assert_eq!(details("1;\""), d("1", None, None, ""));
}

#[test]
fn a_tag_for_its_own_file() {
    let is_static = |line: &str| Entry::parse(line.as_bytes()).is_some_and(|tag| tag.is_static());
    assert!(is_static("a\tf\t1;\"\tf\tfile:"));
    assert!(!is_static("a\tf\tfile:"));
    assert!(!is_static("a\tfile:\t1;\"\tprofile:"));
    assert_eq!(Entry::parse(b"a\tb"), None);
}
