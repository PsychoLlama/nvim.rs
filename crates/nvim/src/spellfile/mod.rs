//! Spell files in the editor. The formats are the `nvim-spell` crate's; here
//! are the commands that make the files and the loading of them.
//!
//! * [`load`] -- reading a `.spl`, and the `.sug` beside it.
//! * [`command`] -- `:mkspell`.
//! * [`add`] -- adding a word to the user's own list: `zg`, `:spellgood`.

#![forbid(unsafe_code)]

mod add;
mod command;
mod load;

pub use add::{ex_spell, spell_add_word};
pub use command::{ex_mkspell, mkspell};
pub(crate) use load::is_read_from;
pub use load::{spell_load_file, suggest_load_files};
