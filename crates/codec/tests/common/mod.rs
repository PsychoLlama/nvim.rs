//! What the test files share.

use std::sync::{Mutex, MutexGuard};

use typval::{ListRef, TypVal, tv_list_alloc};

// The strings a value holds are freed with `free`.
#[global_allocator]
static GLOBAL: memory::Malloc = memory::Malloc;

static VALUES: Mutex<()> = Mutex::new(());

/// The value model's few process-wide counters are one thread's at a time:
/// each case holds this while it has a value.
pub(crate) fn serial() -> MutexGuard<'static, ()> {
    VALUES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn list(items: Vec<TypVal>) -> ListRef {
    let l = tv_list_alloc(-1);
    for tv in items {
        l.edit().push(tv);
    }
    l
}

pub(crate) fn text(tv: &TypVal) -> String {
    String::from_utf8(codec::text::string(tv).bytes).expect("ASCII")
}
