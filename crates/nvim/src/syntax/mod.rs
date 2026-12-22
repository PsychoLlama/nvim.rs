//! Syntax highlighting: `:syntax` and the state machine behind it.
//!
//! The module is the parent of sixteen children and holds what they share --
//! the item types and the `SYN*`/`SPO_*`/`HL_*` vocabulary. Broadly:
//!
//! - **Defining items**: [`command`] (`:syntax` itself and the per-block
//!   modes), [`keyword`], [`define`] (`match`/`region`/`include`), [`cluster`],
//!   [`options`] (the flag words and the `contains=` lists) and [`clear`].
//! - **Parsing**: [`state`] (the driver), [`stack`] (the cache of saved
//!   states), [`sync`] (where parsing may start), [`items`] (the state stack),
//!   [`endpos`] (finding a region's end) and [`attr`] (the per-cell answer).
//! - **Answering**: [`query`], [`list`] (`:syntax list`) and [`syntime`].
//!
//! Two blocks matter and are easy to confuse: [`SynState::block`] is the one
//! being *parsed*, and [`cur_syn_block`] -- `curwin`'s -- is the one a
//! `:syntax` command *configures*. Each has its own accessors.
//!
//! The parser's whole state is one [`SynState`], reached through
//! [`with_parser`]; the per-line and per-column steps are its methods.
//!
//! # Ownership
//!
//! Everything a syntax block holds is owned by value: `b_syn_patterns` and
//! `b_syn_clusters` are `Vec`s of [`SynPat`]/[`SynCluster`], a pattern's
//! text is a `CString` and its `contains=`/`containedin=`/`nextgroup=` lists
//! are [`IdList`]s; a keyword is a [`KeyEntry`] inside its block's
//! [`KeywordTable`]. **An `xfree` in this module is a bug.**

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::charset::skip;
use crate::cstr;
use crate::global_cell::GlobalCell;
use crate::narrow::count_as_int;
use crate::winlayer::Buf;
pub(crate) use crate::winlayer::{SynEdit, SynRead};

use crate::regexp::OwnedProg;
use crate::types::SynBlock;
use crate::winlayer::Win;

mod error;
pub(crate) use self::error::SyntaxError;
mod editor;
pub(crate) use ::syntax::*;
/// A pattern of the editor's: compiled by its regexp.
pub(crate) type SynPat = ::syntax::SynPat<OwnedProg>;
pub(crate) use self::editor::*;

// The carve of the transpiled module; see each child's docs.
mod sync_cmd;
pub(crate) use self::sync_cmd::*;
mod command;
pub(crate) use self::command::*;
mod clear;
pub(crate) use self::clear::*;
mod list;
pub(crate) use self::list::*;
mod keyword;
pub(crate) use self::keyword::*;
mod define;
pub(crate) use self::define::*;
mod cluster;
pub(crate) use self::cluster::*;
mod options;
pub(crate) use self::options::*;
mod query;
pub(crate) use self::query::*;
mod complete;
pub(crate) use self::complete::*;
mod syntime;
pub(crate) use self::syntime::*;

/// Size of `Expand::xp_buf`, the scratch buffer a completion callback may
/// answer from. `IOSIZE`, because the callbacks that build a name out of
/// one bound themselves by that; upstream answers the shared `IObuff` for
/// those, which the completion machinery writes again.
pub(crate) const EXPAND_BUF_LEN: ::core::ffi::c_uint = 1025;
// The `Expand::xp_context` values this module sets.
const _: () = assert!(SYNID_ALLBUT == hlgroup::MAX_HL_ID);
/// The options a `:syntax` item definition accepts, as they are parsed.
///
/// The owner of the three lists until an item takes them.
#[derive(Debug)]
pub(crate) struct SynOptArg {
    pub flags: SynFlags,
    pub keyword: bool,
    /// Whether `grouphere`/`groupthere` is accepted here, which only
    /// `:syntax sync match` is.
    pub takes_sync_idx: bool,
    /// The pattern index `grouphere`/`groupthere` named, or 0.
    pub sync_idx: ::core::ffi::c_int,
    pub has_cont_list: bool,
    pub cont_list: IdList,
    pub cont_in_list: IdList,
    pub next_list: IdList,
}
/// Whether `:syntax on|off|enable|manual` has been used, which is what stops
/// [`syn_maybe_enable`] from overriding a deliberate choice.
static DID_SYNTAX_ONOFF: GlobalCell<bool> = GlobalCell::new(false);
/// Whether `:syntime on` is in effect. A setting rather than parser state:
/// a parse that re-enters must not lose it.
pub(crate) static SYN_TIME_ON: GlobalCell<bool> = GlobalCell::new(false);
pub(crate) const CLUSTER_REPLACE: ::core::ffi::c_int = 1 as ::core::ffi::c_int;
pub(crate) const CLUSTER_ADD: ::core::ffi::c_int = 2 as ::core::ffi::c_int;
pub(crate) const CLUSTER_SUBTRACT: ::core::ffi::c_int = 3 as ::core::ffi::c_int;
pub(crate) const MAX_SYN_INC_TAG: ::core::ffi::c_int = 999 as ::core::ffi::c_int;
pub(crate) const MAX_CLUSTER_ID: ::core::ffi::c_int = 32767 as ::core::ffi::c_int - SYNID_CLUSTER;
/// The `:syntax include` nesting tag items are being defined under; 0 outside
/// an inclusion.
static CURRENT_SYN_INC_TAG: GlobalCell<::core::ffi::c_int> = GlobalCell::new(0);
/// The highest tag handed out so far, capped at [`MAX_SYN_INC_TAG`].
static RUNNING_SYN_INC_TAG: GlobalCell<::core::ffi::c_int> = GlobalCell::new(0);
/// What every `:syntax`/`:syntime` listing answers when there is nothing to
/// list.
pub(crate) const MSG_NO_ITEMS: &::core::ffi::CStr = c"No Syntax items defined for this buffer";

/// `bytes`, copied out as an owned name.
///
/// Upstream's `vim_strnsave`, which made an `xmalloc`ed copy the caller then
/// treated as a C string: the copy stops at a NUL inside the bytes, because
/// every reader of that string would have stopped there anyway.
pub(crate) fn name_in(bytes: &[u8]) -> ::std::ffi::CString {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    cstr::owned(&bytes[..end])
}

/// The white-space-delimited word `text` starts with, and how many bytes
/// come before the byte after it.
///
/// The shape every `:syntax` mode command reads its argument in, and the
/// step of the argument walks in [`clear`] and [`list`]. `text` is a
/// command line's tail, so the word also ends at the NUL.
pub(crate) fn word_at(text: &[u8]) -> (&[u8], usize) {
    let end = skip::to_white(text);
    let end = text[..end]
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(end);
    (&text[..end], end)
}

/// The syntax block being *configured* — `curwin`'s, which during a `:syntax`
/// command is not necessarily [`SynState::block`], the one being *parsed*.
#[inline]
pub(crate) fn cur_syn_block() -> SynBlockRef {
    Win::current().syntax()
}

impl Win {
    /// Say the window's syntax failed while it drew: `b_syn_error`, which
    /// stops syntax highlighting it until the syntax is cleared.
    ///
    /// A write in place rather than a `&mut` to the block, which may be the
    /// buffer's own `b_s`: the borrow ends before this returns.
    pub(crate) fn set_syn_error(self) {
        self.syntax().edit().syntax.b_syn_error = true;
    }
}

/// Number of patterns in [`cur_syn_block`].
#[inline]
pub(crate) fn cur_pattern_count() -> ::core::ffi::c_int {
    count_as_int(cur_syn_block().read().syntax.patterns().len())
}

/// Number of clusters in [`cur_syn_block`].
#[inline]
pub(crate) fn cur_cluster_count() -> ::core::ffi::c_int {
    count_as_int(cur_syn_block().read().syntax.clusters().len())
}
/// A syntax block -- a buffer's own `b_s`, or the block `:ownsyntax` gave a
/// window -- reached through the handle of the object that owns it.
///
/// Every access dereferences the owner's handle, so it is checked as that
/// handle is: a `SynBlockRef` kept past its buffer or window (the parser's
/// `parsed` is kept between calls) panics at its next use instead of
/// reading freed memory. The block's address is kept beside the owner for
/// identity alone ([`SynBlockRef::raw`]) and is never dereferenced.
///
/// Every access is a [`SynBlockRef::read`] or [`SynBlockRef::edit`]: the
/// owner's own counted read or edit, narrowed to the block, so a borrow of
/// the block held across another way to it panics there instead of aliasing.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SynBlockRef {
    owner: SynOwner,
    at: *const SynBlock,
}

/// Who owns a [`SynBlockRef`]'s block.
#[derive(Clone, Copy, Debug)]
enum SynOwner {
    /// The buffer's own `b_s`.
    Buffer(Buf),
    /// The window's `w_own_syntax` (`:ownsyntax`).
    Window(Win),
}

impl PartialEq for SynBlockRef {
    fn eq(&self, other: &Self) -> bool {
        core::ptr::eq(self.at, other.at)
    }
}

impl Eq for SynBlockRef {}

impl SynBlockRef {
    /// The block's address, for comparing with a `w_s`. Reads nothing.
    #[inline]
    pub(crate) fn raw(self) -> *mut SynBlock {
        self.at.cast_mut()
    }
}

impl SynBlockRef {
    /// Borrow the block until the guard is dropped.
    ///
    /// # Panics
    /// When the owner is gone or lent to an edit, or an `:ownsyntax` block
    /// has been taken from its window.
    #[inline]
    #[track_caller]
    pub(crate) fn read<'a>(self) -> SynRead<'a> {
        match self.owner {
            SynOwner::Buffer(buffer) => buffer.syn_block_read(),
            SynOwner::Window(window) => window.own_syn_block_read(),
        }
    }

    /// Lend the block mutably until the guard is dropped: an edit of its
    /// owner, so every other way to the owner panics meanwhile.
    ///
    /// # Panics
    /// As [`SynBlockRef::read`], and while a read of the owner is held.
    #[inline]
    #[track_caller]
    pub(crate) fn edit<'a>(self) -> SynEdit<'a> {
        match self.owner {
            SynOwner::Buffer(buffer) => buffer.syn_block_edit(),
            SynOwner::Window(window) => window.own_syn_block_edit(),
        }
    }
}

impl Buf {
    /// The buffer's own syntax block, as a handle.
    #[inline]
    pub(crate) fn syntax(self) -> SynBlockRef {
        SynBlockRef {
            owner: SynOwner::Buffer(self),
            at: self.syntax_block(),
        }
    }
}

impl Win {
    /// The syntax block the window uses -- its buffer's, or the one
    /// `:ownsyntax` gave it -- as a handle the syntax code reaches every
    /// field through.
    ///
    /// # Panics
    /// When `w_s` names neither (a window between buffers).
    #[track_caller]
    pub(crate) fn syntax(self) -> SynBlockRef {
        let at = self.w_s();
        let buffer = self.w_buffer();
        if !buffer.is_null() && core::ptr::eq(at, buffer.syntax_block()) {
            return buffer.syntax();
        }
        assert!(
            self.read()
                .w_own_syntax
                .as_deref()
                .is_some_and(|own| core::ptr::eq(own, at)),
            "a window's w_s is its buffer's block or its own"
        );
        SynBlockRef {
            owner: SynOwner::Window(self),
            at,
        }
    }
}

pub(crate) const ITEM_START: ::core::ffi::c_int = 0 as ::core::ffi::c_int;
pub(crate) const ITEM_SKIP: ::core::ffi::c_int = 1 as ::core::ffi::c_int;
pub(crate) const ITEM_END: ::core::ffi::c_int = 2 as ::core::ffi::c_int;
pub(crate) const ITEM_MATCHGROUP: ::core::ffi::c_int = 3 as ::core::ffi::c_int;

#[cfg(test)]
mod tests {
    use crate::buffer::{bare_buffer, free_bare_buffer};
    use crate::global_cell::editor_state_lock;
    use crate::window::{bare_window, free_bare_window};

    /// A window that uses its buffer's syntax block: the window's handle and
    /// the buffer's name one block, at the address inside the buffer.
    #[test]
    fn a_window_and_its_buffer_share_one_syntax_block() {
        let _held = editor_state_lock();
        let win = bare_window();
        let buffer = bare_buffer();
        win.set_w_buffer(buffer);
        win.set_w_s(buffer.syntax_block());
        let through_window = win.syntax();
        let through_buffer = buffer.syntax();
        assert_eq!(through_window, through_buffer);
        through_window.edit().syntax.b_syn_ic = 1;
        assert_eq!(through_buffer.read().syntax.b_syn_ic, 1);
        win.set_syn_error();
        assert!(buffer.syntax().read().syntax.b_syn_error);
        assert_eq!(win.syntax().read().syntax.b_syn_ic, 1);
        win.set_w_s(::core::ptr::null_mut());
        free_bare_window(win);
        free_bare_buffer(buffer);
    }

    /// A window with its own block reaches that one, and its handle says
    /// it is not the buffer's.
    #[test]
    fn an_ownsyntax_block_is_reached_through_its_window() {
        let _held = editor_state_lock();
        let win = bare_window();
        let buffer = bare_buffer();
        win.set_w_buffer(buffer);
        let own: *mut crate::types::SynBlock = &mut **win
            .edit()
            .w_own_syntax
            .insert(Box::new(crate::types::SynBlock::new()));
        win.set_w_s(own);
        let block = win.syntax();
        assert_ne!(block, buffer.syntax());
        assert_eq!(block.raw(), own);
        block.edit().syntax.b_syn_ic = 1;
        assert_eq!(buffer.syntax().read().syntax.b_syn_ic, 0);
        assert_eq!(win.syntax().read().syntax.b_syn_ic, 1);
        win.set_w_s(::core::ptr::null_mut());
        win.edit().w_own_syntax = None;
        free_bare_window(win);
        free_bare_buffer(buffer);
    }
}
