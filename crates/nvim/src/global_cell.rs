//! The editor's state cells.
//!
//! [`GlobalCell`] itself -- the checked cell every piece of editor-wide
//! state sits in, with its borrow tracking, its main-thread check and the
//! emergency exit's abandon -- is the `globalcell` crate
//! (`nvim-globalcell`), re-exported here. This module is what the editor
//! builds on it:
//!
//! - [`Field`], a `const` selector naming one field of a record, and
//!   [`CellFields`], a cell's accessors by selector;
//! - `state_record!`, one record of state behind one cell with a selector
//!   per field under the field's own name;
//! - [`Level`], a counter a `crate::guard` guard raises and puts back;
//! - [`Emergency`], the proof an emergency exit is under way that the slot
//!   pools and the memfile ask for before forgetting a loan;
//! - the lib harness's `editor_state_lock`.

#![forbid(unsafe_code)]

pub use globalcell::{GlobalCell, RawStatic, init_main_thread};

/// Proof that an emergency exit is under way: made only by [`emergency`],
/// which never returns, so no frame that held a borrow, guard or pin when
/// it began ever runs again. Everything that forgets such a loan as if it
/// had been given back -- the slot pools' `abandon_loans`, the memfile's
/// `abandon_pins` -- asks for one, which is what makes forgetting sound.
#[derive(Debug)]
pub(crate) struct Emergency {
    _made_by_emergency: (),
}

impl Emergency {
    /// A token for a test that abandons loans and then drops nothing they
    /// lent.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self {
            _made_by_emergency: (),
        }
    }
}

/// End the process through `exit`, every open borrow abandoned first, and
/// `exit` gets the [`Emergency`] the other abandons ask for. It never
/// returns -- its type says so -- which is the whole contract: the frames
/// that hold the open borrows and guards never resume, so forgetting them
/// lets the swap-file cleanup reach everything without tripping over a
/// loan whose owner can no longer give it back.
///
/// `globalcell::emergency` is what abandons the cells' borrows, and says
/// which.
pub(crate) fn emergency(exit: impl FnOnce(&Emergency) -> core::convert::Infallible) -> ! {
    globalcell::emergency(|| {
        exit(&Emergency {
            _made_by_emergency: (),
        })
    })
}

/// One field of a record `S` that holds a `T`: a `const` selector.
///
/// A record that is one value — the editor's option table behind one
/// [`GlobalCell`], a buffer's or a window's local option copies — is reached
/// a field at a time, and the selector is how a caller *names* the field
/// without holding a reference into the record. It is a projection plus the
/// offset it projects to: the projection does the typed access, and the
/// offset is the selector's identity, so two selectors are equal when they
/// name the same field (comparing the function pointers would warn and mean
/// nothing).
///
/// Nothing here reads the record. Whoever holds the record resolves the
/// selector against it **per access** — [`CellFields::get_at`] and friends
/// for a cell, a `&mut` borrowed for one statement for a handle — so no
/// reference outlives the read or write that asked for it, and a callback
/// that re-enters the editor cannot find one open.
///
/// Spell one with the crate's `field!` macro.
#[derive(Debug)]
pub struct Field<S, T> {
    /// The field's offset in `S` — the selector's identity.
    at: usize,
    /// The field itself, typed, so a selector cannot name a field of
    /// another type.
    project: fn(&mut S) -> &mut T,
    /// The same field, shared: what a cell access projects through, read or
    /// write, so that one nested in a borrow of another field does not take
    /// the whole record mutably (see [`GlobalCell::get_field`] and
    /// [`GlobalCell::set_field`]). `project` is for a record the caller
    /// already holds `&mut` ([`Field::of`]).
    view: fn(&S) -> &T,
}

// Hand-written rather than derived: `derive` would demand `S: Copy` and
// `T: Copy`, and neither the record nor the field need be for a *selector*
// to be.
impl<S, T> Clone for Field<S, T> {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}

impl<S, T> Copy for Field<S, T> {}

impl<S, T> PartialEq for Field<S, T> {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at
    }
}

impl<S, T> Eq for Field<S, T> {}

impl<S, T> Field<S, T> {
    /// The selector for the field `project` reaches, which sits `at` bytes
    /// into `S`. `field!` writes both halves
    /// from one field name, which is the only way they stay a pair.
    pub const fn new(at: usize, project: fn(&mut S) -> &mut T, view: fn(&S) -> &T) -> Self {
        Self { at, project, view }
    }

    /// The field's offset in `S`, which is what identifies it.
    #[inline(always)]
    pub const fn field_offset(self) -> usize {
        self.at
    }

    /// The field, in a record the caller has borrowed for exactly this one
    /// access.
    #[inline(always)]
    pub fn of(self, record: &mut S) -> &mut T {
        (self.project)(record)
    }
}

/// A [`Field`] selector for `$record`'s field `$field` (a dotted path
/// reaches into a nested struct), usable in a `const`.
macro_rules! field {
    ($record:ty, $($field:ident).+) => {
        $crate::global_cell::Field::<$record, _>::new(
            ::core::mem::offset_of!($record, $($field).+),
            |record: &mut $record| &mut record.$($field).+,
            |record: &$record| &record.$($field).+,
        )
    };
}
pub(crate) use field;

/// A `c_int` level a [`crate::guard`] guard raises and puts back: a cell
/// of its own, or a field of a state record (every [`state_record!`]
/// implements it for its `c_int` fields).
pub(crate) trait Level: Copy {
    /// The level now.
    fn level(self) -> core::ffi::c_int;
    /// Overwrite the level.
    fn set_level(self, level: core::ffi::c_int);
}

impl Level for &'static GlobalCell<core::ffi::c_int> {
    #[inline(always)]
    fn level(self) -> core::ffi::c_int {
        self.get()
    }

    #[inline(always)]
    fn set_level(self, level: core::ffi::c_int) {
        self.set(level);
    }
}

/// One record of editor-wide state behind one cell, with a `const`
/// [`Field`] selector per field **under the field's own name**.
///
/// ```ignore
/// state_record! {
///     /// What the record is.
///     pub(crate) struct ModeState in MODE as ModeField;
///     /// What the field is.
///     pub(crate) State: c_int = MODE_NORMAL;
/// }
/// ```
///
/// writes the struct, `static MODE: GlobalCell<ModeState>`, the alias
/// `ModeField<T> = Field<ModeState, T>`, a `const State: ModeField<c_int>`,
/// and one generic inherent impl giving every selector `get`, `set`,
/// `replace`, `take`, `with`, `update` and `with_mut` -- so a reader still spells
/// `State.get()`, and what changed is that nothing can take a field's
/// address.
///
/// The record is never borrowed whole. Every method is one field access
/// with [`CellFields::get_at`]'s rules: untracked, no reference outliving
/// it. `update` moves the value out, changes it and puts it back, so a
/// callee that re-enters the editor finds no borrow open, only the empty
/// value.
///
/// Keep the record and its methods `pub(crate)`. The methods are generic,
/// so a `pub` one would ship its body for cross-crate inlining, and every
/// static a shipped body names is exported -- and an exported static is
/// read through the GOT, one more load at every read in the editor.
macro_rules! state_record {
    (
        $(#[$rdoc:meta])*
        $rvis:vis struct $record:ident in $cell:ident as $alias:ident;
        $(
            $(#[$doc:meta])*
            $vis:vis $field:ident: $ty:ty = $init:expr;
        )*
    ) => {
        $(#[$rdoc])*
        #[allow(non_snake_case, reason = "each field keeps its selector's (upstream) name")]
        #[derive(Debug)]
        $rvis struct $record {
            $($field: $ty,)*
        }

        static $cell: $crate::global_cell::GlobalCell<$record> =
            $crate::global_cell::GlobalCell::new($record {
                $($field: $init,)*
            });

        /// A field of the record.
        $rvis type $alias<T> = $crate::global_cell::Field<$record, T>;

        #[allow(dead_code, reason = "every record gets the whole set; not every one uses it")]
        impl<T> $crate::global_cell::Field<$record, T> {
            /// What the field holds.
            #[inline(always)]
            $rvis fn get(self) -> T
            where
                T: Copy,
            {
                $crate::global_cell::CellFields::get_at(&$cell, self)
            }

            /// Overwrite the field.
            #[inline(always)]
            $rvis fn set(self, value: T) {
                $crate::global_cell::CellFields::set_at(&$cell, self, value);
            }

            /// Overwrite the field, answering what it held.
            #[inline(always)]
            $rvis fn replace(self, value: T) -> T {
                $crate::global_cell::CellFields::replace_at(&$cell, self, value)
            }

            /// Move the value out, leaving the type's empty value behind.
            #[inline(always)]
            $rvis fn take(self) -> T
            where
                T: Default,
            {
                $crate::global_cell::CellFields::replace_at(&$cell, self, T::default())
            }

            /// Look at the field, for a test or a clone. The loan is
            /// [`GlobalCell::with_field`]'s: a write to this field (or the
            /// whole record) from inside `f` panics.
            #[inline(always)]
            $rvis fn with<R>(self, f: impl FnOnce(&T) -> R) -> R {
                $crate::global_cell::CellFields::with_at(&$cell, self, f)
            }

            /// Change the field in place: moved out for the duration and
            /// put back after, so anything `f` reaches that reads the field
            /// sees it empty, and anything that writes it is overwritten.
            /// Meant for a push or a clear, not for a call that can run
            /// user code.
            #[inline(always)]
            $rvis fn update<R>(self, f: impl FnOnce(&mut T) -> R) -> R
            where
                T: Default,
            {
                let mut value = self.take();
                let answer = f(&mut value);
                self.set(value);
                answer
            }

            /// Change the field in place, with the record borrowed for the
            /// duration -- tracked, so anything `f`
            /// reaches that touches the record panics. For a field too
            /// large to move out and back on a hot path (`gotchars`'s
            /// per-byte key assembly); `f` must be a leaf.
            #[inline(always)]
            $rvis fn with_mut<R>(self, f: impl FnOnce(&mut T) -> R) -> R {
                $cell.with_mut(|record| f(self.of(record)))
            }
        }

        impl $crate::global_cell::Level for $crate::global_cell::Field<$record, ::core::ffi::c_int> {
            fn level(self) -> ::core::ffi::c_int {
                $crate::global_cell::CellFields::get_at(&$cell, self)
            }

            fn set_level(self, level: ::core::ffi::c_int) {
                $crate::global_cell::CellFields::set_at(&$cell, self, level);
            }
        }

        $(
            $(#[$doc])*
            $vis const $field: $alias<$ty> = $crate::global_cell::field!($record, $field);
        )*
    };
}
pub(crate) use state_record;

/// A cell's accessors by [`Field`] selector: one field read or written per
/// call, with the rules of the `GlobalCell` method each names.
pub trait CellFields<T> {
    /// [`GlobalCell::get_field`] through a selector.
    fn get_at<F: Copy>(&self, field: Field<T, F>) -> F;
    /// [`GlobalCell::set_field`] through a selector.
    fn set_at<F>(&self, field: Field<T, F>, value: F);
    /// [`GlobalCell::with_field`] through a selector.
    fn with_at<F, R>(&self, field: Field<T, F>, f: impl FnOnce(&F) -> R) -> R;
    /// [`GlobalCell::replace_field`] through a selector.
    fn replace_at<F>(&self, field: Field<T, F>, value: F) -> F;
}

impl<T> CellFields<T> for GlobalCell<T> {
    #[inline(always)]
    fn get_at<F: Copy>(&self, field: Field<T, F>) -> F {
        self.get_field(field.view)
    }

    #[inline(always)]
    fn set_at<F>(&self, field: Field<T, F>, value: F) {
        self.set_field(field.view, value);
    }

    #[inline(always)]
    fn with_at<F, R>(&self, field: Field<T, F>, f: impl FnOnce(&F) -> R) -> R {
        self.with_field(field.view, f)
    }

    #[inline(always)]
    fn replace_at<F>(&self, field: Field<T, F>, value: F) -> F {
        self.replace_field(field.view, value)
    }
}

/// The lib harness's editor lock.
///
/// The editor is single-threaded -- that is what [`GlobalCell`]'s whole
/// contract rests on -- but `cargo test` runs a binary's cases in parallel
/// threads, and every one of them shares the one copy of the editor's
/// process-wide state: the collector's registries, the window and frame
/// registries, the suppression counters. A case that touches any of it
/// takes [`editor_state_lock`] first, and holding the guard *is* being the
/// main thread for as long as it lives.
///
/// One lock rather than one per registry, because a case does not know
/// which registries the code under test reaches: a window allocates a list,
/// a list's teardown can message. Two locks taken in different orders by two
/// cases would deadlock; one cannot.
///
/// The lock is reentrant on its own thread, so a helper that takes it inside
/// a case that already holds it nests instead of deadlocking. Poisoning is
/// ignored: a panicking case has already reported its own failure, and a
/// second report of it in every case that follows is noise.
///
/// `crates/nvim/tests/unit` is a different binary with its own
/// `editor_lock()`; the two cannot share a mutex and need not.
#[cfg(test)]
pub(crate) mod editor_state {
    use std::cell::Cell;
    use std::sync::{Mutex, MutexGuard};

    static EDITOR_STATE: Mutex<()> = Mutex::new(());

    thread_local! {
        /// How many live guards this thread holds. A thread-local count
        /// rather than the guard's identity because [`assert_held`] is
        /// called from inside the locked region, where asking the mutex
        /// would deadlock.
        static DEPTH: Cell<usize> = const { Cell::new(0) };
    }

    /// What [`editor_state_lock`](super::editor_state_lock) hands back. The
    /// outermost guard on a thread owns the mutex; nested ones only count.
    #[derive(Debug)]
    pub(crate) struct Held(
        #[expect(dead_code, reason = "held for its lock")] Option<MutexGuard<'static, ()>>,
    );

    pub(super) fn lock() -> Held {
        let guard = if DEPTH.get() == 0 {
            Some(EDITOR_STATE.lock().unwrap_or_else(|e| e.into_inner()))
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
            "a test that touches the editor's process-wide state must hold \
             `editor_state_lock()`"
        );
    }
}

/// Exclusive use of the editor's process-wide state for a `cargo test` case;
/// see [`editor_state`].
#[cfg(test)]
pub(crate) fn editor_state_lock() -> editor_state::Held {
    editor_state::lock()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_selector_reaches_one_field_per_access() {
        #[derive(Debug)]
        struct Record {
            count: i32,
            name: Option<Vec<u8>>,
        }
        const COUNT: Field<Record, i32> = field!(Record, count);
        const NAME: Field<Record, Option<Vec<u8>>> = field!(Record, name);
        // A local cell: the accessors are the same, and the ratchet counts
        // only `static` ones.
        let cell = GlobalCell::new(Record {
            count: 1,
            name: None,
        });

        assert!(
            COUNT
                != Field::new(
                    NAME.field_offset(),
                    |r: &mut Record| &mut r.count,
                    |r| &r.count
                )
        );
        assert_eq!(cell.get_at(COUNT), 1);
        cell.set_at(COUNT, 2);
        assert_eq!(cell.get_at(COUNT), 2);
        assert_eq!(cell.replace_at(NAME, Some(b"x".to_vec())), None);
        assert_eq!(
            cell.with_at(NAME, |name| name.as_deref().map(<[u8]>::len)),
            Some(1)
        );
        drop(cell.replace_at(NAME, None));

        // Outside a cell, the selector projects a record the caller holds.
        let mut record = Record {
            count: 7,
            name: None,
        };
        *COUNT.of(&mut record) += 1;
        assert_eq!(record.count, 8);
    }

    #[test]
    fn a_field_write_nested_in_a_field_borrow_leaves_the_borrow_live() {
        #[derive(Debug)]
        struct Record {
            count: i32,
            name: Option<Vec<u8>>,
        }
        const COUNT: Field<Record, i32> = field!(Record, count);
        const NAME: Field<Record, Option<Vec<u8>>> = field!(Record, name);
        let cell = GlobalCell::new(Record {
            count: 1,
            name: Some(b"abc".to_vec()),
        });

        // An option write inside an option borrow: 'cpoptions' lent to a
        // reader that, say, reports an error and so sets another option.
        // The write must not retire the reference the outer closure holds.
        let seen = cell.with_at(NAME, |name| {
            cell.set_at(COUNT, 2);
            let was = cell.replace_at(COUNT, 3);
            (was, name.as_deref().map(<[u8]>::len))
        });
        assert_eq!(seen, (2, Some(3)));
        assert_eq!(cell.get_at(COUNT), 3);
        let count = cell.with_field(
            |record| &record.name,
            |name| {
                cell.set_field(|record| &record.count, 4);
                name.as_deref().map(<[u8]>::len)
            },
        );
        assert_eq!((count, cell.get_at(COUNT)), (Some(3), 4));
    }

    #[test]
    fn the_editor_state_lock_nests_on_its_own_thread() {
        let outer = editor_state_lock();
        {
            let _inner = editor_state_lock();
            editor_state::assert_held();
        }
        editor_state::assert_held();
        drop(outer);
    }

    #[test]
    #[should_panic(expected = "must hold `editor_state_lock()`")]
    fn touching_editor_state_without_the_lock_panics() {
        editor_state::assert_held();
    }
}
