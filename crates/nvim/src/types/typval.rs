#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

// Canonical type definitions, hoisted out of the per-module copies c2rust
// emitted. One definition per logical type; every module re-exports here.
use super::*;
pub use crate::eval::typval::defs::*;
use crate::eval::userfunc::FcId;
use crate::memory::ThinCString;
use crate::os::libc::{size_t, uint64_t};

/// [`Refcount`] for the objects the event loop counts in a `size_t`:
/// processes, channels, terminals, write buffers and autocommand
/// patterns. A separate type only because the width is: an over-release
/// wraps to `SIZE_MAX` here and to `-1` there, and one of those two
/// behaviours is what each of these objects already had.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Debug, Default, Hash)]
#[repr(transparent)]
pub struct RefcountSize(size_t);

impl RefcountSize {
    /// Nobody owns this yet.
    pub const ZERO: RefcountSize = RefcountSize(0);
    /// Exactly one owner.
    pub const ONE: RefcountSize = RefcountSize(1);

    /// The count as an integer, for messages and assertions.
    pub const fn get(self) -> size_t {
        self.0
    }

    /// One more owner.
    pub fn retain(&mut self) {
        self.0 += 1;
    }

    /// One fewer owner; answers how many are left. The subtraction is
    /// checked, not wrapping: releasing a reference nobody holds is a
    /// bug, and a debug build should say so where it happens rather
    /// than hand back `SIZE_MAX` for the caller to compare against 0.
    pub fn release(&mut self) -> size_t {
        self.0 -= 1;
        self.0
    }

    /// Whether somebody other than the caller holds a reference.
    pub const fn is_shared(self) -> bool {
        self.0 > 1
    }
}

#[cfg(test)]
mod refcount_tests {
    use super::*;

    /// The wrappers stand where the C had a plain `int` (`Refcount`), a
    /// `size_t` (`RefcountSize`) and an `unsigned int` (`VarLock`). One that
    /// stopped being the integer it wraps would grow every struct that has
    /// one silently, so say it here.
    #[test]
    fn the_wrappers_are_still_the_integers_they_wrap() {
        assert_eq!(
            size_of::<Refcount>(),
            size_of::<::core::ffi::c_int>(),
            "Refcount must stay ABI-identical to int"
        );
        assert_eq!(align_of::<Refcount>(), align_of::<::core::ffi::c_int>());
        assert_eq!(size_of::<RefcountSize>(), size_of::<size_t>());
        assert_eq!(align_of::<RefcountSize>(), align_of::<size_t>());
        assert_eq!(size_of::<VarLock>(), size_of::<::core::ffi::c_uint>());
        assert_eq!(align_of::<VarLock>(), align_of::<::core::ffi::c_uint>());
    }

    /// Zeroed memory is what `xcalloc` hands the allocators, and every
    /// refcounted object is filled in from there. Both wrappers and the
    /// lock have to read as their at-rest value out of it, or a freshly
    /// allocated dictionary starts life locked or already referenced.
    #[test]
    fn zeroed_memory_reads_as_the_at_rest_value() {
        assert_eq!(Refcount::default(), Refcount::zero());
        assert_eq!(RefcountSize::default(), RefcountSize::ZERO);
        assert_eq!(VarLock::default(), VarLock::Unlocked);
        assert_eq!(Refcount::zero().get(), 0);
        assert_eq!(VarLock::Unlocked as u32, 0);
        assert_eq!(VarLock::Locked as u32, 1);
        assert_eq!(VarLock::Fixed as u32, 2);
    }

    /// `release` answers what is left, which is the whole reason callers
    /// stopped writing the decrement themselves: the question every one of
    /// them asks is "was that the last owner".
    #[test]
    fn release_answers_what_is_left() {
        let count = Refcount::one();
        count.retain();
        assert_eq!(count.get(), 2);
        assert!(count.is_shared());
        assert_eq!(count.release(), 1);
        assert!(!count.is_shared());
        assert_eq!(count.release(), 0);
        assert_eq!(count, Refcount::zero());

        let mut sized = RefcountSize::ONE;
        sized.retain();
        assert!(sized.is_shared());
        assert_eq!(sized.release(), 1);
        assert_eq!(sized.release(), 0);
        assert_eq!(sized, RefcountSize::ZERO);
    }

    /// `CHANGE_LOCK`: `:unlockvar` cannot reach a `VAR_FIXED` slot, which
    /// is what keeps `v:` variables and `a:` arguments read-only.
    #[test]
    fn fixed_survives_both_lockvar_and_unlockvar() {
        assert_eq!(VarLock::Unlocked.changed(true), VarLock::Locked);
        assert_eq!(VarLock::Locked.changed(false), VarLock::Unlocked);
        assert_eq!(VarLock::Locked.changed(true), VarLock::Locked);
        assert_eq!(VarLock::Fixed.changed(true), VarLock::Fixed);
        assert_eq!(VarLock::Fixed.changed(false), VarLock::Fixed);

        assert!(!VarLock::Unlocked.is_locked());
        assert!(VarLock::Locked.is_locked());
        assert!(VarLock::Fixed.is_locked());
    }
}

/// One call of a user function: its `a:`/`l:` scopes, its caller (kept by the
/// funccall table, see `eval/userfunc/frames.rs`), its place in the body and
/// its return value.
///
/// Shared (`Rc`) by the table and whoever is using it across user code; the
/// fields that change during the call are cells, each borrowed only for the
/// access that asks.
#[derive(Debug)]
pub struct FuncCall {
    /// The function being run.
    pub(crate) func: ::std::rc::Rc<UserFunc>,
    /// The scope dictionaries and `a:000`.
    pub(crate) scopes: crate::eval::userfunc::FrameScopes,
    /// Whether `l:`/`a:` are set up: a variable lookup made before that --
    /// a breakpoint expression evaluated as the call starts -- sees no
    /// function scope, as upstream's did while `l:`'s count was still 0.
    pub(crate) scope_ready: ::core::cell::Cell<bool>,
    /// The body line the next read hands out.
    pub(crate) linenr: ::core::cell::Cell<::core::ffi::c_int>,
    /// `:return` ran (and is not pending behind a `:finally`).
    pub(crate) returned: ::core::cell::Cell<bool>,
    /// What `:return` set.
    pub(crate) rettv: ::core::cell::RefCell<TypVal>,
    pub(crate) breakpoint: ::core::cell::Cell<LineNr>,
    pub(crate) dbg_tick: ::core::cell::Cell<::core::ffi::c_int>,
    /// The `:if`/`:while` nesting of the line that made the call.
    pub(crate) level: ::core::ffi::c_int,
    /// The calls `:defer` recorded, made newest first on the way out.
    pub(crate) defer: ::core::cell::RefCell<Vec<crate::eval::userfunc::Defer>>,
    pub(crate) prof_child: ::core::cell::Cell<ProfTime>,
    /// Its own place in the funccall table, which also knows its caller.
    pub(crate) id: FcId,
    /// How many closures captured this call's scope.
    pub(crate) refcount: ::core::cell::Cell<::core::ffi::c_int>,
    pub(crate) copy_id: ::core::cell::Cell<CopyId>,
    /// The functions defined as closures over this call. A slot is emptied
    /// when its function lets go of the scope.
    pub(crate) ufuncs: ::core::cell::RefCell<Vec<::std::rc::Weak<UserFunc>>>,
}
/// An item's short keys -- every fixed `a:` name -- fit inline.
#[cfg(not(randomized_layout))]
const _: () = {
    use crate::eval::typval::{DictItem, DictKey};
    assert!(
        DictKey::INLINE_MAX >= 20,
        "a funccall's short names fit inline"
    );
    assert!(::core::mem::size_of::<DictItem>() <= 48);
};
pub type ScriptId = ::core::ffi::c_int;
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct ScriptCtx {
    pub sc_sid: ScriptId,
    pub sc_seq: ::core::ffi::c_int,
    pub sc_lnum: LineNr,
    pub sc_chan: uint64_t,
}

impl ScriptCtx {
    /// No script is running: the all-zero context every table of script
    /// contexts starts out holding. A `const` because most of its uses are
    /// `static` initialisers, where `Default` cannot reach.
    pub const NONE: ScriptCtx = ScriptCtx {
        sc_sid: 0,
        sc_seq: 0,
        sc_lnum: LineNr::ZERO,
        sc_chan: 0,
    };

    /// The same context under a different script id.
    ///
    /// A `Copy` cell's field write is a read-modify-write, and spelling it
    /// as one expression keeps the "which field" out of the caller's
    /// bookkeeping -- `Pos::with_col`'s shape.
    pub fn with_sid(self, sc_sid: ScriptId) -> Self {
        ScriptCtx { sc_sid, ..self }
    }

    /// The same context at a different line inside the script.
    pub fn with_lnum(self, sc_lnum: LineNr) -> Self {
        ScriptCtx { sc_lnum, ..self }
    }

    /// The same context under a different sourcing sequence number.
    pub fn with_seq(self, sc_seq: ::core::ffi::c_int) -> Self {
        ScriptCtx { sc_seq, ..self }
    }
}

impl Default for ScriptCtx {
    fn default() -> Self {
        Self::NONE
    }
}
/// A user function: `:function`, a numbered dictionary function, a lambda,
/// or a Lua reference given a Vimscript name.
///
/// Shared (`Rc`) by whatever can reach it: the function table, a partial
/// that names it by pointer (`funcref()`, a lambda), the call running it, and
/// the closures a call registered. That sharing is only *memory*; the
/// editor-visible life of a function is still `refcount`/`calls`, upstream's
/// counts, which decide when it is cleared and taken out of the table
/// ([`crate::eval::userfunc::func_clear_free`]). The fields that change after
/// the definition are cells, borrowed only for the access that asks, never
/// across a call that can run user code.
#[derive(Debug)]
pub struct UserFunc {
    /// The name the table holds it under: a global name, `<SNR>`-mangled
    /// (`K_SPECIAL KS_EXTRA KE_SNR` + `123_name`), a number, `<lambda>N`.
    pub(crate) name: ThinCString,
    /// `<SNR>123_name`, the printable form of a mangled name.
    pub(crate) name_exp: Option<ThinCString>,
    pub(crate) flags: ::core::cell::Cell<crate::eval::userfunc::FuncFlags>,
    /// How many calls of it are running.
    pub(crate) calls: ::core::cell::Cell<::core::ffi::c_int>,
    pub(crate) cleared: ::core::cell::Cell<bool>,
    pub(crate) refcount: Refcount,
    /// The arguments, their defaults and the body, replaced as a whole when
    /// the function is redefined in place.
    pub(crate) body: ::core::cell::RefCell<::std::rc::Rc<FuncBody>>,
    pub(crate) luaref: ::core::cell::Cell<LuaRef>,
    pub(crate) script_ctx: ::core::cell::Cell<ScriptCtx>,
    /// The call whose scope a closure captured.
    pub(crate) scoped: ::core::cell::Cell<Option<FcId>>,
    pub(crate) prof: ::core::cell::RefCell<FuncProfile>,
}

/// What `:function` collected between the parentheses and `:endfunction`.
#[derive(Default, Debug)]
pub(crate) struct FuncBody {
    /// The argument names.
    pub args: Vec<Box<[u8]>>,
    /// The source of each default, right-aligned with `args`.
    pub def_args: Vec<Box<[u8]>>,
    /// The body, one entry per source line; `None` for a continuation
    /// line, so that an index is a line number.
    pub lines: Vec<Option<Box<[u8]>>>,
    /// Whether a `...` was declared.
    pub varargs: bool,
}

/// A function's `:profile` counters, the per-line ones sized to its body.
#[derive(Default, Debug)]
pub(crate) struct FuncProfile {
    pub profiling: bool,
    pub initialized: bool,
    pub tm_count: ::core::ffi::c_int,
    pub tm_total: ProfTime,
    pub tm_self: ProfTime,
    pub tm_children: ProfTime,
    pub tml_count: Vec<::core::ffi::c_int>,
    pub tml_total: Vec<ProfTime>,
    pub tml_self: Vec<ProfTime>,
    pub tml_start: ProfTime,
    pub tml_children: ProfTime,
    pub tml_wait: ProfTime,
    /// The body line being timed, or -1.
    pub tml_idx: ::core::ffi::c_int,
    pub tml_execed: bool,
}

impl UserFunc {
    /// The name the table holds it under.
    pub fn name(&self) -> &ThinCString {
        &self.name
    }

    /// The name to show a user: `<SNR>123_name` for a script-local one.
    pub fn printable_name(&self) -> &ThinCString {
        self.name_exp.as_ref().unwrap_or(&self.name)
    }

    /// The body as it stands; a redefinition replaces it, and a holder of
    /// this one keeps reading the text it started on.
    pub(crate) fn body(&self) -> ::std::rc::Rc<FuncBody> {
        self.body.borrow().clone()
    }

    /// Whether any of `flags` is set.
    pub fn has_flag(&self, flags: crate::eval::userfunc::FuncFlags) -> bool {
        self.flags.get().has(flags)
    }

    /// One more counted holder.
    pub fn retain(&self) {
        self.refcount.retain();
    }

    /// One counted holder fewer; answers how many are left.
    pub fn release(&self) -> ::core::ffi::c_int {
        self.refcount.release()
    }
}
