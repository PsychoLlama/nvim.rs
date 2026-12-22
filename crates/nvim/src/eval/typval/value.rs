//! Whole-`TypVal` operations: clear, copy, compare, lock.
//!
//! [`tv_clear`] releases whatever a value holds and leaves the empty value
//! of its kind behind; the deep free in [`super::release`] does the work
//! without recursing.  [`tv_copy`] is the shallow
//! copy, [`tv_equal`] the recursion-limited structural comparison, and
//! [`tv_item_lock`] is `:lockvar`, which walks into containers to the depth
//! it is given.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use super::*;
use crate::global_cell::GlobalCell;
use crate::guard::Depth;
use crate::mbyte::strnicmp_in;
use crate::message_fmt::{msg_bytes, msg_cstr};
use crate::types::Failed;
use crate::value_emsg;
use ::core::ffi::CStr;
use ::core::ffi::c_int;
use i18n::tr_plural;

/// Release whatever `tv` holds, leaving the **empty value of its own kind**.
///
/// The work is done by [`release_deep`](super::release::release_deep), which
/// is upstream's `nothing` sink, the seventh instantiation of
/// `typval_encode.c.h`: it frees iteratively, so a nest of any depth is
/// released without recursing, and a container with another holder -- every
/// one on a cycle has one -- only gives up a reference.
///
/// The kind survives, as upstream's does: a cleared String is a
/// `VAR_STRING` over NULL, a cleared List a `VAR_LIST` over NULL. Several
/// places read the kind back afterwards -- `filter()` checks the callback's
/// answer *after* clearing it, `1.234 - 8` decides on float arithmetic from
/// the tag the clear left behind -- and none of them is visible to a static
/// check.
///
/// Clearing an already-cleared value is free: [`TypVal::is_empty`] is the
/// fast path, and it is the one that matters, because with `Drop` live an
/// explicit `tv_clear` followed by the value leaving scope is the ordinary
/// case.
pub fn tv_clear(tv: &mut TypVal) {
    if tv.is_empty() {
        return;
    }
    release::release_deep(tv);
}

impl Clone for TypVal {
    /// A shallow copy: the string is duplicated, and a container gains a
    /// reference rather than being copied.
    ///
    /// This *is* `tv_copy`. `deepcopy()` is `var_item_copy`, which walks.
    ///
    /// The lock does not come along, because there is none to come: a lock
    /// belongs to the slot a value sits in, and the copy is going somewhere
    /// else.
    fn clone(&self) -> TypVal {
        match *self {
            TypVal::String(ref text) => TypVal::string((**text).clone()),
            TypVal::Func(ref name) if name.is_some() => {
                let copy = (**name).clone();
                if let Some(copy) = &copy {
                    // A funcref owns a reference to the function as well as
                    // the text.
                    func_ref_name(copy.as_cstr());
                }
                TypVal::func(copy)
            }
            // As `List`: the handle's own `Clone` is the reference.
            TypVal::Partial(ref pt) => TypVal::partial((**pt).clone()),
            // As `List`: the handle's own `Clone` is the reference.
            TypVal::Blob(ref blob) => TypVal::blob((**blob).clone()),
            // The handle's own `Clone` is the reference: one more owner of
            // the same list, and `v:_null_list` counts nothing.
            TypVal::List(ref list) => TypVal::list((**list).clone()),
            // As `List`: the handle's own `Clone` is the reference.
            TypVal::Dict(ref dict) => TypVal::dict((**dict).clone()),
            TypVal::Unknown => {
                let arg0 = "tv_copy(UNKNOWN)";
                value_emsg!("E685: Internal error: {arg0}");
                TypVal::Unknown
            }
            // A scalar, and a Funcref over NULL: nothing to duplicate and
            // no reference to take.
            TypVal::Func(_) => TypVal::func(None),
            TypVal::Number(n) => TypVal::Number(n),
            TypVal::Float(f) => TypVal::Float(f),
            TypVal::Bool(b) => TypVal::Bool(b),
            TypVal::Special(s) => TypVal::Special(s),
        }
    }
}

impl TypVal {
    /// [`Clone`], save that an unset value copies to an unset one without
    /// the internal error: for a caller that hands a call a copy of what
    /// the caller has, which may be a slot a parse left unset.
    pub(crate) fn copy_for_call(&self) -> TypVal {
        if self.v_type() == VAR_UNKNOWN {
            TypVal::Unknown
        } else {
            self.clone()
        }
    }
}

impl Drop for TypVal {
    /// Release whatever this value holds; this *is* `tv_clear`.
    ///
    /// The refcount is the ownership now: dropping a `TypVal::List` gives up
    /// one reference to the list, and the last one frees it. What it is not
    /// is a *deep* free by recursion -- see [`tv_clear`].
    fn drop(&mut self) {
        // The fast path is *here* rather than only inside `tv_clear`: an
        // implicit drop is the commonest operation the interpreter has, and
        // most of them are of a scalar or of a slot something already took
        // the value out of. Testing before the call is what keeps this the
        // whole of the glue -- a jump table, a compare and a tail call --
        // and small enough that most of the sites that drop a value inline
        // it instead of calling it (796 out-of-line calls became 255).
        if !self.is_empty() {
            tv_clear(&mut *self);
        }
        // And nothing after it: the container payloads are held in a
        // `ManuallyDrop`, so the compiler appends no field glue to this and
        // the clear above is the only release path. See [`TypVal`].
    }
}

/// Copy `from` into `to`, taking a reference to whatever it holds.
///
/// The raw-pointer spelling of [`Clone`]: the destination is **overwritten**,
/// not assigned, because half the callers hand this a fresh `xmalloc`'d list
/// item and the other half have just cleared the slot.
pub fn tv_copy(from: &TypVal, to: &mut TypVal) {
    // The old value is the caller's: overwritten, not released.
    to.overwrite(from.clone());
}

/// `:lockvar` / `:unlockvar` over the slot `slot_lock`/`tv` name, descending
/// `deep` levels into containers (negative meaning all the way down).
///
/// `slot_lock` is the lock of the place the value sits in — a list item's,
/// a dictionary item's — because that is what `:lockvar l[0]` locks: the
/// slot, not whatever value is in it today.  The containers below it carry
/// their own (`lv_lock`, `dv_lock`, `bv_lock`), which is what the descent
/// writes.
///
/// With `check_refcount`, a container held by more than one reference is left
/// alone — that is what keeps `:lockvar` on a function argument from locking
/// the caller's value.
pub fn tv_item_lock(
    slot_lock: &mut VarLock,
    tv: &TypVal,
    deep: ::core::ffi::c_int,
    lock: bool,
    check_refcount: bool,
) {
    if let Some(descent) = tv_item_lock_slot(slot_lock, tv, deep, lock, check_refcount) {
        descent.run();
    }
}

/// [`tv_item_lock`] in two steps, for a slot an edit of its container
/// lends: this locks the slot, and the answer descends into the value --
/// once the caller has ended that edit, because the descent can reach the
/// same container again (a list that holds itself).
pub(crate) fn tv_item_lock_slot(
    slot_lock: &mut VarLock,
    tv: &TypVal,
    deep: ::core::ffi::c_int,
    lock: bool,
    check_refcount: bool,
) -> Option<Descent> {
    // Upstream's lock walk answers nothing either way: past the limit it
    // has said so, and it stops.
    let depth = item_lock_depth(deep).ok().flatten()?;
    let held = lock_slot(slot_lock, tv, lock, check_refcount)?;
    Some(Descent {
        _depth: depth,
        held,
        deep,
        lock,
        check_refcount,
    })
}

/// The rest of a [`tv_item_lock`]: the container a slot held, still to be
/// locked (and its items below it), at one level of the recursion counter.
#[derive(Debug)]
pub(crate) struct Descent {
    _depth: crate::guard::Bump,
    held: Held,
    deep: ::core::ffi::c_int,
    lock: bool,
    check_refcount: bool,
}

impl Descent {
    /// Lock the container, and its items below `deep`.
    pub(crate) fn run(self) {
        self.held.lock(self.deep, self.lock, self.check_refcount);
    }
}

/// The recursion counter of [`tv_item_lock`], one level deeper; `Ok(None)`
/// when the descent stops here, `Err` once `E743` has been reported past the
/// limit.
fn item_lock_depth(deep: ::core::ffi::c_int) -> Result<Option<crate::guard::Bump>, Failed> {
    // TODO(ZyX-I): Make this not recursive
    static RECURSE: GlobalCell<::core::ffi::c_int> = GlobalCell::new(0);

    if RECURSE.get() >= DICT_MAXNEST {
        host().emsg(gettext(E_VARIABLE_NESTED_TOO_DEEP_FOR_UNLOCK));
        return Err(Failed);
    }
    if deep == 0 {
        return Ok(None);
    }
    Ok(Some(Depth::of(&RECURSE)))
}

/// [`tv_item_lock`] over the item `at` of `list`, with the list edited for
/// the slot's own lock only: the descent runs once that edit has ended,
/// since it can reach the same list again.
pub(crate) fn tv_list_item_lock(
    list: &ListRef,
    at: usize,
    deep: ::core::ffi::c_int,
    lock: bool,
    check_refcount: bool,
) {
    let descent = {
        let mut items = list.edit();
        let item = &mut items.items_mut()[at];
        let out = tv_item_lock_slot(&mut item.li_lock, &item.li_tv, deep, lock, check_refcount);
        drop(items);
        out
    };
    if let Some(descent) = descent {
        descent.run();
    }
}

/// A container [`tv_item_lock`] descends into, held for the descent.
#[derive(Debug)]
enum Held {
    Blob(BlobRef),
    List(ListRef),
    Dict(DictRef),
}

/// Lock or unlock the slot itself, and answer the container in it that the
/// descent goes on into -- unless `check_refcount` says it is shared.
///
/// The container is answered as a handle of its own, so that the descent
/// holds no borrow of the slot, which may be an item of a container the
/// descent reaches again.
fn lock_slot(
    slot_lock: &mut VarLock,
    tv: &TypVal,
    lock: bool,
    check_refcount: bool,
) -> Option<Held> {
    *slot_lock = slot_lock.changed(lock);
    // The count without a read: the slot is under an edit of its own
    // container, which may be the very container the slot holds.
    let skip = |count: ::core::ffi::c_int| check_refcount && count > 1;
    match tv {
        TypVal::Blob(blob) => blob
            .as_ref()
            .filter(|b| !skip(b.refcount()))
            .map(|b| Held::Blob(b.clone())),
        TypVal::List(list) => list
            .as_ref()
            .filter(|l| !skip(l.refcount()))
            .map(|l| Held::List(l.clone())),
        TypVal::Dict(dict) => dict
            .as_ref()
            .filter(|d| !skip(d.refcount()))
            .map(|d| Held::Dict(d.clone())),
        TypVal::Unknown => ::std::process::abort(),
        _ => None,
    }
}

impl Held {
    /// Lock or unlock the container, and its items below `deep`.
    fn lock(self, deep: ::core::ffi::c_int, lock: bool, check_refcount: bool) {
        let descend = !(0..=1).contains(&deep);
        match self {
            Held::Blob(blob) => {
                let changed = blob.read().bv_lock.changed(lock);
                blob.edit().bv_lock = changed;
            }
            Held::List(list) => {
                let changed = list.read().lv_lock.changed(lock);
                list.edit().lv_lock = changed;
                // Recursive: lock/unlock the items the List contains.
                let len = if descend { list.read().len() } else { 0 };
                for at in 0..len {
                    tv_list_item_lock(&list, at, deep - 1, lock, check_refcount);
                }
            }
            Held::Dict(dict) => {
                let changed = dict.read().dv_lock.changed(lock);
                dict.edit().dv_lock = changed;
                if !descend {
                    return;
                }
                // Recursive: lock/unlock the items the Dict contains.
                let mut cursor = DictCursor::new(&dict.read());
                while let Some(slot) = { cursor.next(&dict.read()) } {
                    // The edit ends before the descent, which can reach this
                    // dictionary again.
                    let descent = {
                        let mut this = dict.edit();
                        let item = this.item_at_mut(slot).expect("a kept slot");
                        let lock_of = &mut item.di_lock;
                        let out =
                            tv_item_lock_slot(lock_of, &item.di_tv, deep - 1, lock, check_refcount);
                        drop(this);
                        out
                    };
                    if let Some(descent) = descent {
                        descent.run();
                    }
                }
            }
        }
    }
}

/// Whether the slot `slot_lock`/`tv` names is locked, either as a slot or as
/// the container it holds.
pub fn tv_islocked(slot_lock: VarLock, tv: &TypVal) -> bool {
    let val = tv;
    let container_lock = match val.v_type() {
        VAR_LIST => list_locked((*tv).list_ref().as_deref()),
        VAR_DICT => tv.dict_ref().map_or(VarLock::Unlocked, |d| d.dv_lock),
        _ => VarLock::Unlocked,
    };
    slot_lock == VarLock::Locked || container_lock == VarLock::Locked
}

/// What a lock error names: upstream's `name`/`name_len` pair, whose
/// `TV_TRANSLATE` and `TV_CSTRING` sentinel lengths become variants.
#[derive(Clone, Copy, Debug)]
pub enum LockName<'a> {
    /// No name: "E741: Value is locked".
    None,
    /// A message literal, translated before it is shown.
    Translate(&'static CStr),
    /// These bytes, as they are.
    Bytes(&'a [u8]),
}

impl TypVal {
    /// The lock of the container this value holds; a scalar or NULL
    /// container has none.
    fn container_lock(&self) -> VarLock {
        match self {
            TypVal::Blob(blob) => blob
                .as_ref()
                .map_or(VarLock::Unlocked, |b| b.read().bv_lock),
            TypVal::List(list) => list
                .as_ref()
                .map_or(VarLock::Unlocked, |l| l.read().lv_lock),
            TypVal::Dict(dict) => dict
                .as_ref()
                .map_or(VarLock::Unlocked, |d| d.read().dv_lock),
            _ => VarLock::Unlocked,
        }
    }
}

/// Whether the slot `slot_lock`/`tv` names may not be changed, raising the
/// matching error if so: the slot's own lock first, then the container's.
pub fn tv_check_lock(slot_lock: VarLock, tv: &TypVal, name: LockName<'_>) -> bool {
    let lock = tv.container_lock();
    value_check_lock(slot_lock, name) || (lock.is_locked() && value_check_lock(lock, name))
}

/// Whether `lock` forbids a change, raising the matching error if so.
pub fn value_check_lock(lock: VarLock, name: LockName<'_>) -> bool {
    // Upstream asserts the message was set; with `VarLock` an enum the
    // match is exhaustive over three named states and the assertion is
    // the compiler's.
    let unnamed = matches!(name, LockName::None);
    let error_message = match (lock, unnamed) {
        (VarLock::Unlocked, _) => return false,
        (VarLock::Locked, true) => E_VALUE_IS_LOCKED,
        (VarLock::Locked, false) => E_VALUE_IS_LOCKED_STR,
        (VarLock::Fixed, true) => E_CANNOT_CHANGE_VALUE,
        (VarLock::Fixed, false) => E_CANNOT_CHANGE_VALUE_OF_STR,
    };
    let error_message = gettext(error_message);
    let name = match name {
        LockName::None => {
            host().emsg(error_message);
            return true;
        }
        LockName::Translate(literal) => gettext(literal).to_bytes(),
        LockName::Bytes(bytes) => bytes,
    };
    host().emsg_text(tr_plural!(
        error_message,
        crate::narrow::len_as_int(name.len()),
        msg_bytes(name)
    ));
    true
}

/// [`value_check_lock`] naming the value with `name`, measured.
pub(crate) fn value_check_lock_named(lock: VarLock, name: &[u8]) -> bool {
    value_check_lock(lock, LockName::Bytes(name))
}

/// [`tv_check_lock`] naming the value with `name`, measured.
pub(crate) fn tv_check_lock_named(slot_lock: VarLock, tv: &TypVal, name: &[u8]) -> bool {
    tv_check_lock(slot_lock, tv, LockName::Bytes(name))
}

/// Whether `tv1` and `tv2` are equal, `ic` ignoring case in strings.
///
/// Containers are compared structurally.  Two values of different types are
/// never equal, except that a funcref and a partial may be.
pub fn tv_equal(tv1: &TypVal, tv2: &TypVal, ic: bool) -> bool {
    // TODO(ZyX-I): Make this not recursive
    static RECURSIVE_CNT: GlobalCell<::core::ffi::c_int> = GlobalCell::new(0);

    if !((*tv1).is_func() && (*tv2).is_func()) && (*tv1).v_type() != (*tv2).v_type() {
        return false;
    }

    // Catch lists and dicts that have an endless loop by limiting
    // recursiveness to a limit.  We guess they are equal then.
    // A fixed limit has the problem of still taking an awful long time.
    // Reduce the limit every time running into it. That should work fine for
    // deeply linked structures that are not recursively linked and catch
    // recursiveness quickly.
    if RECURSIVE_CNT.get() == 0 {
        TV_EQUAL_RECURSE_LIMIT.set(1000);
    }
    if RECURSIVE_CNT.get() >= TV_EQUAL_RECURSE_LIMIT.get() {
        TV_EQUAL_RECURSE_LIMIT.set(TV_EQUAL_RECURSE_LIMIT.get() - 1);
        return true;
    }

    // The three container arms bracket their call with the depth counter.
    // Written out rather than folded into a helper taking a closure: this
    // runs once per item of a list or dict comparison, and a `dyn FnMut`
    // there would be an indirect call on a measured phase. [`Depth`] costs
    // nothing extra -- it is the same two `set`s, moved onto the scope.
    // SAFETY: the caller's promise: two live typvals.
    let (a, b) = (tv1, tv2);
    match a.v_type() {
        VAR_LIST => {
            let _recursing = Depth::of(&RECURSIVE_CNT);
            list_equal(tv1.list_ref().as_deref(), tv2.list_ref().as_deref(), ic)
        }
        VAR_DICT => {
            let _recursing = Depth::of(&RECURSIVE_CNT);
            dict_equal(tv1.dict_ref().as_deref(), tv2.dict_ref().as_deref(), ic)
        }
        VAR_PARTIAL | VAR_FUNC => {
            if matches!(a, TypVal::Partial(pt) if pt.is_none())
                || matches!(b, TypVal::Partial(pt) if pt.is_none())
            {
                return false;
            }
            let _recursing = Depth::of(&RECURSIVE_CNT);
            func_equal(tv1, tv2, ic)
        }
        VAR_BLOB => *tv1.blob_bytes() == *tv2.blob_bytes(),
        VAR_NUMBER => a.as_number() == b.as_number(),
        VAR_FLOAT => a.as_float() == b.as_float(),
        VAR_STRING => {
            let (s1, s2) = (tv1.string_bytes(), tv2.string_bytes());
            if ic {
                strnicmp_in(s1, s2) == 0
            } else {
                s1 == s2
            }
        }
        VAR_BOOL => a.as_bool() == b.as_bool(),
        VAR_SPECIAL => a.as_special() == b.as_special(),
        // VAR_UNKNOWN can be the result of an invalid expression, let's say
        // it does not equal anything, not even self.
        VAR_UNKNOWN => false,
        _ => ::std::process::abort(),
    }
}

/// Are two Funcrefs — or two partials, or one of each — the same callable?
///
/// Equal names, equal bound dictionaries and equal bound arguments. A name
/// that is present but empty counts as absent, which is how a partial with
/// no function compares against a null Funcref.
pub(crate) fn func_equal(tv1: &TypVal, tv2: &TypVal, ic: bool) -> bool {
    if tv1.callable_name() != tv2.callable_name() {
        return false;
    }
    // A plain Funcref carries neither a bound dictionary nor arguments.
    let ((d1, args1), (d2, args2)) = (tv1.partial_binding(), tv2.partial_binding());
    let same_dict = match (d1, d2) {
        (None, None) => true,
        (Some(d1), Some(d2)) => dict_equal(Some(&d1), Some(&d2), ic),
        _ => false,
    };
    same_dict
        && args1.len() == args2.len()
        && args1.iter().zip(args2).all(|(a1, a2)| tv_equal(a1, a2, ic))
}

/// What a deep copy says when the value nests deeper than [`DICT_MAXNEST`].
const E_VARIABLE_NESTED_TOO_DEEP_FOR_MAKING_COPY: &CStr =
    c"E698: Variable nested too deep for making a copy";

/// Copy a value, optionally deeply.
///
/// `walk` is what makes a *deep* copy of a self-referential structure
/// terminate: a container already copied under it answers with the copy it
/// made rather than making another. `to` is overwritten without
/// being released.
pub(crate) fn var_item_copy(
    from: &TypVal,
    to: &mut TypVal,
    deep: bool,
    walk: Option<&CopyWalk>,
) -> Result<(), Failed> {
    static RECURSE: GlobalCell<c_int> = GlobalCell::new(0);

    if RECURSE.get() >= DICT_MAXNEST {
        host().emsg(gettext(E_VARIABLE_NESTED_TOO_DEEP_FOR_MAKING_COPY));
        return Err(Failed);
    }
    // The un-bump is the guard's, so that an early exit cannot skip it.
    let _depth = Depth::of(&RECURSE);

    let src = from;
    let mut ret = Ok(());
    match src.v_type() {
        VAR_LIST => {
            let orig = src.list_shared();
            let copied = orig.and_then(|orig| {
                // The copy it was given under this id, which gains this
                // reference, or a fresh one.
                walk.and_then(|walk| orig.copy_under(walk))
                    .or_else(|| list_copy(orig, deep, walk))
            });
            let failed = orig.is_some() && copied.is_none();
            to.write_list(copied);
            if failed {
                ret = Err(Failed);
            }
        }
        VAR_DICT => {
            let orig = src.dict_shared();
            let copied = orig.and_then(|orig| {
                // The copy it was given under this id, which gains this
                // reference, or a fresh one.
                walk.and_then(|walk| orig.copy_under(walk))
                    .or_else(|| dict_copy(orig, deep, walk))
            });
            let failed = orig.is_some() && copied.is_none();
            to.write_dict(copied);
            if failed {
                ret = Err(Failed);
            }
        }
        VAR_BLOB => blob_copy(src.blob_ref().as_deref(), to),
        VAR_UNKNOWN => {
            value_emsg!(
                "E685: Internal error: {}",
                msg_cstr(c"var_item_copy(UNKNOWN)")
            );
            ret = Err(Failed);
        }
        // String, Number, Float, Funcref, partial, Boolean and Special copy
        // by value or by reference count.
        VAR_STRING | VAR_NUMBER | VAR_FLOAT | VAR_FUNC | VAR_PARTIAL | VAR_BOOL | VAR_SPECIAL => {
            tv_copy(from, to);
        }
        _ => {}
    }

    ret
}

#[cfg(test)]
mod tests {
    //! The deep free behind [`tv_clear`] and `Drop`: what it releases, what
    //! it leaves to another holder or the collector, and that it never
    //! recurses.

    use super::*;
    use crate::eval::list::string_tv;
    use crate::global_cell::editor_state_lock;
    use crate::memory::ThinCString;
    use crate::types::Partial;

    fn list(items: Vec<TypVal>) -> ListRef {
        let l = tv_list_alloc(-1);
        for tv in items {
            l.edit().push(tv);
        }
        l
    }

    /// Each kind is left as the empty value of its own kind.
    #[test]
    fn a_cleared_value_keeps_its_kind() {
        let _serial = editor_state_lock();
        let blob = tv_blob_alloc();
        blob.edit().extend(&[1]);
        let mut values = [
            TypVal::Number(3),
            TypVal::Float(2.5),
            string_tv(b"text"),
            TypVal::list(Some(list(vec![TypVal::Number(1)]))),
            TypVal::dict(Some(tv_dict_alloc())),
            TypVal::blob(Some(blob)),
            TypVal::Bool(BOOL_VAR_TRUE),
            TypVal::Special(SPECIAL_VAR_NULL),
            TypVal::func(None),
        ];
        for tv in &mut values {
            let kind = tv.v_type();
            tv_clear(tv);
            assert_eq!(tv.v_type(), kind);
            assert!(tv.is_empty(), "{kind:?} is left empty");
        }
    }

    /// A container with another holder loses one reference and nothing
    /// else; one without is freed with what it alone holds.
    #[test]
    fn a_shared_container_loses_one_reference_and_keeps_its_items() {
        let _serial = editor_state_lock();
        let inner = list(vec![string_tv(b"kept")]);
        let d = tv_dict_alloc();
        d.edit()
            .add_list(b"inner", Some(inner.clone()))
            .expect("fresh key");
        let outer = list(vec![
            TypVal::dict(Some(d)),
            TypVal::list(Some(inner.clone())),
        ]);
        assert_eq!(inner.refcount(), 3);

        let mut held = TypVal::list(Some(outer.clone()));
        tv_clear(&mut held);
        // `outer` is still ours, so nothing below it went.
        assert_eq!(outer.refcount(), 1);
        assert_eq!(inner.refcount(), 3);

        // Now the last reference: the dictionary goes, and both references
        // it and the list held on `inner` with it.
        let mut last = TypVal::list(Some(outer));
        tv_clear(&mut last);
        assert_eq!(inner.refcount(), 1);
        assert_eq!(inner.read().items()[0].li_tv.string_bytes(), b"kept");
    }

    /// Ten thousand levels deep, which a recursive free would not survive.
    /// Under Miri two hundred: the same iterative free, which is what Miri
    /// is there to check -- ten thousand took it fourteen minutes, and a
    /// thousand was a fifth of `just miri-perimeter`.
    #[test]
    fn a_deep_nest_is_freed_without_recursing() {
        const DEPTH: usize = if cfg!(miri) { 200 } else { 10_000 };
        let _serial = editor_state_lock();
        let bottom = list(vec![TypVal::Number(0)]);
        let mut tv = TypVal::list(Some(bottom.clone()));
        for depth in 0..DEPTH {
            tv = if depth % 2 == 0 {
                TypVal::list(Some(list(vec![tv])))
            } else {
                let d = tv_dict_alloc();
                d.edit().add_value(b"k", tv).expect("fresh key");
                TypVal::dict(Some(d))
            };
        }
        assert_eq!(bottom.refcount(), 2);
        drop(tv);
        assert_eq!(bottom.refcount(), 1);
    }

    /// A list that holds itself is a cycle: clearing the variable gives up
    /// the variable's reference and leaves the rest for the collector.
    #[test]
    fn a_self_referencing_list_is_left_for_the_collector() {
        let _serial = editor_state_lock();
        let l = list(vec![TypVal::Number(1)]);
        let again = l.clone();
        l.edit().push(TypVal::list(Some(again)));
        let mut held = TypVal::list(Some(l.clone()));
        assert_eq!(l.refcount(), 3);
        tv_clear(&mut held);
        assert_eq!(l.refcount(), 2);
        assert_eq!(l.read().items().len(), 2);
        // Break the cycle, which is what the collector would do.
        l.remove_range(1, 1);
        assert_eq!(l.refcount(), 1);
    }

    /// A partial's arguments and self dictionary are released with its last
    /// reference -- and a dictionary that holds the partial is a cycle.
    #[test]
    fn a_partial_releases_its_arguments_and_dictionary() {
        let _serial = editor_state_lock();
        let arg = list(vec![]);
        let d = tv_dict_alloc();
        d.edit().add_number(b"n", 1).expect("fresh key");
        let pt = PartialRef::new(Partial {
            pt_name: Some(ThinCString::from_bytes(b"tr")),
            pt_argv: vec![TypVal::list(Some(arg.clone())), string_tv(b"s")],
            pt_dict: Some(d.clone()),
            ..Partial::empty()
        });
        let mut held = TypVal::partial(Some(pt));
        assert_eq!((arg.refcount(), d.refcount()), (2, 2));
        tv_clear(&mut held);
        assert_eq!((arg.refcount(), d.refcount()), (1, 1));

        let pt = PartialRef::new(Partial {
            pt_name: Some(ThinCString::from_bytes(b"tr")),
            pt_dict: Some(d.clone()),
            ..Partial::empty()
        });
        d.edit()
            .add_value(b"p", TypVal::partial(Some(pt.clone())))
            .expect("fresh key");
        let mut held = TypVal::partial(Some(pt));
        tv_clear(&mut held);
        assert_eq!(d.refcount(), 2);
        drop(d.edit().remove_key(b"p"));
        assert_eq!(d.refcount(), 1);
    }
}
