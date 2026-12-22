//! A block of syntax items -- what one `:syntax` configuration defines --
//! and the item types it is made of.
//!
//! Everything a block holds is owned by value: the patterns and clusters
//! are `Vec`s of [`SynPat`]/[`SynCluster`], a pattern's text is a `CString`
//! and its `contains=`/`containedin=`/`nextgroup=` lists are [`IdList`]s;
//! a keyword is a [`KeyEntry`](crate::KeyEntry) inside its block's
//! [`KeywordTable`].
//!
//! A block is generic over `P`, the compiled pattern: the engine never
//! looks inside one, it hands it to [`Host::exec`](crate::Host::exec).

#![forbid(unsafe_code)]

use core::cell::Cell;
use core::ffi::{c_char, c_int};
use std::ffi::CString;
use std::rc::Rc;

use pos::{ColNr, LPos, LineNr};
use regexp::ExtMatchRef;

use crate::narrow::as_index;
use crate::{KeywordTable, StateCache, SynFlags};

/// A pattern's `:syntime` totals.
#[derive(Copy, Clone, Debug, Default)]
pub struct SynTime {
    /// Time spent matching, on [`Host::now`](crate::Host::now)'s clock.
    pub total: u64,
    /// The slowest single match.
    pub slowest: u64,
    /// How many times the pattern was tried, and how many it matched.
    pub count: c_int,
    pub match_0: c_int,
}

/// The items of one syntax configuration: a buffer's, or a window's after
/// `:ownsyntax`. `P` is the compiled pattern.
#[derive(Debug)]
pub struct Block<P> {
    /// `:syntax keyword`s defined under `:syntax case match`.
    pub b_keywtab: KeywordTable,
    /// `:syntax keyword`s defined under `:syntax case ignore`, keyed on
    /// their folded text.
    pub b_keywtab_ic: KeywordTable,
    pub b_syn_error: bool,
    pub b_syn_slow: bool,
    pub b_syn_ic: c_int,
    pub b_syn_foldlevel: c_int,
    pub b_syn_spell: c_int,
    /// The block's `:syntax match`/`region` patterns, in definition order.
    /// A region is a run of consecutive entries: its START(s), an optional
    /// SKIP, then its END(s).
    pub b_syn_patterns: Vec<SynPat<P>>,
    /// The block's `:syntax cluster`s. The index *is* the id, less
    /// `SYNID_CLUSTER`, so a cluster is emptied rather than removed.
    pub b_syn_clusters: Vec<SynCluster>,
    pub b_spell_cluster_id: c_int,
    pub b_nospell_cluster_id: c_int,
    pub b_syn_containedin: c_int,
    pub b_syn_sync_flags: c_int,
    pub b_syn_sync_id: i16,
    pub b_syn_sync_minlines: i32,
    pub b_syn_sync_maxlines: i32,
    pub b_syn_sync_linebreaks: i32,
    /// `:syntax sync linecont`'s pattern, owned; `b_syn_linecont_prog`
    /// is what it compiled to.
    pub b_syn_linecont_pat: Option<CString>,
    pub b_syn_linecont_prog: ProgCell<P>,
    pub b_syn_linecont_time: Cell<SynTime>,
    pub b_syn_linecont_ic: c_int,
    pub b_syn_topgrp: c_int,
    pub b_syn_conceal: c_int,
    pub b_syn_folditems: c_int,
    /// The parser's state cache.
    pub b_sst: StateCache,
    /// The host's redraw tick at the last parse, which the cache's cleanup
    /// ages its entries against.
    pub b_sst_lasttick: u64,
}

impl<P> Block<P> {
    /// An empty block with every setting at its default.
    pub fn new() -> Block<P> {
        let no_time = SynTime::default();
        Block {
            b_keywtab: KeywordTable::new(),
            b_keywtab_ic: KeywordTable::new(),
            b_syn_error: false,
            b_syn_slow: false,
            b_syn_ic: 0,
            b_syn_foldlevel: 0,
            b_syn_spell: 0,
            b_syn_patterns: Vec::new(),
            b_syn_clusters: Vec::new(),
            b_spell_cluster_id: 0,
            b_nospell_cluster_id: 0,
            b_syn_containedin: 0,
            b_syn_sync_flags: 0,
            b_syn_sync_id: 0,
            b_syn_sync_minlines: 0,
            b_syn_sync_maxlines: 0,
            b_syn_sync_linebreaks: 0,
            b_syn_linecont_pat: None,
            b_syn_linecont_prog: ProgCell::new(None),
            b_syn_linecont_time: Cell::new(no_time),
            b_syn_linecont_ic: 0,
            b_syn_topgrp: 0,
            b_syn_conceal: 0,
            b_syn_folditems: 0,
            b_sst: StateCache::new(),
            b_sst_lasttick: 0,
        }
    }
}

impl<P> Default for Block<P> {
    fn default() -> Self {
        Block::new()
    }
}

impl<P> Default for ProgCell<P> {
    fn default() -> Self {
        ProgCell::new(None)
    }
}

/// Which syntax group an item belongs to, and at what `:syntax include`
/// nesting it was declared. Both a pattern and a keyword carry one, and
/// [`SynState::in_id_list`](crate::SynState::in_id_list) tests against it.
#[derive(Copy, Clone, Debug)]
pub struct SynGroup {
    pub inc_tag: c_int,
    pub id: i16,
}
/// A `contains=` / `containedin=` / `nextgroup=` list, or the absence of
/// one.
///
/// The ids are shared: an item on the state stack, a cached state and the
/// pending `nextgroup=` of the parser each hold the list of the pattern or
/// keyword they came from, where upstream held a bare `i16 *` into it.
/// Sharing is safe because a list never changes once made. What upstream
/// told apart by pointer -- a cached state's `nextgroup=` against the
/// parser's, and two keywords' lists in `:syntax list` -- is told apart by
/// [`IdList::same`], which compares identity, not contents.
#[derive(Clone, Default, Debug)]
pub enum IdList {
    /// No list at all, which upstream spells as a NULL pointer. Not the same
    /// as an *empty* list: `contains=` naming nothing admits nothing, while
    /// no `contains=` at all leaves the item's default containment.
    #[default]
    Absent,
    /// The `contains=` of a transparent item that is not inside anything:
    /// every not-`contained` group. Upstream's `ID_LIST_ALL`, which only a
    /// state-stack item ever holds.
    TopLevel,
    /// The ids, in the order they were given.
    Ids(Rc<[i16]>),
}

impl IdList {
    /// [`IdList::Absent`], spelled as the constant upstream's NULL was.
    pub const NONE: IdList = IdList::Absent;

    /// A fresh list of `ids`. Always a list, even for no ids.
    pub fn from_ids(ids: &[i16]) -> IdList {
        IdList::Ids(ids.into())
    }

    /// [`IdList::from_ids`], except that no ids means no list -- which is
    /// what `:syntax cluster` stores for an emptied cluster.
    pub fn from_ids_or_none(ids: &[i16]) -> IdList {
        if ids.is_empty() {
            IdList::NONE
        } else {
            IdList::from_ids(ids)
        }
    }

    /// A list of its own with the same ids: what upstream's `copy_id_list`
    /// made for each keyword, which `:syntax list` tells apart by identity.
    pub fn copy(&self) -> IdList {
        match self {
            IdList::Ids(ids) => IdList::from_ids(ids),
            other => other.clone(),
        }
    }

    /// Whether there is no list.
    #[inline]
    pub fn is_none(&self) -> bool {
        matches!(self, IdList::Absent)
    }

    /// The ids; none for [`IdList::Absent`] and [`IdList::TopLevel`].
    #[inline]
    pub fn ids(&self) -> &[i16] {
        match self {
            IdList::Ids(ids) => ids,
            _ => &[],
        }
    }

    /// Whether the two are the *same* list -- upstream's pointer equality.
    #[inline]
    pub fn same(&self, other: &IdList) -> bool {
        match (self, other) {
            (IdList::Absent, IdList::Absent) | (IdList::TopLevel, IdList::TopLevel) => true,
            (IdList::Ids(a), IdList::Ids(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// The `contains=ALL`/`ALLBUT` marker, which shares its value with the highest
/// possible highlight id and is offset by the `:syntax include` tag.
pub const SYNID_ALLBUT: c_int = 20000;

/// One item on the state stack: a match, region or keyword the parser is
/// inside at its current position.
#[derive(Clone, Debug)]
pub struct StateItem {
    pub si_idx: c_int,
    pub si_id: c_int,
    pub si_trans_id: c_int,
    pub si_m_lnum: c_int,
    pub si_m_startcol: c_int,
    pub si_m_endpos: LPos,
    pub si_h_startpos: LPos,
    pub si_h_endpos: LPos,
    pub si_eoe_pos: LPos,
    pub si_end_idx: c_int,
    pub si_ends: c_int,
    pub si_attr: c_int,
    pub si_flags: SynFlags,
    pub si_seqnr: c_int,
    pub si_cchar: c_int,
    /// `contains=`, from the item's pattern or the item around it.
    pub si_cont_list: IdList,
    /// `nextgroup=`, from the item's pattern or keyword.
    pub si_next_list: IdList,
    /// The `\z(` captures of the start match, which the end and skip
    /// patterns match `\z1`..`\z9` against.
    pub si_extmatch: Option<ExtMatchRef>,
}
/// One `:syntax match` pattern, or one start/skip/end pattern of a
/// `:syntax region`. Lives in its block's `b_syn_patterns`.
#[derive(Debug)]
pub struct SynPat<P> {
    pub sp_type: c_char,
    pub sp_syncing: bool,
    pub sp_syn_match_id: i16,
    pub sp_off_flags: i16,
    pub sp_offsets: [c_int; 7],
    pub sp_flags: SynFlags,
    pub sp_cchar: c_int,
    pub sp_ic: c_int,
    pub sp_sync_idx: c_int,
    pub sp_line_id: c_int,
    pub sp_startcol: ColNr,
    pub sp_cont_list: IdList,
    pub sp_next_list: IdList,
    /// `containedin=`. Upstream kept this inside `sp_syn` so that
    /// [`SynState::in_id_list`](crate::SynState::in_id_list) could take one pointer; it is an owned list here and
    /// a keyword's is not, so the two travel separately.
    pub sp_cont_in_list: IdList,
    pub sp_syn: SynGroup,
    /// The pattern text, as `:syntax list` prints it. `None` only in a
    /// half-built pattern that never got one.
    pub sp_pattern: Option<CString>,
    /// The compiled program; `None` only in a half-built pattern. Taken out
    /// for a match and put back after, under a read of the block.
    pub sp_prog: ProgCell<P>,
    /// The pattern's `:syntime` totals, updated after each match under a
    /// read of the block.
    pub sp_time: Cell<SynTime>,
}

/// A compiled program kept where the matcher takes it out for a match and
/// puts it back after (the engine may hand back a different one): a take/put
/// cell, so a match needs only a read of the block that holds it.
pub struct ProgCell<P>(Cell<Option<P>>);

impl<P> ProgCell<P> {
    /// An empty cell.
    pub const fn new(prog: Option<P>) -> Self {
        ProgCell(Cell::new(prog))
    }

    /// The program, taken out; `None` while a match has it, or if there is
    /// none.
    #[inline]
    pub fn take(&self) -> Option<P> {
        self.0.take()
    }

    /// Put the program (back).
    #[inline]
    pub fn put(&self, prog: Option<P>) {
        self.0.set(prog);
    }

    /// Whether there is no program (none compiled, or a match has it out).
    pub fn is_none(&self) -> bool {
        self.with(|prog| prog.is_none())
    }

    /// Run `f` on the program while it stays in the cell.
    pub fn with<R>(&self, f: impl FnOnce(Option<&P>) -> R) -> R {
        let prog = self.0.take();
        let r = f(prog.as_ref());
        self.0.set(prog);
        r
    }
}

impl<P> core::fmt::Debug for ProgCell<P> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        self.with(|prog| f.debug_tuple("ProgCell").field(&prog.is_some()).finish())
    }
}

impl<P> SynPat<P> {
    /// The pattern's `ms=`/`me=`/`hs=`/... offsets, copied out.
    ///
    /// The start and end offset steps want only these, and
    /// taking them by value rather than borrowing the pattern is what lets
    /// their callers go on using the pattern array.
    #[inline]
    pub fn offsets(&self) -> PatOffsets {
        PatOffsets {
            flags: self.sp_off_flags,
            offsets: self.sp_offsets,
        }
    }
}

/// One pattern's offset suffixes: the `SPO_*` flag word and the seven values
/// it selects. See [`SynPat::offsets`].
#[derive(Copy, Clone, Debug)]
pub struct PatOffsets {
    pub flags: i16,
    pub offsets: [c_int; SPO_COUNT as usize],
}

/// A half-built pattern: what upstream's `CLEAR_FIELD` left. A function, not
/// a `const`: the pattern holds cells.
pub const fn empty_synpat<P>() -> SynPat<P> {
    SynPat {
        sp_type: 0,
        sp_syncing: false,
        sp_syn_match_id: 0,
        sp_off_flags: 0,
        sp_offsets: [0; SPO_COUNT as usize],
        sp_flags: SynFlags::NONE,
        sp_cchar: 0,
        sp_ic: 0,
        sp_sync_idx: 0,
        sp_line_id: 0,
        sp_startcol: ColNr::ZERO,
        sp_cont_list: IdList::NONE,
        sp_next_list: IdList::NONE,
        sp_cont_in_list: IdList::NONE,
        sp_syn: SynGroup { inc_tag: 0, id: 0 },
        sp_pattern: None,
        sp_prog: ProgCell::new(None),
        sp_time: Cell::new(SynTime {
            total: 0,
            slowest: 0,
            count: 0,
            match_0: 0,
        }),
    }
}

/// One `:syntax cluster`: a name and the ids it stands for.
#[derive(Debug)]
pub struct SynCluster {
    pub scl_name: CString,
    /// The name upper-cased, because a lookup compares that rather than
    /// paying `stricmp` per cluster.
    pub scl_name_u: CString,
    pub scl_list: IdList,
}

pub const SYNSPL_DEFAULT: c_int = 0;
pub const SYNSPL_TOP: c_int = 1;
pub const SYNSPL_NOTOP: c_int = 2;
pub const SYNFLD_START: c_int = 0;
pub const SYNFLD_MINIMUM: c_int = 1;
pub const SST_MIN_ENTRIES: c_int = 150;
pub const SST_MAX_ENTRIES: c_int = 1000;
pub const SST_DIST: c_int = 16;
pub const SPO_MS_OFF: c_int = 0;
pub const SPO_ME_OFF: c_int = 1;
pub const SPO_HS_OFF: c_int = 2;
pub const SPO_HE_OFF: c_int = 3;
pub const SPO_RS_OFF: c_int = 4;
pub const SPO_RE_OFF: c_int = 5;
pub const SPO_LC_OFF: c_int = 6;
pub const SPO_COUNT: c_int = 7;
pub const SPTYPE_MATCH: c_int = 1;
pub const SPTYPE_START: c_int = 2;
pub const SPTYPE_END: c_int = 3;
pub const SPTYPE_SKIP: c_int = 4;
pub const NONE_IDX: c_int = -2;
pub const SF_CCOMMENT: c_int = 0x1;
pub const SF_MATCH: c_int = 0x2;
pub const MAXKEYWLEN: c_int = 80;
pub const SYNID_TOP: c_int = 21000;
pub const SYNID_CONTAINED: c_int = 22000;
pub const SYNID_CLUSTER: c_int = 23000;

impl<P> Block<P> {
    /// The block's patterns.
    ///
    /// Reached through a [`Host::read`](crate::Host::read) borrow, which
    /// a command that grows the array is refused while it is held.
    #[inline]
    pub fn patterns(&self) -> &[SynPat<P>] {
        &self.b_syn_patterns
    }

    /// The block's patterns, to add to or remove from.
    #[inline]
    pub fn patterns_mut(&mut self) -> &mut Vec<SynPat<P>> {
        &mut self.b_syn_patterns
    }

    /// The pattern at `idx`, which must be one the block has.
    #[inline]
    pub fn pattern(&self, idx: c_int) -> &SynPat<P> {
        &self.b_syn_patterns[as_index(idx)]
    }

    /// The pattern at `idx`, to write to.
    #[inline]
    pub fn pattern_mut(&mut self, idx: c_int) -> &mut SynPat<P> {
        &mut self.b_syn_patterns[as_index(idx)]
    }

    /// The block's clusters, on [`Block::patterns`]' terms.
    #[inline]
    pub fn clusters(&self) -> &[SynCluster] {
        &self.b_syn_clusters
    }

    /// The block's clusters, to add to or edit.
    #[inline]
    pub fn clusters_mut(&mut self) -> &mut Vec<SynCluster> {
        &mut self.b_syn_clusters
    }
}

/// `StateItem::si_idx` for a keyword, which has no pattern.
pub const KEYWORD_IDX: c_int = -1;

/// A cleared state item: what upstream's `GA_APPEND_VIA_PTR` slot holds
/// once `ga_grow` has zeroed it.
pub(crate) const EMPTY_STATE_ITEM: StateItem = StateItem {
    si_idx: 0,
    si_id: 0,
    si_trans_id: 0,
    si_m_lnum: 0,
    si_m_startcol: 0,
    si_m_endpos: LPos {
        lnum: LineNr::ZERO,
        col: ColNr::ZERO,
    },
    si_h_startpos: LPos {
        lnum: LineNr::ZERO,
        col: ColNr::ZERO,
    },
    si_h_endpos: LPos {
        lnum: LineNr::ZERO,
        col: ColNr::ZERO,
    },
    si_eoe_pos: LPos {
        lnum: LineNr::ZERO,
        col: ColNr::ZERO,
    },
    si_end_idx: 0,
    si_ends: 0,
    si_attr: 0,
    si_flags: SynFlags::NONE,
    si_seqnr: 0,
    si_cchar: 0,
    si_cont_list: IdList::NONE,
    si_next_list: IdList::NONE,
    si_extmatch: None,
};

/// A syntax or group id as the `i16` the pattern tables keep it in, as
/// upstream's `(i16)` casts did. Ids are bounded by `MAX_HL_ID` and the
/// cluster range above `SYNID_CLUSTER`, both well inside it.
///
/// # Panics
/// If `id` does not fit, which no id the tables hand out can do.
pub fn id16(id: c_int) -> i16 {
    i16::try_from(id).unwrap_or_else(|_| panic!("syntax id {id} does not fit an i16"))
}

/// An `SPTYPE_*` kind as the `c_char` a pattern keeps it in.
pub fn sp_type_char(kind: c_int) -> c_char {
    c_char::try_from(kind).expect("the SPTYPE_ kinds fit a c_char")
}
