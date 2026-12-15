//! Where a memfile's failures go: it says nothing to anyone itself.

#![forbid(unsafe_code)]

/// What went wrong, as a memfile tells its [`Report`]: each is one of
/// upstream's messages, and the owner chooses the words.
///
/// A failure is reported where it happens, before the operation returns, so
/// an owner that wants the failing call's `errno` finds it still in place.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Failure {
    /// [`MemFile::put`](super::MemFile::put) was handed a block nobody held (E293): a bug in the
    /// owner, which the memfile survives.
    NotLocked,
    /// Seeking to a block to read it failed (E294).
    ReadSeek,
    /// Reading a block failed, or came up short (E295).
    Read,
    /// Seeking to where a block is written failed (E296).
    WriteSeek,
    /// Writing a block failed twice, the second time after reopening the
    /// file (E297): usually a full disk. Reported at every failure; an owner
    /// that wants to say so once waits for [`Report::wrote`].
    Write,
}

/// Where a memfile's failures go.
pub trait Report {
    /// `failure` just happened.
    fn failed(&self, failure: Failure);
    /// A block reached the file, so the next [`Failure::Write`] is news
    /// again.
    fn wrote(&self) {}
}

/// The [`Report`] that says nothing.
#[derive(Clone, Copy, Debug, Default)]
pub struct Silent;

impl Report for Silent {
    fn failed(&self, _: Failure) {}
}
