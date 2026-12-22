#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

// Canonical type definitions, hoisted out of the per-module copies c2rust
// emitted. One definition per logical type; every module re-exports here.

pub use logmsg::Failed;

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
