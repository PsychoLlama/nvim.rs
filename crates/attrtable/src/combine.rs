//! One set of attributes over another.

use cells::{HlAttrFlags, HlAttrs};

/// `under` with `over` on top, which is how a spelling error in a comment looks.
///
/// What `over` sets wins, and its bits are added to those of `under`, unless it
/// has [`NOCOMBINE`](HlAttrFlags::NOCOMBINE). A link that `under` has stays.
pub fn combine(under: &HlAttrs, over: &HlAttrs) -> HlAttrs {
    let mut attrs = under.clone();
    attrs.cterm_ae_attr = combine_flags(under.cterm_ae_attr, over.cterm_ae_attr);
    attrs.rgb_ae_attr = combine_flags(under.rgb_ae_attr, over.rgb_ae_attr);

    // Whether a colour is one of the palette's goes with the colour.
    let mut take_indexed = |flag: HlAttrFlags| {
        if !over.rgb_ae_attr.has(flag) {
            attrs.rgb_ae_attr -= flag;
        }
    };
    if over.cterm_fg_color > 0 || over.rgb_fg_color >= 0 {
        take_indexed(HlAttrFlags::FG_INDEXED);
    }
    if over.cterm_bg_color > 0 || over.rgb_bg_color >= 0 {
        take_indexed(HlAttrFlags::BG_INDEXED);
    }

    if over.cterm_fg_color > 0 {
        attrs.cterm_fg_color = over.cterm_fg_color;
    }
    if over.cterm_bg_color > 0 {
        attrs.cterm_bg_color = over.cterm_bg_color;
    }
    for (color, over) in [
        (&mut attrs.rgb_fg_color, over.rgb_fg_color),
        (&mut attrs.rgb_bg_color, over.rgb_bg_color),
        (&mut attrs.rgb_sp_color, over.rgb_sp_color),
        (&mut attrs.hl_blend, over.hl_blend),
        (&mut attrs.font, over.font),
    ] {
        if over >= 0 {
            *color = over;
        }
    }
    if attrs.url == -1 && over.url >= 0 {
        attrs.url = over.url;
    }
    attrs
}

/// The bits of both. The underline styles share a field, so a style of `over`
/// takes the place of the one under it.
fn combine_flags(under: HlAttrFlags, over: HlAttrFlags) -> HlAttrFlags {
    if over.has(HlAttrFlags::NOCOMBINE) {
        return over;
    }
    let style = if over.masked(HlAttrFlags::UNDERLINE_MASK).is_empty() {
        under.masked(HlAttrFlags::UNDERLINE_MASK)
    } else {
        over.masked(HlAttrFlags::UNDERLINE_MASK)
    };
    under.without(HlAttrFlags::UNDERLINE_MASK) | over.without(HlAttrFlags::UNDERLINE_MASK) | style
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_underline_style_replaces_the_one_under_it() {
        type Flags = HlAttrFlags;
        let (line, curl) = (Flags::UNDERLINE, Flags::UNDERCURL);
        assert_eq!(combine_flags(line, curl), curl);
        assert_eq!(combine_flags(curl, Flags::NONE), curl);
        let both = Flags::BOLD | Flags::ITALIC;
        assert_eq!(combine_flags(Flags::BOLD, Flags::ITALIC), both);
        let alone = Flags::NOCOMBINE | Flags::ITALIC;
        assert_eq!(combine_flags(Flags::BOLD, alone), alone);
    }
}
