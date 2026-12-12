#![forbid(unsafe_code)]
// c2rust's names for `Buffer`'s anonymous members.
#![allow(non_camel_case_types)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

// Canonical type definitions, hoisted out of the per-module copies c2rust
// emitted. One definition per logical type; every module re-exports here.
use super::*;
use crate::buffer::BufFlags;
use crate::decoration::defs::VirtText;
use crate::eval::typval::ScopeDictItem;
use crate::extmark::mark::MarkTree;
use crate::mapping::MapTables;
use crate::mark::defs::FileMark;
use crate::memline::state::MemLine;
use crate::memory::{ThinCString, XString};
use crate::os::fs::FileID;
use crate::os::libc::{int16_t, int64_t, size_t, time_t, uint32_t, uint64_t};
use crate::regexp::RegMMatch;
use crate::registry::IdMap;
use crate::spell::LangP;
use crate::syntax::{SynCluster, SynPat};
use crate::undo::node::{UndoLink, VisualInfo};
use crate::usercmd::UserCmd;
use crate::winlayer::Term;
use core::ffi::{CStr, c_char};
use core::ptr;

/// Namespace id to the highest extmark id handed out in it: `Buffer`'s
/// `b_extmark_ns`, which upstream declared `Map(uint32_t, uint32_t)[1]` so
/// that it decayed to a pointer.
pub(crate) type ExtmarkNs = IdMap<uint32_t, uint32_t>;
use crate::undo::store::UndoStore;
use crate::winlayer::{Buf, BufId};

pub type AlignTextPos = ::core::ffi::c_uint;
pub(crate) const ALIGN_CENTER: AlignTextPos = 1;
pub(crate) const ALIGN_RIGHT: AlignTextPos = 2;
pub type BorderTextType = ::core::ffi::c_uint;
/// One `nvim_buf_attach` subscription's Lua callbacks.
///
/// Not `Copy`. Each `LuaRef` is a reference into the Lua registry that
/// `free_update_callbacks` releases; a second copy would be a second release.
#[derive(Clone, Debug)]
pub struct BufUpdateCallbacks {
    pub on_lines: LuaRef,
    pub on_bytes: LuaRef,
    pub on_changedtick: LuaRef,
    pub on_detach: LuaRef,
    pub on_reload: LuaRef,
    pub utf_sizes: bool,
    pub preview: bool,
}
pub type FloatAnchor = ::core::ffi::c_int;
/// `WinConfig::anchor` is a corner, spelled as two independent bits: the
/// north-west corner is neither of them.
pub const FLOAT_ANCHOR_EAST: FloatAnchor = 1;
pub const FLOAT_ANCHOR_SOUTH: FloatAnchor = 2;
pub type FloatRelative = ::core::ffi::c_uint;
/// What `WinConfig::row`/`col` are measured from.
pub const FLOAT_RELATIVE_EDITOR: FloatRelative = 0;
pub const FLOAT_RELATIVE_WINDOW: FloatRelative = 1;
pub const FLOAT_RELATIVE_CURSOR: FloatRelative = 2;
pub const FLOAT_RELATIVE_MOUSE: FloatRelative = 3;
pub const FLOAT_RELATIVE_TABLINE: FloatRelative = 4;
pub const FLOAT_RELATIVE_LASTSTATUS: FloatRelative = 5;
/// Not `Copy`: the two virtual-text chunk arrays are owned, and
/// `window::config::merge_win_config` decides which of two configs
/// keeps them by comparing the `items` pointers. A `clone` is the shallow
/// copy that comparison expects; it duplicates no allocation.
#[derive(Clone, Debug)]
pub struct WinConfig {
    pub window: WindowHandle,
    pub bufpos: LPos,
    pub height: ::core::ffi::c_int,
    pub width: ::core::ffi::c_int,
    pub row: ::core::ffi::c_double,
    pub col: ::core::ffi::c_double,
    pub anchor: FloatAnchor,
    pub relative: FloatRelative,
    pub external: bool,
    pub focusable: bool,
    pub mouse: bool,
    pub split: WinSplit,
    pub zindex: ::core::ffi::c_int,
    pub style: WinStyle,
    pub border: bool,
    pub shadow: bool,
    pub border_chars: [[u8; 32]; 8],
    pub border_hl_ids: [::core::ffi::c_int; 8],
    pub border_attr: [::core::ffi::c_int; 8],
    pub title: bool,
    pub title_pos: AlignTextPos,
    pub title_chunks: VirtText,
    pub title_width: ::core::ffi::c_int,
    pub footer: bool,
    pub footer_pos: AlignTextPos,
    pub footer_chunks: VirtText,
    pub footer_width: ::core::ffi::c_int,
    pub noautocmd: bool,
    pub fixed: bool,
    pub hide: bool,
    pub _cmdline_offset: ::core::ffi::c_int,
}
/// Which side of its parent window a split window opens on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinSplit {
    Left,
    Right,
    Above,
    Below,
}
pub type WinStyle = ::core::ffi::c_uint;
pub type BfaFlags = ::core::ffi::c_int;
pub type BlnFlags = ::core::ffi::c_int;
/// `Copy`, and not an owner: the two fields together are a *weak* name for
/// a buffer -- a handle (the address it had and the number it had) and the
/// free count that says whether the address still means that buffer. The
/// handle is never dereferenced until `BufRef::get` has re-validated it.
/// Duplicating one duplicates no claim on anything.
#[derive(Copy, Clone, Debug)]
pub struct BufferRef {
    pub br_buf: Buf,
    pub br_buf_free_count: ::core::ffi::c_int,
}
/// One change of a tab page's diff: a line range in every buffer of it.
///
/// Not `Copy` and not `Clone`: a block owns its cached `df_changes`, and
/// nothing wants two of one. Code that wants a block's ranges past a call
/// that may rebuild the list copies the two `LineNr` arrays.
#[derive(Default, Debug)]
pub struct DiffBlock {
    pub df_lnum: [LineNr; 8],
    pub df_count: [i32; 8],
    pub is_linematched: bool,
    pub has_changes: bool,
    /// The block's inline changes, cached by `diff_find_change_inline_diff`
    /// and windowed per line by `diff_find_change`.
    pub df_changes: Vec<DiffLineChange>,
}

impl DiffBlock {
    /// The line one past this block's last, in buffer `idx`.
    ///
    /// A block covers `df_count[idx]` lines from `df_lnum[idx]`, so this is
    /// the line the next block may start at -- the sum the walks all compare
    /// against.
    #[inline]
    pub(crate) fn end(&self, idx: usize) -> LineNr {
        self.df_lnum[idx] + self.df_count[idx]
    }
}

/// The changed column ranges of one drawn line, as `diff_find_change`
/// answers them.
///
/// No borrow and nothing to drop: the drawer holds it across decoration
/// providers, which run Lua that may rebuild the block list the ranges live
/// in, so it names them by position and the list's generation, and reads
/// them back only while that generation stands.
#[derive(Default, Debug)]
pub(crate) struct DiffLine {
    pub(crate) changes: DiffLineChanges,
    pub(crate) bufidx: ::core::ffi::c_int,
    pub(crate) lineoff: ::core::ffi::c_int,
}

/// Which ranges a [`DiffLine`] carries.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) enum DiffLineChanges {
    /// None: the line is an addition, or was never looked at.
    #[default]
    None,
    /// `inline:simple`'s one range on this line, `start..end` in bytes.
    Simple { start: ColNr, end: ColNr },
    /// `inline:char`/`inline:word`: `num` of the cached changes of the
    /// current tab page's block `block`, from `first`, as the list stood at
    /// `generation`.
    Inline {
        block: u32,
        first: u32,
        num: u32,
        generation: u32,
    },
}
#[derive(Copy, Clone, Debug)]
pub struct DiffLineChange {
    pub dc_start: [ColNr; 8],
    pub dc_end: [ColNr; 8],
    pub dc_start_lnum_off: [::core::ffi::c_int; 8],
    pub dc_end_lnum_off: [::core::ffi::c_int; 8],
}
pub type DispTick = uint64_t;
pub type DoBufAction = ::core::ffi::c_int;
pub type DoBufStart = ::core::ffi::c_int;
#[derive(Clone, Debug, Default)]
pub struct FcsChars {
    pub stl: ScreenChar,
    pub stlnc: ScreenChar,
    pub wbr: ScreenChar,
    pub horiz: ScreenChar,
    pub horizup: ScreenChar,
    pub horizdown: ScreenChar,
    pub vert: ScreenChar,
    pub vertleft: ScreenChar,
    pub vertright: ScreenChar,
    pub verthoriz: ScreenChar,
    pub fold: ScreenChar,
    pub foldopen: ScreenChar,
    pub foldclosed: ScreenChar,
    pub foldsep: ScreenChar,
    pub foldinner: ScreenChar,
    pub diff: ScreenChar,
    pub msgsep: ScreenChar,
    pub eob: ScreenChar,
    pub lastline: ScreenChar,
    pub trunc: ScreenChar,
    pub truncrl: ScreenChar,
}
/// One `:loadkeymap` entry: the two sides of a buffer-local language
/// mapping, each without its terminator. Owned by the buffer's `b_kmap_ga`.
#[derive(Debug)]
pub(crate) struct KeymapEntry {
    pub(crate) from: Vec<u8>,
    pub(crate) to: Vec<u8>,
}

/// A buffer's file name, in the three forms upstream keeps as three
/// `char *` fields — and with the aliasing between them stated.
///
/// * `b_ffname` is the full path, and is the only one of the three that is
///   always the buffer's own allocation.
/// * `b_sfname` is the name as the user gave it. It is *either* its own
///   allocation, *or* the very pointer `b_ffname` holds (`fname_expand`
///   makes them one when no short name was supplied and `fix_fname`
///   answers its argument), *or* null. That is why every free of it in the
///   C reads `if (buf->b_sfname != buf->b_ffname)` first, and why
///   [`ShortName`] has three arms rather than being an `Option`.
/// * `b_fname` is **never** an allocation of its own: every assignment to
///   it in the tree is `b_fname = b_sfname`, except `shorten_buf_fname`'s
///   `b_fname = b_ffname`. It is a *choice* between the other two, which
///   is what [`Shown`] records.
///
/// The three pointer accessors answer exactly the addresses upstream's
/// three fields hold, aliasing included: `shown_ptr` is `full_ptr` or
/// `short_ptr` and never a third address, so the identity tests the editor
/// makes ("did the caller hand me this buffer's own name?",
/// `fileio::open`) still mean what they meant.
#[derive(Default, Debug)]
pub struct BufName {
    /// `b_ffname`.
    full: Option<XString>,
    /// `b_sfname`.
    short: ShortName,
    /// Which of the two `b_fname` names.
    shown: Shown,
}

/// The short name: its own allocation, the full name's, or nothing.
#[derive(Default, Debug)]
enum ShortName {
    /// A null `b_sfname`.
    #[default]
    Unset,
    /// `b_sfname == b_ffname`: one allocation, named twice.
    SameAsFull,
    /// `b_sfname` is the buffer's own second allocation.
    Own(XString),
}

/// Which name `b_fname` is.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shown {
    /// `b_fname == b_sfname`, which is what all but one writer sets.
    #[default]
    Short,
    /// `b_fname == b_ffname`, which only `shorten_buf_fname` sets.
    Full,
}

impl BufName {
    /// The full path (`b_ffname`), or `None` for a buffer with no name.
    pub fn full(&self) -> Option<&CStr> {
        self.full.as_ref().map(XString::as_cstr)
    }

    /// The name as it was given (`b_sfname`), or `None` when there is none.
    pub fn short(&self) -> Option<&CStr> {
        match &self.short {
            ShortName::Unset => None,
            ShortName::SameAsFull => self.full(),
            ShortName::Own(short) => Some(short.as_cstr()),
        }
    }

    /// The name the editor *shows* (`b_fname`), or `None` for an unnamed
    /// buffer.
    pub fn shown(&self) -> Option<&CStr> {
        match self.shown {
            Shown::Short => self.short(),
            Shown::Full => self.full(),
        }
    }

    /// `b_ffname` as the `char *` a C callee takes; null for no name.
    pub fn full_ptr(&self) -> *mut c_char {
        Self::address(self.full())
    }

    /// `b_sfname` as the `char *` a C callee takes; null for no name.
    pub fn short_ptr(&self) -> *mut c_char {
        Self::address(self.short())
    }

    /// `b_fname` as the `char *` a C callee takes; null for no name.
    pub fn shown_ptr(&self) -> *mut c_char {
        Self::address(self.shown())
    }

    /// A name's address for a C callee, or null when there is none.
    fn address(name: Option<&CStr>) -> *mut c_char {
        name.map_or(ptr::null_mut(), |name| name.as_ptr().cast_mut())
    }

    /// Whether the buffer shows no name at all — upstream's
    /// `buf->b_fname == NULL`.
    pub fn is_unnamed(&self) -> bool {
        self.shown().is_none()
    }

    /// Whether the short name is the buffer's own second allocation —
    /// upstream's `buf->b_sfname != buf->b_ffname`, which guards every
    /// free of it.
    pub fn short_is_own(&self) -> bool {
        matches!(self.short, ShortName::Own(_))
    }

    /// Show the full name — `shorten_buf_fname`'s `b_fname = b_ffname`.
    pub fn show_full(&mut self) {
        self.shown = Shown::Full;
    }

    /// Show the short name — every other writer's `b_fname = b_sfname`.
    pub fn show_short(&mut self) {
        self.shown = Shown::Short;
    }

    /// Forget the name entirely, releasing what it held.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Give the buffer a full name and, optionally, a short one of its own.
    /// A `None` short name leaves `b_sfname` null, exactly as upstream's
    /// `setfname` does when it was handed none.
    pub fn set(&mut self, full: XString, short: Option<XString>) {
        self.full = Some(full);
        self.short = match short {
            Some(short) => ShortName::Own(short),
            None => ShortName::Unset,
        };
        self.shown = Shown::Short;
    }

    /// Give the buffer a full name whose short form is the same allocation
    /// — `fname_expand`'s "no short name given, use ffname".
    pub fn set_shared(&mut self, full: XString) {
        self.full = Some(full);
        self.short = ShortName::SameAsFull;
        self.shown = Shown::Short;
    }

    /// Replace the short name, releasing the old one if it was the
    /// buffer's own, and show it.
    pub fn set_short(&mut self, short: Option<XString>) {
        self.short = match short {
            Some(short) => ShortName::Own(short),
            None => ShortName::Unset,
        };
        self.shown = Shown::Short;
    }

    /// Drop the short name if it is an allocation of its own, leaving the
    /// full name alone: `shorten_buf_fname`'s opening move.
    pub fn drop_own_short(&mut self) {
        if let ShortName::Own(_) = self.short {
            self.short = ShortName::Unset;
        }
    }
}

/// Neither `Copy` nor `Clone`, and now the *owner* of what hangs off it.
/// The registry holds a buffer as a `slot::SlotBox<Buffer>`, so this
/// struct is dropped rather than `xfree`d and a field with a destructor
/// works: the buffer-local user commands are a `Vec` and every `b_p_*`
/// string option is an `Option<XString>`. Each raw pointer that is left is
/// either a borrowed edge into the graph or an allocation this buffer
/// releases in `free_buffer`, and duplicating one would make a second owner
/// of all of them.
///
/// **The buffer is allocated zeroed** (`winlayer::graph::alloc_unregistered_buffer`),
/// and all-zero bytes are **not** a valid value for every field here. They
/// are `None` for an `Option` of a non-null pointer (`Option<Box>`,
/// `Option<ThinCString>`, a handle over `NonZero`), but an `Option<XString>`'s
/// niche is the vector's capacity, so all-zero bytes are `Some` of a null
/// vector -- and a `Vec`, a `HashMap` or a `HashSet` is never valid zeroed.
/// Every such field is written by the allocator before the block is a
/// `Buffer`; `None` is then upstream's shared empty string, so a fresh
/// buffer's options read as `""` with nothing to patch up. A field added
/// here whose type is not valid zeroed must be added to that allocator, and
/// to the unit case `buffer::list::tests::a_fresh_buffer_holds_valid_owners`
/// that reads each one back.
#[derive(Debug)]
pub struct Buffer {
    pub handle: Handle,
    /// The lines. A cell of its own inside the buffer: a line read fills the
    /// line cache, which a read of the buffer (another field held across it)
    /// must not refuse. [`crate::winlayer::Buf::ml`] lends it for a walk,
    /// marked in the buffer's slot (`slot::lend_part_at`).
    ///
    /// Private, so an edit of the buffer reaches no memline: a line lent
    /// out of the cache ([`crate::winlayer::LineText`]) refuses walks, not
    /// edits, and an edit that could rewrite the cache would free the text
    /// under it. [`Buffer::memline`] reads it under an edit.
    b_ml: core::cell::UnsafeCell<MemLine>,
    /// The buffer list, `FIRSTBUF`..`LASTBUF`. A handle rather than an
    /// address: the registry resolves it, so a link can never outlive what
    /// it names, and the buffer stays movable. `winlayer::Buf::next`/`prev`
    /// and `winlayer::buffers`/`buffers_back` are how it is walked.
    pub(crate) b_next: Option<BufId>,
    pub(crate) b_prev: Option<BufId>,
    pub b_nwindows: ::core::ffi::c_int,
    pub b_flags: BufFlags,
    pub b_locked: ::core::ffi::c_int,
    pub b_locked_split: ::core::ffi::c_int,
    pub b_ro_locked: ::core::ffi::c_int,
    /// The buffer's file name, in the three forms upstream keeps as
    /// `b_ffname`, `b_sfname` and `b_fname`. See [`BufName`].
    pub name: BufName,
    pub file_id_valid: bool,
    pub file_id: FileID,
    pub b_changed: ::core::ffi::c_int,
    /// `b:changedtick`'s counter. The `b:` dictionary holds an item of its
    /// own under that key, which [`buf_set_changedtick`](crate::buffer::buf_set_changedtick) keeps equal to it.
    pub b_changedtick: VarNumber,
    pub b_last_changedtick: VarNumber,
    pub b_last_changedtick_i: VarNumber,
    pub b_last_changedtick_pum: VarNumber,
    pub b_saving: bool,
    pub b_mod_set: bool,
    pub b_mod_top: LineNr,
    pub b_mod_bot: LineNr,
    pub b_mod_xlines: i32,
    /// What each window that has shown this buffer remembers of it, most
    /// recently used first.
    pub b_wininfo: Vec<WinInfo>,
    pub b_mod_tick_syn: DispTick,
    pub b_mod_tick_decor: DispTick,
    pub b_mtime: int64_t,
    pub b_mtime_ns: int64_t,
    pub b_mtime_read: int64_t,
    pub b_mtime_read_ns: int64_t,
    pub b_orig_size: uint64_t,
    pub b_orig_mode: ::core::ffi::c_int,
    pub b_last_used: time_t,
    pub b_namedm: [FileMark; 26],
    pub b_visual: VisualInfo,
    pub b_visual_mode_eval: ::core::ffi::c_int,
    pub b_last_cursor: FileMark,
    pub b_last_insert: FileMark,
    pub b_last_change: FileMark,
    pub b_changelist: [FileMark; 100],
    pub b_changelistlen: ::core::ffi::c_int,
    pub b_new_change: bool,
    pub b_chartab: [uint64_t; 4],
    /// The buffer-local mappings and abbreviations; `None` until the first
    /// one, which is also what a zeroed buffer holds.
    pub(crate) b_maps: Option<Box<MapTables>>,
    /// The buffer-local user commands, sorted by name. A `-buffer` command
    /// shadows a global one; `usercmd`'s `Table` is the walk over both.
    pub b_ucmds: Vec<UserCmd>,
    pub b_op_start: Pos,
    pub b_op_start_orig: Pos,
    pub b_op_end: Pos,
    pub b_marks_read: bool,
    pub b_modified_was_set: bool,
    pub b_did_filetype: bool,
    pub b_keep_filetype: bool,
    pub b_au_did_filetype: bool,
    /// Owns every header the three links below (and the tree they hang off)
    /// name; `None` until the buffer's first undoable change. See
    /// [`crate::undo::store`].
    pub b_u_store: Option<Box<UndoStore>>,
    pub b_u_oldhead: UndoLink,
    pub b_u_newhead: UndoLink,
    pub b_u_curhead: UndoLink,
    pub b_u_numhead: ::core::ffi::c_int,
    pub b_u_synced: bool,
    pub b_u_seq_last: ::core::ffi::c_int,
    pub b_u_save_nr_last: ::core::ffi::c_int,
    pub b_u_seq_cur: ::core::ffi::c_int,
    pub b_u_time_cur: time_t,
    pub b_u_save_nr_cur: ::core::ffi::c_int,
    /// The line `U` puts back, as it was before the changes to it began.
    /// The zeroed allocator writes it: an `Option<XString>` is `Some` at
    /// all-zero bytes.
    pub b_u_line: Option<XString>,
    pub b_u_line_lnum: LineNr,
    pub b_u_line_colnr: ColNr,
    pub b_scanned: bool,
    pub b_p_iminsert: OptInt,
    pub b_p_imsearch: OptInt,
    pub b_kmap_state: int16_t,
    pub(crate) b_kmap_ga: Vec<KeymapEntry>,
    pub b_p_initialized: bool,
    pub b_p_script_ctx: [ScriptCtx; crate::options::BUF_OPT_COUNT],
    pub b_p_ac: ::core::ffi::c_int,
    pub b_p_ai: ::core::ffi::c_int,
    pub b_p_ai_nopaste: ::core::ffi::c_int,
    pub b_p_bkc: Option<XString>,
    pub b_bkc_flags: ::core::ffi::c_uint,
    pub b_p_ci: ::core::ffi::c_int,
    pub b_p_bin: ::core::ffi::c_int,
    pub b_p_bomb: ::core::ffi::c_int,
    pub b_p_bh: Option<XString>,
    pub b_p_bt: Option<XString>,
    pub b_p_busy: OptInt,
    pub b_has_qf_entry: ::core::ffi::c_int,
    pub b_p_bl: ::core::ffi::c_int,
    pub b_p_channel: OptInt,
    pub b_p_cin: ::core::ffi::c_int,
    pub b_p_cino: Option<XString>,
    pub b_p_cink: Option<XString>,
    pub b_p_cinw: Option<XString>,
    pub b_p_cinsd: Option<XString>,
    pub b_p_com: Option<XString>,
    pub b_p_cms: Option<XString>,
    pub b_p_cot: Option<XString>,
    pub b_cot_flags: ::core::ffi::c_uint,
    pub b_p_cpt: Option<XString>,
    /// 'complete''s own insecure mark: an `F{func}` source a modeline set
    /// must stay sandboxed in this buffer whatever another buffer does.
    pub b_p_cpt_flags: uint32_t,
    /// One callback per `'complete'` entry, `None` for an entry that is not
    /// an `F{func}`.
    pub b_p_cpt_cb: Vec<Callback>,
    /// 'completefunc'.
    pub b_p_cfu: Callback,
    /// 'omnifunc'.
    pub b_p_ofu: Callback,
    /// 'tagfunc'.
    pub b_p_tfu: Callback,
    /// 'findfunc' local value.
    pub b_p_ffu: Callback,
    pub b_p_eof: ::core::ffi::c_int,
    pub b_p_eol: ::core::ffi::c_int,
    pub b_p_fixeol: ::core::ffi::c_int,
    /// 'follow'.
    pub b_p_follow: ::core::ffi::c_int,
    pub b_p_et: ::core::ffi::c_int,
    pub b_p_et_nobin: ::core::ffi::c_int,
    pub b_p_et_nopaste: ::core::ffi::c_int,
    pub b_p_fenc: Option<XString>,
    pub b_p_ff: Option<XString>,
    pub b_p_ft: Option<XString>,
    pub b_p_fo: Option<XString>,
    pub b_p_flp: Option<XString>,
    pub b_p_inf: ::core::ffi::c_int,
    pub b_p_isk: Option<XString>,
    pub b_p_def: Option<XString>,
    pub b_p_inc: Option<XString>,
    /// 'includeexpr'.
    pub b_p_inex: Callback,
    pub b_p_inex_flags: uint32_t,
    /// 'indentexpr'.
    pub b_p_inde: Callback,
    pub b_p_inde_flags: uint32_t,
    pub b_p_indk: Option<XString>,
    pub b_p_fp: Option<XString>,
    /// 'formatexpr'.
    pub b_p_fex: Callback,
    pub b_p_fex_flags: uint32_t,
    pub b_p_fs: ::core::ffi::c_int,
    pub b_p_kp: Option<XString>,
    pub b_p_lisp: ::core::ffi::c_int,
    pub b_p_lop: Option<XString>,
    pub b_p_menc: Option<XString>,
    pub b_p_mps: Option<XString>,
    pub b_p_ml: ::core::ffi::c_int,
    pub b_p_ml_nobin: ::core::ffi::c_int,
    pub b_p_ma: ::core::ffi::c_int,
    pub b_p_nf: Option<XString>,
    pub b_p_pi: ::core::ffi::c_int,
    pub b_p_qe: Option<XString>,
    pub b_p_ro: ::core::ffi::c_int,
    pub b_p_sw: OptInt,
    pub b_p_scbk: OptInt,
    pub b_p_si: ::core::ffi::c_int,
    pub b_p_sts: OptInt,
    pub b_p_sts_nopaste: OptInt,
    pub b_p_sua: Option<XString>,
    pub b_p_swf: ::core::ffi::c_int,
    pub b_p_smc: OptInt,
    pub b_p_syn: Option<XString>,
    pub b_p_ts: OptInt,
    pub b_p_tw: OptInt,
    pub b_p_tw_nobin: OptInt,
    pub b_p_tw_nopaste: OptInt,
    pub b_p_wm: OptInt,
    pub b_p_wm_nobin: OptInt,
    pub b_p_wm_nopaste: OptInt,
    pub b_p_vsts: Option<XString>,
    pub b_p_vsts_array: crate::indent::TabStopArray,
    pub b_p_vsts_nopaste: Option<XString>,
    pub b_p_vts: Option<XString>,
    pub b_p_vts_array: crate::indent::TabStopArray,
    pub b_p_keymap: Option<XString>,
    pub b_p_gefm: Option<XString>,
    pub b_p_gp: Option<XString>,
    pub b_p_mp: Option<XString>,
    pub b_p_efm: Option<XString>,
    pub b_p_ep: Option<XString>,
    pub b_p_path: Option<XString>,
    pub b_p_ar: ::core::ffi::c_int,
    pub b_p_tags: Option<XString>,
    pub b_p_tc: Option<XString>,
    pub b_tc_flags: ::core::ffi::c_uint,
    pub b_p_dict: Option<XString>,
    pub b_p_dia: Option<XString>,
    pub b_p_tsr: Option<XString>,
    /// 'thesaurusfunc' local value.
    pub b_p_tsrfu: Callback,

    pub b_p_ul: OptInt,
    pub b_p_udf: ::core::ffi::c_int,
    pub b_p_lw: Option<XString>,
    pub b_ind_level: ::core::ffi::c_int,
    pub b_ind_open_imag: ::core::ffi::c_int,
    pub b_ind_no_brace: ::core::ffi::c_int,
    pub b_ind_first_open: ::core::ffi::c_int,
    pub b_ind_open_extra: ::core::ffi::c_int,
    pub b_ind_close_extra: ::core::ffi::c_int,
    pub b_ind_open_left_imag: ::core::ffi::c_int,
    pub b_ind_jump_label: ::core::ffi::c_int,
    pub b_ind_case: ::core::ffi::c_int,
    pub b_ind_case_code: ::core::ffi::c_int,
    pub b_ind_case_break: ::core::ffi::c_int,
    pub b_ind_param: ::core::ffi::c_int,
    pub b_ind_func_type: ::core::ffi::c_int,
    pub b_ind_comment: ::core::ffi::c_int,
    pub b_ind_in_comment: ::core::ffi::c_int,
    pub b_ind_in_comment2: ::core::ffi::c_int,
    pub b_ind_cpp_baseclass: ::core::ffi::c_int,
    pub b_ind_continuation: ::core::ffi::c_int,
    pub b_ind_unclosed: ::core::ffi::c_int,
    pub b_ind_unclosed2: ::core::ffi::c_int,
    pub b_ind_unclosed_noignore: ::core::ffi::c_int,
    pub b_ind_unclosed_wrapped: ::core::ffi::c_int,
    pub b_ind_unclosed_whiteok: ::core::ffi::c_int,
    pub b_ind_matching_paren: ::core::ffi::c_int,
    pub b_ind_paren_prev: ::core::ffi::c_int,
    pub b_ind_maxparen: ::core::ffi::c_int,
    pub b_ind_maxcomment: ::core::ffi::c_int,
    pub b_ind_scopedecl: ::core::ffi::c_int,
    pub b_ind_scopedecl_code: ::core::ffi::c_int,
    pub b_ind_java: ::core::ffi::c_int,
    pub b_ind_js: ::core::ffi::c_int,
    pub b_ind_keep_case_label: ::core::ffi::c_int,
    pub b_ind_hash_comment: ::core::ffi::c_int,
    pub b_ind_cpp_namespace: ::core::ffi::c_int,
    pub b_ind_if_for_while: ::core::ffi::c_int,
    pub b_ind_cpp_extern_c: ::core::ffi::c_int,
    pub b_ind_pragma: ::core::ffi::c_int,
    pub b_no_eol_lnum: LineNr,
    pub b_start_eof: ::core::ffi::c_int,
    pub b_start_eol: ::core::ffi::c_int,
    pub b_start_ffc: ::core::ffi::c_int,
    /// The `'fileencoding'` the file was read with, for `file_ff_differs`.
    pub b_start_fenc: Option<ThinCString>,
    pub b_bad_char: ::core::ffi::c_int,
    pub b_start_bomb: ::core::ffi::c_int,
    pub b_bufvar: ScopeDictItem,
    pub b_may_swap: bool,
    pub b_did_warn: bool,
    pub b_help: bool,
    pub b_spell: bool,
    /// `prompt_setprompt()`'s text; `None` is the default `"% "`.
    pub b_prompt_text: Option<ThinCString>,
    pub b_prompt_callback: Callback,
    pub b_prompt_interrupt: Callback,
    pub b_prompt_append_new_line: bool,
    pub b_prompt_insert: Key,
    pub b_prompt_start: FileMark,
    pub b_s: SynBlock,
    pub b_signcols: file_buffer_b_signcols,
    pub terminal: Option<Term>,
    /// What the ShaDa file carried for this buffer that nvim does not read.
    pub(crate) additional_data: Option<crate::shada::ShadaExtra>,
    /// Where this buffer's extmarks live. Upstream declared it `MarkTree[1]`
    /// so that the name decayed to the pointer every `marktree.h` entry
    /// point wants; here it is the tree itself.
    pub b_marktree: MarkTree,
    /// Namespace id to the highest extmark id handed out in it. Asked and
    /// counted up; never walked.
    pub(crate) b_extmark_ns: ExtmarkNs,
    /// Enables of the `_on_conceal` providers: see
    /// `nvim__buf_set_conceal_provider`.
    pub b_conceal_providers: ::core::ffi::c_int,
    pub b_prev_line_count: ::core::ffi::c_int,
    /// What `nvim_buf_attach` attached: `None` until something did.
    pub(crate) update_subscribers: Option<Box<crate::buffer_updates::Subscribers>>,
    pub update_need_codepoints: bool,
    pub deleted_bytes: size_t,
    pub deleted_bytes2: size_t,
    pub deleted_codepoints: size_t,
    pub deleted_codeunits: size_t,
    /// The buffer-local working directory (`:bcd`), absolute; `None` when
    /// the buffer has none.
    pub b_localdir: Option<ThinCString>,
    /// The directory `:bcd -` goes back to.
    pub b_prevdir: Option<ThinCString>,
}
#[derive(Debug)]
pub struct file_buffer_b_signcols {
    pub max: ::core::ffi::c_int,
    pub last_max: ::core::ffi::c_int,
    pub count: [::core::ffi::c_int; 9],
    pub autom: bool,
}
pub type GetFileRet = ::core::ffi::c_int;
pub type GetFileFlags = ::core::ffi::c_int;
/// Not `Copy`: `multispace` and `leadmultispace` are owned runs, made by
/// 'listchars' and dropped when the window's value is replaced. A zeroed
/// struct holds neither, which is what a zeroed window starts with.
#[derive(Clone, Debug, Default)]
pub struct LcsChars {
    pub eol: ScreenChar,
    pub ext: ScreenChar,
    pub prec: ScreenChar,
    pub nbsp: ScreenChar,
    pub space: ScreenChar,
    pub tab1: ScreenChar,
    pub tab2: ScreenChar,
    pub tab3: ScreenChar,
    pub leadtab1: ScreenChar,
    pub leadtab2: ScreenChar,
    pub leadtab3: ScreenChar,
    pub lead: ScreenChar,
    pub trail: ScreenChar,
    /// 'listchars' "multispace:": the run of characters a run of spaces
    /// cycles through, `None` when the field is not set. Never empty.
    pub multispace: Option<Box<[ScreenChar]>>,
    /// 'listchars' "leadmultispace:", the same for leading spaces.
    pub leadmultispace: Option<Box<[ScreenChar]>>,
    pub conceal: ScreenChar,
}
/// One `matchaddpos()` position: a line, and a 1-based column and length
/// (column 0 for the whole line). A zero line ends a match's positions.
#[derive(Clone, Default, Debug)]
pub struct LLPos {
    pub lnum: LineNr,
    pub col: ColNr,
    pub len: ::core::ffi::c_int,
}
#[derive(Clone, Default, Debug)]
pub struct MatchState {
    pub rm: RegMMatch,
    pub lnum: LineNr,
    pub attr: ::core::ffi::c_int,
    pub attr_cur: ::core::ffi::c_int,
    pub first_lnum: LineNr,
    pub startcol: ColNr,
    pub endcol: ColNr,
    pub is_addpos: bool,
    pub has_cursor: bool,
    /// The match's group is `Conceal`, so it hides the text it covers;
    /// set when the match is added and again at each redraw. Never for
    /// `'hlsearch'`.
    pub conceals: bool,
    pub tm: ProfTime,
}
/// One entry of a window's match list: a pattern or a list of positions,
/// painted in a highlight group.
#[derive(Debug)]
pub struct MatchItem {
    pub mit_id: ::core::ffi::c_int,
    pub mit_priority: ::core::ffi::c_int,
    /// The pattern, as the user gave it; `None` for a position match.
    pub mit_pattern: Option<XString>,
    /// The compiled pattern -- the match's own program, which the redraw
    /// borrows for each search -- and its matching flags.
    pub mit_match: RegMMatch,
    /// The `matchaddpos()` positions, one slot per list entry; slots past
    /// the last accepted one keep a zero line.
    pub mit_pos_array: Vec<LLPos>,
    pub mit_pos_cur: ::core::ffi::c_int,
    pub mit_toplnum: LineNr,
    pub mit_botlnum: LineNr,
    /// The redraw's highlight state for this match.
    pub mit_hl: MatchState,
    pub mit_hlg_id: ::core::ffi::c_int,
    pub mit_conceal_char: ::core::ffi::c_int,
    /// The program went wrong this redraw (an error, an interrupt, the
    /// `'redrawtime'` budget) and is not used again until the next one.
    pub mit_suspended: bool,
}
#[derive(Debug)]
pub struct PosSave {
    pub w_topline_save: ::core::ffi::c_int,
    pub w_topline_corr: ::core::ffi::c_int,
    pub w_cursor_save: Pos,
    pub w_cursor_corr: Pos,
}
#[derive(Copy, Clone, Debug, Default)]
pub struct SynTime {
    pub total: ProfTime,
    pub slowest: ProfTime,
    pub count: ::core::ffi::c_int,
    pub match_0: ::core::ffi::c_int,
}
#[derive(Debug)]
pub struct SynBlock {
    /// `:syntax keyword`s defined under `:syntax case match`.
    pub(crate) b_keywtab: crate::syntax::KeywordTable,
    /// `:syntax keyword`s defined under `:syntax case ignore`, keyed on
    /// their folded text.
    pub(crate) b_keywtab_ic: crate::syntax::KeywordTable,
    pub b_syn_error: bool,
    pub b_syn_slow: bool,
    pub b_syn_ic: ::core::ffi::c_int,
    pub b_syn_foldlevel: ::core::ffi::c_int,
    pub b_syn_spell: ::core::ffi::c_int,
    /// The block's `:syntax match`/`region` patterns, in definition order.
    /// A region is a run of consecutive entries: its START(s), an optional
    /// SKIP, then its END(s).
    pub(crate) b_syn_patterns: Vec<SynPat>,
    /// The block's `:syntax cluster`s. The index *is* the id, less
    /// `SYNID_CLUSTER`, so a cluster is emptied rather than removed.
    pub(crate) b_syn_clusters: Vec<SynCluster>,
    pub b_spell_cluster_id: ::core::ffi::c_int,
    pub b_nospell_cluster_id: ::core::ffi::c_int,
    pub b_syn_containedin: ::core::ffi::c_int,
    pub b_syn_sync_flags: ::core::ffi::c_int,
    pub b_syn_sync_id: int16_t,
    pub b_syn_sync_minlines: i32,
    pub b_syn_sync_maxlines: i32,
    pub b_syn_sync_linebreaks: i32,
    /// `:syntax sync linecont`'s pattern, owned; `b_syn_linecont_prog`
    /// is what it compiled to.
    pub(crate) b_syn_linecont_pat: Option<::std::ffi::CString>,
    pub(crate) b_syn_linecont_prog: crate::syntax::ProgCell,
    pub b_syn_linecont_time: ::core::cell::Cell<SynTime>,
    pub b_syn_linecont_ic: ::core::ffi::c_int,
    pub b_syn_topgrp: ::core::ffi::c_int,
    pub b_syn_conceal: ::core::ffi::c_int,
    pub b_syn_folditems: ::core::ffi::c_int,
    /// The parser's state cache.
    pub(crate) b_sst: crate::syntax::StateCache,
    /// `display_tick` at the last parse, which the cache's cleanup ages its
    /// entries against.
    pub b_sst_lasttick: DispTick,
    /// The window's `'spelllang'`, resolved.
    pub b_langp: Vec<LangP>,
    pub b_spell_ismw: [bool; 256],
    /// The `MIDWORD` characters above 255, run together.
    pub b_spell_ismw_mb: Vec<u8>,
    pub b_p_spc: Option<XString>,
    /// `'spellcapcheck'` compiled.
    pub b_cap_prog: Option<crate::regexp::OwnedProg>,
    pub b_p_spf: Option<XString>,
    pub b_p_spl: Option<XString>,
    pub b_p_spo: Option<XString>,
    pub b_p_spo_flags: ::core::ffi::c_uint,
    pub b_cjk: ::core::ffi::c_int,
    pub b_syn_chartab: [uint64_t; 4],
    pub b_syn_isk: Option<XString>,
}
/// One entry of a window's tag stack. A clone copies both strings.
///
/// The strings are [`ThinCString`]s rather than `XString`s because a window
/// is allocated zeroed, and all-zero bytes are `None` only for an `Option`
/// of a non-null pointer: an `Option<XString>`'s niche is its capacity.
#[derive(Clone, Debug)]
pub struct Taggy {
    /// The tag that was jumped to; `None` in a slot no jump has used.
    pub tagname: Option<ThinCString>,
    pub fmark: FileMark,
    pub cur_match: ::core::ffi::c_int,
    pub cur_fnum: Option<Handle>,
    /// What `'tagfunc'` attached to the match, if anything.
    pub user_data: Option<ThinCString>,
}

impl Buffer {
    /// Where the memline sits in the buffer, for the slot code that lends
    /// it ([`crate::winlayer::Buf::ml`]) and builds it.
    pub(crate) const fn memline_offset() -> usize {
        core::mem::offset_of!(Buffer, b_ml)
    }

    /// The memline, read under an edit of the buffer -- which no walk and
    /// no read is out beside, so nothing writes it meanwhile.
    pub(crate) fn memline(&mut self) -> &MemLine {
        self.b_ml.get_mut()
    }
}

impl BufferRef {
    /// The "names nothing" state. `BufRef::NONE` is how the editor spells
    /// it; the two remaining raw holders (`main::au_new_curbuf` and
    /// `CtxSwitch`'s `new_curbuf`) start from this.
    ///
    /// A `const fn` as well as a [`Default`] because two of them are
    /// statics.
    pub const fn new() -> Self {
        BufferRef {
            br_buf: Buf::NULL,
            br_buf_free_count: 0,
        }
    }
}

impl Default for BufferRef {
    fn default() -> Self {
        Self::new()
    }
}
