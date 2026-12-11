//! The Rust twin of `test/unit/eval/testutil.lua`: a value model that
//! `TypVal` is built from and read back into.
//!
//! The Lua harness spelled a value as a Lua table and converted with
//! `lua2typvalt`/`typvalt2lua`, which is what let a case say
//! `eq({ 'tes', null_string }, typvalt2lua(l_tv))` — one assertion over a
//! whole structure instead of a walk. [`Tv`] is that table, with the two
//! places Lua was ambiguous made explicit:
//!
//! - a Lua number was a `VAR_FLOAT` and `int(n)` was a `VAR_NUMBER`; here
//!   they are [`Tv::Float`] and [`Tv::Int`];
//! - a Lua `nil` inside a table ended the array, so the spec spelled the
//!   three NULL containers with sentinel tables; here they are
//!   [`Tv::NullStr`], [`Tv::NullList`] and [`Tv::NullDict`].
//!
//! Cycles are the one thing a Rust value cannot hold directly. `lst2tbl`
//! made a self-referencing list a self-referencing *Lua table*, which
//! `eq` compared without looping; [`Tv::Cycle`] names the container `n`
//! levels up the path instead, so `[[...]]` reads back as
//! `List([Cycle(0)])`. The Lua harness deduplicated *every* repeated
//! container, not only ancestors; this deduplicates only ancestors, which
//! is the same answer for every structure in the specs and a shorter one
//! to write down.

use std::ffi::{c_char, c_int, c_void};
use std::mem::ManuallyDrop;
use std::ptr;

use neovim::eval::typval::DictItem;
use neovim::eval::typval::{
    BlobRef, Counted, DictBox, DictRef, ListBox, ListRef, PartialRef, list_find, list_len,
    tv_blob_alloc, tv_clear, tv_copy, tv_dict_alloc, tv_list_alloc,
};
use neovim::memory::ThinCString;
use neovim::types::{
    BOOL_VAR_FALSE, BOOL_VAR_TRUE, Blob, Callback, Dict, List, ListItem, Object, Partial,
    SPECIAL_VAR_NULL, TypVal, VarNumber,
};

use super::cstr;

// The cases are written against value pointers (`*mut List`); a handle
// points at the object around the value (`ListBox`), which also holds the
// reference count. These convert, NULL kept.

/// The value of the list object at `l`.
pub(crate) fn lval(l: *mut ListBox) -> *mut List {
    if l.is_null() {
        ptr::null_mut()
    } else {
        Counted::value_ptr(l)
    }
}

/// The list object around the value at `l`.
pub(crate) fn lbox(l: *mut List) -> *mut ListBox {
    if l.is_null() {
        ptr::null_mut()
    } else {
        Counted::from_value_ptr(l)
    }
}

/// The value of the dictionary object at `d`.
pub(crate) fn dval(d: *mut DictBox) -> *mut Dict {
    if d.is_null() {
        ptr::null_mut()
    } else {
        Counted::value_ptr(d)
    }
}

/// The dictionary object around the value at `d`.
pub(crate) fn dbox(d: *mut Dict) -> *mut DictBox {
    if d.is_null() {
        ptr::null_mut()
    } else {
        Counted::from_value_ptr(d)
    }
}

/// A handle's value, as the pointer the cases are written against.
pub(crate) trait ValuePtr {
    type Value;
    fn value(&self) -> *mut Self::Value;
}

impl ValuePtr for ListRef {
    type Value = List;
    fn value(&self) -> *mut List {
        Counted::value_ptr(self.as_ptr())
    }
}

impl ValuePtr for DictRef {
    type Value = Dict;
    fn value(&self) -> *mut Dict {
        Counted::value_ptr(self.as_ptr())
    }
}

impl ValuePtr for BlobRef {
    type Value = Blob;
    fn value(&self) -> *mut Blob {
        Counted::value_ptr(self.as_ptr())
    }
}

impl ValuePtr for PartialRef {
    type Value = Partial;
    fn value(&self) -> *mut Partial {
        Counted::value_ptr(self.as_ptr())
    }
}

/// How many references the list at `l` has.
///
/// # Safety
/// `l` points at a live list.
pub(crate) unsafe fn lrefs(l: *const List) -> c_int {
    // SAFETY: the caller's promise; the view owns no reference.
    ManuallyDrop::new(unsafe { ListRef::owning(lbox(l.cast_mut())) }.expect("a list")).refcount()
}

/// How many references the container `tv` holds has.
pub(crate) fn refs_of(tv: &TypVal) -> c_int {
    match tv {
        TypVal::List(l) => l.as_ref().expect("a list").refcount(),
        TypVal::Dict(d) => d.as_ref().expect("a dict").refcount(),
        TypVal::Blob(b) => b.as_ref().expect("a blob").refcount(),
        TypVal::Partial(p) => p.as_ref().expect("a partial").refcount(),
        other => panic!("not a container: v_type {}", other.v_type()),
    }
}

/// How many references the dictionary at `d` has.
///
/// # Safety
/// `d` points at a live dictionary.
pub(crate) unsafe fn drefs(d: *const Dict) -> c_int {
    // SAFETY: the caller's promise; the view owns no reference.
    ManuallyDrop::new(unsafe { DictRef::owning(dbox(d.cast_mut())) }.expect("a dict")).refcount()
}

/// A Vimscript value, as the spec's Lua tables spelled one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Tv {
    /// `VAR_UNKNOWN` — the type a fresh `TypVal` starts in.
    Unknown,
    /// `VAR_SPECIAL`, `v:null`; the spec's `nil_value`.
    Nil,
    /// `VAR_BOOL`.
    Bool(bool),
    /// `VAR_NUMBER`; the spec's `int(n)`.
    Int(i64),
    /// `VAR_FLOAT`; a bare Lua number in the spec.
    Float(f64),
    /// `VAR_STRING` with a value.
    Str(Vec<u8>),
    /// `VAR_STRING` whose `v_string` is NULL; the spec's `null_string`.
    NullStr,
    /// `VAR_LIST` with a value. The empty list is `List(vec![])`, the
    /// spec's `empty_list`.
    List(Vec<Tv>),
    /// `VAR_LIST` whose `v_list` is NULL; the spec's `null_list`.
    NullList,
    /// `VAR_DICT`, read back sorted by key so a case does not depend on
    /// the hashtab's order. Built in the order given.
    Dict(Vec<(Vec<u8>, Tv)>),
    /// `VAR_DICT` whose `v_dict` is NULL; the spec's `null_dict`.
    NullDict,
    /// `VAR_BLOB` with a value. The empty blob is `Blob(vec![])`.
    Blob(Vec<u8>),
    /// `VAR_BLOB` whose `v_blob` is NULL; `v:_null_blob`.
    NullBlob,
    /// `VAR_FUNC`: a function name and nothing else.
    Func(Vec<u8>),
    /// `VAR_PARTIAL`: a name with bound arguments and/or a dict.
    Partial(Box<Pt>),
    /// The container this many levels up the path from the root — how a
    /// cycle is spelled. `Cycle(0)` is the outermost container.
    Cycle(usize),
    /// Build by `tv_copy`ing an existing value in, the Lua harness's
    /// `type(l) == 'cdata'` arm. Never produced by a read.
    Copied(*const TypVal),
}

/// A `Partial`, as `partial2lua` spelled one.
#[derive(Clone, Debug, PartialEq, Default)]
pub(crate) struct Pt {
    /// `pt_name`.
    pub value: Vec<u8>,
    /// `pt_auto`.
    pub auto: bool,
    /// The bound arguments, `pt_argv[0..pt_argc]`.
    pub args: Vec<Tv>,
    /// `pt_dict`, when it has one.
    pub dict: Option<Tv>,
}

impl Tv {
    /// `Tv::Str` from anything string-shaped.
    pub(crate) fn s(bytes: impl AsRef<[u8]>) -> Tv {
        Tv::Str(bytes.as_ref().to_vec())
    }

    /// `Tv::Dict` from `&str` keys.
    pub(crate) fn dict<const N: usize>(entries: [(&str, Tv); N]) -> Tv {
        Tv::Dict(
            entries
                .into_iter()
                .map(|(k, v)| (k.as_bytes().to_vec(), v))
                .collect(),
        )
    }

    /// The `TypVal` this value describes, owned by the caller.
    ///
    /// The Lua harness attached a `tv_clear` finaliser here; a Rust case
    /// clears explicitly, or hands the value to something that takes it.
    ///
    /// # Safety
    /// The editor must be up (the caller holds the editor lock): building a
    /// list or a dict calls into the allocator and the hashtab.
    pub(crate) unsafe fn build(&self) -> TypVal {
        let mut path = Vec::new();
        unsafe { self.build_at(&mut path) }
    }

    /// # Safety
    /// As [`Tv::build`]. `path` holds the containers currently being built,
    /// outermost first, for [`Tv::Cycle`] to name.
    unsafe fn build_at(&self, path: &mut Vec<Container>) -> TypVal {
        match self {
            Tv::Unknown => TypVal::Unknown,
            Tv::Nil => TypVal::Special(SPECIAL_VAR_NULL),
            Tv::Bool(b) => TypVal::Bool(if *b { BOOL_VAR_TRUE } else { BOOL_VAR_FALSE }),
            Tv::Int(n) => TypVal::Number(*n),
            Tv::Float(f) => TypVal::Float(*f),
            Tv::Str(s) => TypVal::String(ManuallyDrop::new(Some(ThinCString::from_bytes(s)))),
            Tv::NullStr => TypVal::String(ManuallyDrop::new(None)),
            Tv::NullList => list_tv(None),
            Tv::NullDict => dict_tv(None),
            Tv::NullBlob => blob_tv(None),
            Tv::Blob(bytes) => {
                let held = tv_blob_alloc();
                let b = held.value();
                for byte in bytes {
                    unsafe { (*b).push(*byte) };
                }
                blob_tv(Some(held))
            }
            Tv::List(items) => {
                let list = tv_list_alloc(isize::try_from(items.len()).unwrap());
                let l = list.value();
                path.push(Container::List(l));
                for item in items {
                    let item_tv = unsafe { item.build_at(path) };
                    unsafe { (*l).push(item_tv) };
                }
                path.pop();
                list_tv(Some(list))
            }
            Tv::Dict(entries) => {
                let dict = tv_dict_alloc();
                let d = dict.value();
                path.push(Container::Dict(d));
                for (key, value) in entries {
                    let mut di = DictItem::boxed(cstr(key.clone()).to_bytes());
                    let mut value_tv = unsafe { value.build_at(path) };
                    tv_copy(&value_tv, &mut di.di_tv);
                    tv_clear(&mut value_tv);
                    let _ = unsafe { (*d).add_item(di) };
                }
                path.pop();
                dict_tv(Some(dict))
            }
            Tv::Func(name) => TypVal::Func(ManuallyDrop::new(Some(ThinCString::from_bytes(name)))),
            // SAFETY: the partial just built, at a count of one.
            Tv::Partial(pt) => partial_tv(Some(unsafe { pt.build_at(path) })),
            Tv::Cycle(up) => {
                // The container is already live and gains a reference.
                match path[*up] {
                    // SAFETY: the container is already live, and this is
                    // a second reference to it.
                    Container::List(l) => list_tv(unsafe { ListRef::retained(lbox(l)) }),
                    Container::Dict(d) => dict_tv(unsafe { DictRef::retained(dbox(d)) }),
                }
            }
            Tv::Copied(from) => {
                let mut to = TypVal::Unknown;
                unsafe { tv_copy(&**from, &mut to) };
                to
            }
        }
    }
}

impl Pt {
    /// # Safety
    /// As [`Tv::build`].
    unsafe fn build_at(&self, path: &mut Vec<Container>) -> PartialRef {
        let pt_argv = self
            .args
            .iter()
            .map(|arg| unsafe { arg.build_at(path) })
            .collect();
        // The partial takes the dictionary over from the value that built it.
        let pt_dict = self
            .dict
            .as_ref()
            .map(|dict| match &mut unsafe { dict.build_at(path) } {
                TypVal::Dict(d) => d.take().expect("a partial's dict is a live dict"),
                other => panic!("a partial's dict is a dict, not {}", other.v_type()),
            });
        PartialRef::new(Partial {
            pt_copy_id: ::core::cell::Cell::new(0),
            pt_name: Some(ThinCString::from_bytes(&self.value)),
            pt_func: None,
            pt_auto: self.auto,
            pt_argv,
            pt_dict,
        })
    }
}

/// The payload readers the crate keeps to itself.
///
/// The enum's variants are the seam a spec gets; the crate's `as_*`/
/// `*_or_null` family is `pub(crate)`. These are what the specs' old
/// `tv.list()` became, and they **panic** on the wrong kind rather than
/// answering NULL: a spec that reads the wrong arm has a bug, where the
/// crate's readers answer the empty value on purpose.
pub(crate) trait Payload {
    /// The list this value holds.
    fn list(&self) -> *mut List;
    /// The dictionary this value holds.
    fn dict(&self) -> *mut Dict;
    /// The blob this value holds.
    fn blob(&self) -> *mut Blob;
    /// The partial this value holds.
    fn partial(&self) -> *mut Partial;
    /// The string this value holds, under either kind that holds one.
    fn string(&self) -> *mut c_char;
    /// The number this value holds.
    fn number(&self) -> VarNumber;
}

impl Payload for TypVal {
    fn list(&self) -> *mut List {
        match self {
            TypVal::List(l) => l.as_ref().map_or(ptr::null_mut(), ListRef::value),
            other => panic!("not a list: v_type {}", other.v_type()),
        }
    }

    fn dict(&self) -> *mut Dict {
        match self {
            TypVal::Dict(d) => d.as_ref().map_or(ptr::null_mut(), DictRef::value),
            other => panic!("not a dictionary: v_type {}", other.v_type()),
        }
    }

    fn blob(&self) -> *mut Blob {
        match self {
            TypVal::Blob(b) => b.as_ref().map_or(ptr::null_mut(), BlobRef::value),
            other => panic!("not a blob: v_type {}", other.v_type()),
        }
    }

    fn partial(&self) -> *mut Partial {
        match self {
            TypVal::Partial(pt) => pt.as_ref().map_or(ptr::null_mut(), PartialRef::value),
            other => panic!("not a partial: v_type {}", other.v_type()),
        }
    }

    fn string(&self) -> *mut c_char {
        match self {
            TypVal::String(s) | TypVal::Func(s) => s
                .as_ref()
                .map_or(ptr::null_mut(), |s| s.as_ptr().cast_mut()),
            other => panic!("not a string: v_type {}", other.v_type()),
        }
    }

    fn number(&self) -> VarNumber {
        match self {
            TypVal::Number(n) => *n,
            other => panic!("not a number: v_type {}", other.v_type()),
        }
    }
}

/// A container on the path from the root, for [`Tv::Cycle`].
#[derive(Clone, Copy)]
enum Container {
    List(*mut List),
    Dict(*mut Dict),
}

impl Container {
    fn addr(self) -> *const c_void {
        match self {
            Container::List(l) => l.cast(),
            Container::Dict(d) => d.cast(),
        }
    }
}

/// A bit copy of a typval: the payload is *shared*, so the copy and the
/// original name one object and only one of them may release it.
///
/// The crate's own `TypVal::bit_copy` is `pub(crate)`; this is the harness's
/// copy of it, for the specs that deliberately put one value in two places
/// and hand out the reference counts themselves.
///
/// # Safety
/// The caller owns the refcount reasoning; see above.
pub(crate) unsafe fn bit_copy(tv: &TypVal) -> TypVal {
    // SAFETY: the caller's promise above -- the duplicate is not released.
    unsafe { ptr::read(tv) }
}

/// `typvalt2lua`: read a value back out.
///
/// # Safety
/// `tv` points at a live `TypVal` whose contents are live.
pub(crate) unsafe fn read(tv: *const TypVal) -> Tv {
    let mut path = Vec::new();
    unsafe { read_at(tv, &mut path) }
}

/// `lst2tbl`: read a list back out, NULL included.
///
/// # Safety
/// `l` is NULL or points at a live list.
pub(crate) unsafe fn read_list(l: *const List) -> Tv {
    let mut path = Vec::new();
    unsafe { read_list_at(l, &mut path) }
}

/// `dct2tbl`: read a dict back out, NULL included.
///
/// # Safety
/// `d` is NULL or points at a live dict.
pub(crate) unsafe fn read_dict(d: *const Dict) -> Tv {
    let mut path = Vec::new();
    unsafe { read_dict_at(d, &mut path) }
}

/// # Safety
/// As [`read`].
unsafe fn read_at(tv: *const TypVal, path: &mut Vec<Container>) -> Tv {
    match unsafe { &*tv } {
        TypVal::Unknown => Tv::Unknown,
        TypVal::Special(special) => {
            assert_eq!(*special, SPECIAL_VAR_NULL);
            Tv::Nil
        }
        TypVal::Bool(b) => Tv::Bool(match *b {
            b if b == BOOL_VAR_TRUE => true,
            b if b == BOOL_VAR_FALSE => false,
            other => panic!("not a boolean: {other}"),
        }),
        TypVal::Number(n) => Tv::Int(*n),
        TypVal::Float(f) => Tv::Float(*f),
        TypVal::String(s) => match &**s {
            None => Tv::NullStr,
            Some(s) => Tv::Str(s.as_bytes().to_vec()),
        },
        TypVal::Func(s) => match &**s {
            None => Tv::NullStr,
            Some(s) => Tv::Func(s.as_bytes().to_vec()),
        },
        TypVal::Blob(b) if b.is_none() => Tv::NullBlob,
        TypVal::Blob(b) => Tv::Blob(unsafe { blob_bytes(b.as_ref().expect("a blob").value()) }),
        TypVal::List(l) => {
            let at: *const List = l.as_ref().map_or(ptr::null(), |l| l.value().cast_const());
            unsafe { read_list_at(at, path) }
        }
        TypVal::Dict(d) => {
            let at: *const Dict = d.as_ref().map_or(ptr::null(), |d| d.value().cast_const());
            unsafe { read_dict_at(at, path) }
        }
        TypVal::Partial(pt) => {
            let at: *const Partial = pt.as_ref().map_or(ptr::null(), |p| p.value().cast_const());
            Tv::Partial(Box::new(unsafe { read_partial(at, path) }))
        }
    }
}

/// A blob's bytes.
///
/// # Safety
/// `b` points at a live blob.
unsafe fn blob_bytes(b: *const Blob) -> Vec<u8> {
    // SAFETY: the caller's promise: a live blob.
    unsafe { &*b }.bytes().to_vec()
}

/// # Safety
/// As [`read_list`].
unsafe fn read_list_at(l: *const List, path: &mut Vec<Container>) -> Tv {
    if l.is_null() {
        return Tv::NullList;
    }
    if let Some(up) = seen(path, l.cast()) {
        return Tv::Cycle(up);
    }
    path.push(Container::List(l.cast_mut()));
    let mut items = Vec::new();
    for at in 0..list_len(unsafe { l.as_ref() }) {
        let li = item_ptr(list_find(unsafe { l.cast_mut().as_mut() }, at));
        items.push(unsafe { read_at(&raw const (*li).li_tv, path) });
    }
    path.pop();
    Tv::List(items)
}

/// # Safety
/// As [`read_dict`].
unsafe fn read_dict_at(d: *const Dict, path: &mut Vec<Container>) -> Tv {
    if d.is_null() {
        return Tv::NullDict;
    }
    if let Some(up) = seen(path, d.cast()) {
        return Tv::Cycle(up);
    }
    path.push(Container::Dict(d.cast_mut()));
    let mut entries: Vec<(Vec<u8>, Tv)> = unsafe { dict_items(d) }
        .into_iter()
        .map(|(key, di)| (key, unsafe { read_at(&raw const (*di).di_tv, path) }))
        .collect();
    path.pop();
    entries.sort_by(|(a, _), (b, _)| a.cmp(b));
    Tv::Dict(entries)
}

/// `partial2lua`.
///
/// # Safety
/// `pt` is NULL or points at a live partial.
unsafe fn read_partial(pt: *const Partial, path: &mut Vec<Container>) -> Pt {
    if pt.is_null() {
        return Pt::default();
    }
    let pt = unsafe { &*pt };
    let args = pt
        .pt_argv
        .iter()
        .map(|arg| unsafe { read_at(arg, path) })
        .collect();
    Pt {
        value: pt
            .pt_name
            .as_ref()
            .map_or(Vec::new(), |name| name.as_bytes().to_vec()),
        auto: pt.pt_auto,
        args,
        dict: pt
            .pt_dict
            .as_ref()
            .map(|d| unsafe { read_dict_at(d.value(), path) }),
    }
}

fn seen(path: &[Container], at: *const c_void) -> Option<usize> {
    path.iter().position(|c| c.addr() == at)
}

/// The spec's `list(...)`: a fresh list with `lv_refcount` 1 holding these
/// values.
///
/// # Safety
/// The editor must be up.
pub(crate) unsafe fn new_list(items: &[Tv]) -> *mut List {
    // The list outlives the value that built it: the caller owns the
    // reference now, so the builder must not release it.
    let tv = ManuallyDrop::new(unsafe { Tv::List(items.to_vec()).build() });
    tv.list()
}

/// The spec's `dict{...}`: a fresh dict with `dv_refcount` 1.
///
/// # Safety
/// The editor must be up.
pub(crate) unsafe fn new_dict(entries: &[(&str, Tv)]) -> *mut Dict {
    let entries: Vec<(Vec<u8>, Tv)> = entries
        .iter()
        .map(|(k, v)| (k.as_bytes().to_vec(), v.clone()))
        .collect();
    // As `new_list`: the caller owns the reference.
    let tv = ManuallyDrop::new(unsafe { Tv::Dict(entries).build() });
    tv.dict()
}

/// The spec's `list_items`: every item of `l`, front to back.
///
/// The items are the list's own array, so these addresses are a *borrow*
/// and any edit to the list invalidates them -- unlike the spec's, which
/// were one allocation each.  A case that outlives an edit compares values
/// ([`read_list`]) rather than addresses.
///
/// # Safety
/// `l` is NULL or points at a live list.
pub(crate) unsafe fn list_items(l: *const List) -> Vec<*mut ListItem> {
    (0..list_len(unsafe { l.as_ref() }))
        .map(|at| item_ptr(list_find(unsafe { l.cast_mut().as_mut() }, at)))
        .collect()
}

/// A handle onto `l` holding a reference of its own, given back when the
/// handle drops -- what a list's releasing edits (`remove_range`,
/// `remove_at`) and the handle-taking functions are called through.
///
/// # Safety
/// `l` points at a live list.
pub(crate) unsafe fn handle(l: *mut List) -> ListRef {
    // SAFETY: the caller's promise: a live list.
    unsafe { ListRef::retained(lbox(l)) }.expect("a live list")
}

/// `l` as the handle the handle-taking functions want, *without* a
/// reference of its own: reference counts read the same through it, and
/// dropping it gives nothing back. `None` for NULL.
///
/// # Safety
/// `l` is NULL or points at a live list that outlives the view.
pub(crate) unsafe fn view(l: *mut List) -> Option<ManuallyDrop<ListRef>> {
    // SAFETY: the caller's promise; the `ManuallyDrop` keeps the handle
    // from giving back a reference it never took.
    unsafe { ListRef::owning(lbox(l)) }.map(ManuallyDrop::new)
}

/// The item a lookup (`list_find`, `list_first`, `list_last`) answered, as
/// the address the spec compared: NULL for `None`.
pub(crate) fn item_ptr(item: Option<&mut ListItem>) -> *mut ListItem {
    item.map_or(ptr::null_mut(), ptr::from_mut)
}

/// The spec's `dict_items`: every live item of `d`, in hashtab order —
/// which is the order the allocation log sees them in.
///
/// # Safety
/// `d` points at a live dict.
pub(crate) unsafe fn dict_items(d: *const Dict) -> Vec<(Vec<u8>, *mut DictItem)> {
    // Writable, as the case may write an item through the answer.
    let dict = unsafe { &mut *d.cast_mut() };
    dict.items_mut()
        .map(|di| (di.key().to_vec(), ptr::from_mut(di)))
        .collect()
}

/// The item `d` holds under `key`. Panics if there is none — a case that
/// wants the absence asserts it through `dict_find`.
///
/// # Safety
/// As [`dict_items`].
pub(crate) unsafe fn di_of(d: *const Dict, key: &str) -> *mut DictItem {
    unsafe { dict_items(d) }
        .into_iter()
        .find(|(k, _)| k == key.as_bytes())
        .unwrap_or_else(|| panic!("no key {key:?}"))
        .1
}

/// The spec's `first_di`: the item in the first occupied slot.
///
/// # Safety
/// As [`dict_items`].
pub(crate) unsafe fn first_di(d: *const Dict) -> *mut DictItem {
    let items = unsafe { dict_items(d) };
    items[0].1
}

/// A `Callback`, as `callback2tbl` spelled one.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Cb {
    /// `Callback::None`.
    None,
    /// `Callback::Funcref`, and the name it holds.
    Fref(Vec<u8>),
    /// `Callback::Partial`, and the partial it holds.
    Pt(Box<Pt>),
}

/// `callback2tbl`.
///
/// # Safety
/// `cb` points at a live callback.
pub(crate) unsafe fn read_callback(cb: *const Callback) -> Cb {
    let mut path = Vec::new();
    match unsafe { &*cb } {
        Callback::None => Cb::None,
        Callback::Funcref(name) => Cb::Fref(name.as_bytes().to_vec()),
        Callback::Partial(partial) => Cb::Pt(Box::new(unsafe {
            read_partial(partial.value(), &mut path)
        })),
        Callback::Lua(_) => panic!("a Lua callback is not implemented"),
        Callback::Expr(_) => panic!("an expression callback is not implemented"),
    }
}

/// `tbl2callback`: the callback a spec case hands to
/// `tv_dict_watcher_add`. The caller owns it and releases it with
/// `callback_free`.
///
/// # Safety
/// The editor must be up.
pub(crate) unsafe fn build_callback(cb: &Cb) -> Callback {
    match cb {
        Cb::None => Callback::None,
        // `xmemdupz`, as the spec's `ffi.gc(...)` string was.
        Cb::Fref(name) => Callback::Funcref(ManuallyDrop::new(ThinCString::from_bytes(name))),
        Cb::Pt(pt) => {
            let mut path = Vec::new();
            let held = unsafe { pt.build_at(&mut path) };
            Callback::Partial(ManuallyDrop::new(held))
        }
    }
}

/// One registered dict watcher, as `dict_watchers` spelled it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Watcher {
    /// `key_pattern`.
    pub pat: Vec<u8>,
    /// `callback`.
    pub cb: Cb,
    /// `busy`.
    pub busy: bool,
}

/// The spec's `dict_watchers`, in registration order.
///
/// # Safety
/// `d` points at a live dict.
pub(crate) unsafe fn dict_watchers(d: *const Dict) -> Vec<Watcher> {
    unsafe { &(*d).watchers }
        .iter()
        .map(|w| Watcher {
            pat: w.key_pattern.clone(),
            cb: unsafe { read_callback(&raw const w.callback) },
            busy: w.busy.get(),
        })
        .collect()
}

/// A list value over `handle`, which the value takes over.
///
/// The crate's own `TypVal::list`, which is `pub(crate)`. The variant holds
/// its handle in a `ManuallyDrop` so that nothing but `TypVal`'s own `Drop`
/// ever releases a payload (see the type's documentation); every place the
/// harness builds one goes through here rather than spelling the wrapper.
pub(crate) fn list_tv(handle: Option<ListRef>) -> TypVal {
    TypVal::List(ManuallyDrop::new(handle))
}

/// The dictionary half of [`list_tv`].
pub(crate) fn dict_tv(handle: Option<DictRef>) -> TypVal {
    TypVal::Dict(ManuallyDrop::new(handle))
}

/// The blob half of [`list_tv`].
pub(crate) fn blob_tv(handle: Option<BlobRef>) -> TypVal {
    TypVal::Blob(ManuallyDrop::new(handle))
}

/// The partial half of [`list_tv`].
pub(crate) fn partial_tv(handle: Option<PartialRef>) -> TypVal {
    TypVal::Partial(ManuallyDrop::new(handle))
}

/// The spec's `eval0`: evaluate an expression, answering the value or
/// `None` when evaluation failed.
///
/// # Safety
/// The editor must be up. The answer owns its contents; clear it.
pub(crate) unsafe fn eval0(expr: &str) -> Option<TypVal> {
    let mut tv = TypVal::Unknown;
    let (ok, _) = neovim::eval::eval0(expr.as_bytes(), &mut tv, true);
    ok.is_ok().then_some(tv)
}

/// An API `Object`, as `test/unit/api/testutil.lua`'s `obj2lua` spelled one.
///
/// The API's value type is [`Tv`]'s twin one layer out: it has no NULL
/// container (a NULL list converts to an *empty* array) and no funcref at
/// all (a partial converts to nil), which is most of what the conversion
/// cases are about.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Obj {
    /// `OBJECT_TYPE_NIL`.
    Nil,
    /// `OBJECT_TYPE_BOOLEAN`.
    Bool(bool),
    /// `OBJECT_TYPE_INTEGER`.
    Int(i64),
    /// `OBJECT_TYPE_FLOAT`.
    Float(f64),
    /// `OBJECT_TYPE_STRING`, by its `size` — interior NULs included.
    Str(Vec<u8>),
    /// `OBJECT_TYPE_ARRAY`.
    Array(Vec<Obj>),
    /// `OBJECT_TYPE_DICT`, read back sorted by key.
    Dict(Vec<(Vec<u8>, Obj)>),
}

impl Obj {
    /// `Obj::Str` from anything string-shaped.
    pub(crate) fn s(bytes: impl AsRef<[u8]>) -> Obj {
        Obj::Str(bytes.as_ref().to_vec())
    }

    /// `Obj::Dict` from `&str` keys.
    pub(crate) fn dict<const N: usize>(entries: [(&str, Obj); N]) -> Obj {
        Obj::Dict(
            entries
                .into_iter()
                .map(|(k, v)| (k.as_bytes().to_vec(), v))
                .collect(),
        )
    }
}

/// `obj2lua`: read an `Object` back out.
///
/// # Safety
/// `o` points at a live `Object` whose contents are live.
pub(crate) unsafe fn read_object(o: *const Object) -> Obj {
    match unsafe { &*o } {
        Object::Nil => Obj::Nil,
        Object::Boolean(on) => Obj::Bool(*on),
        Object::Integer(n) => Obj::Int(*n),
        Object::Float(f) => Obj::Float(*f),
        Object::String(s) => Obj::Str(s.as_bytes().to_vec()),
        Object::Array(a) => Obj::Array(a.iter().map(|item| unsafe { read_object(item) }).collect()),
        Object::Dict(d) => {
            let mut entries: Vec<(Vec<u8>, Obj)> = d
                .iter()
                .map(|kv| {
                    (kv.key.bytes().to_vec(), unsafe {
                        read_object(&raw const kv.value)
                    })
                })
                .collect();
            entries.sort_by(|(a, _), (b, _)| a.cmp(b));
            Obj::Dict(entries)
        }
        other => panic!("reading Object kind {} is not implemented", other.kind()),
    }
}

/// A String value over a raw block, which it adopts; null is the null
/// string. A value over a block it does not own must stay in a
/// [`ManuallyDrop`] and never be released.
pub(crate) fn string_tv(raw: *mut c_char) -> TypVal {
    // SAFETY: the test's own promise, as above.
    TypVal::String(ManuallyDrop::new(unsafe { ThinCString::from_raw(raw) }))
}

/// [`string_tv`] for a funcref's name.
pub(crate) fn func_tv(raw: *mut c_char) -> TypVal {
    // SAFETY: as [`string_tv`].
    TypVal::Func(ManuallyDrop::new(unsafe { ThinCString::from_raw(raw) }))
}
