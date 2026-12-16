//! The table: attributes by number, and numbers by attributes.

use core::ffi::CStr;
use core::hash::BuildHasherDefault;
use std::collections::HashMap;
use std::hash::DefaultHasher;

use cells::HlAttrs;

use crate::blend::{Blended, Normal, blend};
use crate::combine::combine;
use crate::memo::Memo;
use crate::names::Names;

/// The most numbers that a table hands out, 0 included.
pub const MAX_ATTRS: usize = 65535;

/// What attributes were made from, for a user interface that wants to know.
///
/// Part of what tells attributes apart: the same colours from another source
/// have another number, if the table [keeps sources](AttrTable::keep_sources).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Source {
    /// Nothing worth telling.
    Unknown,
    /// An element of the user interface.
    Ui {
        /// Which one.
        element: i32,
        /// The highlight group it got them from.
        group: i32,
    },
    /// A highlight group.
    Syntax {
        /// Which one.
        group: i32,
        /// The namespace that defines it, 0 for none.
        namespace: i32,
    },
    /// A program in a terminal window.
    Terminal,
    /// Other attributes, put together.
    Pair {
        /// What it was.
        how: Pairing,
        /// The number of the attributes below.
        under: i32,
        /// The number of those on top.
        over: i32,
    },
}

/// How two sets of attributes became one.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Pairing {
    /// [`AttrTable::combine`].
    Combined,
    /// [`AttrTable::blend`].
    Blended,
    /// [`AttrTable::blend`], showing the character below.
    ShownThrough,
}

/// What inserting attributes into a table answers.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Added {
    /// Their number.
    pub id: i32,
    /// Nobody has been told about the number yet.
    pub is_new: bool,
}

/// The table is full, and has to be [cleared](AttrTable::clear) first.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Full;

impl core::fmt::Display for Full {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("too many different highlighting attributes in use")
    }
}

impl core::error::Error for Full {}

/// Attributes by number. See the [crate's documentation](crate).
#[derive(Debug, Default)]
pub struct AttrTable {
    /// Number 1 is the first.
    entries: Vec<(HlAttrs, Source)>,
    ids: HashMap<(HlAttrs, Source), i32, BuildHasherDefault<DefaultHasher>>,
    combined: Memo,
    blended: Memo,
    shown_through: Memo,
    links: Names,
    fonts: Names,
    keeps_sources: bool,
}

impl AttrTable {
    /// An empty table.
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            ids: HashMap::with_hasher(BuildHasherDefault::new()),
            combined: Memo::new(),
            blended: Memo::new(),
            shown_through: Memo::new(),
            links: Names::new(),
            fonts: Names::new(),
            keeps_sources: false,
        }
    }

    /// The number that the next new attributes get: every smaller one is in use.
    pub fn next_id(&self) -> i32 {
        i32::try_from(self.entries.len() + 1).expect("below MAX_ATTRS")
    }

    /// The attributes with a number. `None` for 0, and for a number that this
    /// table did not hand out, which a screen may hold after a
    /// [`clear`](Self::clear).
    #[inline]
    pub fn get(&self, id: i32) -> Option<&HlAttrs> {
        self.entry(id).map(|(attrs, _)| attrs)
    }

    #[inline]
    fn entry(&self, id: i32) -> Option<&(HlAttrs, Source)> {
        self.entries.get(usize::try_from(id).ok()?.checked_sub(1)?)
    }

    /// The attributes with a number, none at all for a number without.
    fn attrs(&self, id: i32) -> HlAttrs {
        self.get(id).cloned().unwrap_or(HlAttrs::NONE)
    }

    /// Finds the number of `attrs`, or gives them one.
    pub fn insert(&mut self, attrs: HlAttrs, source: Source) -> Result<Added, Full> {
        let source = if self.keeps_sources {
            source
        } else {
            Source::Unknown
        };
        let entry = (attrs, source);
        if let Some(&id) = self.ids.get(&entry) {
            return Ok(Added { id, is_new: false });
        }
        let id = self.next_id();
        if self.entries.len() + 1 >= MAX_ATTRS {
            return Err(Full);
        }
        self.ids.insert(entry.clone(), id);
        self.entries.push(entry);
        Ok(Added { id, is_new: true })
    }

    /// What [`combine`](Self::combine) answered for the two before, or one of
    /// them if the other is no attributes.
    #[inline]
    pub fn combined(&self, under: i32, over: i32) -> Option<i32> {
        if under == 0 {
            Some(over)
        } else if over == 0 {
            Some(under)
        } else {
            self.combined.get(under, over)
        }
    }

    /// The attributes of `under` with those of `over` [on top](combine).
    pub fn combine(&mut self, under: i32, over: i32) -> Result<Added, Full> {
        if let Some(id) = self.combined(under, over) {
            return Ok(Added { id, is_new: false });
        }
        let attrs = combine(&self.attrs(under), &self.attrs(over));
        let source = Source::Pair {
            how: Pairing::Combined,
            under,
            over,
        };
        let added = self.insert(attrs, source)?;
        self.combined.insert(under, over, added.id);
        Ok(added)
    }

    /// The attributes of `back` seen through those of `front`, which say by how
    /// much.
    ///
    /// `is_blank` says that the front cell has no text, so that the text behind
    /// may be seen. Answers `front` itself if it lets nothing through, or if
    /// either number is negative, which is a cell that has nothing yet.
    /// `normal` is asked for when the answer is not known yet.
    pub fn blend(
        &mut self,
        back: i32,
        front: i32,
        is_blank: bool,
        normal: impl FnOnce() -> Normal,
    ) -> Result<Blended, Full> {
        let unchanged = |shows_through| Blended {
            id: front,
            is_new: false,
            shows_through,
        };
        if back < 0 || front < 0 {
            return Ok(unchanged(is_blank));
        }
        let memo = if is_blank {
            &self.shown_through
        } else {
            &self.blended
        };
        if let Some(id) = memo.get(back, front) {
            return Ok(Blended {
                id,
                is_new: false,
                shows_through: is_blank,
            });
        }
        let Some(front_attrs) = self.get(front).filter(|attrs| attrs.hl_blend > 0) else {
            return Ok(unchanged(false));
        };
        let attrs = blend(&self.attrs(back), front_attrs, is_blank, &normal());
        let source = Source::Pair {
            how: if is_blank {
                Pairing::ShownThrough
            } else {
                Pairing::Blended
            },
            under: back,
            over: front,
        };
        let Added { id, is_new } = self.insert(attrs, source)?;
        let memo = if is_blank {
            &mut self.shown_through
        } else {
            &mut self.blended
        };
        memo.insert(back, front, id);
        Ok(Blended {
            id,
            is_new,
            shows_through: is_blank,
        })
    }

    /// The attributes of `id`, letting `percent` of what is behind them through
    /// unless they say how much themselves.
    pub fn with_blend(&mut self, id: i32, percent: i32) -> Result<Added, Full> {
        let (mut attrs, source) = self
            .entry(id)
            .cloned()
            .unwrap_or((HlAttrs::NONE, Source::Unknown));
        if attrs.hl_blend != -1 || percent <= 0 {
            return Ok(Added { id, is_new: false });
        }
        attrs.hl_blend = percent;
        self.insert(attrs, source)
    }

    /// Forgets what was blended, as the [`Normal`] colours changed.
    pub fn forget_blends(&mut self) {
        self.blended.clear();
        self.shown_through.clear();
    }

    /// The index of a link, for [`HlAttrs::url`].
    pub fn insert_link(&mut self, link: &CStr) -> i32 {
        self.links.insert(link)
    }

    /// The link with an index.
    pub fn link(&self, index: i32) -> Option<&CStr> {
        self.links.get(index)
    }

    /// The index of a font, for [`HlAttrs::font`]. It stays valid over a
    /// [`clear`](Self::clear).
    pub fn insert_font(&mut self, font: &CStr) -> i32 {
        self.fonts.insert(font)
    }

    /// The font with an index.
    pub fn font(&self, index: i32) -> Option<&CStr> {
        self.fonts.get(index)
    }

    /// Whether [`sources`](Self::sources) has anything to tell.
    pub fn keeps_sources(&self) -> bool {
        self.keeps_sources
    }

    /// Remembers sources from now on. What is in the table already has none, so
    /// [`clear`](Self::clear) it.
    pub fn keep_sources(&mut self) {
        self.keeps_sources = true;
    }

    /// What the attributes with a number were made from, those below first. A
    /// [pair](Source::Pair) is given as its parts.
    pub fn sources(&self, id: i32) -> Vec<(i32, &Source)> {
        let mut sources = Vec::new();
        // What is left to look at, the next one last.
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            match self.entry(id) {
                None | Some((_, Source::Unknown)) => {}
                Some(&(_, Source::Pair { under, over, .. })) => pending.extend([over, under]),
                Some((_, source)) => sources.push((id, source)),
            }
        }
        sources
    }

    /// Takes all numbers back, and the links. The fonts stay.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.ids.clear();
        self.combined.clear();
        self.forget_blends();
        self.links.clear();
    }

    /// Takes the indexes of the fonts back.
    pub fn clear_fonts(&mut self) {
        self.fonts.clear();
    }
}
