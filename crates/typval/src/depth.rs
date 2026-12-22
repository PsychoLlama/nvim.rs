//! How deep a recursive operation is: a counter held one higher for a
//! scope, so that a `?` on the way out cannot skip the un-bump.

#![forbid(unsafe_code)]

use core::ffi::c_int;
use globalcell::GlobalCell;

/// Hold a counter one higher until the guard is dropped.
#[derive(Debug)]
pub(crate) struct Depth;

impl Depth {
    /// Hold `counter` one higher until the guard is dropped.
    #[inline(always)]
    pub(crate) fn of(counter: &'static GlobalCell<c_int>) -> Bump {
        counter.set(counter.get() + 1);
        Bump { counter }
    }
}

/// The guard [`Depth::of`] answers.
#[derive(Debug)]
#[must_use = "the counter falls back as soon as the guard is dropped"]
pub(crate) struct Bump {
    counter: &'static GlobalCell<c_int>,
}

impl Drop for Bump {
    #[inline(always)]
    fn drop(&mut self) {
        self.counter.set(self.counter.get() - 1);
    }
}
