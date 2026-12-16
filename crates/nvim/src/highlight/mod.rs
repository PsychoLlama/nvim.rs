#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

//! The attributes that text on the screen has, by number: the editor's one
//! [`AttrTable`], which the `attrtable` crate explains.
//!
//! Everything that makes a number goes through [`define`], which tells the UIs
//! about a new one. When the table fills up it is thrown away and every group
//! asks again, so a number is valid only until [`clear_hl_tables`] runs.
//!
//! Numbers come from a syntax or `:highlight` group ([`hl_get_syn_attr`], and
//! [`namespace`]'s `hl_get_ui_attr` for the builtin ones), from two numbers put
//! together ([`hl_combine_attr`], and [`hl_blend_attrs`] for `'winblend'` and
//! `'pumblend'`), and from the program in a `:terminal`
//! ([`hl_get_term_attr`]).
//!
//! A UI that asked for `ext_hlstate` wants to know *why* a cell looks the way it
//! does, which [`hl_inspect`] tells.
//!
//! [`dict`] has the API's dictionary form of attributes, and [`namespace`] the
//! definitions of groups per namespace and the `HLF_*` tables.

pub(crate) mod state;
use crate::drawscreen::screen_invalidate_highlights;
use crate::global_cell::GlobalCell;
use crate::highlight::state::{
    HIGHLIGHT_ATTR, HIGHLIGHT_ATTR_LAST, NORMAL_BG, NORMAL_FG, NORMAL_SP,
};
use crate::highlight_group::{
    HLF_COUNT, HLF_NAMES, HighlightError, highlight_attr_set_all, highlight_changed, syn_id2name,
};
use crate::narrow::as_index;
use crate::option::vars::P_BG;
use crate::os::libc::int32_t;
use crate::types::DictBuilder;
use crate::types::{ApiString, Array, Integer, Object};
use crate::ui::ui_call_hl_attr_define;
use crate::winlayer::Win;
use ::attrtable::{Added, AttrTable, Blended, Full, Normal, Source, color};
pub use cells::{HlAttrFlags, HlAttrs, RgbValue};
use core::ffi::{CStr, c_int};
use std::ffi::CString;

// Split out for size; the rest of the tree calls all of it as `highlight::*`.
pub mod dict;
pub mod namespace;

use dict::put;
pub use dict::{HLATTRS_DICT_SIZE, dict2hlattrs, hl_get_attr_by_id, hlattrs2dict};
pub use namespace::{
    hl_check_ns, hl_get_ui_attr, hl_ns_get_attrs, ns_hl_def, update_ns_hl, update_window_hl,
    win_bg_attr, win_check_ns_hl,
};
pub(crate) use namespace::{ns_get_attr, ns_get_link, win_hl_attr};

/// The attributes, by number.
static ATTRS: GlobalCell<AttrTable> = GlobalCell::new(AttrTable::new());

/// The attribute the built-in highlight group `hlf` resolves to.
///
/// One `c_int` out of the table rather than a copy of all 76 of them: this
/// is asked per spell run and per UI group.
pub(crate) fn default_hl_attr(hlf: usize) -> c_int {
    HIGHLIGHT_ATTR.get_field(|attrs| &attrs[hlf])
}

/// The colours of text without any.
fn normal_colors() -> Normal {
    Normal {
        foreground: NORMAL_FG.get(),
        background: NORMAL_BG.get(),
        special: NORMAL_SP.get(),
        is_dark: P_BG.first_byte() == b'd',
    }
}

/// The colour that `name` means, and how that spells it.
pub(crate) fn color_by_name(name: &[u8]) -> Option<(RgbValue, color::Spelling)> {
    color::find(name, &normal_colors())
}

/// Turns on `ext_hlstate` bookkeeping. Answers whether the tables had to be
/// rebuilt — everything already in them was recorded without its source.
pub fn highlight_use_hlstate() -> bool {
    if ATTRS.with(AttrTable::keeps_sources) {
        return false;
    }
    ATTRS.with_mut(AttrTable::keep_sources);
    clear_hl_tables(true);
    true
}

/// The number of attributes from anywhere but other numbers.
fn define_attrs(attrs: HlAttrs, source: Source) -> c_int {
    let add = |table: &mut AttrTable| table.insert(attrs.clone(), source.clone());
    define(&add, true)
}

/// The number that `ask` gets from the table. The UIs are told about a new one.
///
/// A full table is thrown away, for every group to ask again, and then so does
/// `ask` if `survives` says that it means the same in the new table: numbers in
/// the question do not.
///
/// Answers 0, no attributes, if there is none to be had.
fn define(ask: &dyn Fn(&mut AttrTable) -> Result<Added, Full>, survives: bool) -> c_int {
    // Set while the table is being rebuilt from inside this function, so that
    // a rebuild triggered by the rebuild gives up instead of recursing.
    static REBUILDING: GlobalCell<bool> = GlobalCell::new(false);

    let mut retried = false;
    let added = loop {
        match ATTRS.with_mut(ask) {
            Ok(added) => break added,
            Err(Full) if REBUILDING.get() || retried => {
                // The attribute table is the boundary of its one refusal: it
                // says so, and the text is drawn without attributes.
                HighlightError::TooManyAttributes.report();
                return 0;
            }
            Err(Full) => {}
        }
        REBUILDING.set(true);
        clear_hl_tables(true);
        REBUILDING.set(false);
        if !survives {
            return 0;
        }
        retried = true;
    };
    if added.is_new {
        announce(added.id);
    }
    added.id
}

/// Tells the UIs what a new number looks like.
fn announce(id: c_int) {
    let inspect = hl_inspect(id);
    let attrs = syn_attr2entry(id);
    // Internally there is one attribute set for cterm and rgb;
    // `remote_ui_hl_attr_define` is where they part company.
    ui_call_hl_attr_define(Integer::from(id), attrs.clone(), attrs, inspect);
}

/// What a newly connected UI is sent: the whole table, as one
/// `define(id, attrs, info)` per entry, then the current attribute of every
/// builtin group, as one `group_set(name, attr)` each. The caller owns the
/// UI the events go to.
///
/// The senders are trait objects rather than generic parameters: a generic
/// `pub` fn is instantiated wherever it is called, which would export the
/// attribute table its body reads (`just state-exports`).
pub fn ui_send_all_hls(
    define: &mut dyn FnMut(Integer, HlAttrs, Array),
    group_set: &mut dyn FnMut(ApiString, Integer),
) {
    // The bound is re-read each time round, as upstream's `for` did:
    // sending an event is not supposed to touch the table.
    let mut id = 1;
    while id < attr_entry_count() {
        define(Integer::from(id), syn_attr2entry(id), hl_inspect(id));
        id += 1;
    }
    for (hlf, name) in HLF_NAMES.iter().enumerate() {
        group_set(
            ApiString::from_cstr(name),
            Integer::from(default_hl_attr(hlf)),
        );
    }
}

/// The id for syntax group `idx`'s attributes, as namespace `ns_id` sees it.
///
/// Attributes that are entirely unset answer 0 rather than an entry of their
/// own — but only in the global namespace, where "unset" and "not defined in
/// this namespace" are the same thing.
pub fn hl_get_syn_attr(ns_id: c_int, idx: c_int, at_en: HlAttrs) -> c_int {
    // TODO(bfredl): should we do this unconditionally
    let anything_set = at_en.cterm_fg_color != 0
        || at_en.cterm_bg_color != 0
        || at_en.rgb_fg_color != -1
        || at_en.rgb_bg_color != -1
        || at_en.rgb_sp_color != -1
        || at_en.cterm_ae_attr != HlAttrFlags::NONE
        || at_en.rgb_ae_attr != HlAttrFlags::NONE
        || at_en.font >= 0
        || ns_id != 0;
    if !anything_set {
        return 0;
    }
    let source = Source::Syntax {
        group: idx,
        namespace: ns_id,
    };
    define_attrs(at_en, source)
}

/// `attr` with `'winblend'` applied, unless it carries a `blend=` of its own
/// — an explicit `blend=` on the group wins over the window's.
pub fn hl_apply_winblend(winbl: c_int, attr: c_int) -> c_int {
    define(&|table| table.with_blend(attr, winbl), false)
}

/// The source of attributes that no element or group has.
const PLAIN_UI: Source = Source::Ui {
    element: 0,
    group: 0,
};

/// The id for plain `HlAttrFlags::UNDERLINE`, which is what a URL is drawn with.
pub fn hl_get_underline() -> c_int {
    let mut attrs = HlAttrs::NONE;
    attrs.cterm_ae_attr = HlAttrFlags::UNDERLINE;
    attrs.rgb_ae_attr = HlAttrFlags::UNDERLINE;
    define_attrs(attrs, PLAIN_UI)
}

/// `attr` combined with an entry carrying `url`.
///
/// The URL is interned, so the same target used a thousand times costs one
/// string and one attribute entry.
///
pub fn hl_add_url(attr: c_int, url: &CStr) -> c_int {
    let mut attrs = HlAttrs::NONE;
    attrs.url = ATTRS.with_mut(|table| table.insert_link(url));
    let with_url = define_attrs(attrs, PLAIN_UI);
    hl_combine_attr(attr, with_url)
}

/// The URL at `index`, if any attributes have it.
///
/// A copy: the table is emptied by [`clear_hl_tables`].
pub fn hl_get_url(index: int32_t) -> Option<ApiString> {
    ATTRS.with(|table| table.link(index).map(ApiString::from_cstr))
}

/// The index of font `name`, interning it; -1 for an empty name, which is
/// no font.
pub(crate) fn hl_add_font_idx(name: &CStr) -> int32_t {
    if name.is_empty() {
        return -1;
    }
    ATTRS.with_mut(|table| table.insert_font(name))
}

/// The font at `index`, or `None` for -1 (no font). A copy: the caller
/// usually hands it on in a dict.
pub(crate) fn hl_get_font(index: int32_t) -> Option<CString> {
    ATTRS.with(|table| table.font(index).map(CStr::to_owned))
}

/// The id for attributes a `:terminal` program asked for directly.
pub fn hl_get_term_attr(attrs: HlAttrs) -> c_int {
    define_attrs(attrs, Source::Terminal)
}

/// Empties every attribute table, invalidating every id in existence.
///
/// With `reinit` the table is put back into a usable state and everything on
/// screen is recomputed; without it this is the free-all-memory path, which
/// also drops the namespace definitions.
pub fn clear_hl_tables(reinit: bool) {
    ATTRS.with_mut(AttrTable::clear);
    // A group's font is an index into the table, kept across a rebuild so
    // that `set_hl_attr` can put it back; only the free-all path drops it.
    if !reinit {
        ATTRS.with_mut(AttrTable::clear_fonts);
        namespace::clear_ns_defs();
        return;
    }
    // No group's attribute matches its remembered one any more.
    HIGHLIGHT_ATTR_LAST.set([-1; HLF_COUNT as usize]);
    highlight_attr_set_all();
    highlight_changed();
    screen_invalidate_highlights();
}

/// The id for `char_attr` overlaid with `prim_attr`.
///
/// This is how "a spelling error inside a comment" gets one id: the
/// character's own attributes are the base and the special ones override.
/// The screen asks per cell, and the table remembers.
pub fn hl_combine_attr(char_attr: c_int, prim_attr: c_int) -> c_int {
    let known = ATTRS.with(|table| table.combined(char_attr, prim_attr));
    known.unwrap_or_else(|| combine_attr_anew(char_attr, prim_attr))
}

/// [`hl_combine_attr`] for a pair not asked for yet. Out of line, so the
/// per-cell answer above stays a leaf.
#[inline(never)]
fn combine_attr_anew(char_attr: c_int, prim_attr: c_int) -> c_int {
    define(&|table| table.combine(char_attr, prim_attr), false)
}

/// The id for `front_attr` blended over `back_attr`, for `'winblend'`.
///
/// `through` says that the front cell is blank, and is cleared if the cell
/// below is hidden after all.
pub fn hl_blend_attrs(back_attr: c_int, front_attr: c_int, through: &mut bool) -> c_int {
    let is_blank = *through;
    let ask = |table: &mut AttrTable| table.blend(back_attr, front_attr, is_blank, normal_colors);
    if let Ok(blended) = ATTRS.with_mut(ask) {
        *through = blended.shows_through;
        if blended.is_new {
            announce(blended.id);
        }
        return blended.id;
    }
    let ask = |table: &mut AttrTable| {
        let Blended { id, is_new, .. } = ask(table)?;
        Ok(Added { id, is_new })
    };
    define(&ask, false)
}

/// Forgets every blend, as the colours they were mixed from have changed, and
/// redraws.
pub fn hl_invalidate_blends() {
    ATTRS.with_mut(AttrTable::forget_blends);
    highlight_changed();
    update_window_hl(Win::current(), true);
}

/// The number of ids handed out so far, counting the id-0 sentinel. Every id
/// below this is a live entry.
pub fn attr_entry_count() -> c_int {
    ATTRS.with(AttrTable::next_id)
}

/// The attributes id `attr` names.
///
/// An id the table did not hand out means the tables were rebuilt under the
/// caller, and no attributes is the answer the drawing code expects for it.
#[inline]
pub fn syn_attr2entry(attr: c_int) -> HlAttrs {
    ATTRS.with(|table| table.get(attr).cloned().unwrap_or(HlAttrs::NONE))
}

/// What id `attr` was built from, as the `ext_hlstate` UI event carries it:
/// an array of `{ kind, hi_name, ui_name, id }` dicts, innermost first.
///
/// Empty unless some UI asked for `ext_hlstate`.
pub fn hl_inspect(attr: c_int) -> Array {
    // Copied out of the table: a group's name is looked up for each.
    let sources: Vec<(c_int, Source)> = ATTRS.with(|table| {
        let sources = table.sources(attr).into_iter();
        sources.map(|(id, source)| (id, source.clone())).collect()
    });
    let items = sources.into_iter().map(|(id, source)| {
        let mut item = DictBuilder::with_capacity(4);
        match source {
            Source::Syntax { group, .. } => {
                put(&mut item, c"kind", Object::literal("syntax"));
                put(&mut item, c"hi_name", name_object(syn_id2name(group)));
            }
            Source::Ui { element, group } => {
                put(&mut item, c"kind", Object::literal("ui"));
                // -1 is `Normal`, which is not one of the `HLF_NAMES`.
                let ui_name = if element == -1 {
                    c"Normal"
                } else {
                    HLF_NAMES[as_index(element)]
                };
                put(&mut item, c"ui_name", name_object(ui_name));
                put(&mut item, c"hi_name", name_object(syn_id2name(group)));
            }
            Source::Terminal => put(&mut item, c"kind", Object::literal("term")),
            Source::Unknown | Source::Pair { .. } => unreachable!("not one that is listed"),
        }
        put(&mut item, c"id", Object::integer(Integer::from(id)));
        Object::dict(item)
    });
    items.collect::<Vec<_>>().into()
}

/// A group name, copied into the object that carries it.
fn name_object(name: &CStr) -> Object {
    Object::string(ApiString::from_cstr(name))
}

#[derive(Copy, Clone, Debug)]
pub struct ColorItem {
    pub attr_id: ::core::ffi::c_int,
    pub link_id: ::core::ffi::c_int,
    pub version: ::core::ffi::c_int,
    pub is_default: bool,
    pub link_global: bool,
}
#[derive(PartialEq, Eq, Hash, Debug)]
pub struct ColorKey {
    pub ns_id: ::core::ffi::c_int,
    pub syn_id: ::core::ffi::c_int,
}
pub type Hlf = ::core::ffi::c_int;
