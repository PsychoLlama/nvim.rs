//! Searching.
//!
//! This module is the root of the family and holds nothing but the
//! namespace its children share: [`pattern`] remembers the patterns,
//! [`find`] runs one over the buffer, [`command`] is `/` and `?`,
//! [`charsearch`] is `f`/`t`, [`select`] is `gn`, [`stat`] is the
//! `[1/15]` count, [`matchpair`] is `%`, and
//! [`includes`] with [`incline`] is `[i`/`:checkpath`.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::ascii::TAB;
use crate::autocmd::defs::AutoEvent;
use crate::charset::{skip, vim_isfilec, vim_iswordc};
use crate::cmdhist::add_to_history;
use crate::cursor::{check_cursor, dec_cursor, inc_cursor};
use crate::drawscreen::state::{DOLLAR_VCOL, SC_COL};
use crate::drawscreen::{
    UPD_INVERTED, UPD_SOME_VALID, UPD_VALID, redraw_all_later, redraw_curbuf_later, redraw_later,
    setcursor, show_cursor_info_later, showmode, update_screen,
};
use crate::eval::funcs::builtin::EvalFuncData;
use crate::eval::typval::{
    dict_find, tv_check_for_nonnull_dict_arg, tv_dict_alloc_ret, tv_get_number_chk,
};
use crate::eval::vars::set_vim_var_nr;
use crate::ex_cmds::{getfile, prepare_tagpreview};
use crate::ex_docmd::set_no_hlsearch;
use crate::ex_getln::gotocmdline;
use crate::file_search::{file_name_in_line, find_file_name_in_path};
use crate::fold::fold_open_cursor;
use crate::global_cell::{GlobalCell, state_record};
use crate::input::char_avail;
use crate::input::state::{GOT_INT, KEY_STUFFED, KEY_TYPED};
use crate::insexpand::{
    compl_status_adding, compl_status_sol, ctrl_x_mode_not_default, ins_compl_add_infercase,
    ins_compl_check_keys, ins_compl_interrupted, ins_compl_len,
};
use crate::mark::setpcmark;
use crate::mbyte::{cluster_len, head_off, utf_iscomposing_first};
use crate::memline::{Lines, decl, inc, incl};
use crate::message::state::{
    BOT_TOP_MSG, CALLED_EMSG, CMD_SILENT, MSG_EXT_OVERWRITE, MSG_HIST_OFF, MSG_NOWAIT, MSG_ROW,
    MSG_SCROLLED, MSG_SILENT, TOP_BOT_MSG,
};
use crate::message::{E_INTERR, E_NOPRESUB, E_NOPREVRE};
use crate::message::{
    emsg, fit_middle, give_warning, iemsg, messaging, msg, msg_check, msg_clr_eos, msg_display,
    msg_end, msg_ext_set_kind, msg_fit_head, msg_home_replace, msg_prt_line, msg_start, msg_str,
    msg_str_hl, msg_title, verbose_enter, verbose_leave,
};
use crate::mouse::setmouse;
use crate::normal::defs::{CmdArg, OpArg};
use crate::normal::may_start_select;
use crate::option::shortmess;
use crate::option::vars::p_magic;
use crate::option::vars::{
    FDO_FLAGS, P_WS, p_hls, p_ic, p_js, p_mat, p_msc, p_ri, p_scs, p_verbose, p_ws,
};
use crate::options::{OPT_BO_FLAG_SHOWMATCH, OPT_FDO_FLAG_SEARCH};
use crate::os::input::{fast_breakcheck, line_breakcheck};
use crate::os::libc::{int64_t, size_t};
use crate::os::time::{os_delay, os_time};
use crate::path::{EQUAL_FILES, path_full_compare};
use crate::pos::{clearpos, equalpos, ltoreq};
use crate::profile::{profile_passed_limit, profile_setlimit};
use crate::regexp::{
    Refused, skip_regexp_copy, skip_regexp_in_place, skip_regexp_magic, vim_regcomp,
    vim_regcomp_ext, vim_regexec, vim_regexec_multi,
};
use crate::regexp::{RegMMatch, RegMatch};
use crate::search::state::{
    NO_HLSEARCH, NO_SMARTCASE, SEARCH_CMDLEN, SEARCH_MATCH_ENDCOL, SEARCH_MATCH_LINES,
};
use crate::search::state::{SearchItArg, SearchOffset};
use crate::state::MODE_SHOWMATCH;
use crate::state::mode::STATE;
use crate::strings::reversed_text;
use crate::types::{ColNr, Dict, Direction, LPos, LineNr, Pos, ProfTime, TypVal, VarNumber};
use crate::ui::state::UI_MESSAGES;
use crate::ui::state::{COLUMNS, ROWS};
use crate::ui::{ui_busy_start, ui_busy_stop, ui_cursor_shape, ui_flush, ui_has, vim_beep};
use crate::window::{win_enter, win_split};
use i18n::gettext;
pub const SEARCH_HL_PRIORITY: ::core::ffi::c_int = 0;
crate::flag_set! {
    /// How a search moves, what it remembers and what it says.
    pub struct SearchFlags;

    /// Go in reverse of the previous direction.
    const REV = 0x01;
    /// Echo the search command and handle options.
    const ECHO = 0x02;
    /// Give messages. This is two bits, one of them [`NFMSG`](Self::NFMSG):
    /// `has` asks for any message, `has_all` for "not found" as well.
    const MSG = 0x0c;
    /// Give all messages except "not found".
    const NFMSG = 0x08;
    /// Interpret optional flags.
    const OPT = 0x10;
    /// Put the pattern in the search history.
    const HIS = 0x20;
    /// Put the cursor at the end of the match.
    const END = 0x40;
    /// Don't add the offset to the position.
    const NOOF = 0x80;
    /// Accept a match at the start position.
    const START = 0x100;
    /// Set the previous context mark.
    const MARK = 0x200;
    /// Keep the previous search pattern.
    const KEEP = 0x400;
    /// Peek for a typed character and cancel the search.
    const PEEK = 0x800;
    /// Start at the given column instead of zero.
    const COL = 0x1000;
}

// The carve of the transpiled module; see each child's docs.
mod error;
pub(crate) use self::error::*;
mod pattern;
pub use self::pattern::*;
mod find;
pub(crate) use self::find::*;
mod charsearch;
pub use self::charsearch::*;
mod command;
pub use self::command::*;
mod incline;
pub(crate) use self::incline::*;
mod includes;
pub use self::includes::*;
mod select;
pub(crate) use self::select::*;
mod matchpair;
pub use self::matchpair::*;
mod stat;
pub use self::stat::*;
pub const BACKWARD_FILE: Direction = -3;
pub const FORWARD_FILE: Direction = 3;
pub const BACKWARD: Direction = -1;
pub const FORWARD: Direction = 1;
pub(crate) use crate::cmdhist::HIST_SEARCH;
pub const CHECK_PATH: ::core::ffi::c_int = 3;
pub const FIND_DEFINE: ::core::ffi::c_int = 2;
pub(crate) const FIND_ANY: ::core::ffi::c_int = 1;

/// What [`find_pattern_in_path`] does with a match.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FindAction {
    /// Show it.
    Show,
    /// Go to it.
    Goto,
    /// Go to it in a new window.
    Split,
    /// Go to it in the preview window, and come back.
    Preview,
    /// List every one.
    ShowAll,
    /// Offer every one as a completion.
    Expand,
}

/// Skip over comments (the cursor must start outside a block comment).
pub const SEARCH_STAT_DEF_TIMEOUT: ::core::ffi::c_int = 40;
pub const SEARCH_STAT_BUF_LEN: ::core::ffi::c_int = 16;
pub(crate) mod state;
