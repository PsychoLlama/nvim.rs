//! One set of attributes seen through another, as a see-through window shows
//! the text under it.

use cells::{HlAttrFlags, HlAttrs, RgbValue};

use crate::palette;

/// The colours that text without any gets, -1 for one that is not set either.
#[derive(Clone, Debug)]
pub struct Normal {
    /// Of text.
    pub foreground: RgbValue,
    /// Of what is behind it.
    pub background: RgbValue,
    /// Of an underline.
    pub special: RgbValue,
    /// Whether an unset background is black and unset text white, or the other
    /// way around.
    pub is_dark: bool,
}

/// What [`AttrTable::blend`](crate::AttrTable::blend) answers.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Blended {
    /// The number of the blended attributes.
    pub id: i32,
    /// Nobody has been told about the number yet.
    pub is_new: bool,
    /// The character of the cell behind is to be shown.
    pub shows_through: bool,
}

/// `front` over `back`, letting `front.hl_blend` percent of the back through.
///
/// With `shows_through` the front cell is blank and the text behind stays, with
/// the background mixed into it. Otherwise the front's own text is drawn, pulled
/// halfway towards the text it covers.
pub(crate) fn blend(
    back: &HlAttrs,
    front: &HlAttrs,
    shows_through: bool,
    normal: &Normal,
) -> HlAttrs {
    let ratio = front.hl_blend;
    let (back_set, front_set) = (back, front);
    let (back, front) = (with_colors(back, normal), with_colors(front, normal));
    let mut blended = if shows_through {
        blend_through(ratio, &back, back_set, &front)
    } else {
        blend_over(ratio, &back, &front)
    };
    // Both colours are mixtures now, so neither is one of the palette.
    blended.rgb_ae_attr -= HlAttrFlags::FG_INDEXED | HlAttrFlags::BG_INDEXED;

    // A wholly transparent background stays so, for the terminal's own to keep
    // showing. At 100 the front gives nothing, so the back alone decides.
    let is_clear = back_set.rgb_bg_color == -1 && (ratio == 100 || front_set.rgb_bg_color == -1);
    blended.rgb_bg_color = if is_clear {
        -1
    } else {
        mix(ratio, back.rgb_bg_color, front.rgb_bg_color)
    };
    blended.hl_blend = -1;
    blended
}

fn blend_through(ratio: i32, back: &HlAttrs, back_set: &HlAttrs, front: &HlAttrs) -> HlAttrs {
    let mut blended = back.clone();
    blended.rgb_fg_color = mix(ratio, back.rgb_fg_color, front.rgb_bg_color);
    // Only an underline with a colour of its own has one to mix.
    let is_colored =
        back.rgb_ae_attr.has(HlAttrFlags::UNDERLINE_MASK) && back_set.rgb_sp_color != -1;
    blended.rgb_sp_color = if is_colored {
        mix(ratio, back.rgb_sp_color, front.rgb_bg_color)
    } else {
        -1
    };
    blended.cterm_bg_color = front.cterm_bg_color;
    blended.cterm_fg_color = palette::mix(ratio, back.cterm_fg_color, front.cterm_bg_color);
    blended
}

fn blend_over(ratio: i32, back: &HlAttrs, front: &HlAttrs) -> HlAttrs {
    let mut blended = front.clone();
    blended.rgb_fg_color = mix(ratio / 2, back.rgb_fg_color, front.rgb_fg_color);
    blended.rgb_sp_color = if front.rgb_ae_attr.has(HlAttrFlags::UNDERLINE_MASK) {
        mix(ratio / 2, back.rgb_bg_color, front.rgb_sp_color)
    } else {
        -1
    };
    blended
}

/// `attrs` with every RGB colour a real one, the way the cell shows: with
/// [`INVERSE`](HlAttrFlags::INVERSE) applied, as a terminal would invert the
/// mixture instead.
fn with_colors(attrs: &HlAttrs, normal: &Normal) -> HlAttrs {
    let (light, dark) = (0xff_ffff, 0x00_0000);
    let (text, behind) = if normal.is_dark {
        (light, dark)
    } else {
        (dark, light)
    };
    let first_set = |colors: [RgbValue; 3]| {
        let set = colors.into_iter().find(|&color| color != -1);
        set.expect("the last one is a colour")
    };
    let mut attrs = attrs.clone();
    attrs.rgb_fg_color = first_set([attrs.rgb_fg_color, normal.foreground, text]);
    attrs.rgb_bg_color = first_set([attrs.rgb_bg_color, normal.background, behind]);
    attrs.rgb_sp_color = first_set([attrs.rgb_sp_color, normal.special, 0xff_0000]);
    if attrs.rgb_ae_attr.has(HlAttrFlags::INVERSE) {
        core::mem::swap(&mut attrs.rgb_bg_color, &mut attrs.rgb_fg_color);
        attrs.rgb_ae_attr -= HlAttrFlags::INVERSE;
    }
    attrs
}

/// `ratio` percent of `a` and the rest of `b`, for each of red, green and blue.
pub(crate) fn mix(ratio: i32, a: RgbValue, b: RgbValue) -> RgbValue {
    let channel = |shift: i32| {
        let (a, b) = ((a >> shift) & 0xff, (b >> shift) & 0xff);
        (ratio * a + (100 - ratio) * b) / 100
    };
    (channel(16) << 16) + (channel(8) << 8) + channel(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ratio_picks_between_the_two_colours() {
        assert_eq!(mix(0, 0xff0000, 0x0000ff), 0x0000ff);
        assert_eq!(mix(100, 0xff0000, 0x0000ff), 0xff0000);
        assert_eq!(mix(50, 0x000000, 0xffffff), 0x7f7f7f);
    }
}
