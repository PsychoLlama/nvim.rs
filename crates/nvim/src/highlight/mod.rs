#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

//! The attribute set: every distinct combination of colours and attributes
//! the screen is currently using, numbered.
//!
//! A screen cell carries an *attribute id*, not colours — one `ScreenAttr` per
//! cell instead of nine fields, and the UI is told each definition once. Ids
//! are indices into [`ATTRS`], handed out by [`get_attr_entry`] and never
//! reused; id 0 is "no attributes at all" and is the table's first entry.
//!
//! Everything that produces an id goes through that one function, so the
//! table is deduplicated by construction: asking twice for the same colours
//! answers the same id, and only the first ask reaches the UI. When the table
//! fills up (`MAX_TYPENR`) it is thrown away and rebuilt, which is why ids are
//! valid only until [`clear_hl_tables`] runs.
//!
//! Where the ids come from:
//!
//! * a syntax or `:highlight` group ([`hl_get_syn_attr`], and
//!   [`namespace`]'s `hl_get_ui_attr` for the builtin ones),
//! * two ids combined, spelling "this cell is a spelling error *and* a
//!   comment" ([`hl_combine_attr`]),
//! * two ids blended, for `'winblend'`/`'pumblend'` ([`blend`]),
//! * `:terminal` forwarding what the program asked for ([`hl_get_term_attr`]).
//!
//! The last three are memoised ([`cache`]) because they are asked per cell.
//!
//! `hlstate` is the other axis. A UI that asked for `ext_hlstate` wants to
//! know *why* a cell looks the way it does, so each entry records the ids or
//! group it came from and [`hl_inspect`] flattens that back out. Without such
//! a UI the provenance is erased on the way in, which keeps the table smaller.
//!
//! Split for size:
//!
//! * [`cache`] — the memo table type.
//! * [`blend`] — `'winblend'`/`'pumblend'`.
//! * [`dict`] — the API's dictionary form of an attribute set.
//! * [`namespace`] — per-namespace group definitions and the `HLF_*` tables.

pub(crate) mod state;
use crate::drawscreen::screen_invalidate_highlights;
use crate::global_cell::GlobalCell;
use crate::highlight::state::{HIGHLIGHT_ATTR, HIGHLIGHT_ATTR_LAST};
use crate::highlight_group::{
    HLF_COUNT, HLF_NAMES, HighlightError, highlight_attr_set_all, highlight_changed, syn_id2name,
};
use crate::narrow::as_index;
use crate::narrow::{len_as_int, len_as_integer};
use crate::os::libc::uint32_t;
use crate::os::libc::{int16_t, int32_t};
use crate::types::DictBuilder;
use crate::types::{ApiString, Array, Integer, Object};
use crate::ui::ui_call_hl_attr_define;
use cache::AttrCache;
use core::ffi::{CStr, c_int};
use core::hash::BuildHasherDefault;
use std::collections::HashMap;
use std::ffi::CString;
use std::hash::DefaultHasher;

// Split out for size; the rest of the tree calls all of it as `highlight::*`.
pub mod blend;
pub mod cache;
pub mod dict;
pub mod namespace;

pub use blend::{hl_blend_attrs, hl_invalidate_blends};
use dict::put;
pub use dict::{HLATTRS_DICT_SIZE, dict2hlattrs, hl_get_attr_by_id, hlattrs2dict};
pub use namespace::{
    hl_check_ns, hl_get_ui_attr, hl_ns_get_attrs, ns_hl_def, update_ns_hl, update_window_hl,
    win_bg_attr, win_check_ns_hl,
};
pub(crate) use namespace::{ns_get_attr, ns_get_link, win_hl_attr};

crate::flag_set! {
    /// The attribute bits an `HlAttrs`' `rgb_ae_attr`/`cterm_ae_attr` carry.
    ///
    /// The sign bit stays clear: a negative attribute value is an invalid
    /// one.
    ///
    /// **Five of these are not bits.** The underline styles share the three
    /// bits of [`UNDERLINE_MASK`](Self::UNDERLINE_MASK) and are an
    /// enumeration inside a flag word: `UNDERDOUBLE` is `UNDERLINE |
    /// UNDERCURL`, so [`has`](Self::has) answers *yes* for a style that is
    /// not set. Ask with `masked(UNDERLINE_MASK) == …`, which is what every
    /// site here does.
    pub struct HlAttrFlags;

    const INVERSE = 0x01;
    const BOLD = 0x02;
    const ITALIC = 0x04;
    /// The three bits the underline styles share: at most one style at a
    /// time.
    const UNDERLINE_MASK = 0x38;
    const UNDERLINE = 0x08;
    const UNDERCURL = 0x10;
    const UNDERDOUBLE = 0x18;
    const UNDERDOTTED = 0x20;
    const UNDERDASHED = 0x28;
    const STANDOUT = 0x40;
    const STRIKETHROUGH = 0x80;
    const ALTFONT = 0x100;
    const DIM = 0x200;
    const NOCOMBINE = 0x400;
    const BG_INDEXED = 0x800;
    const FG_INDEXED = 0x1000;
    const DEFAULT = 0x2000;
    const GLOBAL = 0x4000;
    const BLINK = 0x8000;
    /// The SGR attribute, unrelated to `SynFlags::CONCEAL`.
    const CONCEALED = 0x1_0000;
    const OVERLINE = 0x2_0000;
}

// The `HLF_*` builtin-group indices this family names. The full list lives
// with `HLF_NAMES`; these are the ones the code here singles out.

// What an entry was made from, recorded for `ext_hlstate`.
pub(crate) const HL_UNKNOWN: HlKind = 0;
pub(crate) const HL_UI: HlKind = 1;
pub(crate) const HL_SYNTAX: HlKind = 2;
pub(crate) const HL_TERMINAL: HlKind = 3;
pub(crate) const HL_COMBINE: HlKind = 4;
pub(crate) const HL_BLEND: HlKind = 5;
pub(crate) const HL_BLEND_THROUGH: HlKind = 6;
pub(crate) const HL_INVALID: HlKind = 7;

/// An attribute set with nothing set. -1 is "unset" for an RGB colour and 0
/// for a cterm one, which is why the two halves do not look alike.
pub const HLATTRS_INIT: HlAttrs = HlAttrs {
    rgb_ae_attr: HlAttrFlags::NONE,
    cterm_ae_attr: HlAttrFlags::NONE,
    rgb_fg_color: -1,
    rgb_bg_color: -1,
    rgb_sp_color: -1,
    cterm_fg_color: 0,
    cterm_bg_color: 0,
    hl_blend: -1,
    url: -1,
    font: -1,
};

/// How many entries the table may hold before it is thrown away and rebuilt:
/// an id has to fit a `ScreenAttr`.
pub(crate) const MAX_TYPENR: usize = 65535;

/// Does any UI want to know where an attribute came from (`ext_hlstate`)?
/// Until one does, the provenance fields are erased on the way in.
static HLSTATE_ACTIVE: GlobalCell<bool> = GlobalCell::new(false);

/// The attribute sets, by id.
static ATTRS: GlobalCell<AttrTable> = GlobalCell::new(AttrTable::new());

/// Results of [`hl_combine_attr`], by the pair that produced them.
static COMBINE: GlobalCell<AttrCache> = GlobalCell::new(AttrCache::new());

/// The attribute the built-in highlight group `hlf` resolves to.
///
/// One `c_int` out of the table rather than a copy of all 76 of them: this
/// is asked per spell run and per UI group.
pub(crate) fn default_hl_attr(hlf: usize) -> c_int {
    HIGHLIGHT_ATTR.get_field(|attrs| &attrs[hlf])
}

/// The URLs entries refer to by index (OSC 8 hyperlinks).
static URLS: GlobalCell<NameTable> = GlobalCell::new(NameTable::new());

/// The font names entries refer to by index (`font=`, `nvim_set_hl`'s
/// `font`). Unlike [`URLS`] it survives an attribute-table rebuild: a group
/// keeps its font as an index into it.
static FONTS: GlobalCell<NameTable> = GlobalCell::new(NameTable::new());

/// Small keys, never iterated, so a fixed-seed hasher is enough and is
/// constructible in a `static`.
type Table<K, V> = HashMap<K, V, BuildHasherDefault<DefaultHasher>>;

/// The attribute sets in id order, plus the reverse lookup that makes
/// [`get_attr_entry`] deduplicating.
///
/// An index map rather than a plain map because both directions are used: the
/// screen has ids and wants colours, and everything that produces attributes
/// has colours and wants an id.
#[derive(Debug)]
struct AttrTable {
    entries: Vec<HlEntry>,
    ids: Table<HlEntry, uint32_t>,
}

impl AttrTable {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
            ids: HashMap::with_hasher(BuildHasherDefault::new()),
        }
    }

    /// `entry`'s id, and whether it had to be added.
    fn put(&mut self, entry: &HlEntry) -> (c_int, bool) {
        if let Some(&id) = self.ids.get(entry) {
            return (id.cast_signed(), false);
        }
        let id = uint32_t::try_from(self.entries.len()).expect("attribute ids fit 32 bits");
        self.entries.push(entry.clone());
        self.ids.insert(entry.clone(), id);
        (id.cast_signed(), true)
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    /// The entry `id` names.
    ///
    /// Panics on an id the table never handed out. Upstream indexed the array
    /// unchecked here; a panic is the honest answer for the case it read out
    /// of bounds in.
    fn at(&self, id: c_int) -> &HlEntry {
        &self.entries[as_index(id)]
    }

    /// The entry `id` names, or `None` for anything outside the table — an id
    /// from before the last rebuild, or the 0 sentinel.
    fn live(&self, id: c_int) -> Option<&HlEntry> {
        if id <= 0 || as_index(id) >= self.entries.len() {
            None
        } else {
            Some(&self.entries[as_index(id)])
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.ids.clear();
    }
}

/// Interned strings (URLs, font names), by index. Same index-map shape as
/// [`AttrTable`]: an attribute set stores the index, and the UI is sent the
/// string.
#[derive(Debug)]
struct NameTable {
    names: Vec<CString>,
    ids: Table<CString, uint32_t>,
}

impl NameTable {
    const fn new() -> Self {
        Self {
            names: Vec::new(),
            ids: HashMap::with_hasher(BuildHasherDefault::new()),
        }
    }

    fn intern(&mut self, name: &CStr) -> uint32_t {
        if let Some(&id) = self.ids.get(name) {
            return id;
        }
        let id = uint32_t::try_from(self.names.len()).expect("interned ids fit 32 bits");
        self.names.push(name.to_owned());
        self.ids.insert(name.to_owned(), id);
        id
    }

    fn clear(&mut self) {
        self.names.clear();
        self.ids.clear();
    }
}

/// Puts the id-0 entry in place: "no attributes", which every unhighlighted
/// cell carries.
pub fn highlight_init() {
    ATTRS.with_mut(|attrs| {
        attrs.put(&HlEntry {
            attr: HLATTRS_INIT,
            kind: HL_INVALID,
            id1: 0,
            id2: 0,
        })
    });
}

/// Turns on `ext_hlstate` bookkeeping. Answers whether the tables had to be
/// rebuilt — everything already in them was recorded without provenance.
pub fn highlight_use_hlstate() -> bool {
    if HLSTATE_ACTIVE.get() {
        return false;
    }
    HLSTATE_ACTIVE.set(true);
    clear_hl_tables(true);
    true
}

/// The id for `entry`, adding it to the table if it is new.
///
/// Answers 0 — the empty attribute set — when the table is full and cannot be
/// rebuilt, which is the only way this fails.
pub(crate) fn get_attr_entry(mut entry: HlEntry) -> c_int {
    // Set while the table is being rebuilt from inside this function, so that
    // a rebuild triggered by the rebuild gives up instead of recursing.
    static REBUILDING: GlobalCell<bool> = GlobalCell::new(false);

    if !HLSTATE_ACTIVE.get() {
        // Nothing will read the provenance; erase it and keep the table small.
        entry.kind = HL_UNKNOWN;
        entry.id1 = 0;
        entry.id2 = 0;
    }

    let mut retried = false;
    let id = loop {
        let (id, is_new) = ATTRS.with_mut(|attrs| attrs.put(&entry));
        if !is_new {
            return id;
        }
        if ATTRS.with(AttrTable::len) <= MAX_TYPENR {
            break id;
        }

        // Out of attribute entries: throw the table away and let every group
        // compute a fresh one. Twice round means we are really out.
        if REBUILDING.get() || retried {
            // The attribute table is the boundary of its one refusal: it
            // says so, and the entry draws with the empty attribute set.
            HighlightError::TooManyAttributes.report();
            return 0;
        }
        REBUILDING.set(true);
        clear_hl_tables(true);
        REBUILDING.set(false);
        if entry.kind == HL_COMBINE {
            // The ids this entry combines are gone, so it means nothing now.
            return 0;
        }
        retried = true;
    };

    // A new id: tell the UIs what it looks like.
    let inspect = hl_inspect(id);
    // Internally there is one attribute set for cterm and rgb;
    // `remote_ui_hl_attr_define` is where they part company.
    ui_call_hl_attr_define(Integer::from(id), entry.attr.clone(), entry.attr, inspect);
    id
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
    // sending an event is not supposed to touch the table, and if one
    // ever did this stops rather than reading past the end.
    let mut i = 1;
    while i < ATTRS.with(AttrTable::len) {
        let inspect = hl_inspect(len_as_int(i));
        let attr = ATTRS.with(|attrs| attrs.at(len_as_int(i)).attr.clone());
        define(len_as_integer(i), attr, inspect);
        i += 1;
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
    let entry = HlEntry {
        attr: at_en,
        kind: HL_SYNTAX,
        id1: idx,
        id2: ns_id,
    };
    get_attr_entry(entry)
}

/// `attr` with `'winblend'` applied, unless it carries a `blend=` of its own
/// — an explicit `blend=` on the group wins over the window's.
pub fn hl_apply_winblend(winbl: c_int, attr: c_int) -> c_int {
    let mut entry = ATTRS.with(|attrs| attrs.at(attr).clone());
    if entry.attr.hl_blend != -1 || winbl <= 0 {
        return attr;
    }
    entry.attr.hl_blend = winbl;
    get_attr_entry(entry)
}

/// The id for plain `HlAttrFlags::UNDERLINE`, which is what a URL is drawn with.
pub fn hl_get_underline() -> c_int {
    let mut attrs = HLATTRS_INIT;
    attrs.cterm_ae_attr = HlAttrFlags::UNDERLINE;
    attrs.rgb_ae_attr = HlAttrFlags::UNDERLINE;
    let entry = HlEntry {
        attr: attrs,
        kind: HL_UI,
        id1: 0,
        id2: 0,
    };
    get_attr_entry(entry)
}

/// `attr` combined with an entry carrying `url`.
///
/// The URL is interned, so the same target used a thousand times costs one
/// string and one attribute entry.
///
pub fn hl_add_url(attr: c_int, url: &CStr) -> c_int {
    let mut attrs = HLATTRS_INIT;
    attrs.url = URLS.with_mut(|urls| urls.intern(url)).cast_signed();
    let entry = HlEntry {
        attr: attrs,
        kind: HL_UI,
        id1: 0,
        id2: 0,
    };
    let with_url = get_attr_entry(entry);
    hl_combine_attr(attr, with_url)
}

/// The URL at `index`. Panics on an index no entry ever stored (upstream
/// asserted the table was allocated and then read it unchecked).
///
/// A copy: the table is emptied by [`clear_hl_tables`].
pub fn hl_get_url(index: uint32_t) -> ApiString {
    URLS.with(|urls| ApiString::from_cstr(&urls.names[index as usize]))
}

/// The index of font `name`, interning it; -1 for an empty name, which is
/// no font.
pub(crate) fn hl_add_font_idx(name: &CStr) -> int32_t {
    if name.is_empty() {
        return -1;
    }
    FONTS.with_mut(|fonts| fonts.intern(name)).cast_signed()
}

/// The font at `index`, or `None` for -1 (no font). A copy: the caller
/// usually hands it on in a dict.
pub(crate) fn hl_get_font(index: int32_t) -> Option<CString> {
    let index = usize::try_from(index).ok()?;
    FONTS.with(|fonts| fonts.names.get(index).cloned())
}

/// The id for attributes a `:terminal` program asked for directly.
pub fn hl_get_term_attr(attrs: HlAttrs) -> c_int {
    let entry = HlEntry {
        attr: attrs,
        kind: HL_TERMINAL,
        id1: 0,
        id2: 0,
    };
    get_attr_entry(entry)
}

/// Empties every attribute table, invalidating every id in existence.
///
/// With `reinit` the table is put back into a usable state and everything on
/// screen is recomputed; without it this is the free-all-memory path, which
/// also drops the namespace definitions.
pub fn clear_hl_tables(reinit: bool) {
    URLS.with_mut(NameTable::clear);
    // A group's font is an index into this table, kept across a rebuild so
    // that `set_hl_attr` can put it back; only the free-all path drops it.
    if !reinit {
        FONTS.with_mut(NameTable::clear);
    }
    ATTRS.with_mut(AttrTable::clear);
    COMBINE.with_mut(AttrCache::clear);
    blend::clear_caches();
    if !reinit {
        namespace::clear_ns_defs();
        return;
    }
    highlight_init();
    // No group's attribute matches its remembered one any more.
    HIGHLIGHT_ATTR_LAST.set([-1; HLF_COUNT as usize]);
    highlight_attr_set_all();
    highlight_changed();
    screen_invalidate_highlights();
}

/// Combines two attribute-bit masks, `prim_ae` winning.
///
/// The underline styles share a field, so a style in `prim_ae` replaces the
/// one in `char_ae` rather than or-ing with it; everything else is a union.
fn hl_combine_ae(char_ae: HlAttrFlags, prim_ae: HlAttrFlags) -> HlAttrFlags {
    let char_ul = char_ae.masked(HlAttrFlags::UNDERLINE_MASK);
    let prim_ul = prim_ae.masked(HlAttrFlags::UNDERLINE_MASK);
    let new_ul = if prim_ul.is_empty() { char_ul } else { prim_ul };
    char_ae.without(HlAttrFlags::UNDERLINE_MASK)
        | prim_ae.without(HlAttrFlags::UNDERLINE_MASK)
        | new_ul
}

/// The id for `char_attr` overlaid with `prim_attr`.
///
/// This is how "a spelling error inside a comment" gets one id: the
/// character's own attributes are the base and the special ones override.
/// Memoised, because the screen asks per cell and there tend to be a lot of
/// spelling mistakes.
pub fn hl_combine_attr(char_attr: c_int, prim_attr: c_int) -> c_int {
    if char_attr == 0 {
        return prim_attr;
    } else if prim_attr == 0 {
        return char_attr;
    }

    let cached = COMBINE.with(|cache| cache.get(char_attr, prim_attr));
    if cached > 0 {
        return cached;
    }
    combine_attr_uncached(char_attr, prim_attr)
}

/// [`hl_combine_attr`] for a pair not in the cache yet: build the entry and
/// remember it. Out of line, so the per-cell cache hit above stays a leaf.
#[inline(never)]
fn combine_attr_uncached(char_attr: c_int, prim_attr: c_int) -> c_int {
    let char_aep = syn_attr2entry(char_attr);
    let prim_aep = syn_attr2entry(prim_attr);

    // Start from the low-priority set and override below.
    let mut new_en = char_aep;
    new_en.cterm_ae_attr = if prim_aep.cterm_ae_attr.has(HlAttrFlags::NOCOMBINE) {
        prim_aep.cterm_ae_attr
    } else {
        hl_combine_ae(new_en.cterm_ae_attr, prim_aep.cterm_ae_attr)
    };
    new_en.rgb_ae_attr = if prim_aep.rgb_ae_attr.has(HlAttrFlags::NOCOMBINE) {
        prim_aep.rgb_ae_attr
    } else {
        hl_combine_ae(new_en.rgb_ae_attr, prim_aep.rgb_ae_attr)
    };

    // Taking a colour from `prim_aep` takes its "this is a palette index"
    // bit with it, which is why each of these clears the flag unless the
    // overriding set had it too.
    let inherit = |mask: &mut HlAttrFlags, flag: HlAttrFlags| {
        if !prim_aep.rgb_ae_attr.has(flag) {
            *mask -= flag;
        }
    };
    if prim_aep.cterm_fg_color > 0 {
        new_en.cterm_fg_color = prim_aep.cterm_fg_color;
        inherit(&mut new_en.rgb_ae_attr, HlAttrFlags::FG_INDEXED);
    }
    if prim_aep.cterm_bg_color > 0 {
        new_en.cterm_bg_color = prim_aep.cterm_bg_color;
        inherit(&mut new_en.rgb_ae_attr, HlAttrFlags::BG_INDEXED);
    }
    if prim_aep.rgb_fg_color >= 0 {
        new_en.rgb_fg_color = prim_aep.rgb_fg_color;
        inherit(&mut new_en.rgb_ae_attr, HlAttrFlags::FG_INDEXED);
    }
    if prim_aep.rgb_bg_color >= 0 {
        new_en.rgb_bg_color = prim_aep.rgb_bg_color;
        inherit(&mut new_en.rgb_ae_attr, HlAttrFlags::BG_INDEXED);
    }
    if prim_aep.rgb_sp_color >= 0 {
        new_en.rgb_sp_color = prim_aep.rgb_sp_color;
    }
    if prim_aep.hl_blend >= 0 {
        new_en.hl_blend = prim_aep.hl_blend;
    }
    // A URL already on the cell is not replaced by the one overlaying it.
    if new_en.url == -1 && prim_aep.url >= 0 {
        new_en.url = prim_aep.url;
    }
    // A font, unlike a URL, is the overlay's when it has one.
    if prim_aep.font >= 0 {
        new_en.font = prim_aep.font;
    }

    let entry = HlEntry {
        attr: new_en,
        kind: HL_COMBINE,
        id1: char_attr,
        id2: prim_attr,
    };
    let id = get_attr_entry(entry);
    if id > 0 {
        COMBINE.with_mut(|cache| cache.insert(char_attr, prim_attr, id));
    }
    id
}

/// The number of ids handed out so far, counting the id-0 sentinel. Every id
/// below this is a live entry.
pub fn attr_entry_count() -> c_int {
    len_as_int(ATTRS.with(AttrTable::len))
}

/// The attributes id `attr` names.
///
/// Unlike [`AttrTable::at`] this tolerates any integer: an id past the end
/// means the tables were rebuilt under the caller, and the empty set is the
/// answer the drawing code expects for it.
#[inline]
pub fn syn_attr2entry(attr: c_int) -> HlAttrs {
    ATTRS.with(|attrs| {
        attrs
            .live(attr)
            .map_or(HLATTRS_INIT, |entry| entry.attr.clone())
    })
}

/// What id `attr` was built from, as the `ext_hlstate` UI event carries it:
/// an array of `{ kind, hi_name, ui_name, id }` dicts, innermost first.
///
/// Empty unless some UI asked for `ext_hlstate`.
pub fn hl_inspect(attr: c_int) -> Array {
    if !HLSTATE_ACTIVE.get() {
        return Array::new();
    }
    let mut ret = Vec::with_capacity(hl_inspect_size(attr));
    hl_inspect_impl(&mut ret, attr);
    ret.into()
}

/// How many entries [`hl_inspect_impl`] will produce for `attr`. Combinations
/// are flattened, so this recurses exactly as the filling does.
fn hl_inspect_size(attr: c_int) -> usize {
    let Some((kind, id1, id2)) =
        ATTRS.with(|attrs| attrs.live(attr).map(|e| (e.kind, e.id1, e.id2)))
    else {
        return 0;
    };
    match kind {
        HL_COMBINE | HL_BLEND | HL_BLEND_THROUGH => hl_inspect_size(id1) + hl_inspect_size(id2),
        _ => 1,
    }
}

/// Appends `attr`'s provenance to `arr`.
fn hl_inspect_impl(arr: &mut Vec<Object>, attr: c_int) {
    let Some((kind, id1, id2)) =
        ATTRS.with(|attrs| attrs.live(attr).map(|e| (e.kind, e.id1, e.id2)))
    else {
        return;
    };
    let mut item = match kind {
        HL_SYNTAX => {
            let mut item = DictBuilder::with_capacity(3);
            put(&mut item, c"kind", Object::literal("syntax"));
            put(&mut item, c"hi_name", name_object(syn_id2name(id1)));
            item
        }
        HL_UI => {
            let mut item = DictBuilder::with_capacity(4);
            put(&mut item, c"kind", Object::literal("ui"));
            // -1 is `Normal`, which is not one of the `HLF_NAMES`.
            let ui_name = if id1 == -1 {
                c"Normal"
            } else {
                HLF_NAMES[as_index(id1)]
            };
            put(&mut item, c"ui_name", name_object(ui_name));
            put(&mut item, c"hi_name", name_object(syn_id2name(id2)));
            item
        }
        HL_TERMINAL => {
            let mut item = DictBuilder::with_capacity(2);
            put(&mut item, c"kind", Object::literal("term"));
            item
        }
        HL_COMBINE | HL_BLEND | HL_BLEND_THROUGH => {
            // Combination is associative, so flatten it to an array.
            hl_inspect_impl(arr, id1);
            hl_inspect_impl(arr, id2);
            return;
        }
        // kHlUnknown and kHlInvalid: nothing to say about the entry.
        _ => return,
    };
    put(&mut item, c"id", Object::integer(Integer::from(attr)));
    arr.push(Object::dict(item));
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
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct HlAttrs {
    pub rgb_ae_attr: HlAttrFlags,
    pub cterm_ae_attr: HlAttrFlags,
    pub rgb_fg_color: RgbValue,
    pub rgb_bg_color: RgbValue,
    pub rgb_sp_color: RgbValue,
    pub cterm_fg_color: int16_t,
    pub cterm_bg_color: int16_t,
    pub hl_blend: int32_t,
    pub url: int32_t,
    /// Index into the font table, -1 for none.
    pub font: int32_t,
}
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct HlEntry {
    pub attr: HlAttrs,
    pub kind: HlKind,
    pub id1: ::core::ffi::c_int,
    pub id2: ::core::ffi::c_int,
}
pub type HlKind = ::core::ffi::c_uint;
pub type RgbValue = int32_t;
pub type Hlf = ::core::ffi::c_int;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_deduplicates_and_numbers_from_zero() {
        let mut table = AttrTable::new();
        let entry = |id1| HlEntry {
            attr: HLATTRS_INIT,
            kind: HL_SYNTAX,
            id1,
            id2: 0,
        };
        assert_eq!(table.put(&entry(1)), (0, true));
        assert_eq!(table.put(&entry(2)), (1, true));
        assert_eq!(table.put(&entry(1)), (0, false));
        assert_eq!(table.len(), 2);
        assert_eq!(table.at(1).id1, 2);
        assert!(table.live(0).is_none());
        assert!(table.live(2).is_none());
        table.clear();
        assert_eq!(table.put(&entry(2)), (0, true));
    }

    #[test]
    fn urls_are_interned_by_value() {
        let mut table = NameTable::new();
        assert_eq!(table.intern(c"https://a"), 0);
        assert_eq!(table.intern(c"https://b"), 1);
        assert_eq!(table.intern(c"https://a"), 0);
        table.clear();
        assert_eq!(table.intern(c"https://b"), 0);
    }

    #[test]
    fn combining_underline_styles_replaces_rather_than_ors() {
        assert_eq!(
            hl_combine_ae(HlAttrFlags::UNDERLINE, HlAttrFlags::UNDERCURL),
            HlAttrFlags::UNDERCURL
        );
        assert_eq!(
            hl_combine_ae(HlAttrFlags::UNDERCURL, HlAttrFlags::NONE),
            HlAttrFlags::UNDERCURL
        );
        assert_eq!(
            hl_combine_ae(HlAttrFlags::BOLD, HlAttrFlags::ITALIC),
            HlAttrFlags::BOLD | HlAttrFlags::ITALIC
        );
    }
}
