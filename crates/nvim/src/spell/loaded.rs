//! The editor's loaded spell files: the one [`Dictionaries`] every window
//! looks words up in.

#![forbid(unsafe_code)]

use core::ffi::CStr;

use ::spell::{CharTable, Dictionaries, LangId, MAXWLEN, SpellLang, spell_soundfold};

use crate::cstr::until_nul;
use crate::global_cell::GlobalCell;
use crate::memory::XString;
use crate::optionstr::OptString;
use crate::winlayer::Win;

/// The loaded spell files. Windows name the languages in it in their spell
/// context.
pub(crate) static DICTIONARIES: GlobalCell<Dictionaries> = GlobalCell::new(Dictionaries::new());

/// Make the character table what Unicode says, discarding anything a `.spl`
/// file installed. Called once at startup and again whenever the spell files
/// are reloaded.
pub fn init_spell_chartab() {
    DICTIONARIES.with_mut(|dicts| dicts.table = CharTable::unicode());
}

/// The loaded languages' slots, newest first: a copy to walk, because a
/// walk may load another language.
pub(crate) fn languages() -> Vec<LangId> {
    DICTIONARIES.with(Dictionaries::ids)
}

/// List a freshly read language as the newest, and answer its slot.
pub fn register_lang(slang: Box<SpellLang>) -> LangId {
    DICTIONARIES.with_mut(|dicts| dicts.insert(slang))
}

/// Run `f` over the language in slot `id`, if it is there.
pub(crate) fn with_lang<R>(id: LangId, f: impl FnOnce(&SpellLang) -> R) -> Option<R> {
    DICTIONARIES.with(|dicts| dicts.get(id).map(f))
}

/// Take the language out of slot `id` to change it with the table unlocked
/// -- a reload reads a file and gives messages -- leaving the slot empty
/// until [`put_lang`] returns it.
pub fn take_lang(id: LangId) -> Option<Box<SpellLang>> {
    DICTIONARIES.with_mut(|dicts| dicts.take(id))
}

/// Return a language [`take_lang`] took to its slot.
pub(crate) fn put_lang(id: LangId, slang: Box<SpellLang>) {
    DICTIONARIES.with_mut(|dicts| dicts.put(id, slang));
}

/// `soundfold()`: the sound-fold of `word` in the first of the window's
/// languages that has a sound-folding table, or a copy of `word` itself
/// when spell checking is off or no language defines one.
pub fn eval_soundfold(word: &CStr) -> XString {
    let win = Win::current();
    let syn = win.syntax().read();
    if win.wo_spell() != 0 && syn.b_p_spl.first_byte() != 0 {
        let folded = DICTIONARIES.with(|langs| {
            syn.b_spell.langs.iter().find_map(|lp| {
                let slang = langs.get(lp.slang)?;
                slang.has_soundfold().then(|| {
                    let mut sound = [0u8; MAXWLEN];
                    spell_soundfold(
                        slang,
                        langs.chars(&syn.b_spell.words),
                        word.to_bytes(),
                        false,
                        &mut sound,
                    );
                    XString::from_bytes(until_nul(&sound))
                })
            })
        });
        if let Some(folded) = folded {
            return folded;
        }
    }
    drop(syn);
    XString::from_bytes(word.to_bytes())
}
