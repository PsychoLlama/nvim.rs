//! Where a tag jump lands, and what else a tag command carries to it.
//!
//! `:stag` and friends decide to split before they know whether the tag
//! exists, so the split waits in a [`TagTarget`] and `jumpto_tag` performs it
//! once the match is in hand. `G_TAG_AT_CURSOR` says the tag came from CTRL-]
//! rather than a typed name, and `KEEP_HELP_FLAG` keeps the new window a help
//! window.
#![forbid(unsafe_code)]

use crate::ex_docmd::{cmdmod_split, cmdmod_tab};
use crate::global_cell::GlobalCell;
use crate::window::SplitFlags;
use core::ffi::c_int;

/// The window a tag jump lands in.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum TagTarget {
    /// The current window.
    Here,
    /// A new window, opened once the tag is found.
    Split(TagSplit),
    /// The preview window, `height` lines high when it has to be opened.
    Preview { height: c_int },
}

/// The window a [`TagTarget::Split`] opens.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct TagSplit {
    /// Its height, or 0 for the usual one.
    pub(crate) size: c_int,
    /// What `:vertical` and friends asked for.
    pub(crate) flags: SplitFlags,
    /// What `:tab` asked for: a tab page's number plus one, or 0.
    pub(crate) tab: c_int,
}

/// The target of the tag command about to run as text, from [`TagTarget::request`].
static REQUESTED: GlobalCell<Option<TagTarget>> = GlobalCell::new(None);

impl TagTarget {
    /// A split `size` lines high with the modifiers of the command running
    /// now.
    pub(crate) fn split(size: c_int) -> Self {
        Self::Split(TagSplit {
            size,
            flags: cmdmod_split(),
            tab: cmdmod_tab(),
        })
    }

    /// Call `jump`, which runs a tag command as text, and have that command
    /// land here.
    ///
    /// The command takes the request with [`requested`](Self::requested), so
    /// a jump its autocommands make does not see it; one that is never taken
    /// ends with the call.
    pub(crate) fn request(self, jump: impl FnOnce()) {
        let outer = REQUESTED.replace(Some(self));
        jump();
        REQUESTED.set(outer);
    }

    /// Where the tag command that is starting lands: where the caller that
    /// runs it as text asked, or else the current window.
    pub(crate) fn requested() -> Self {
        REQUESTED.take().unwrap_or(Self::Here)
    }

    /// Whether this is the preview window.
    pub(crate) fn is_preview(self) -> bool {
        matches!(self, Self::Preview { .. })
    }

    /// Whether the jump replaces the current window's buffer, which
    /// 'winfixbuf' forbids.
    pub(crate) fn replaces_current(self) -> bool {
        match self {
            Self::Here => true,
            Self::Split(_) => false,
            Self::Preview { .. } => crate::winlayer::Win::current().wo_pvw(),
        }
    }
}

pub(crate) static G_TAG_AT_CURSOR: GlobalCell<bool> = GlobalCell::new(false);
pub(crate) static KEEP_HELP_FLAG: GlobalCell<bool> = GlobalCell::new(false);
