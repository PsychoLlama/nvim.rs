//! The lib harness's lock over the model's process-wide state (the root
//! registries, the recursion counters): `cargo test` runs cases on parallel
//! threads, and a case that makes a value takes [`test_lock`] first. It is
//! reentrant on its own thread; poisoning is ignored.

#![forbid(unsafe_code)]

use std::cell::Cell;
use std::sync::{Mutex, MutexGuard};

static MODEL_STATE: Mutex<()> = Mutex::new(());

thread_local! {
    /// How many live guards this thread holds. A thread-local count
    /// rather than the guard's identity because [`assert_held`] is
    /// called from inside the locked region, where asking the mutex
    /// would deadlock.
    static DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// What [`test_lock`] hands back. The
/// outermost guard on a thread owns the mutex; nested ones only count.
#[derive(Debug)]
pub(crate) struct Held(
    #[expect(dead_code, reason = "held for its lock")] Option<MutexGuard<'static, ()>>,
);

fn lock() -> Held {
    let guard = if DEPTH.get() == 0 {
        Some(MODEL_STATE.lock().unwrap_or_else(|e| e.into_inner()))
    } else {
        None
    };
    DEPTH.set(DEPTH.get() + 1);
    Held(guard)
}

impl Drop for Held {
    fn drop(&mut self) {
        DEPTH.set(DEPTH.get() - 1);
    }
}

/// Panic unless this thread holds the lock.
pub(crate) fn assert_held() {
    assert!(
        DEPTH.get() > 0,
        "a test that touches the value model's process-wide state must hold \
         `test_lock()`"
    );
}

/// Exclusive use of the model's process-wide state for a test case.
pub(crate) fn test_lock() -> Held {
    lock()
}
