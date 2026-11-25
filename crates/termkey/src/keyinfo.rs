#![forbid(unsafe_code)]

//! What a key table maps a sequence to (libtermkey's `struct keyinfo`).
//!
//! Ported from libtermkey, Copyright (c) 2007-2011 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libtermkey-LICENSE.txt.

use crate::key::Sym;
use crate::raw::{Body, RawKey};

/// The key a sequence names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Named {
    Sym(Sym),
    /// A function key, by number.
    Function(u8),
}

/// A table entry: the key, and what the sequence itself says about the
/// modifiers -- which bits it decides (`modifier_mask`) and what it sets
/// them to (`modifier_set`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct KeyInfo {
    pub(crate) key: Named,
    pub(crate) modifier_mask: i32,
    pub(crate) modifier_set: i32,
}

impl KeyInfo {
    pub(crate) const fn sym(sym: Sym) -> Self {
        Self::sym_with(sym, 0)
    }

    /// A symbol whose sequence implies `modifiers`.
    pub(crate) const fn sym_with(sym: Sym, modifiers: i32) -> Self {
        Self {
            key: Named::Sym(sym),
            modifier_mask: modifiers,
            modifier_set: modifiers,
        }
    }

    pub(crate) const fn function(number: u8) -> Self {
        Self {
            key: Named::Function(number),
            modifier_mask: 0,
            modifier_set: 0,
        }
    }

    pub(crate) fn body(&self) -> Body {
        match self.key {
            Named::Sym(sym) => Body::Sym(sym),
            Named::Function(number) => Body::Function(number),
        }
    }

    /// Make `key` this key, leaving the modifiers the sequence does not
    /// decide as they were read.
    pub(crate) fn apply(&self, key: &mut RawKey) {
        key.body = self.body();
        key.modifiers &= !self.modifier_mask;
        key.modifiers |= self.modifier_set;
    }
}
