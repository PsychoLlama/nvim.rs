//! Highlight groups on this editor's screen.
//!
//! The groups themselves -- the table, links, the builtin groups and their
//! defaults, and the `:highlight` language -- are the `hlgroup` crate's.
//! What lives here is what they mean to the editor: the one table every
//! module looks groups up in ([`table`]), the commands and API calls that
//! change it, the listings, and [`highlight_changed`], which turns the
//! builtin groups into the attribute numbers the drawing code paints with.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::cstr;
use crate::narrow::as_index;
use crate::types::Handle;
use core::ffi::{CStr, c_int};

use crate::decoration_provider::decor_provider_invalidate_hl;
use crate::drawscreen::state::CLEAR_CMDLINE;
use crate::highlight::state::{
    HIGHLIGHT_ATTR, HIGHLIGHT_ATTR_LAST, HIGHLIGHT_STLNC, HIGHLIGHT_USER, NEED_HIGHLIGHT_CHANGED,
};
use crate::highlight::{HlAttrFlags, hl_get_ui_attr, syn_attr2entry};
use crate::message::msg_grid_ref;
use crate::types::{ApiString, Integer};
use crate::ui::ui_call_hl_group_set;
mod error;
pub(crate) use self::error::HighlightError;

pub(crate) use hlgroup::builtin::*;

// The carve of the transpiled module; see each child's docs.
mod defaults;
pub(crate) use self::defaults::*;
mod table;
pub(crate) use self::table::*;
mod list;
pub(crate) use self::list::*;
mod query;
pub(crate) use self::query::*;
mod command;
pub(crate) use self::command::*;
mod apply;
pub(crate) use self::apply::*;

pub(crate) const E_GROUP_HAS_SETTINGS_HIGHLIGHT_LINK_IGNORED: &CStr =
    c"E414: Group has settings, highlight link ignored";

/// Applies the difference between `User{i+1}` and `StatusLine` to
/// `StatusLineNC`, in scratch entry `hlcnt + i`, and answers the attribute
/// id that combination resolves to.
///
/// `id` is the `User` group, `id_s` `StatusLine`, `id_alt` `StatusLineNC`.
/// The scratch entry has to be a real group because `syn_id2attr` is asked
/// for it — see [`highlight_changed`].
fn combine_stl_hlt(
    id: c_int,
    id_s: c_int,
    id_alt: c_int,
    hlcnt: c_int,
    i: c_int,
    hlf: c_int,
) -> c_int {
    // SAFETY (whole body): the editor's own tables, on the main thread.
    let scratch = hlcnt + i + 1;
    let base = if id_alt == 0 {
        // No `StatusLineNC` of its own: start from the resolved attribute.
        // Upstream puts the resolved attribute *id* into the two
        // attribute-*bit* fields here (`sg_cterm`/`sg_gui`), which is not
        // a set of attribute bits at all. The arm is unreachable --
        // `id_alt` is `HLF_SNC`'s final id, and a builtin group always
        // has one -- so this is carried as written rather than fixed.
        let attr = HlAttrFlags::from_bits(HIGHLIGHT_ATTR.with(|attrs| attrs[as_index(hlf)]));
        HlGroup {
            cterm: attr,
            gui: attr,
            ..HlGroup::ZEROED
        }
    } else {
        group(id_alt)
    };
    let combined = base.with_difference(&group(id), &group(id_s));

    with_group(scratch, |entry| *entry = combined);
    set_hl_attr(scratch);
    syn_id2attr(scratch)
}

/// Resolves every builtin group into `HIGHLIGHT_ATTR[]`, and sets up
/// `User1`..`User9`.
///
/// Called when nvim starts and on the first redraw after any `:highlight`.
pub(crate) fn highlight_changed() {
    // `HLF_MSG`'s blend flag lives on the message grid; acquired once.
    let msg_grid = msg_grid_ref();
    NEED_HIGHLIGHT_CHANGED.set(false);

    // Sentinel: used when no highlight is active.
    HIGHLIGHT_ATTR.with_mut(|attrs| attrs[HLF_NONE as usize] = 0);

    let mut id_s = None;
    let mut id_snc = 0;
    for hlf in 1..HLF_COUNT {
        let name = HLF_NAMES[as_index(hlf)];
        let id = syn_check_group(name.to_bytes());
        assert!(id != 0, "builtin highlight group {hlf} could not be added");

        let mut ns_id = Handle::new(0);
        let mut final_id = id;
        syn_ns_get_final_id(&mut ns_id, &mut final_id);
        if hlf == HLF_SNC {
            id_snc = final_id;
        } else if hlf == HLF_S {
            id_s = Some(final_id);
        }

        let attr = hl_get_ui_attr(ns_id.get(), hlf, final_id, hlf == HLF_INACTIVE);
        HIGHLIGHT_ATTR.with_mut(|attrs| attrs[as_index(hlf)] = attr);
        if attr == HIGHLIGHT_ATTR_LAST.with(|last| last[as_index(hlf)]) {
            continue;
        }
        if hlf == HLF_MSG {
            CLEAR_CMDLINE.set(true);
            msg_grid.set_blending(syn_attr2entry(attr).hl_blend > -1);
        }
        ui_call_hl_group_set(ApiString::from_cstr(name), Integer::from(attr));
        HIGHLIGHT_ATTR_LAST.with_mut(|last| last[as_index(hlf)] = attr);
    }

    // Ten scratch entries, live at once in case the attribute table
    // overflows while they are being built: nine for User1-User9 combined
    // with StatusLineNC, one for the StatusLine default.
    let hlcnt = highlight_num_groups();
    open_scratch(hlcnt, 10);
    // Make id_s always valid, using the last (all-zero) scratch entry.
    let id_s = id_s.unwrap_or(hlcnt + 10);
    for i in 0..9 {
        let userhl = cstr::owned(format!("User{}", i + 1).as_bytes());
        let id = syn_name2id(&userhl);
        let (user, stlnc) = if id == 0 {
            (0, 0)
        } else {
            (
                syn_id2attr(id),
                combine_stl_hlt(id, id_s, id_snc, hlcnt, i, HLF_SNC),
            )
        };
        HIGHLIGHT_USER.with_mut(|table| table[as_index(i)] = user);
        HIGHLIGHT_STLNC.with_mut(|table| table[as_index(i)] = stlnc);
    }
    close_scratch(hlcnt);

    decor_provider_invalidate_hl();
}
