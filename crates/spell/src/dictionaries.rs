//! Every spell file loaded, and the one character table they share.

#![forbid(unsafe_code)]

use core::cell::Cell;

use super::chartab::{CharTable, Chars};
use super::{LangEntry, LangId, SpellLang, WordChars, WordEnd};
use crate::text::byte_at;

/// Every language loaded: a slot per language, never reused while the
/// table lives, and the order they were loaded in.
pub struct Dictionaries {
    /// The character table the files share.
    pub table: CharTable,
    /// The languages, by [`LangId`]. A slot is empty while its language is
    /// being reloaded, and once
    /// [`clear`](Self::clear) has dropped it; a window still naming it then sees no language.
    slots: Vec<Option<Box<SpellLang>>>,
    /// Newest first, which is the order a search for a language by name
    /// or file walks.
    order: Vec<LangId>,
    /// The word-endings stack a lookup's tree walks share, kept here so it
    /// is allocated once rather than zeroed per walk. A `spell_check` takes
    /// it for the length of one word and puts it back empty.
    word_ends: Cell<Vec<WordEnd>>,
}
impl ::core::fmt::Debug for Dictionaries {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        f.debug_struct("Dictionaries")
            .field("table", &self.table)
            .field("slots", &self.slots)
            .field("order", &self.order)
            .field("word_ends", &format_args!("Cell {{ .. }}"))
            .finish()
    }
}

impl Dictionaries {
    /// No language, and no character a letter.
    pub const fn new() -> Self {
        Dictionaries {
            table: CharTable::EMPTY,
            slots: Vec::new(),
            order: Vec::new(),
            word_ends: Cell::new(Vec::new()),
        }
    }

    /// Run `f` with the word-endings stack, which is empty on entry and must
    /// be left empty. A nested call gets an empty one, which costs it an
    /// allocation and nothing else.
    pub(crate) fn with_word_ends<R>(&self, f: impl FnOnce(&mut Vec<WordEnd>) -> R) -> R {
        let mut ends = self.word_ends.take();
        let r = f(&mut ends);
        debug_assert!(ends.is_empty(), "a lookup left word endings behind");
        self.word_ends.set(ends);
        r
    }

    /// The language in slot `id`, if it is there.
    #[inline]
    pub fn get(&self, id: LangId) -> Option<&SpellLang> {
        self.slots.get(id.0 as usize)?.as_deref()
    }

    /// [`Dictionaries::get`], writable.
    #[inline]
    pub fn get_mut(&mut self, id: LangId) -> Option<&mut SpellLang> {
        self.slots.get_mut(id.0 as usize)?.as_deref_mut()
    }

    /// The character table with what one window adds to it.
    #[inline]
    pub fn chars<'a>(&'a self, words: &'a WordChars) -> Chars<'a> {
        Chars {
            table: &self.table,
            words,
        }
    }

    /// The languages, newest first, with their slots.
    pub fn iter(&self) -> impl Iterator<Item = (LangId, &SpellLang)> {
        self.order
            .iter()
            .filter_map(|&id| self.get(id).map(|slang| (id, slang)))
    }

    /// The languages' slots, newest first: a copy to walk while another
    /// language is loaded.
    pub fn ids(&self) -> Vec<LangId> {
        self.order.clone()
    }

    /// List a freshly read language as the newest, and answer its slot.
    ///
    /// # Panics
    ///
    /// After 2^32 languages.
    pub fn insert(&mut self, slang: Box<SpellLang>) -> LangId {
        let id = LangId(u32::try_from(self.slots.len()).expect("fewer than 2^32 spell files"));
        self.slots.push(Some(slang));
        self.order.insert(0, id);
        id
    }

    /// Take the language out of slot `id`, to change it while the rest is
    /// in use, leaving the slot empty until [`put`](Self::put) returns it. A
    /// lookup meanwhile sees no language there.
    pub fn take(&mut self, id: LangId) -> Option<Box<SpellLang>> {
        self.slots.get_mut(id.0 as usize)?.take()
    }

    /// Return a language [`take`](Self::take) took to its slot.
    pub fn put(&mut self, id: LangId, slang: Box<SpellLang>) {
        self.slots[id.0 as usize] = Some(slang);
    }

    /// Fill in where each entry's sound folding and `REP` items come from: its
    /// own language when that has them, else the first entry's whose name
    /// starts with the same two letters, so that "en-math" uses "en"'s.
    pub fn lend_tables(&self, entries: &mut [LangEntry]) {
        // Copies, since what an entry borrows is another's slot.
        let slots: Vec<LangId> = entries.iter().map(|entry| entry.slang).collect();
        let lender = |borrower: &SpellLang, has: fn(&SpellLang) -> bool| {
            slots.iter().copied().find(|&id| {
                self.get(id)
                    .is_some_and(|slang| has(slang) && name_head(slang) == name_head(borrower))
            })
        };
        for entry in entries {
            let Some(slang) = self.get(entry.slang) else {
                continue;
            };
            for (from, has) in [
                (
                    &mut entry.sallang,
                    SpellLang::has_soundfold as fn(&SpellLang) -> bool,
                ),
                (&mut entry.replang, |slang| !slang.rep.is_empty()),
            ] {
                let source = if has(slang) {
                    Some(entry.slang)
                } else {
                    lender(slang, has)
                };
                if source.is_some() {
                    *from = source;
                }
            }
        }
    }

    /// Drop every language. The slots stay allocated, empty, so that an id a
    /// window still holds names nothing rather than a later language.
    pub fn clear(&mut self) {
        self.order.clear();
        self.slots.fill_with(|| None);
    }
}

impl Default for Dictionaries {
    fn default() -> Self {
        Self::new()
    }
}

/// The first two letters of a language's name: its region does not matter.
fn name_head(slang: &SpellLang) -> [u8; 2] {
    [byte_at(&slang.name, 0), byte_at(&slang.name, 1)]
}
