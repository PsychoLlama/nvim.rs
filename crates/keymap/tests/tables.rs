//! The mapping tables with no editor: definitions, removals, twins and the
//! re-hash a change of modes forces.

use core::ffi::c_int;
use std::rc::Rc;

use keymap::{
    Definition, MapBlock, MapId, MapRhs, MapStr, MapTables, Payload, Request, Walked, map_hash,
};

const NORMAL: c_int = 1;
const VISUAL: c_int = 2;
const INSERT: c_int = 4;

#[derive(Debug)]
enum Test {}

impl Payload for Test {
    type Callback = &'static str;
    type Origin = u32;
    type Remap = bool;
    const NORMAL_SIDE: c_int = NORMAL | VISUAL;
}

fn rhs(text: &str) -> MapRhs<&'static str> {
    MapRhs {
        str: MapStr::new(text.as_bytes()),
        orig_str: MapStr::new(text.as_bytes()),
        desc: None,
        lua: None,
    }
}

fn def<'a>(rhs: &'a MapRhs<&'static str>, origin: u32) -> Definition<'a, Test> {
    Definition {
        rhs,
        noremap: false,
        silent: false,
        nowait: false,
        expr: false,
        replace_keycodes: false,
        origin,
    }
}

/// Define `lhs` -> `text` in `mode` as `:map` does: over a matching entry,
/// or as a new one.
fn map(tables: &mut MapTables<Test>, lhs: &str, text: &str, mode: c_int) -> Walked {
    let rhs = rhs(text);
    let def = def(&rhs, 7);
    let req = Request {
        lhs: lhs.as_bytes(),
        mode,
        abbr: false,
        def: Some(&def),
        unique: false,
        simplified_round: false,
        round: 0,
    };
    let mut did_it = false;
    let hash = map_hash::<Test>(mode, lhs.as_bytes()[0]);
    let (walked, _) = req.bucket(tables, hash, &mut did_it, &|| false);
    if !did_it {
        let id = MapId(tables.next_id);
        tables.next_id += 1;
        tables.insert(MapBlock::new(id, lhs.as_bytes(), &def, mode, false), false);
    }
    walked
}

/// `:unmap` of `lhs` in `mode`, first round only; answer whether it matched.
fn unmap(tables: &mut MapTables<Test>, lhs: &str, mode: c_int) -> bool {
    let req = Request::<Test> {
        lhs: lhs.as_bytes(),
        mode,
        abbr: false,
        def: None,
        unique: false,
        simplified_round: false,
        round: 0,
    };
    let mut did_it = false;
    let hash = map_hash::<Test>(mode, lhs.as_bytes()[0]);
    req.bucket(tables, hash, &mut did_it, &|| false);
    did_it
}

fn entries(tables: &MapTables<Test>) -> Vec<(String, String, c_int)> {
    tables
        .walk(false)
        .map(|mp| {
            let text = |b: &[u8]| String::from_utf8(b.to_vec()).expect("test text is UTF-8");
            (text(mp.keys()), text(mp.rhs()), mp.m_mode)
        })
        .collect()
}

#[test]
fn a_definition_over_the_same_keys_reuses_the_entry() {
    let mut tables = MapTables::<Test>::new();
    map(&mut tables, "gx", "one", NORMAL);
    map(&mut tables, "gx", "two", NORMAL);
    assert_eq!(entries(&tables), [("gx".into(), "two".into(), NORMAL)]);
}

#[test]
fn a_unique_definition_over_taken_keys_clashes() {
    let mut tables = MapTables::<Test>::new();
    map(&mut tables, "gx", "one", NORMAL);
    let rhs = rhs("two");
    let def = def(&rhs, 0);
    let req = Request {
        lhs: b"gx",
        mode: NORMAL,
        abbr: false,
        def: Some(&def),
        unique: true,
        simplified_round: false,
        round: 0,
    };
    let mut did_it = false;
    let hash = map_hash::<Test>(NORMAL, b'g');
    assert_eq!(
        req.bucket(&mut tables, hash, &mut did_it, &|| false).0,
        Walked::Clash
    );
    assert_eq!(entries(&tables), [("gx".into(), "one".into(), NORMAL)]);
}

#[test]
fn unmapping_some_modes_keeps_the_rest() {
    let mut tables = MapTables::<Test>::new();
    map(&mut tables, "gx", "one", NORMAL | VISUAL);
    assert!(unmap(&mut tables, "gx", VISUAL));
    assert_eq!(entries(&tables), [("gx".into(), "one".into(), NORMAL)]);
    assert!(unmap(&mut tables, "gx", NORMAL));
    assert!(entries(&tables).is_empty());
    assert!(!unmap(&mut tables, "gx", NORMAL));
}

#[test]
fn unmapping_needs_the_whole_lhs() {
    let mut tables = MapTables::<Test>::new();
    map(&mut tables, "gxy", "one", NORMAL);
    assert!(!unmap(&mut tables, "gx", NORMAL));
    assert_eq!(entries(&tables).len(), 1);
}

#[test]
fn losing_the_normal_side_moves_an_entry_to_the_other_bucket() {
    let mut tables = MapTables::<Test>::new();
    map(&mut tables, "a", "one", NORMAL | INSERT);
    let normal = map_hash::<Test>(NORMAL, b'a');
    let insert = map_hash::<Test>(INSERT, b'a');
    assert_ne!(normal, insert);
    assert_eq!(tables.list(normal, false).len(), 1);
    tables.clear_mode(NORMAL, false);
    assert!(tables.list(normal, false).is_empty());
    assert_eq!(tables.list(insert, false).len(), 1);
    tables.clear_mode(INSERT, false);
    assert!(tables.walk(false).next().is_none());
}

#[test]
fn the_newest_entry_is_walked_first() {
    let mut tables = MapTables::<Test>::new();
    map(&mut tables, "ga", "one", NORMAL);
    map(&mut tables, "gb", "two", NORMAL);
    let keys: Vec<_> = entries(&tables).into_iter().map(|e| e.0).collect();
    assert_eq!(keys, ["gb", "ga"]);
}

#[test]
fn removing_one_twin_unlinks_the_other_and_keeps_the_callback() {
    let mut tables = MapTables::<Test>::new();
    let mut shared = rhs("x");
    shared.lua = Some(Rc::new("callback"));
    let def = def(&shared, 0);
    let a = tables.insert(MapBlock::new(MapId(1), b"\x08", &def, NORMAL, true), false);
    let b = tables.insert(
        MapBlock::new(MapId(2), b"<C-H>", &def, NORMAL, false),
        false,
    );
    tables.pair(false, a, b);
    let first = tables.find(false, a).expect("a is in");
    assert_eq!(
        tables.twin_keys(false, first).map(MapStr::as_bytes),
        Some(&b"<C-H>"[..])
    );
    let lua = Rc::clone(shared.lua.as_ref().expect("set above"));
    assert_eq!(Rc::strong_count(&lua), 4);

    let hash = map_hash::<Test>(NORMAL, b'\x08');
    tables.remove_at(hash, false, 0);
    assert!(tables.find(false, a).is_none());
    assert_eq!(tables.find(false, b).and_then(|mp| mp.m_alt), None);
    assert_eq!(Rc::strong_count(&lua), 3);
}

#[test]
fn an_empty_string_owns_nothing_and_still_has_its_nul() {
    let empty = MapStr::new(b"");
    assert!(empty.is_empty());
    assert_eq!(empty.as_bytes_with_nul(), b"\0");
    assert_eq!(MapStr::new(b"ab").as_cstr(), c"ab");
}
