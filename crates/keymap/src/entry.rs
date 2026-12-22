//! One mapping, and the strings it is made of.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};
use std::rc::Rc;

use crate::Payload;

/// The NUL an empty [`MapStr`] hands out instead of owning one.
static EMPTY_MAP_STR: [u8; 1] = [0];

/// An owned, NUL-terminated byte string: what a table keeps for each of a
/// mapping's strings.
///
/// The buffer always ends in a NUL, so [`MapStr::as_cstr`] is free, and
/// [`MapStr::as_bytes`] is everything before it. Mapping text never
/// contains an interior NUL -- a typed NUL reaches the tables as a
/// three-byte escape -- so the two views agree.
///
/// The empty string owns nothing. That is not a micro-optimisation: a
/// `<Nop>` mapping's right-hand side is empty, and the per-entry heap is
/// exactly what a long bucket's walk pays for.
#[derive(Debug, Default)]
pub struct MapStr(Option<Box<[u8]>>);

impl MapStr {
    /// Copy `bytes`, appending the NUL.
    pub fn new(bytes: &[u8]) -> Self {
        if bytes.is_empty() {
            return Self(None);
        }
        let mut owned = Vec::with_capacity(bytes.len() + 1);
        owned.extend_from_slice(bytes);
        owned.push(0);
        Self(Some(owned.into_boxed_slice()))
    }

    /// The empty string, which owns nothing.
    pub fn empty() -> Self {
        Self(None)
    }

    /// The content, without the trailing NUL.
    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        match &self.0 {
            Some(owned) => &owned[..owned.len() - 1],
            None => &[],
        }
    }

    /// The content *with* its NUL, which is how an index-for-pointer
    /// translation keeps a walk that stops on the terminator byte-exact.
    #[inline]
    pub fn as_bytes_with_nul(&self) -> &[u8] {
        self.0.as_deref().unwrap_or(&EMPTY_MAP_STR)
    }

    /// The content as a C string.
    pub fn as_cstr(&self) -> &CStr {
        CStr::from_bytes_until_nul(self.as_bytes_with_nul()).unwrap_or(c"")
    }

    /// How many bytes the content is.
    #[inline]
    pub fn len(&self) -> usize {
        self.0.as_deref().map_or(0, |owned| owned.len() - 1)
    }

    /// Whether the content is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
}

impl Clone for MapStr {
    fn clone(&self) -> Self {
        Self::new(self.as_bytes())
    }
}

/// The right-hand side of a mapping: three strings and an optional
/// callback `C`.
///
/// Held *by value* on the entry. The twin of a pair gets its own copy of
/// the strings -- the pair is rare and the strings short, and a shared box
/// would be an extra indirection on every entry of every bucket walk. Only
/// the callback is shared.
#[derive(Debug)]
pub struct MapRhs<C> {
    /// The right-hand side in typeahead form.
    pub str: MapStr,
    /// The right-hand side as it was written.
    pub orig_str: MapStr,
    /// `:map <desc>`'s text, or `None`.
    pub desc: Option<MapStr>,
    /// The callback, shared with the twin.
    pub lua: Option<Rc<C>>,
}

impl<C> MapRhs<C> {
    /// A second entry's copy: the strings are duplicated, the callback is
    /// shared.
    pub fn dup(&self) -> Self {
        Self {
            str: self.str.clone(),
            orig_str: self.orig_str.clone(),
            desc: self.desc.clone(),
            lua: self.lua.clone(),
        }
    }
}

/// A mapping's identity, which no other mapping ever takes, even after it
/// is deleted.
///
/// What a holder keeps instead of an address: a lookup by id of a mapping
/// deleted meanwhile answers `None` where an address would dangle.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct MapId(pub u64);

/// The other half of a `<C-H>`-style pair: its id, and the first byte of
/// its left-hand side, which names the two buckets it can be in.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct MapTwin {
    /// The twin's identity.
    pub id: MapId,
    /// The first byte of its left-hand side.
    pub first: u8,
}

/// One mapping or abbreviation.
///
/// Owned by the list it is on, by value. The twin of a pair is named by
/// id, not by address; everything else the entry holds is its own.
#[derive(Debug)]
pub struct MapBlock<P: Payload> {
    /// This entry's identity.
    pub m_id: MapId,
    /// The other half of a `<C-H>`-style pair.
    pub m_alt: Option<MapTwin>,
    /// The left-hand side, in typeahead form.
    pub m_keys: MapStr,
    /// The right-hand side.
    pub m_rhs: MapRhs<P::Callback>,
    /// The mode bits this mapping applies in.
    pub m_mode: c_int,
    /// Whether this is the simplified half of a pair.
    pub m_simplified: bool,
    /// How far the right-hand side may be mapped again.
    pub m_noremap: P::Remap,
    /// `<silent>`.
    pub m_silent: bool,
    /// `<nowait>`.
    pub m_nowait: bool,
    /// `<expr>`.
    pub m_expr: bool,
    /// Where the mapping was defined.
    pub m_script_ctx: P::Origin,
    /// Whether an `<expr>` result has its keycodes replaced.
    pub m_replace_keycodes: bool,
}

/// A copy for a listing that has to let go of the table before it prints:
/// the strings are duplicated, the callback is shared, the identity kept.
impl<P: Payload> Clone for MapBlock<P> {
    fn clone(&self) -> Self {
        Self {
            m_id: self.m_id,
            m_alt: self.m_alt,
            m_keys: self.m_keys.clone(),
            m_rhs: self.m_rhs.dup(),
            m_mode: self.m_mode,
            m_simplified: self.m_simplified,
            m_noremap: self.m_noremap,
            m_silent: self.m_silent,
            m_nowait: self.m_nowait,
            m_expr: self.m_expr,
            m_script_ctx: self.m_script_ctx,
            m_replace_keycodes: self.m_replace_keycodes,
        }
    }
}

impl<P: Payload> MapBlock<P> {
    /// A new entry `id` for `keys` in `mode`, as `def` defines it.
    pub fn new(
        id: MapId,
        keys: &[u8],
        def: &Definition<'_, P>,
        mode: c_int,
        simplified: bool,
    ) -> Self {
        MapBlock {
            m_id: id,
            m_alt: None,
            m_keys: MapStr::new(keys),
            m_rhs: def.rhs.dup(),
            m_mode: mode,
            m_simplified: simplified,
            m_noremap: def.noremap,
            m_silent: def.silent,
            m_nowait: def.nowait,
            m_expr: def.expr,
            m_script_ctx: def.origin,
            m_replace_keycodes: def.replace_keycodes,
        }
    }

    /// Give the entry `def`'s right-hand side and flags, in `mode`.
    pub fn redefine(&mut self, def: &Definition<'_, P>, mode: c_int, simplified: bool) {
        self.m_rhs = def.rhs.dup();
        self.m_noremap = def.noremap;
        self.m_nowait = def.nowait;
        self.m_silent = def.silent;
        self.m_mode = mode;
        self.m_simplified = simplified;
        self.m_expr = def.expr;
        self.m_replace_keycodes = def.replace_keycodes;
        self.m_script_ctx = def.origin;
    }

    /// The left-hand side, without its NUL.
    #[inline]
    pub fn keys(&self) -> &[u8] {
        self.m_keys.as_bytes()
    }

    /// The right-hand side, without its NUL.
    #[inline]
    pub fn rhs(&self) -> &[u8] {
        self.m_rhs.str.as_bytes()
    }

    /// How this entry is named from its twin.
    pub fn as_twin(&self) -> MapTwin {
        MapTwin {
            id: self.m_id,
            first: self.keys().first().copied().unwrap_or(0),
        }
    }
}

/// What a definition gives every entry it makes or reuses: the right-hand
/// side and the flags.
#[derive(Debug)]
pub struct Definition<'a, P: Payload> {
    /// The right-hand side, copied into each entry (its callback shared).
    pub rhs: &'a MapRhs<P::Callback>,
    /// How far it may be mapped again.
    pub noremap: P::Remap,
    /// `<silent>`, `<nowait>`, `<expr>`.
    pub silent: bool,
    /// See [`Definition::silent`].
    pub nowait: bool,
    /// See [`Definition::silent`].
    pub expr: bool,
    /// Whether an `<expr>` result has its keycodes replaced.
    pub replace_keycodes: bool,
    /// Where the mapping is being defined.
    pub origin: P::Origin,
}
