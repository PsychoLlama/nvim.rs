//! The group table and `:highlight`, driven without an editor.

use attrtable::color::Spelling;
use cells::{HlAttrFlags, RgbValue};
use hlgroup::command::{
    self, AttrTarget, Command, CtermValue, Effect, Key, LinkFlags, Linked, Resolve, Which,
};
use hlgroup::{Groups, KeyError, LinkError, NameError, Origin};

/// A script and line, as the editor's context is.
#[derive(Clone, Copy, PartialEq, Debug)]
struct At(i32, i32);

impl Origin for At {
    const NONE: Self = At(0, 0);
    fn same_script(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

fn printable(byte: u8) -> bool {
    (0x20..0x7f).contains(&byte)
}

fn add(table: &mut Groups<At>, name: &str) -> i32 {
    table
        .check(name.as_bytes(), &printable)
        .id
        .expect("a valid name")
}

/// An editor with `Normal` given `ctermfg=7` and no background, 256
/// colours, and two RGB colour names.
struct Env;

impl Resolve for Env {
    fn normal_cterm(&self, fg: bool) -> i32 {
        if fg { 8 } else { 0 }
    }
    fn terminal_colors(&self) -> i32 {
        256
    }
    fn gui_color(&self, name: &[u8]) -> Option<(RgbValue, Spelling)> {
        match name {
            b"#102030" => Some((0x10_20_30, Spelling::Number)),
            b"fg" => Some((0xff_ff_ff, Spelling::Foreground)),
            _ => None,
        }
    }
    fn font(&self, _: &[u8]) -> i32 {
        3
    }
}

/// Every pair of `:hi {group} {pairs}` stored in `id`, as the editor's loop
/// does, stopping at the first refusal.
fn define(table: &mut Groups<At>, id: i32, pairs: &str, init: bool) -> Result<(), KeyError> {
    let line = format!("G {pairs}");
    let Ok(Command::Define { keys, .. }) = command::parse(line.as_bytes(), init) else {
        panic!("{line:?} is a definition");
    };
    for key in keys {
        let (at, key) = key?;
        let group = table.group_mut(id);
        if group.apply(at, key, init, &Env)? != Effect::Cleared {
            group.settle(init);
        }
    }
    Ok(())
}

#[test]
fn names_are_looked_up_without_case_and_added_once() {
    let mut table = Groups::<At>::new();
    let normal = add(&mut table, "Normal");
    assert_eq!(normal, 1);
    assert_eq!(add(&mut table, "NORMAL"), normal);
    assert_eq!(table.find(b"normal"), normal);
    assert_eq!(table.find(b"Comment"), 0);
    assert_eq!(table.name(normal), c"Normal");
    assert_eq!(table.name(0), c"");
    assert!(table.group(normal).cleared, "a new group has no settings");
}

#[test]
fn a_name_is_refused_for_what_it_holds() {
    let mut table = Groups::<At>::new();
    let refused = |table: &mut Groups<At>, name: &[u8]| table.check(name, &printable).id;
    assert_eq!(
        refused(&mut table, b"no space"),
        Err(NameError::InvalidChar)
    );
    assert_eq!(refused(&mut table, b"tab\x01"), Err(NameError::Unprintable));
    assert_eq!(refused(&mut table, &[b'x'; 201]), Err(NameError::TooLong));
    assert!(table.is_empty());
}

#[test]
fn a_nested_capture_falls_back_to_its_parent_while_cleared() {
    let mut table = Groups::<At>::new();
    let child = add(&mut table, "@markup.heading.1");
    let parent = table.find(b"@markup.heading");
    assert_ne!(parent, 0, "the parent is added with the child");
    assert_ne!(table.find(b"@markup"), 0, "and the grandparent with it");
    assert_eq!(table.group(child).parent, parent);
    assert_eq!(table.next_in_chain(child), Some(parent));

    table.group_mut(child).cleared = false;
    assert_eq!(table.next_in_chain(child), None);
}

#[test]
fn a_link_is_refused_over_settings_unless_forced() {
    let mut table = Groups::<At>::new();
    let from = add(&mut table, "From");
    let to = add(&mut table, "To");
    let plain = LinkFlags::default();
    assert_eq!(table.link(from, to, plain, At(1, 10)), Linked::Changed);
    assert_eq!(table.next_in_chain(from), Some(to));
    assert_eq!(table.link(from, to, plain, At(1, 11)), Linked::Unchanged);

    define(&mut table, from, "ctermfg=1", false).expect("a valid pair");
    assert_eq!(table.group(from).link, 0, "settings unlink a group");
    assert_eq!(table.link(from, to, plain, At(2, 1)), Linked::Refused);
    let forced = LinkFlags {
        force: true,
        ..plain
    };
    assert_eq!(table.link(from, to, forced, At(2, 1)), Linked::Changed);
    assert_eq!(table.group(from).origin, At(2, 1));
}

#[test]
fn clearing_keeps_the_default_link() {
    let mut table = Groups::<At>::new();
    let from = add(&mut table, "From");
    let to = add(&mut table, "To");
    let default = LinkFlags {
        default: true,
        ..LinkFlags::default()
    };
    assert_eq!(table.link(from, to, default, At(1, 1)), Linked::Changed);
    define(&mut table, from, "gui=bold guifg=#102030", false).expect("valid pairs");
    let group = table.group_mut(from);
    group.clear();
    assert_eq!(group.link, to);
    assert_eq!(group.origin, At(1, 1), "where the default link was set");
    assert_eq!(group.gui_fg.resolved(), -1);
}

#[test]
fn the_command_forms_are_told_apart() {
    assert!(matches!(command::parse(b"", false), Ok(Command::ListAll)));
    assert!(matches!(
        command::parse(b"Normal", false),
        Ok(Command::List(b"Normal"))
    ));
    assert!(matches!(
        command::parse(b"clear", false),
        Ok(Command::ClearAll)
    ));
    assert!(matches!(
        command::parse(b"def link A B", false),
        Ok(Command::Link {
            default: true,
            from: b"A",
            to: b"B"
        })
    ));
    assert!(matches!(
        command::parse(b"link A", false),
        Err(LinkError::NotEnoughArguments { from: 5 })
    ));
    assert!(matches!(
        command::parse(b"link A B C", false),
        Err(LinkError::TooManyArguments { from: 5 })
    ));
    assert!(matches!(
        command::parse(b"clear Comment", false),
        Ok(Command::Define {
            clear: true,
            name: b"Comment",
            ..
        })
    ));
}

#[test]
fn pairs_read_as_their_keys_say() {
    let line = b"G cterm=bold,underdouble ctermbg=Red guisp='#102030' blend=NONE start=x";
    let Ok(Command::Define { keys, .. }) = command::parse(line, false) else {
        panic!("a definition");
    };
    let keys: Vec<_> = keys.map(|key| key.expect("valid").1).collect();
    assert_eq!(
        keys,
        [
            Key::Attrs {
                target: AttrTarget::Cterm,
                flags: HlAttrFlags::BOLD | HlAttrFlags::UNDERDOUBLE,
            },
            Key::Cterm {
                fg: false,
                value: CtermValue::Name(b"Red"),
            },
            Key::Gui {
                which: Which::Sp,
                name: Some(b"#102030"),
            },
            Key::Blend(-1),
            Key::Ignored,
        ]
    );
}

#[test]
fn a_refused_pair_stops_the_rest_but_keeps_what_came_before() {
    let mut table = Groups::<At>::new();
    let id = add(&mut table, "G");
    let refused = define(&mut table, id, "ctermfg=3 gui=boldx guifg=#102030", false);
    // The list starts after "G ": the offset is into the whole line.
    assert_eq!(refused, Err(KeyError::IllegalValue { value: 16..21 }));
    let group = table.group(id);
    assert_eq!(group.cterm_fg, 4, "stored plus one");
    assert_eq!(group.gui_fg.resolved(), -1, "never reached");

    assert_eq!(
        define(&mut table, id, "ctermbg=bg", false),
        Err(KeyError::BgUnknown)
    );
    assert!(
        table.group(id).given.cterm,
        "the flag is set before the refusal"
    );
    assert_eq!(
        define(&mut table, id, "nokey=1", false),
        Err(KeyError::IllegalKey { key: 2 })
    );
    assert_eq!(
        define(&mut table, id, "guifg", false),
        Err(KeyError::MissingEqualSign { key: 2 })
    );
}

#[test]
fn a_default_never_overwrites_what_was_given() {
    let mut table = Groups::<At>::new();
    let id = add(&mut table, "G");
    define(&mut table, id, "guifg=#102030", false).expect("valid");
    define(&mut table, id, "guifg=fg ctermfg=fg", true).expect("valid");
    let group = table.group(id);
    assert_eq!(group.gui_fg.value, 0x10_20_30);
    assert_eq!(
        group.cterm_fg, 8,
        "cterm was not given, so the default lands"
    );

    assert_eq!(
        define(&mut table, id, "font=x", true),
        Err(KeyError::IllegalKey { key: 2 }),
        "a default font for a group given gui= is refused, as upstream"
    );
    define(&mut table, id, "font=x", false).expect("valid");
    assert_eq!(table.group(id).font, 3);
}

#[test]
fn a_light_terminal_colour_takes_bold_and_gives_it_back() {
    let mut table = Groups::<At>::new();
    let id = add(&mut table, "G");
    let eight = |table: &mut Groups<At>, pairs| {
        let line = format!("G {pairs}");
        let Ok(Command::Define { keys, .. }) = command::parse(line.as_bytes(), false) else {
            panic!("a definition");
        };
        struct Eight;
        impl Resolve for Eight {
            fn normal_cterm(&self, _: bool) -> i32 {
                0
            }
            fn terminal_colors(&self) -> i32 {
                8
            }
            fn gui_color(&self, _: &[u8]) -> Option<(RgbValue, Spelling)> {
                None
            }
            fn font(&self, _: &[u8]) -> i32 {
                -1
            }
        }
        for key in keys {
            let (at, key) = key.expect("valid");
            table
                .group_mut(id)
                .apply(at, key, false, &Eight)
                .expect("valid");
        }
    };
    eight(&mut table, "ctermfg=LightRed");
    assert!(table.group(id).cterm.has(HlAttrFlags::BOLD));
    assert!(table.group(id).cterm_bold);
    eight(&mut table, "ctermfg=1");
    assert!(!table.group(id).cterm.has(HlAttrFlags::BOLD));
}

#[test]
fn the_scratch_entries_come_and_go() {
    let mut table = Groups::<At>::new();
    add(&mut table, "A");
    add(&mut table, "B");
    table.open_scratch(2, 10);
    assert_eq!(table.len(), 12);
    assert_eq!(table.group(12).name, c"");
    table.close_scratch(2);
    assert_eq!(table.len(), 2);
}
