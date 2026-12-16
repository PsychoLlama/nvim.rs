//! Spell checking in the editor: windows, buffers, options and commands over
//! the dictionaries of the `nvim-spell` crate, which reads them, looks words
//! up in them and suggests corrections without knowing the editor.
//!
//! * [`loaded`] -- the dictionaries in use, the one table every window shares.
//! * [`editor`] -- the editor as the crate's `Host`: interrupts and messages.
//! * [`check`] -- [`Win::spell_check`], the per-word entry point.
//! * [`navigate`] -- [`Win::spell_move_to`], scanning the buffer for the next
//!   bad word.
//! * [`lang`] -- turning `'spelllang'` into a list of loaded languages.
//! * [`dump`] -- walking a whole tree, for `:spelldump` and completion.
//! * [`repall`] -- `:spellrepall`, the `z=` replacement applied to the rest of
//!   the buffer.
//!
//! `spellfile` makes and loads the files, and `spellsuggest` is `z=`.
//!
//! [`Win::spell_check`]: crate::winlayer::Win::spell_check
//! [`Win::spell_move_to`]: crate::winlayer::Win::spell_move_to

#![forbid(unsafe_code)]

use core::ffi::c_uint;

use ::spell::LangId;

use crate::global_cell::GlobalCell;
use crate::memory::XString;
use crate::types::LineNr;

mod check;
mod dump;
pub(crate) mod editor;
mod lang;
mod loaded;
mod navigate;
mod repall;

pub use check::{
    check_need_cap, expand_spelling, no_spell_checking, spell_check_window, spell_expand_check_cap,
    spell_to_word_end, spell_word_start,
};
pub(crate) use dump::complete_spelling;
pub use dump::{ex_spelldump, ex_spellinfo};
pub(crate) use lang::{compile_cap_prog, compile_cap_prog_value};
pub use lang::{
    did_set_spell_option, parse_spelllang, spell_delete_wordlist, spell_enc, spell_free_all,
    spell_reload, valid_spellfile, valid_spelllang,
};
pub(crate) use loaded::{DICTIONARIES, languages, put_lang, with_lang};
pub use loaded::{eval_soundfold, init_spell_chartab, register_lang, take_lang};
pub use navigate::spell_cat_line;
pub use repall::ex_spellrepall;
pub(crate) use repall::{LAST_REPLACEMENT, SpellReplacement};

pub(crate) static SPELL_REDRAW_LNUM: GlobalCell<LineNr> = GlobalCell::new(LineNr::ZERO);

pub const SMT_RARE: SpellMoveType = 2;

pub const SMT_BAD: SpellMoveType = 1;

pub const SMT_ALL: SpellMoveType = 0;

/// The cookie `do_in_runtimepath` carries while loading a language.
#[derive(Debug)]
pub struct SpellLoad {
    /// The language name, cleared when an error is found.
    pub lang: Vec<u8>,
    /// The last file loaded.
    pub last: Option<LangId>,
    /// Whether any file so far declared NOBREAK.
    pub nobreak: bool,
}

/// The word list `zg` appends to when `'spellfile'` is empty.
pub static INT_WORDLIST: GlobalCell<Option<XString>> = GlobalCell::new(None);

pub type SpellMoveType = c_uint;

pub type SpellAddType = c_uint;

pub(crate) const SPELL_ADD_BAD: SpellAddType = 1;

pub(crate) const SPELL_ADD_GOOD: SpellAddType = 0;
