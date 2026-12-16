//! Whole walks over a tree that is only in memory.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use filename::{Disk, tail_start};
use filesearch::{Host, Kind, Place, Refused, Settings, Status, Walk, find_placed, is_placed};

/// Absolute names, and what each is.
enum Node {
    Dir,
    File,
    Link(&'static str),
}

struct Tree {
    nodes: BTreeMap<String, Node>,
    here: &'static str,
    refused: RefCell<Vec<Refused>>,
    /// How many more times the user does not interrupt.
    patience: Cell<usize>,
}

/// A tree with the files `files`, and links from one name to another.
fn tree(files: &[&str], links: &[(&str, &'static str)]) -> Tree {
    let mut nodes = BTreeMap::from([(String::new(), Node::Dir)]);
    for name in files.iter().chain(links.iter().map(|(from, _)| from)) {
        for (at, _) in name.match_indices('/').skip(1) {
            nodes.insert(name[..at].to_string(), Node::Dir);
        }
    }
    nodes.extend(files.iter().map(|name| ((*name).to_string(), Node::File)));
    let links = links
        .iter()
        .map(|&(from, to)| (from.to_string(), Node::Link(to)));
    nodes.extend(links);
    Tree {
        nodes,
        here: "/",
        refused: RefCell::default(),
        patience: Cell::new(usize::MAX),
    }
}

impl Tree {
    /// `name` from the root, without links, `.`, `..` and separators at its
    /// end.
    fn resolve(&self, name: &[u8]) -> Option<String> {
        let name = std::str::from_utf8(name).expect("text");
        let full = if name.starts_with('/') {
            name.to_string()
        } else {
            format!("{}/{name}", self.here)
        };
        let mut at = String::new();
        for part in full.split('/') {
            match part {
                "" | "." => continue,
                ".." => at.truncate(at.rfind('/').unwrap_or(0)),
                _ => at = format!("{at}/{part}"),
            }
            if let Node::Link(to) = self.nodes.get(&at)? {
                at = (*to).to_string();
            }
        }
        Some(at)
    }
}

impl Disk for Tree {
    type File = String;

    fn exists(&self, name: &[u8]) -> bool {
        self.resolve(name).is_some()
    }

    fn file(&self, name: &[u8]) -> Option<String> {
        self.resolve(name)
    }
}

/// Does `name` match `pattern`, where `*` is anything?
fn matches(pattern: &[u8], name: &[u8]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((b'*', rest)) => (0..=name.len()).any(|at| matches(rest, &name[at..])),
        Some((byte, rest)) => name
            .split_first()
            .is_some_and(|(b, n)| b == byte && matches(rest, n)),
    }
}

impl Host for Tree {
    fn status(&self, name: &[u8]) -> Option<Status<String>> {
        let file = self.resolve(name)?;
        let is_directory = matches!(self.nodes[&file], Node::Dir);
        Some(Status { file, is_directory })
    }

    fn full_name(&self, name: &[u8], _force: bool) -> Vec<u8> {
        self.resolve(name)
            .map_or_else(|| name.to_vec(), String::into_bytes)
    }

    fn current_dir(&self) -> Option<Vec<u8>> {
        Some(self.here.into())
    }

    fn expand(&self, patterns: &[&[u8]]) -> Vec<Vec<u8>> {
        let mut found = Vec::new();
        for pattern in patterns {
            let (dir, last) = pattern.split_at(tail_start(pattern));
            if last.is_empty() {
                found.extend(self.status(dir).map(|_| dir.to_vec()));
                continue;
            }
            let Some(parent) = self.resolve(dir) else {
                continue;
            };
            for name in self.nodes.keys() {
                let child = name.strip_prefix(&parent).and_then(|n| n.strip_prefix('/'));
                if let Some(child) = child
                    && !child.contains('/')
                    && matches(last, child.as_bytes())
                {
                    let full = [dir, child.as_bytes(), b"/"].concat();
                    if self.status(&full).is_some_and(|s| s.is_directory) {
                        found.push(full);
                    }
                }
            }
        }
        found
    }

    fn ignore_case(&self) -> bool {
        false
    }

    fn interrupted(&self) -> bool {
        let left = self.patience.get();
        self.patience.set(left.saturating_sub(1));
        left == 0
    }

    fn refused(&self, why: Refused) {
        self.refused.borrow_mut().push(why);
    }
}

const FILES: Settings<'_> = Settings {
    kind: Kind::File,
    relative_to: None,
    suffixes: &[],
};

/// Every match for `name` along `entries`.
fn all(tree: &Tree, entries: &[&str], name: &str, settings: &Settings<'_>) -> Vec<String> {
    let place = |entry: &&str| Place {
        name: name.into(),
        ..Place::from_entry(entry.as_bytes())
    };
    let mut walk = Walk::new(entries.iter().map(place).collect());
    std::iter::from_fn(|| walk.next(settings, tree))
        .map(|name| String::from_utf8(name).expect("text"))
        .collect()
}

#[test]
fn stars_go_down_as_far_as_they_may() {
    let tree = tree(&["/p/f", "/p/a/f", "/p/a/b/f", "/p/a/b/c/f", "/q/f"], &[]);
    let find = |entry| all(&tree, &[entry], "f", &FILES);
    assert_eq!(find("/p"), ["p/f"]);
    assert_eq!(find("/p/*"), ["p/a/f"]);
    assert_eq!(find("/p/**").len(), 4);
    assert_eq!(find("/p/**1").len(), 2);
    assert_eq!(find("/p/**2").len(), 3);
    assert_eq!(find("/p/**/b"), ["p/a/b/f"]);
    assert_eq!(find("/p/a/**0"), ["p/a/f"]);
    assert_eq!(find("/nowhere/x"), [""; 0]);
}

#[test]
fn a_semicolon_goes_up_to_where_it_says() {
    let mut tree = tree(&["/f", "/p/f", "/p/a/f", "/p/a/b/x"], &[]);
    tree.here = "/p/a/b";
    let find = |entry| all(&tree, &[entry], "f", &FILES);
    assert_eq!(find("."), [""; 0]);
    assert_eq!(find(".;"), ["/p/a/f", "/p/f", "/f"]);
    assert_eq!(find(".;/p"), ["/p/a/f", "/p/f"]);
    assert_eq!(find(".;/p/a"), ["/p/a/f"]);
    assert_eq!(find(".;/p/a/b"), [""; 0]);
    assert_eq!(find("/p/a/;/q;/p"), ["/p/a/f", "/p/f"]);
}

#[test]
fn links_do_not_make_it_go_in_circles_or_answer_twice() {
    let tree = tree(
        &["/p/a/f"],
        &[("/p/a/loop", "/p"), ("/p/same", "/p/a"), ("/p/g", "/p/a/f")],
    );
    assert_eq!(all(&tree, &["/p/**"], "f", &FILES).len(), 1);
    assert_eq!(
        all(&tree, &["/p/a", "/p/same", "/p"], "f", &FILES),
        ["p/a/f"]
    );
}

#[test]
fn each_name_has_its_own_visits() {
    let tree = tree(&["/p/a/tags", "/p/a/TAGS"], &[]);
    let mut walk = Walk::new(
        ["tags", "TAGS", "tags"]
            .map(|name| Place {
                name: name.into(),
                ..Place::from_entry(b"/p/**")
            })
            .into(),
    );
    let mut next = || walk.next(&FILES, &tree);
    assert_eq!(next().as_deref(), Some(&b"p/a/tags"[..]));
    assert_eq!(next().as_deref(), Some(&b"p/a/TAGS"[..]));
    assert_eq!(next(), None);
    assert_eq!(next(), None);
}

#[test]
fn suffixes_and_kinds_decide_what_matches() {
    let tree = tree(&["/p/f.c", "/p/f.h", "/p/d/x"], &[]);
    let suffixes = [b".h".to_vec(), b".c".to_vec()];
    let find = |name, kind, suffixes| {
        let settings = Settings {
            kind,
            suffixes,
            ..FILES
        };
        all(&tree, &["/p"], name, &settings)
    };
    assert_eq!(find("f", Kind::File, &suffixes), ["p/f.h"]);
    assert_eq!(find("f", Kind::File, &[]), [""; 0]);
    assert_eq!(find("d", Kind::File, &[]), [""; 0]);
    assert_eq!(find("d", Kind::Directory, &[]), ["p/d"]);
    assert_eq!(find("d", Kind::Any, &[]), ["p/d"]);
    assert_eq!(find("f.c", Kind::Directory, &[]), [""; 0]);
}

#[test]
fn dot_slash_is_next_to_the_file_if_there_is_one() {
    let mut tree = tree(&["/p/x/f", "/q/x/f"], &[]);
    tree.here = "/q";
    let beside = Settings {
        relative_to: Some(b"/p/file"),
        ..FILES
    };
    assert_eq!(all(&tree, &["./x"], "f", &beside), ["/p/x/f"]);
    assert_eq!(all(&tree, &["./x"], "f", &FILES), ["x/f"]);
    assert_eq!(all(&tree, &["x"], "f", &beside), ["x/f"]);
}

#[test]
fn a_bad_place_is_reported_and_passed_over() {
    let tree = tree(&["/p/f"], &[]);
    let long = "x".repeat(5000);
    let found = all(&tree, &["/p/**x", &long, "/p"], "f", &FILES);
    assert_eq!(found, ["p/f"]);
    let refused = tree.refused.take();
    assert_eq!(refused, [Refused::AfterStars, Refused::TooLong]);
}

#[test]
fn an_interrupt_ends_the_search() {
    let tree = tree(&["/p/a/f", "/p/b/f"], &[]);
    tree.patience.set(1);
    assert_eq!(all(&tree, &["/p/**"], "f", &FILES), ["p/a/f"]);
}

#[test]
fn a_name_that_says_where_it_is_needs_no_place() {
    for name in ["/a", "~/a", ".", "..", "./a", "../a", "http://a"] {
        assert!(is_placed(name.as_bytes()), "{name}");
    }
    for name in ["", "a", ".a", "..a", "a/../b"] {
        assert!(!is_placed(name.as_bytes()), "{name}");
    }

    let mut tree = tree(&["/p/f.c", "/q/f.c", "/q/g"], &[]);
    tree.here = "/q";
    let beside = Settings {
        relative_to: Some(b"/p/file"),
        suffixes: &[b".c".to_vec()],
        ..FILES
    };
    let find = |name: &str, settings: &Settings<'_>| {
        find_placed(name.as_bytes(), settings, &tree)
            .map(|name| String::from_utf8(name).expect("text"))
    };
    assert_eq!(find("./f", &beside).as_deref(), Some("/p/f.c"));
    assert_eq!(find("./g", &beside).as_deref(), Some("./g"));
    assert_eq!(find("./f", &FILES), None);
    assert_eq!(find("/p/f.c", &FILES).as_deref(), Some("/p/f.c"));
    assert_eq!(find("http://a", &FILES).as_deref(), Some("http://a"));
}
