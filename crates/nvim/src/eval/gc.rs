//! When the garbage collector runs: the flags that ask for a collection and
//! say when one may happen. The population it walks is the value model's
//! ([`roots`](crate::eval::typval::roots)).

#![forbid(unsafe_code)]

use crate::global_cell::GlobalCell;

pub use crate::eval::typval::roots::*;

/// Whether the main loop may collect at its next idle moment.
pub(crate) static MAY_GARBAGE_COLLECT: GlobalCell<bool> = GlobalCell::new(false);
/// Whether something asked for a collection (`garbagecollect()`).
pub(crate) static WANT_GARBAGE_COLLECT: GlobalCell<bool> = GlobalCell::new(false);
/// Whether to collect once more on the way out (`garbagecollect(1)`).
pub(crate) static GARBAGE_COLLECT_AT_EXIT: GlobalCell<bool> = GlobalCell::new(false);
