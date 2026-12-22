//! The engine parsing a buffer with keywords, through a host of the test's
//! own: no editor, no regexp.

use core::cell::{Ref, RefCell, RefMut};
use core::ffi::c_int;

use pos::{ColNr, LineNr};
use syntax::{Block, Exec, Host, IdList, KeyEntry, Search, SynFlags, SynGroup, SynState};
use unicode::{Codepoint, WordSet};

/// A block and some lines. A group's attribute is its id plus 100.
#[derive(Debug)]
struct World {
    block: RefCell<Block<()>>,
    lines: Vec<&'static [u8]>,
}

#[derive(Clone, Copy, Debug)]
struct Lines(&'static World);

impl Host for Lines {
    type Prog = ();
    type Read = Ref<'static, Block<()>>;
    type Edit = RefMut<'static, Block<()>>;

    fn read(self) -> Self::Read {
        self.0.block.borrow()
    }
    fn edit(self) -> Self::Edit {
        self.0.block.borrow_mut()
    }
    fn same_target(self, other: Lines) -> bool {
        core::ptr::eq(self.0, other.0)
    }
    fn buffer_key(self) -> i32 {
        1
    }
    fn changedtick(self) -> i64 {
        1
    }
    fn line_count(self) -> LineNr {
        LineNr::new(c_int::try_from(self.0.lines.len()).expect("a few lines"))
    }
    fn with_line<R>(self, lnum: LineNr, f: impl FnOnce(&[u8]) -> R) -> R {
        let at = usize::try_from(lnum.get() - 1).expect("a line number");
        f(self.0.lines[at])
    }
    fn line_len(self, lnum: LineNr) -> ColNr {
        self.with_line(lnum, |line| ColNr::from_index(line.len()))
    }
    fn synmaxcol(self) -> i64 {
        0
    }
    fn words(self) -> WordSet {
        WordSet::ASCII
    }
    fn syntax_words(self) -> Option<WordSet> {
        None
    }
    fn fold_keyword(self, keyword: &[u8], _room: usize) -> Vec<u8> {
        keyword.to_ascii_lowercase()
    }
    fn joins(self, _one: Codepoint, _two: Codepoint) -> bool {
        false
    }
    fn attr_of(self, id: c_int) -> i32 {
        id + 100
    }
    fn rows(self) -> i32 {
        24
    }
    fn display_tick(self) -> u64 {
        1
    }
    fn interrupted(self) -> bool {
        false
    }
    fn timing(self) -> bool {
        false
    }
    fn now(self) -> u64 {
        0
    }
    fn exec(self, _prog: &mut Option<()>, _search: Search<'_>) -> Exec {
        Exec {
            found: None,
            timed_out: false,
        }
    }
    fn in_c_comment(self, _lnum: LineNr, _maxlines: c_int) -> bool {
        false
    }
}

/// A keyword of group `id`, not contained in anything.
fn keyword(id: i16) -> KeyEntry {
    KeyEntry {
        syn: SynGroup { inc_tag: 0, id },
        cont_in_list: IdList::NONE,
        next_list: IdList::NONE,
        flags: SynFlags::NONE,
        conceal_char: 0,
    }
}

/// The attribute of every cell of line `lnum`.
fn attrs(host: Lines, lnum: i32) -> Vec<c_int> {
    let mut parser = SynState::new();
    parser.start(host, LineNr::new(lnum));
    let len = host.line_len(LineNr::new(lnum)).get();
    (0..len)
        .map(|col| parser.attr_at(ColNr::new(col), None, false))
        .collect()
}

fn world(lines: Vec<&'static [u8]>) -> Lines {
    let mut block = Block::new();
    block.b_keywtab.add(b"if", keyword(1));
    block.b_keywtab_ic.add(b"then", keyword(2));
    Lines(Box::leak(Box::new(World {
        block: RefCell::new(block),
        lines,
    })))
}

#[test]
fn a_keyword_is_highlighted_where_it_stands_as_a_word() {
    let host = world(vec![b"x if y", b"iffy if"]);
    assert_eq!(attrs(host, 1), [0, 0, 101, 101, 0, 0]);
    // Inside a longer word it is no keyword.
    assert_eq!(attrs(host, 2), [0, 0, 0, 0, 0, 101, 101]);
}

#[test]
fn a_keyword_of_the_ignore_case_table_matches_any_case() {
    let host = world(vec![b"THEN Then"]);
    assert_eq!(attrs(host, 1), [102, 102, 102, 102, 0, 102, 102, 102, 102]);
}
