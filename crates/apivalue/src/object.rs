//! The API's values: [`Object`] and the containers it owns.

use core::mem::ManuallyDrop;
use core::ops::{Deref, DerefMut};

use crate::key::DictKey;
use crate::luaref;
use crate::string::ApiString;

/// A vector's elements as a boxed slice.
///
/// At exact capacity the allocation is kept, which is free. A small vector
/// with room to spare moves into an allocation of its size instead:
/// `into_boxed_slice` would shrink it in place, and glibc's in-place shrink
/// (split the chunk, free the tail into the unsorted bin, consolidate later)
/// measured several times the cost of a fresh small allocation and a copy.
/// A large one shrinks in place, where the copy would be the cost.
#[inline]
fn freeze<T>(items: Vec<T>) -> Box<[T]> {
    if items.len() == items.capacity() {
        items.into_boxed_slice()
    } else {
        freeze_spare(items)
    }
}

/// [`freeze`] of a vector with room to spare: out of line, since every
/// producer that knows its length never comes here.
#[cold]
#[inline(never)]
fn freeze_spare<T>(mut items: Vec<T>) -> Box<[T]> {
    const COPY_MAX: usize = 4096;
    if items.capacity() * size_of::<T>() > COPY_MAX {
        items.into_boxed_slice()
    } else {
        items.drain(..).collect()
    }
}

/// The API's array: an owned, fixed-length sequence of [`Object`]s.
///
/// A boxed slice, two words, rather than a `Vec`'s three: an array is built
/// once -- by a producer that knows its length, or by a `Vec<Object>` that
/// is then frozen -- and only read after that, so a capacity word would be
/// carried through every copy of every [`Object`] for nothing. It is what
/// keeps an `Object` at 24 bytes.
///
/// The open container is a plain `Vec<Object>`: the sink, the msgpack
/// unpacker and the Lua pop build in one and freeze it with `From`, which
/// costs nothing when the vector was sized exactly. Every reader goes
/// through [`Deref`] to the slice; a caller that has to
/// grow an array it was handed takes [`into_vec`](Self::into_vec) and
/// freezes the answer again.
#[derive(Clone, Default)]
pub struct Array(Box<[Object]>);

impl Array {
    /// No elements and nothing allocated: C's `Array::new()`.
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// The elements, which the array owns, as a vector to grow.
    #[inline]
    pub fn into_vec(self) -> Vec<Object> {
        self.0.into_vec()
    }
}

impl From<Vec<Object>> for Array {
    /// Freeze `items`; free when the vector is at its exact capacity.
    #[inline]
    fn from(items: Vec<Object>) -> Self {
        Self(freeze(items))
    }
}

impl<const N: usize> From<[Object; N]> for Array {
    fn from(items: [Object; N]) -> Self {
        Self(Box::new(items))
    }
}

impl FromIterator<Object> for Array {
    fn from_iter<I: IntoIterator<Item = Object>>(items: I) -> Self {
        Self(items.into_iter().collect())
    }
}

impl IntoIterator for Array {
    type Item = Object;
    type IntoIter = ::std::vec::IntoIter<Object>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_vec().into_iter()
    }
}

impl<'a> IntoIterator for &'a Array {
    type Item = &'a Object;
    type IntoIter = ::core::slice::Iter<'a, Object>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl Deref for Array {
    type Target = [Object];

    #[inline(always)]
    fn deref(&self) -> &[Object] {
        &self.0
    }
}

impl DerefMut for Array {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [Object] {
        &mut self.0
    }
}

impl ::core::fmt::Debug for Array {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        f.debug_list().entries(self.0.iter()).finish()
    }
}
pub type Boolean = bool;
pub type Float = f64;
/// The API's dictionary: an owned, ordered, fixed-length sequence of
/// key/value pairs.
///
/// Ordered, not hashed: the API's dictionaries are small and are built once
/// and read once, and the order a caller sent is the order the answer
/// carries. [`Array`]'s shape, over [`KeyValuePair`]; its open container is
/// [`DictBuilder`].
#[derive(Clone, Default)]
pub struct ApiDict(Box<[KeyValuePair]>);

impl ApiDict {
    /// No entries and nothing allocated: C's `Array::new()`.
    #[inline]
    pub fn new() -> Self {
        Self::default()
    }

    /// The value under `key`, by a linear scan -- these dictionaries are
    /// tens of entries at most.
    #[inline]
    pub fn get(&self, key: &[u8]) -> Option<&Object> {
        self.iter()
            .find(|pair| pair.key.bytes() == key)
            .map(|pair| &pair.value)
    }

    /// The entries, which the dictionary owns, as a builder to grow.
    #[inline]
    pub fn into_builder(self) -> DictBuilder {
        DictBuilder(self.0.into_vec())
    }

    /// The entries, which the dictionary owns.
    #[inline]
    pub fn into_vec(self) -> Vec<KeyValuePair> {
        self.0.into_vec()
    }
}

impl From<Vec<KeyValuePair>> for ApiDict {
    /// Freeze `items`; free when the vector is at its exact capacity.
    #[inline]
    fn from(items: Vec<KeyValuePair>) -> Self {
        Self(freeze(items))
    }
}

impl From<DictBuilder> for ApiDict {
    fn from(builder: DictBuilder) -> Self {
        Self::from(builder.0)
    }
}

impl FromIterator<KeyValuePair> for ApiDict {
    fn from_iter<I: IntoIterator<Item = KeyValuePair>>(items: I) -> Self {
        Self(items.into_iter().collect())
    }
}

impl IntoIterator for ApiDict {
    type Item = KeyValuePair;
    type IntoIter = ::std::vec::IntoIter<KeyValuePair>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_vec().into_iter()
    }
}

impl<'a> IntoIterator for &'a ApiDict {
    type Item = &'a KeyValuePair;
    type IntoIter = ::core::slice::Iter<'a, KeyValuePair>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl Deref for ApiDict {
    type Target = [KeyValuePair];

    #[inline(always)]
    fn deref(&self) -> &[KeyValuePair] {
        &self.0
    }
}

impl DerefMut for ApiDict {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [KeyValuePair] {
        &mut self.0
    }
}

impl ::core::fmt::Debug for ApiDict {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        f.debug_map()
            .entries(self.0.iter().map(|pair| (&pair.key, &pair.value)))
            .finish()
    }
}

/// An [`ApiDict`] being built: the entries so far, in a vector that grows.
///
/// [`ApiDict`] is frozen, so a producer fills one of these and converts it
/// with `From` (which [`Object::dict`] takes) -- free when it was sized
/// exactly. Reads see the vector through [`Deref`].
#[derive(Clone, Debug, Default)]
pub struct DictBuilder(Vec<KeyValuePair>);

impl DictBuilder {
    /// No entries and nothing allocated.
    #[inline]
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// An empty builder with room for `capacity` entries.
    ///
    /// Every producer knows its entry count up front, so this is the usual
    /// constructor: `insert` never reallocates and the freeze is free.
    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self(Vec::with_capacity(capacity))
    }

    /// Append `key: value`. Nothing checks for a duplicate key: the API's
    /// dictionaries are built from sources that cannot produce one.
    #[inline]
    pub fn insert(&mut self, key: impl Into<DictKey>, value: Object) {
        self.0.push(KeyValuePair {
            key: key.into(),
            value,
        });
    }

    /// The finished dictionary.
    #[inline]
    pub fn finish(self) -> ApiDict {
        ApiDict::from(self.0)
    }

    /// The entries so far as a dictionary of exactly their size, leaving
    /// the builder empty with its capacity, for a caller that fills one
    /// reservation many times. [`finish`](Self::finish) of a builder that
    /// is not full shrinks it in place, which is a `realloc`.
    #[inline]
    pub fn take_exact(&mut self) -> ApiDict {
        self.0.drain(..).collect()
    }
}

impl Deref for DictBuilder {
    type Target = Vec<KeyValuePair>;

    #[inline(always)]
    fn deref(&self) -> &Vec<KeyValuePair> {
        &self.0
    }
}

impl DerefMut for DictBuilder {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Vec<KeyValuePair> {
        &mut self.0
    }
}

pub type Integer = i64;
/// A reference to a Lua value in a state's registry: see [`luaref`].
pub type LuaRef = ::core::ffi::c_int;
pub type ObjectType = ::core::ffi::c_uint;
/// The numbers [`Object`]'s variants carry, which are visible outside the
/// editor in two places: the Lua binding recognises three of them in a
/// table's `_TYPE` key, and the generated keyset tables store one per field
/// as a plain `int`. [`Object::kind`] answers them.
pub const OBJECT_TYPE_NIL: ObjectType = 0;
pub const OBJECT_TYPE_BOOLEAN: ObjectType = 1;
pub const OBJECT_TYPE_INTEGER: ObjectType = 2;
pub const OBJECT_TYPE_FLOAT: ObjectType = 3;
pub const OBJECT_TYPE_STRING: ObjectType = 4;
pub const OBJECT_TYPE_ARRAY: ObjectType = 5;
pub const OBJECT_TYPE_DICT: ObjectType = 6;
pub const OBJECT_TYPE_LUA_REF: ObjectType = 7;
/// The three the API uses for handles, which never appear in a value the
/// msgpack layer serialises.
pub const OBJECT_TYPE_BUFFER: ObjectType = 8;
pub const OBJECT_TYPE_WINDOW: ObjectType = 9;
pub const OBJECT_TYPE_TABPAGE: ObjectType = 10;
/// One entry of an [`ApiDict`]: an owned key and an owned value.
///
/// The key is a [`DictKey`], not a [`ApiString`]: an API key is a short
/// identifier almost without exception, and a `ApiString` is an `xmalloc` and
/// an `xfree` for every one of them. The same inline-or-boxed shape a
/// Vimscript dictionary item's key has, for the same reason, and the type is
/// free to differ because the pair has no C image.
#[derive(Clone, Debug)]
pub struct KeyValuePair {
    pub key: DictKey,
    pub value: Object,
}
/// An API value: one of eleven kinds, each carrying its own payload.
///
/// **The value owns its payload.** A `String`, `Array` or `Dict` arm holds
/// its own storage and an unreferenced Lua reference is this object's, so
/// dropping an object releases the whole tree below it. That is what the
/// arena used to do wholesale, and what `api_free_object` used to do by
/// hand at 42 call sites.
///
/// `#[repr(u32)]` pins the discriminants, which [`ObjectType`] says are read
/// outside the editor: the Lua binding recognises three of them in a table's
/// `_TYPE` key, and the generated keyset tables store one per field as a
/// plain `int`.
///
/// The three owning payloads sit in a [`ManuallyDrop`]. The value is
/// released by [`Object`]'s own `Drop`, which walks the tree with an
/// explicit stack; giving the compiler a field to drop after that would
/// hand `drop_in_place::<Object>` a landing pad, and a shim with one is
/// neither a tail call nor inlinable at the hundreds of sites that drop an
/// object.
#[derive(Debug)]
#[repr(u32)]
pub enum Object {
    Nil = 0,
    Boolean(Boolean) = 1,
    Integer(Integer) = 2,
    Float(Float) = 3,
    String(ManuallyDrop<ApiString>) = 4,
    Array(ManuallyDrop<Array>) = 5,
    Dict(ManuallyDrop<ApiDict>) = 6,
    /// A reference to a Lua value, held in that state's registry. Owned:
    /// dropping the object releases it.
    LuaRef(LuaRef) = 7,
    /// A buffer handle. Distinct from [`Object::Integer`] only in the tag:
    /// the wire encoding gives handles their own msgpack extension type, so
    /// a handle sent as a plain integer arrives as a plain integer.
    Buffer(Integer) = 8,
    /// A window handle. See [`Object::Buffer`].
    Window(Integer) = 9,
    /// A tabpage handle. See [`Object::Buffer`].
    Tabpage(Integer) = 10,
}

// The lever the boxed-slice containers pull: a tag word and two payload
// words. Every `Vec<Object>`, every copy and every move is this wide.
#[cfg(not(randomized_layout))]
const _: () = assert!(::core::mem::size_of::<Object>() == 24);

impl Object {
    /// The tag, as the number the Lua binding and the keyset tables speak.
    #[inline]
    pub const fn kind(&self) -> ObjectType {
        match self {
            Object::Nil => OBJECT_TYPE_NIL,
            Object::Boolean(_) => OBJECT_TYPE_BOOLEAN,
            Object::Integer(_) => OBJECT_TYPE_INTEGER,
            Object::Float(_) => OBJECT_TYPE_FLOAT,
            Object::String(_) => OBJECT_TYPE_STRING,
            Object::Array(_) => OBJECT_TYPE_ARRAY,
            Object::Dict(_) => OBJECT_TYPE_DICT,
            Object::LuaRef(_) => OBJECT_TYPE_LUA_REF,
            Object::Buffer(_) => OBJECT_TYPE_BUFFER,
            Object::Window(_) => OBJECT_TYPE_WINDOW,
            Object::Tabpage(_) => OBJECT_TYPE_TABPAGE,
        }
    }

    #[inline]
    pub const fn is_nil(&self) -> bool {
        matches!(self, Object::Nil)
    }

    #[inline]
    pub const fn as_boolean(&self) -> Option<Boolean> {
        match self {
            Object::Boolean(v) => Some(*v),
            _ => None,
        }
    }

    /// The `Integer` arm only. A handle is [`Object::as_handle`].
    #[inline]
    pub const fn as_integer(&self) -> Option<Integer> {
        match self {
            Object::Integer(v) => Some(*v),
            _ => None,
        }
    }

    #[inline]
    pub const fn as_float(&self) -> Option<Float> {
        match self {
            Object::Float(v) => Some(*v),
            _ => None,
        }
    }

    /// A borrow of the string the object owns.
    #[inline]
    pub fn as_string(&self) -> Option<&ApiString> {
        match self {
            Object::String(v) => Some(v),
            _ => None,
        }
    }

    /// A borrow of the array the object owns.
    #[inline]
    pub fn as_array(&self) -> Option<&Array> {
        match self {
            Object::Array(v) => Some(v),
            _ => None,
        }
    }

    /// A mutable borrow of the array the object owns, for the callers that
    /// fill one in place.
    #[inline]
    pub fn as_array_mut(&mut self) -> Option<&mut Array> {
        match self {
            Object::Array(v) => Some(v),
            _ => None,
        }
    }

    /// A borrow of the dictionary the object owns.
    #[inline]
    pub fn as_dict(&self) -> Option<&ApiDict> {
        match self {
            Object::Dict(v) => Some(v),
            _ => None,
        }
    }

    /// A mutable borrow of the dictionary the object owns.
    #[inline]
    pub fn as_dict_mut(&mut self) -> Option<&mut ApiDict> {
        match self {
            Object::Dict(v) => Some(v),
            _ => None,
        }
    }

    /// The Lua registry reference, which stays the object's: releasing it
    /// twice is a use-after-free. [`Object::into_luaref`] takes it.
    #[inline]
    pub const fn as_luaref(&self) -> Option<LuaRef> {
        match self {
            Object::LuaRef(v) => Some(*v),
            _ => None,
        }
    }

    /// The number a handle carries, whichever of the three tags it wears.
    /// A plain integer is *not* one: the callers that accept one say so.
    #[inline]
    pub const fn as_handle(&self) -> Option<Integer> {
        match self {
            Object::Buffer(v) | Object::Window(v) | Object::Tabpage(v) => Some(*v),
            _ => None,
        }
    }

    /// The value, leaving [`Object::Nil`] behind.
    ///
    /// The one way to move a payload out of a place: an `Object` has a
    /// destructor, so it cannot be destructured where it stands.
    #[inline]
    pub fn take(&mut self) -> Self {
        ::core::mem::replace(self, Object::Nil)
    }
}

impl Drop for Object {
    /// Release the value and everything below it.
    ///
    /// The walk is iterative: an `Object` tree comes off the wire and can be
    /// nested as deeply as a caller cares to nest it, and a recursive
    /// destructor would meet the stack before it met the end of the tree.
    /// The payloads are `ManuallyDrop` so that this is the *only* release
    /// path -- see the note on [`Object`].
    ///
    /// Seven of the eleven kinds own nothing, and a conversion drops far
    /// more of those than it does containers -- every number, boolean,
    /// handle and nil in the tree, plus the husk every `object_to_vim` arm
    /// leaves behind. The tag test is two instructions in the caller where
    /// the walk below is a call and a `Vec`.
    #[inline]
    fn drop(&mut self) {
        if self.owns_storage() {
            release(self);
        }
    }
}

impl Object {
    /// Whether the value has anything to release: bytes, elements, entries
    /// or a Lua registry reference.
    #[inline]
    const fn owns_storage(&self) -> bool {
        matches!(
            self,
            Object::String(_) | Object::Array(_) | Object::Dict(_) | Object::LuaRef(_)
        )
    }
}

/// Move a payload out of its slot, leaving the empty value behind -- which
/// owns nothing, so the husk needs no release of its own.
#[inline(always)]
fn take_payload<T: Default>(slot: &mut ManuallyDrop<T>) -> T {
    ManuallyDrop::into_inner(core::mem::take(slot))
}

/// [`Object`]'s destructor, out of line so the drop shim stays a tail call.
fn release(root: &mut Object) {
    // Nothing is allocated for a scalar or a string: a `Vec` that is never
    // pushed to never reaches the allocator.
    let mut pending: Vec<Object> = Vec::new();
    let mut current = ManuallyDrop::new(root.take());
    loop {
        // Each payload is taken out of the husk (leaving an empty one, which
        // owns nothing), and the husk itself is overwritten unreleased.
        match &mut *current {
            Object::String(str) => drop(take_payload(str)),
            Object::LuaRef(reference) => luaref::release(*reference),
            Object::Array(array) => {
                let items = take_payload(array);
                pending.extend(items);
            }
            Object::Dict(dict) => {
                let entries = take_payload(dict);
                pending.extend(entries.into_vec().into_iter().map(|pair| pair.value));
            }
            _ => {}
        }
        match pending.pop() {
            Some(next) => current = ManuallyDrop::new(next),
            None => return,
        }
    }
}

impl Clone for Object {
    /// A deep copy. Handles and scalars copy as they stand; a Lua reference
    /// gets a second registry reference of its own.
    fn clone(&self) -> Self {
        match self {
            Object::Nil => Object::Nil,
            Object::Boolean(on) => Object::Boolean(*on),
            Object::Integer(number) => Object::Integer(*number),
            Object::Float(number) => Object::Float(*number),
            Object::String(str) => Object::string(ApiString::clone(str)),
            Object::Array(array) => Object::array(Array::clone(array)),
            Object::Dict(dict) => Object::dict(ApiDict::clone(dict)),
            Object::LuaRef(reference) => Object::LuaRef(luaref::retain(*reference)),
            Object::Buffer(handle) => Object::Buffer(*handle),
            Object::Window(handle) => Object::Window(*handle),
            Object::Tabpage(handle) => Object::Tabpage(*handle),
        }
    }
}

/// Moving a payload out of an [`Object`].
///
/// An `Object` has a destructor, so it cannot be destructured where it
/// stands; each of these replaces the value with [`Object::Nil`] and takes
/// the payload out of the husk.
impl Object {
    /// The string, if this is one. Anything else answers `None` and is
    /// released.
    #[inline]
    pub fn into_string(self) -> Option<ApiString> {
        let mut this = ManuallyDrop::new(self);
        match &mut *this {
            Object::String(str) => Some(take_payload(str)),
            _ => {
                ManuallyDrop::into_inner(this);
                None
            }
        }
    }

    /// The array, if this is one. See [`Object::into_string`].
    #[inline]
    pub fn into_array(self) -> Option<Array> {
        let mut this = ManuallyDrop::new(self);
        match &mut *this {
            Object::Array(array) => Some(take_payload(array)),
            _ => {
                ManuallyDrop::into_inner(this);
                None
            }
        }
    }

    /// The dictionary, if this is one. See [`Object::into_string`].
    #[inline]
    pub fn into_dict(self) -> Option<ApiDict> {
        let mut this = ManuallyDrop::new(self);
        match &mut *this {
            Object::Dict(dict) => Some(take_payload(dict)),
            _ => {
                ManuallyDrop::into_inner(this);
                None
            }
        }
    }

    /// The Lua registry reference, if this is one, which becomes the
    /// caller's to release. See [`Object::into_string`].
    #[inline]
    pub fn into_luaref(self) -> Option<LuaRef> {
        let this = ManuallyDrop::new(self);
        match &*this {
            Object::LuaRef(reference) => Some(*reference),
            _ => {
                ManuallyDrop::into_inner(this);
                None
            }
        }
    }
}
