//! [`set_hl_group`], the other way to define a group.
//!
//! `nvim_set_hl()` in the global namespace arrives here with the attributes
//! already parsed out of its dictionary, so this is the same work
//! [`super::do_highlight`] does key by key, done all at once.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use crate::api::keysets::KeyDict_highlight;
use crate::cursor_shape::cursor_mode_uses_syn_id;
use crate::drawscreen::state::UPDATING_SCREEN;
use crate::drawscreen::{UPD_NOT_VALID, redraw_all_later};
use crate::highlight::HlAttrs;
use crate::highlight::state::{
    CTERM_NORMAL_BG_COLOR, CTERM_NORMAL_FG_COLOR, NEED_HIGHLIGHT_CHANGED, NORMAL_BG, NORMAL_FG,
    NORMAL_SP,
};
use crate::highlight::{HlAttrFlags, hl_get_syn_attr};
use crate::lua::executor::nlua_set_sctx;
use crate::runtime::state::CURRENT_SCTX;
use crate::types::Object;
use crate::ui::{ui_default_colors_set, ui_mode_info_set};

use super::command::sourcing_lnum;
use super::{
    COLOR_IDX_HEX, COLOR_IDX_NONE, SG_LINK, group, highlight_attr_set_all, hl_has_settings,
    name_to_color, with_group,
};

/// Applies `attrs` (and `link_id`, if any) to the group with id `id`.
///
/// `dict` is the caller's `nvim_set_hl()` argument, which is still needed for
/// three things the parsed `HlAttrs` cannot carry: `force`, `update`, and the
/// *spelling* of each colour, so that `:highlight` can print back the name it
/// was given rather than a hex value.
pub(crate) fn set_hl_group(id: c_int, attrs: HlAttrs, dict: &KeyDict_highlight, link_id: c_int) {
    let is_default = attrs.rgb_ae_attr.has(HlAttrFlags::DEFAULT);

    // Return if "default" was used and the group already has settings.
    if is_default && hl_has_settings(id, true) && !dict.force.unwrap_or(false) {
        return;
    }

    // SAFETY: the editor's own tables and UI, on the main thread.
    let old_link = group(id).link;
    with_group(id, |entry| {
        entry.cleared = false;
        if link_id > 0 {
            entry.link = link_id;
            entry.script_ctx = CURRENT_SCTX.get();
            entry.script_ctx.sc_lnum += sourcing_lnum();
            nlua_set_sctx(&mut entry.script_ctx);
            entry.set |= SG_LINK.cast_signed();
            if is_default {
                entry.deflink = link_id;
                entry.deflink_sctx = CURRENT_SCTX.get();
                entry.deflink_sctx.sc_lnum += sourcing_lnum();
                nlua_set_sctx(&mut entry.deflink_sctx);
            }
        } else {
            entry.link = 0;
        }

        entry.gui = attrs.rgb_ae_attr.without(HlAttrFlags::DEFAULT);
        entry.rgb_fg = attrs.rgb_fg_color;
        entry.rgb_bg = attrs.rgb_bg_color;
        entry.rgb_sp = attrs.rgb_sp_color;
    });

    let update = dict.update.unwrap_or(false);
    let entry = group(id);
    // The colour *spellings*: what `:highlight` will print back. A name
    // becomes its table index, a number `COLOR_IDX_HEX`, and an absent key
    // either clears the index or — with `update` — inherits the linked
    // group's, so that an inherited colour still shows a name.
    let linked = (old_link > 0).then(|| group(old_link));
    let spellings = [
        (
            entry.rgb_fg,
            pick(&dict.fg, &dict.foreground),
            linked.as_ref().map(|g| g.rgb_fg_idx),
        ),
        (
            entry.rgb_bg,
            pick(&dict.bg, &dict.background),
            linked.as_ref().map(|g| g.rgb_bg_idx),
        ),
        (
            entry.rgb_sp,
            pick(&dict.sp, &dict.special),
            linked.as_ref().map(|g| g.rgb_sp_idx),
        ),
    ];
    let mut idxs = [KEEP; 3];
    for (slot, &(value, name, linked_idx)) in idxs.iter_mut().zip(&spellings) {
        // An absent key and an explicit `nil` are the same thing here.
        *slot = if name.is_some_and(|given| !given.is_nil()) {
            if value < 0 {
                COLOR_IDX_NONE
            } else if let Some(spelling) = name
                .and_then(Object::as_string)
                .filter(|spelling| !spelling.is_empty())
            {
                name_to_color(spelling.as_cstr()).1
            } else {
                COLOR_IDX_HEX
            }
        } else if !update {
            COLOR_IDX_NONE
        } else if let Some(linked_idx) = linked_idx
            && value >= 0
        {
            if linked_idx != COLOR_IDX_NONE {
                linked_idx
            } else {
                COLOR_IDX_HEX
            }
        } else {
            // `update` with nothing to inherit: leave what is there.
            KEEP
        };
    }

    with_group(id, |entry| {
        for (slot, &new) in [
            &mut entry.rgb_fg_idx,
            &mut entry.rgb_bg_idx,
            &mut entry.rgb_sp_idx,
        ]
        .into_iter()
        .zip(&idxs)
        {
            if new != KEEP {
                *slot = new;
            }
        }

        entry.cterm = attrs.cterm_ae_attr.without(HlAttrFlags::DEFAULT);
        entry.cterm_bg = c_int::from(attrs.cterm_bg_color);
        entry.cterm_fg = c_int::from(attrs.cterm_fg_color);
        entry.cterm_bold = entry.cterm.has(HlAttrFlags::BOLD);

        if attrs.hl_blend != -1 {
            entry.blend = attrs.hl_blend;
        } else if !update {
            entry.blend = -1;
        }

        // Kept so that `set_hl_attr` can rebuild the attribute after a table
        // reset. `attrs.font` already holds the `update` inheritance and an
        // explicit "NONE".
        if attrs.font >= 0 {
            entry.font = attrs.font;
        } else if dict.font.is_some() || !update {
            entry.font = -1;
        }

        entry.script_ctx = CURRENT_SCTX.get();
        entry.script_ctx.sc_lnum += sourcing_lnum();
        nlua_set_sctx(&mut entry.script_ctx);
    });

    let attr = hl_get_syn_attr(0, id, attrs);
    with_group(id, |entry| entry.attr = attr);

    // 'Normal' is special.
    let entry = group(id);
    if entry.name_u == c"NORMAL" {
        CTERM_NORMAL_FG_COLOR.set(entry.cterm_fg);
        CTERM_NORMAL_BG_COLOR.set(entry.cterm_bg);
        let changed = NORMAL_BG.get() != entry.rgb_bg
            || NORMAL_FG.get() != entry.rgb_fg
            || NORMAL_SP.get() != entry.rgb_sp;
        NORMAL_FG.set(entry.rgb_fg);
        NORMAL_BG.set(entry.rgb_bg);
        NORMAL_SP.set(entry.rgb_sp);
        if changed {
            highlight_attr_set_all();
        }
        ui_default_colors_set();
    } else if cursor_mode_uses_syn_id(id) {
        // A cursor style uses this group; its attribute has changed.
        ui_mode_info_set();
    }

    if !UPDATING_SCREEN.get() {
        redraw_all_later(UPD_NOT_VALID);
    }
    NEED_HIGHLIGHT_CHANGED.set(true);
}

/// Not a colour index: "leave the one that is there alone".
const KEEP: c_int = c_int::MIN;

/// The long key wins only if the short one was not given, which is how
/// `fg`/`foreground` and their two siblings pair up. Neither given is a nil
/// object: "the caller named no colour".
fn pick<'a>(short: &'a Option<Object>, long: &'a Option<Object>) -> Option<&'a Object> {
    short.as_ref().or(long.as_ref())
}
