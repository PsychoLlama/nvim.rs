//! A table of attributes, used the way a screen does.

use attrtable::{Added, AttrTable, Full, MAX_ATTRS, Normal, Pairing, Source};
use cells::{HlAttrFlags, HlAttrs};

const NORMAL: Normal = Normal {
    foreground: -1,
    background: -1,
    special: -1,
    is_dark: true,
};

fn text(color: i32) -> HlAttrs {
    HlAttrs {
        rgb_fg_color: color,
        ..HlAttrs::NONE
    }
}

fn group(group: i32) -> Source {
    Source::Syntax {
        group,
        namespace: 0,
    }
}

fn id(added: Result<Added, Full>) -> i32 {
    added.expect("there is room").id
}

#[test]
fn the_same_attributes_have_the_same_number() {
    let mut table = AttrTable::new();
    let added = |id, is_new| Ok(Added { id, is_new });
    assert_eq!(table.insert(text(1), group(1)), added(1, true));
    assert_eq!(table.insert(text(2), group(1)), added(2, true));
    assert_eq!(table.insert(text(1), group(1)), added(1, false));
    // Where they are from makes no difference to nobody.
    assert_eq!(table.insert(text(1), group(2)), added(1, false));
    assert!(table.sources(1).is_empty());
    assert_eq!(table.next_id(), 3);
    for outside in [-1, 0, 3] {
        assert_eq!(table.get(outside), None);
    }

    table.keep_sources();
    table.clear();
    assert_eq!(table.insert(text(1), group(1)), added(1, true));
    assert_eq!(table.insert(text(1), group(2)), added(2, true));
    assert_eq!(table.sources(2), [(2, &group(2))]);
}

#[test]
fn a_pair_is_told_as_its_parts() {
    let mut table = AttrTable::new();
    table.keep_sources();
    let [a, b, c] = [1, 2, 3].map(|n| id(table.insert(text(n), group(n))));
    let ab = id(table.combine(a, b));
    let cab = id(table.combine(c, ab));
    let parts = [(c, &group(3)), (a, &group(1)), (b, &group(2))];
    assert_eq!(table.sources(cab), parts);
    assert_eq!(table.get(cab), Some(&text(2)));
}

#[test]
fn what_is_on_top_wins() {
    let mut table = AttrTable::new();
    let links = [c"https://a", c"https://b", c"https://a"].map(|link| table.insert_link(link));
    assert_eq!(links, [0, 1, 0]);
    let under = HlAttrs {
        rgb_fg_color: 1,
        rgb_ae_attr: HlAttrFlags::FG_INDEXED | HlAttrFlags::BOLD,
        url: links[0],
        font: 0,
        ..HlAttrs::NONE
    };
    let over = HlAttrs {
        rgb_fg_color: 2,
        rgb_bg_color: 3,
        url: links[1],
        font: 1,
        ..HlAttrs::NONE
    };
    let under = id(table.insert(under, Source::Unknown));
    let over = id(table.insert(over, Source::Unknown));
    let both = id(table.combine(under, over));
    let expected = HlAttrs {
        rgb_fg_color: 2,
        rgb_bg_color: 3,
        // The colour on top is not one of the palette.
        rgb_ae_attr: HlAttrFlags::BOLD,
        url: links[0],
        font: 1,
        ..HlAttrs::NONE
    };
    assert_eq!(table.get(both), Some(&expected));
    assert_eq!(table.link(links[1]), Some(c"https://b"));
    assert_eq!(table.combined(0, over), Some(over));
    assert_eq!(table.combined(over, 0), Some(over));
}

#[test]
fn a_blend_lets_the_back_through() {
    let mut table = AttrTable::new();
    table.keep_sources();
    let back = id(table.insert(text(0xff_ffff), group(1)));
    let solid = HlAttrs {
        rgb_bg_color: 0xff_0000,
        ..HlAttrs::NONE
    };
    let front = id(table.insert(solid, group(2)));

    // It does not say how much.
    let same = table.blend(back, front, true, || unreachable!()).unwrap();
    assert_eq!(
        (same.id, same.is_new, same.shows_through),
        (front, false, false)
    );
    // A cell that has nothing yet.
    let same = table.blend(-1, front, true, || unreachable!()).unwrap();
    assert_eq!((same.id, same.shows_through), (front, true));

    let front = id(table.with_blend(front, 50));
    assert_eq!(id(table.with_blend(front, 20)), front);
    let through = table.blend(back, front, true, || NORMAL).unwrap();
    assert!(through.is_new && through.shows_through);
    let attrs = table.get(through.id).unwrap();
    assert_eq!(attrs.rgb_fg_color, 0xff_7f7f);
    assert_eq!(attrs.rgb_bg_color, 0x7f_0000);
    assert_eq!(attrs.hl_blend, -1);

    let over = table.blend(back, front, false, || NORMAL).unwrap();
    assert!(over.is_new && !over.shows_through);
    // White pulled halfway towards white.
    assert_eq!(table.get(over.id).unwrap().rgb_fg_color, 0xff_ffff);
    assert_eq!(
        table.sources(over.id),
        [(back, &group(1)), (front, &group(2))]
    );

    // Remembered, until the colours behind it all change.
    let again = table.blend(back, front, true, || unreachable!()).unwrap();
    assert_eq!((again.id, again.is_new), (through.id, false));
    table.forget_blends();
    let light = Normal {
        is_dark: false,
        ..NORMAL
    };
    let other = table.blend(back, front, true, || light).unwrap();
    assert_ne!(other.id, through.id);
}

#[test]
fn a_full_table_says_so_until_it_is_cleared() {
    let mut table = AttrTable::new();
    let room = i32::try_from(MAX_ATTRS).unwrap() - 1;
    for n in 0..room {
        assert_eq!(id(table.insert(text(n), Source::Unknown)), n + 1);
    }
    assert_eq!(table.insert(text(room), Source::Unknown), Err(Full));
    // What is in it still has its number.
    assert_eq!(id(table.insert(text(5), Source::Unknown)), 6);
    let sans = table.insert_font(c"Sans");
    let link = table.insert_link(c"https://a");
    table.clear();
    assert_eq!(id(table.insert(text(room), Source::Unknown)), 1);
    assert_eq!((table.font(sans), table.link(link)), (Some(c"Sans"), None));
    table.clear_fonts();
    assert_eq!(table.font(sans), None);
}

#[test]
fn a_pairing_is_part_of_the_source() {
    let of = |how| Source::Pair {
        how,
        under: 1,
        over: 2,
    };
    let mut table = AttrTable::new();
    table.keep_sources();
    let combined = id(table.insert(text(1), of(Pairing::Combined)));
    let blended = id(table.insert(text(1), of(Pairing::Blended)));
    assert_ne!(combined, blended);
}
