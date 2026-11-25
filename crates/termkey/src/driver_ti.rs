//! libtermkey's terminfo key driver.
//!
//! When a reader is made it asks the terminal's description (and the
//! program's say over it) for every key capability it knows about, and
//! builds a trie of the escape sequences those capabilities named. Input is
//! then matched against the trie before the generic CSI driver gets a look.
//!
//! Ported from libtermkey, Copyright (c) 2007-2011 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libtermkey-LICENSE.txt.

#![forbid(unsafe_code)]

use crate::key::{Modifiers, Sym};
use crate::keyinfo::KeyInfo;
use crate::raw::{Peek, RawKey};
use crate::reader::Reader;
use crate::trie::{KeyTrie, Lookup};
use terminfo::{Entry, KeyCap, MAX_FUNCTION_KEY};

/// The named (non-`key_fN`) capabilities the driver looks up, and the
/// symbol each stands for.
///
/// Registration order matters: the first sequence to claim a byte string
/// wins, so this list keeps upstream's, alphabetical by capability.
static NAMED_KEYS: [(KeyCap, Sym); 16] = [
    (KeyCap::Backspace, Sym::Backspace),
    (KeyCap::Beg, Sym::Begin),
    // The one capability that implies a modifier on its own: back-tab.
    (KeyCap::Btab, Sym::Tab),
    (KeyCap::Clear, Sym::Clear),
    (KeyCap::Dc, Sym::Delete),
    (KeyCap::End, Sym::End),
    (KeyCap::Find, Sym::Find),
    (KeyCap::Home, Sym::Home),
    (KeyCap::Ic, Sym::Insert),
    (KeyCap::Left, Sym::Left),
    (KeyCap::Npage, Sym::PageDown),
    (KeyCap::Ppage, Sym::PageUp),
    (KeyCap::Right, Sym::Right),
    (KeyCap::Select, Sym::Select),
    (KeyCap::Suspend, Sym::Suspend),
    (KeyCap::Undo, Sym::Undo),
];

/// The program's say over a key capability: given its name and what the
/// terminal's description holds for it, the sequence to register.
type KeySequence<'a> = &'a dyn Fn(&str, Option<&[u8]>) -> Option<Vec<u8>>;

/// Register a capability's sequence if the terminal has one. Reports
/// whether it did, which is how the caller decides whether to bother with
/// the shifted variant. An empty string is no sequence to match against.
fn register(
    trie: &mut KeyTrie,
    key_sequence: KeySequence<'_>,
    from_entry: Option<&[u8]>,
    name: &str,
    info: KeyInfo,
) -> bool {
    match key_sequence(name, from_entry).filter(|seq| !seq.is_empty()) {
        Some(seq) => {
            trie.insert(&seq, info);
            true
        }
        None => false,
    }
}

/// Build the trie from the terminal's description, `None` when nothing is
/// known about the terminal -- `key_sequence` can still supply sequences.
///
/// Upstream also wrote `keypad_xmit` to the terminal when it started and
/// `keypad_local` when it stopped, both guarded on owning the terminal's
/// file descriptor. A reader here never does -- bytes are pushed in and
/// output is the program's own -- so neither has a counterpart.
pub(crate) fn load(entry: Option<&Entry>, key_sequence: KeySequence<'_>) -> KeyTrie {
    let shift = Modifiers::SHIFT.bits();
    let mut trie = KeyTrie::default();
    for &(cap, sym) in &NAMED_KEYS {
        let implied = if cap == KeyCap::Btab { shift } else { 0 };
        let loaded = register(
            &mut trie,
            key_sequence,
            entry.and_then(|entry| entry.key(cap)),
            cap.name(),
            KeyInfo::sym_with(sym, implied),
        );
        // Upstream only reaches for the shifted variant when the unshifted
        // one was present, so a terminal describing only `key_sfoo` gets
        // neither.
        if loaded {
            register(
                &mut trie,
                key_sequence,
                entry.and_then(|entry| entry.shifted_key(cap)),
                cap.shifted_name(),
                KeyInfo::sym_with(sym, implied | shift),
            );
        }
    }
    // The scan stops at the first gap, so a terminal without `key_f1` gets
    // no function keys at all.
    for number in 1..=MAX_FUNCTION_KEY {
        let loaded = register(
            &mut trie,
            key_sequence,
            entry.and_then(|entry| entry.function_key(number)),
            &format!("key_f{number}"),
            KeyInfo::function(
                u8::try_from(number).expect("terminfo numbers no function key past 63"),
            ),
        );
        if !loaded {
            break;
        }
    }
    trie
}

/// Match the head of the input buffer against the terminal's key sequences.
pub(crate) fn peek_key(reader: &Reader, key: &mut RawKey, force: bool) -> Peek {
    if reader.count == 0 {
        return Peek::None;
    }
    match reader.keys.lookup(reader.buffered()) {
        // Every capability this driver loads names a symbol or a function
        // key, so upstream's branch handing a mouse hit to the mouse
        // decoder could never run and is gone.
        Lookup::Key { info, consumed } => {
            key.body = info.body();
            key.modifiers = info.modifier_set;
            Peek::Key(consumed)
        }
        // More bytes could still complete a sequence, unless the caller has
        // given up waiting for them.
        Lookup::Partial if !force => Peek::Again,
        _ => Peek::None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyinfo::Named;
    use std::cell::RefCell;

    fn found(trie: &KeyTrie, bytes: &[u8]) -> Option<(Named, i32)> {
        match trie.lookup(bytes) {
            Lookup::Key { info, .. } => Some((info.key, info.modifier_set)),
            _ => None,
        }
    }

    #[test]
    fn a_description_s_keys_are_loaded_with_their_shifted_variants() {
        let entry = Entry::builtin("xterm");
        let trie = load(Some(&entry), &|_, seq| seq.map(<[u8]>::to_vec));
        let left = entry.key(KeyCap::Left).expect("xterm has key_left");
        assert_eq!(found(&trie, left), Some((Named::Sym(Sym::Left), 0)));
        let shifted = entry.shifted_key(KeyCap::Left).expect("and key_sleft");
        assert_eq!(found(&trie, shifted), Some((Named::Sym(Sym::Left), 1)));
        let back_tab = entry.key(KeyCap::Btab).expect("and key_btab");
        assert_eq!(found(&trie, back_tab), Some((Named::Sym(Sym::Tab), 1)));
        let f5 = entry.function_key(5).expect("and key_f5");
        assert_eq!(found(&trie, f5), Some((Named::Function(5), 0)));
    }

    #[test]
    fn the_program_has_the_last_word_and_nothing_is_asked_past_a_gap() {
        let asked = RefCell::new(Vec::new());
        let trie = load(None, &|name, from_entry| {
            assert_eq!(from_entry, None, "nothing is known about the terminal");
            asked.borrow_mut().push(name.to_string());
            match name {
                "key_backspace" => Some(b"\x08".to_vec()),
                "key_f1" => Some(b"\x1bOP".to_vec()),
                // An empty sequence is no sequence.
                "key_left" => Some(Vec::new()),
                _ => None,
            }
        });
        assert_eq!(found(&trie, b"\x08"), Some((Named::Sym(Sym::Backspace), 0)));
        assert_eq!(found(&trie, b"\x1bOP"), Some((Named::Function(1), 0)));
        let asked = asked.into_inner();
        // The shifted key is asked about only after the plain one answered.
        assert!(asked.contains(&"key_sbackspace".to_string()));
        assert!(!asked.contains(&"key_sleft".to_string()));
        // The function keys stop at the first one missing.
        assert!(asked.contains(&"key_f2".to_string()));
        assert!(!asked.contains(&"key_f3".to_string()));
    }
}
