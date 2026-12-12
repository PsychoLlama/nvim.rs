#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

// Canonical type definitions, hoisted out of the per-module copies c2rust
// emitted. One definition per logical type; every module re-exports here.

/// A failure whose message is already out: the call that failed reported it
/// through Vim's `emsg` channel, and the caller's only decision is whether to
/// keep going.
///
/// `emsg` is the editor's reporting boundary, not a stage on the way to one.
/// It sets `v:errmsg`, raises the exception `:try` catches, and honours
/// `EMSG_SILENT` and `'debug'` *where the failure happened*, so carrying the
/// message up to a caller and reporting it there would change when that
/// state is set. `Err(Failed)` is therefore the honest answer after an
/// `emsg`, where a `false`, `-1` or `None` would be indistinguishable from a
/// real result (the ratchet's `emit_sentinel` counts those).
///
/// It is not a place to put a message that has *not* been shown. A family
/// whose callers need to tell failures apart, or that has one reporting
/// boundary of its own -- `quickfix::QfError`, `indent::ParseError`,
/// `channel::CloseError` -- gets its own error enum with a `From<Failed>`
/// where the two meet, rather than another unit type.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("the operation failed")]
pub struct Failed;

/// What caused the working directory to change, as the `DirChanged` event
/// reports it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CdCause {
    /// Not a directory change anyone hears about (a session load's own
    /// `chdir`): no autocommand fires.
    Other,
    /// `:cd`, `:tcd`, `:lcd`, `:bcd` or `chdir()`.
    Manual,
    /// Switching to another window.
    Window,
    /// Switching to another buffer.
    Buffer,
    /// 'autochdir'.
    Auto,
}

/// The scope of a working-directory command like `:cd`, narrowest first:
/// the derived order is upstream's enumeration, which `post_chdir` compares
/// against ("this scope and every wider one").
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum CdScope {
    /// One buffer (`:bcd`).
    Buffer,
    /// One window (`:lcd`).
    Window,
    /// One tab page (`:tcd`).
    Tabpage,
    /// The whole editor (`:cd`).
    Global,
}

impl CdScope {
    /// The name `v:event.scope`, the `DirChanged` pattern and `chdir()`'s
    /// second argument use.
    pub(crate) const fn name(self) -> &'static core::ffi::CStr {
        match self {
            Self::Buffer => c"buffer",
            Self::Window => c"window",
            Self::Tabpage => c"tabpage",
            Self::Global => c"global",
        }
    }
}

pub type Direction = ::core::ffi::c_int;
