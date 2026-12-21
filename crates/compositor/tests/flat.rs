//! Lines made out of several layers.

use cells::Glyph;
use compositor::{Area, Edges, Flat, topmost};
use screengrid::{Attr, Cells, SPACE};

const WIDE: &str = "漢";

/// `_` is the right half of a double-width character.
fn glyphs(text: &str) -> Vec<Glyph> {
    let one = |c: char| match c {
        '_' => Glyph::EMPTY,
        c => Glyph::inline(c.to_string().as_bytes()).unwrap(),
    };
    text.chars().map(one).collect()
}

const NEITHER: Edges = Edges {
    left: false,
    right: false,
};

/// Blend `cols` of `above` over `below`, each with the attributes that its
/// place has in `attrs`. A mix is `below * 100 + above`, and one of `opaque`
/// below lets no character through. The order they were asked for comes last.
fn blend(
    above: (&str, &[Attr]),
    below: (&str, &[Attr]),
    cols: core::ops::Range<usize>,
    opaque: &[Attr],
) -> (Vec<Glyph>, Vec<Attr>, Vec<(Attr, Attr)>) {
    let width = below.1.len();
    let mut flat = Flat::empty();
    flat.resize(width);
    let mut line = flat.begin(width, NEITHER);
    let cells = Cells {
        glyphs: &glyphs(above.0),
        attrs: above.1,
    };
    line.copy(0..width, &cells, false);
    let mut asked = Vec::new();
    let under = Cells {
        glyphs: &glyphs(below.0),
        attrs: below.1,
    };
    line.blend(cols, &under, |back, front, is_through| {
        asked.push((back, front));
        *is_through &= !opaque.contains(&back);
        back * 100 + front
    });
    let cells = flat.cells(0);
    (cells.glyphs.to_vec(), cells.attrs.to_vec(), asked)
}

#[test]
fn a_blank_lets_the_character_below_through() {
    let (line, attrs, asked) = blend(("a b", &[1, 2, 3]), ("xyz", &[7, 8, 9]), 0..3, &[]);
    assert_eq!(line, glyphs("ayb"));
    assert_eq!(attrs, [701, 802, 903], "every attribute is mixed");
    assert_eq!(asked, [(7, 1), (8, 2), (9, 3)]);
    // So does the blank pattern of braille.
    let (line, ..) = blend(("\u{2800}q", &[0, 0]), ("xy", &[0, 0]), 0..2, &[]);
    assert_eq!(line, glyphs("xq"));
}

#[test]
fn what_was_never_drawn_does_not_come_through() {
    let (line, ..) = blend(("  ", &[0, 0]), ("_y", &[5, 6]), 0..1, &[]);
    assert_eq!(line, glyphs("  "));
}

#[test]
fn a_wide_character_comes_through_whole() {
    let below = format!("x{WIDE}_z");
    let (line, attrs, asked) = blend(
        ("a   ", &[1, 2, 3, 4]),
        (&below, &[10, 20, 30, 40]),
        0..4,
        &[],
    );
    assert_eq!(line, glyphs(&format!("a{WIDE}_z")));
    assert_eq!(attrs, [1001, 2002, 3003, 4004]);
    assert_eq!(asked, [(10, 1), (20, 2), (30, 3), (40, 4)]);
    // Or not at all.
    let below = format!("{WIDE}_");
    let (line, ..) = blend((" q", &[0, 0]), (&below, &[0, 0]), 0..2, &[]);
    assert_eq!(line, glyphs(" q"));
    // Its right half can be past the columns asked for, but not the line.
    let (line, attrs, _) = blend(("  ", &[1, 2]), (&below, &[10, 20]), 0..1, &[]);
    assert_eq!(line, glyphs(&below));
    assert_eq!(attrs, [1001, 2002]);
    let (line, ..) = blend((" ", &[1]), (WIDE, &[10]), 0..1, &[]);
    assert_eq!(line, glyphs(WIDE));
}

#[test]
fn a_mix_can_keep_the_character_back() {
    let (line, attrs, _) = blend(("   ", &[1, 2, 3]), ("xyz", &[7, 8, 9]), 1..3, &[8]);
    assert_eq!(line, glyphs("  z"));
    assert_eq!(attrs, [1, 802, 903], "the first is not asked for");
}

fn area(row: i32, col: i32, rows: i32, cols: i32) -> Area {
    Area {
        row,
        col,
        rows,
        cols,
    }
}

#[test]
fn the_topmost_layer_shows_up_to_the_next() {
    let layers = || {
        [
            ("screen", area(0, 0, 10, 80)),
            ("low", area(2, 10, 3, 20)),
            ("high", area(3, 15, 3, 5)),
        ]
    };
    let at = |row, col| topmost(layers(), row, col);
    assert_eq!(at(0, 0), Some(("screen", 80)));
    assert_eq!(at(2, 0), Some(("screen", 10)));
    assert_eq!(at(2, 12), Some(("low", 30)));
    assert_eq!(at(3, 12), Some(("low", 15)));
    assert_eq!(at(3, 15), Some(("high", 20)));
    assert_eq!(at(3, 20), Some(("low", 30)));
    assert_eq!(at(3, 30), Some(("screen", 80)));
    assert_eq!(at(10, 0), None);
    assert!(area(-1, -2, 2, 3).contains(0, 0));
    assert!(!area(-1, -2, 2, 3).contains(0, 1));
}

const BOTH: Edges = Edges {
    left: true,
    right: true,
};

/// A line of one layer, begun a column further out on both sides.
fn whole(text: &str) -> (String, core::ops::Range<usize>) {
    let cells = glyphs(text);
    let mut flat = Flat::empty();
    flat.resize(cells.len());
    let mut line = flat.begin(cells.len(), BOTH);
    let all = 0..cells.len();
    let attrs = vec![0; cells.len()];
    let layer = Cells {
        glyphs: &cells,
        attrs: &attrs,
    };
    line.copy(all.clone(), &layer, false);
    line.mend(all);
    let wanted = line.finish();
    let out = flat.cells(0).glyphs.iter();
    let one = |glyph: &Glyph| match glyph.inline_text().unwrap() {
        b"" => "_".to_owned(),
        bytes => String::from_utf8(bytes.to_vec()).unwrap(),
    };
    (out.map(one).collect(), wanted)
}

#[test]
fn an_edge_is_kept_for_the_other_half_of_a_character() {
    assert_eq!(whole("abcd"), ("abcd".into(), 1..3));
    let left = format!("{WIDE}_cd");
    assert_eq!(whole(&left), (left.clone(), 0..3));
    let right = format!("ab{WIDE}_");
    assert_eq!(whole(&right), (right.clone(), 1..4));
    // The left half is out of reach: a space.
    assert_eq!(whole("_bcd"), (" bcd".into(), 1..3));
}

#[test]
fn a_layer_cuts_the_wide_characters_it_covers_half_of() {
    let mut flat = Flat::empty();
    flat.resize(6);
    let mut line = flat.begin(6, NEITHER);
    let below = glyphs(&format!("a{WIDE}_{WIDE}_z"));
    let attrs = [1; 6];
    let stretch = |cols: core::ops::Range<usize>| Cells {
        glyphs: &below[cols.clone()],
        attrs: &attrs[cols],
    };
    line.copy(0..2, &stretch(0..2), true);
    line.mend(0..2);
    line.fill(2..4, Glyph::ascii(b'#'), 9);
    line.mend(2..4);
    line.copy(4..6, &stretch(4..6), false);
    line.mend(4..6);
    assert_eq!(line.finish(), 0..6);
    assert_eq!(flat.cells(0).glyphs, glyphs("a ## z"));
    assert_eq!(flat.cells(2).attrs, [9, 9, 1, 1]);
}

#[test]
fn cells_never_drawn_get_no_attributes() {
    let mut flat = Flat::empty();
    flat.resize(5);
    let mut line = flat.begin(5, NEITHER);
    let cells = Cells {
        glyphs: &[SPACE; 5],
        attrs: &[-1, -5, 3, -2, 0],
    };
    line.copy(0..5, &cells, false);
    assert!(flat.hide_unshown(1..4));
    assert_eq!(flat.cells(0).attrs, [-1, 0, 3, 0, 0]);
    assert!(!flat.hide_unshown(1..4));
}
