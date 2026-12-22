//! Mappings and abbreviations: the `:map` family and the table behind it.
//!
//! The module is carved into children along the code's own seams — see each
//! child's own docs.  Everything left here is what they share: the constants
//! the transpile hoisted out of `mapping.c`'s includes, the [`MapArguments`]
//! struct every `:map` command is parsed into, and the six error texts.  The
//! children reach all of it through `use super::*`. So are the types the
//! tables are made of ([`MapBlock`] and its right-hand side, [`MapTables`]);
//! the two tables themselves live in [`table`].
//!
//! # Ownership
//!
//! Nothing in this module is freed by hand.  A table owns its entries by
//! value (see [`MapTables`]); a mapping's four
//! strings are owned: the LHS is a [`MapStr`] and the three RHS ones a
//! [`MapRhs`], both held by value on the entry.  Upstream keeps *one* RHS per
//! `<C-H>`-style pair and leaves it owned by whichever of the two is freed
//! second, using `m_alt` as the "the other one still owns them" flag; here
//! the twin gets its own copy — the pair is rare.  Only the Lua callback is
//! shared (an [`Rc<MapCallback>`], `None` when there is none), because a
//! registry reference cannot be duplicated; `m_alt` names the twin by id.
//!
//! Nothing outside a table's borrow holds an address into it: what has to
//! outlive one -- the match the typeahead found, which an `<expr>` RHS can
//! delete -- holds a [`MapAt`], an id the table re-finds.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::fuzzy::{FUZZY_SCORE_NONE, fuzzy_match_str};
use crate::keycodes::ReplaceFlags;
use crate::keycodes::{KS_EXTRA, KS_MODIFIER};
use crate::types::ScriptCtx;
use core::ffi::{CStr, c_int};
use luajit::ffi::LUA_NOREF;

use crate::api::keysets::KeyDict_keymap;
use crate::api::private::helpers::{api_set_sctx, find_buffer_by_handle};
use crate::ascii::{ascii_isspace, ascii_iswhite};
use crate::charset::transchar;
use crate::cmdexpand::cmdline_fuzzy_complete;
use crate::cmdexpand::defs::Expand;
use crate::eval::funcs::builtin::EvalFuncData;
use crate::eval::typval::{
    dict_find, dict_get_bool, dict_get_number, dict_get_string_buf, tv_check_for_dict_arg,
    tv_dict_alloc_ret, tv_get_bool, tv_get_number, tv_list_alloc_ret,
};
use crate::eval::userfunc::find_func;
use crate::eval::vars::set_vim_var_char;
use crate::eval::{eval_to_string, last_set_msg};
use crate::ex_cmds::check_secure;
use crate::global_cell::GlobalCell;
use crate::guard::SECURE;
use crate::highlight_group::HLF_8;
use crate::input::noremap_keys;
use crate::input::state::{GOT_INT, LANGMAP_MAPCHAR};
use crate::keycodes::{
    K_SPECIAL, escape_char, escape_k_special, key_notation, replace_termcodes,
    replace_termcodes_simplified, unescape_k_special, unescape_k_special_in_place,
};
use crate::lua::executor::api_new_luaref;
use crate::mbyte::cluster_len;
use crate::message::state::{MSG_COL, MSG_ROW, MSG_SILENT};
use crate::message::{E_INVARG, E_NOABBR, E_NOMAP};
use crate::message::{
    ReplaceOthers, emsg, iemsg, message_filtered, msg, msg_clr_eos, msg_display, msg_display_keys,
    msg_ext_set_kind, msg_putchar, msg_start, msg_str, msg_str_hl, special_keys_text,
};
use crate::option::defs::OptSet;
use crate::option::vars::{p_cpo, p_verbose};
use crate::os::libc::{ptrdiff_t, size_t, uint64_t};
use crate::regexp::{RegMatch, vim_regexec};
use crate::runtime::state::CURRENT_SCTX;
use crate::state::mode::{NO_ABBR, STATE};
use crate::state::{
    MODE_CMDLINE, MODE_INSERT, MODE_LANGMAP, MODE_NORMAL, MODE_OP_PENDING, MODE_SELECT,
    MODE_TERMINAL, MODE_VISUAL,
};
use crate::types::{
    ApiDict, ApiString, Array, BufferHandle, Dict, Error, ExArg, Integer, LineNr, LuaRef, Object,
    ScriptId, TypVal, VarNumber,
};
use i18n::gettext;
use std::rc::Rc;

// The carve of the transpiled module; see each child's docs.
mod table;
pub use self::table::*;
mod args;
pub(crate) use self::args::*;
mod domap;
pub use self::domap::*;
mod show;
#[cfg(test)]
mod tests;
pub use self::show::*;
mod session;
pub use self::session::*;
mod introspect;
pub use self::introspect::*;
mod mapset;
pub use self::mapset::*;
mod abbrev;
pub use self::abbrev::*;
mod langmap;
pub use self::langmap::*;
pub use crate::input::MAXMAPLEN;
/// The `:map` arguments being parsed, and the owner of everything a parse
/// allocates.
///
/// Nothing here is freed by hand.  The two LHS spellings are [`MapStr`]s; the
/// right-hand side is the [`MapRhs`] bundle every mapblock this parse creates
/// will *share*, so `map_add` clones the [`Rc`] rather than taking a pointer
/// and the caller no longer has to null its own fields out afterwards.  If no
/// mapping is created, dropping the struct releases the Lua reference too.
#[derive(Debug, Default)]
pub(crate) struct MapArguments {
    pub buffer: bool,
    pub expr: bool,
    pub noremap: bool,
    pub nowait: bool,
    pub script: bool,
    pub silent: bool,
    pub unique: bool,
    pub replace_keycodes: bool,
    /// The LHS after `replace_termcodes`, truncated to `MAXMAPLEN` bytes.
    pub lhs: MapStr,
    /// How long the LHS was *before* that truncation, which is how a caller
    /// detects an over-long one.
    pub lhs_len: size_t,
    /// The unsimplified spelling of a `<C-H>`-style LHS; empty when the LHS
    /// did not simplify.
    pub alt_lhs: MapStr,
    /// How long `alt_lhs` was before truncation, or 0 for "did not simplify".
    pub alt_lhs_len: size_t,
    /// The right-hand side, once [`set_maparg_rhs`] has built it.
    pub rhs: Option<MapRhs>,
    /// Whether the RHS came out empty from a non-empty spelling, which is
    /// what `<Nop>` and a lone CTRL-V both mean.
    pub rhs_is_noop: bool,
    /// `:map <desc>`'s text.  Set *before* [`set_maparg_rhs`], which folds it
    /// into the [`MapRhs`] it builds.
    pub desc: Option<MapStr>,
}

impl MapArguments {
    /// The RHS bundle, which every path that reads one has already built.
    pub(crate) fn rhs(&self) -> &MapRhs {
        self.rhs
            .as_ref()
            .expect("the RHS is parsed before it is read")
    }

    /// The Lua callback this parse holds, or `LUA_NOREF`.
    pub(crate) fn rhs_lua(&self) -> LuaRef {
        self.rhs.as_ref().map_or(LUA_NOREF, MapRhs::luaref)
    }

    /// How long the RHS is in typeahead form.
    pub(crate) fn rhs_len(&self) -> size_t {
        self.rhs.as_ref().map_or(0, |rhs| rhs.str.len())
    }
}

/// What a `:map`-family command does: `do_map`'s `maptype`.
pub const MAPTYPE_MAP: c_int = 0;
pub const MAPTYPE_UNMAP: c_int = 1;
pub const MAPTYPE_NOREMAP: c_int = 2;
/// `:unmap` of a LHS only, not a RHS that happens to match (`mapset()`).
pub const MAPTYPE_UNMAP_LHS: c_int = 3;
/// The error texts `mapping` raises for itself; the rest come from the
/// shared table in `message`.
pub const E_GLOBAL_ABBREVIATION_ALREADY_EXISTS_FOR_STR: &CStr =
    c"E224: Global abbreviation already exists for %s";
pub const E_GLOBAL_MAPPING_ALREADY_EXISTS_FOR_STR: &CStr =
    c"E225: Global mapping already exists for %s";
pub const E_ABBREVIATION_ALREADY_EXISTS_FOR_STR: &CStr =
    c"E226: Abbreviation already exists for %s";
pub const E_MAPPING_ALREADY_EXISTS_FOR_STR: &CStr = c"E227: Mapping already exists for %s";
pub const E_ENTRIES_MISSING_IN_MAPSET_DICT_ARGUMENT: &CStr =
    c"E460: Entries missing in mapset() dict argument";
pub const E_ILLEGAL_MAP_MODE_STRING_STR: &CStr = c"E1276: Illegal map mode string: '%s'";

/// The largest value a `'langmap'` pair's target can have and still fit in
/// `LANGMAP_MAPCHAR`.
pub const UCHAR_MAX: ::core::ffi::c_int = 255;

/// A Lua callback a mapping calls instead of inserting its right-hand side.
///
/// The one part of a mapping a simplified pair genuinely has to *share*: a
/// reference into Lua's registry cannot be duplicated the way a string can,
/// and it must be released exactly once.  `impl Drop` is in `mapping::table`,
/// because releasing it is the one thing about a mapping that is not plain
/// memory.  A mapping without a callback pays nothing for this.
#[derive(Debug)]
pub(crate) struct MapCallback(pub(crate) LuaRef);

pub use ::keymap::{MAX_MAPHASH, MapId, MapStr, MapTwin};

/// The editor's types a mapping carries: its Lua callback, where it was
/// defined, and how its right-hand side may be remapped.
#[derive(Debug)]
pub(crate) enum EditorMaps {}

impl ::keymap::Payload for EditorMaps {
    type Callback = MapCallback;
    type Origin = ScriptCtx;
    type Remap = crate::input::Remap;
    const NORMAL_SIDE: c_int =
        MODE_NORMAL | MODE_VISUAL | MODE_SELECT | MODE_OP_PENDING | MODE_TERMINAL;
}

/// One mapping or abbreviation.
pub(crate) type MapBlock = ::keymap::MapBlock<EditorMaps>;
/// A mapping's right-hand side: three strings and the shared callback.
pub(crate) type MapRhs = ::keymap::MapRhs<MapCallback>;
/// One mapping table: the global one, or a buffer's `b_maps`.
pub(crate) type MapTables = ::keymap::MapTables<EditorMaps>;
/// What a definition gives the entries it makes or reuses.
pub(crate) type Definition<'a> = ::keymap::Definition<'a, EditorMaps>;

/// A mapping's Lua callback, as the registry reference the eval and API
/// views hand out.
pub(crate) trait MapLua {
    /// The callback's reference, or `LUA_NOREF`.
    fn luaref(&self) -> LuaRef;
}

impl MapLua for MapRhs {
    fn luaref(&self) -> LuaRef {
        self.lua.as_ref().map_or(LUA_NOREF, |lua| lua.0)
    }
}

impl MapLua for MapBlock {
    fn luaref(&self) -> LuaRef {
        self.m_rhs.luaref()
    }
}

impl MapArguments {
    /// What the definition this parse is gives each entry, defined at
    /// `origin`.
    pub(crate) fn definition(
        &self,
        noremap: crate::input::Remap,
        origin: ScriptCtx,
    ) -> Definition<'_> {
        Definition {
            rhs: self.rhs(),
            noremap,
            silent: self.silent,
            nowait: self.nowait,
            expr: self.expr,
            replace_keycodes: self.replace_keycodes,
            origin,
        }
    }
}
