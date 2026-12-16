//! Serialisation of API objects to msgpack.
//!
//! The packer writes into a [`PackerBuffer`] — an owned block with a `flush`
//! hook the owner supplies (a socket write for RPC, growth for the string
//! buffer below). Room is not checked per byte: [`PackerBuffer::make_room`]
//! guarantees room for two whole items, and the header/scalar writers spend
//! at most one of those, so a caller only has to call it once per item. A
//! write past the block's end grows the block rather than overrunning it,
//! so a caller that miscounts costs an allocation, not memory safety.
//!
//! The encodings themselves live in [`mod@format`], which is pure and tested
//! against fixed byte sequences.

use crate::luaref;
use crate::object::{Array, Integer, KeyValuePair, Object};

pub mod format;

pub type PackerBufferFlush<A = ()> = fn(&mut PackerBuffer<A>);

/// A block the msgpack packer writes into, and the hook that makes room again
/// when it is nearly full.
///
/// The block is a `Vec<u8>` whose capacity is the window: `len` is how much
/// has been packed, `capacity - len` how much room is left. A detached
/// packer holds no block (capacity 0) until its owner [`adopt`](Self::adopt)s
/// one.
///
/// `A` is whatever the flush hook needs to know about where the bytes go
/// -- the channels of an RPC packer -- and `()` for a packer that only
/// grows.
#[derive(Debug)]
pub struct PackerBuffer<A = ()> {
    block: Vec<u8>,
    /// Who the flush hook writes to.
    pub addressees: A,
    pub packer_flush: Option<PackerBufferFlush<A>>,
}

impl<A: Default> PackerBuffer<A> {
    /// A packer over `block`, which is empty and whose capacity is the
    /// window.
    pub fn new(block: Vec<u8>, packer_flush: Option<PackerBufferFlush<A>>) -> Self {
        debug_assert!(block.is_empty());
        Self {
            block,
            addressees: A::default(),
            packer_flush,
        }
    }
}

impl<A> PackerBuffer<A> {
    /// A packer holding no block at all, for an owner that allocates one
    /// lazily.
    pub const fn detached(packer_flush: Option<PackerBufferFlush<A>>, addressees: A) -> Self {
        Self {
            block: Vec::new(),
            addressees,
            packer_flush,
        }
    }

    /// Whether the packer holds a block at all.
    pub fn is_detached(&self) -> bool {
        self.block.capacity() == 0
    }

    /// Take `block` as the new window, discarding whatever the packer held.
    pub fn adopt(&mut self, block: Vec<u8>) {
        debug_assert!(block.is_empty());
        self.block = block;
    }

    /// Give the block up, packed bytes and all, leaving the packer detached.
    pub fn take(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.block)
    }

    /// The bytes packed so far.
    pub fn bytes(&self) -> &[u8] {
        &self.block
    }

    /// How many bytes have been packed into the block.
    pub fn used(&self) -> usize {
        self.block.len()
    }

    /// How much room is left before the block has to be flushed.
    pub fn remaining(&self) -> usize {
        self.block.capacity() - self.block.len()
    }

    /// The whole block, packed or not.
    pub fn capacity(&self) -> usize {
        self.block.capacity()
    }

    /// Append `bytes`.
    #[inline(always)]
    pub fn push(&mut self, bytes: &[u8]) {
        self.block.extend_from_slice(bytes);
    }

    /// Append one byte.
    #[inline(always)]
    pub fn push_byte(&mut self, byte: u8) {
        self.block.push(byte);
    }

    /// Double the window, keeping what was packed: the flush of an owner
    /// that wants the bytes in one piece rather than streamed.
    pub fn grow(&mut self) {
        let grown = 2 * self.capacity();
        let len = self.used();
        self.block.reserve_exact(grown - len);
    }

    /// Overwrite the 16-bit placeholder at `at`, most significant byte
    /// first: a header written before its length was known.
    pub fn patch_be16(&mut self, at: usize, value: u32) {
        self.block[at..at + 2].copy_from_slice(&value.to_be_bytes()[2..]);
    }
}

/// The most bytes one msgpack item's tag and inline payload can take.
const ITEM_SIZE: usize = 9;

/// A container's element count as msgpack carries it.
///
/// The panic is unreachable: 2^32 `Object`s is 128 GiB of arena. It matches
/// the `expect` the string and extension headers already carry for the same
/// reason.
#[inline]
fn container_len(size: usize) -> u32 {
    u32::try_from(size).expect("container too long for msgpack")
}

/// A handle's 64-bit payload narrowed to the 32 bits the wire carries: the
/// low half, wrapping, as upstream's `(int)` cast does.
#[inline]
fn low_half(handle: Integer) -> i32 {
    u32::try_from(handle.cast_unsigned() & u64::from(u32::MAX))
        .expect("masked to 32 bits")
        .cast_signed()
}

/// The three extension types, spelled once so the packer's arms and the
/// unpacker's agree.
pub const EXT_BUFFER: i8 = 0;
pub const EXT_WINDOW: i8 = 1;
pub const EXT_TABPAGE: i8 = 2;

/// A container whose remaining elements the walk will come back for.
#[derive(Debug)]
enum Resume<'a> {
    Array(core::slice::IterMut<'a, Object>),
    Dict(core::slice::IterMut<'a, KeyValuePair>),
}

impl Resume<'_> {
    fn is_exhausted(&self) -> bool {
        match self {
            Resume::Array(items) => items.len() == 0,
            Resume::Dict(entries) => entries.len() == 0,
        }
    }
}

/// Packing. A scalar or a header takes at most nine bytes,
/// which [`make_room`](PackerBuffer::make_room) leaves behind twice over.
impl<A> PackerBuffer<A> {
    /// Hands the buffer back to its owner to make room, then resumes in
    /// whatever block the owner set up.
    fn flush(&mut self) {
        let hook = self.packer_flush.expect("packer has no flush hook");
        hook(self);
    }

    /// The low 16 bits of `value`, most significant byte first.
    #[inline]
    fn be16(&mut self, value: u32) {
        self.push(&value.to_be_bytes()[2..]);
    }

    #[inline]
    pub fn uint(&mut self, value: u32) {
        self.push(format::uint(value).bytes());
    }

    #[inline]
    pub fn uint64(&mut self, value: u64) {
        self.push(format::uint64(value).bytes());
    }

    #[inline]
    pub fn integer(&mut self, value: Integer) {
        self.push(format::integer(value).bytes());
    }

    #[inline]
    pub fn float(&mut self, value: f64) {
        self.push(format::float8(value).bytes());
    }

    #[inline]
    pub fn bool(&mut self, value: bool) {
        self.push(format::boolean(value).bytes());
    }

    #[inline]
    pub fn nil(&mut self) {
        self.push(&[format::NIL]);
    }

    #[inline]
    pub fn array(&mut self, len: u32) {
        self.push(format::array_header(len).bytes());
    }

    #[inline]
    pub fn map(&mut self, len: u32) {
        self.push(format::map_header(len).bytes());
    }

    /// Writes a 16-bit array header whose length is filled in later, and returns
    /// the offset to fill it in at.
    ///
    /// The UI event stream is built by appending to an array whose size is not
    /// known until it is flushed, so the header goes out with a placeholder and is
    /// overwritten in place with [`patch_be16`](Self::patch_be16).
    pub fn array_dyn16(&mut self) -> usize {
        self.push(&[format::ARRAY16]);
        let pos = self.used();
        // A recognisable placeholder rather than zero: a header left unpatched
        // shows up as a decoder error rather than as a silently empty array.
        self.be16(0xffef);
        pos
    }

    /// Writes a string that is known to fit a fixstr header.
    ///
    /// Every caller passes a UI event or method name, all of which are well under
    /// the 31-byte limit, so the width choice the general [`str`](Self::str) makes is
    /// an assertion here instead.
    #[inline]
    pub fn short_str(&mut self, str: &[u8]) {
        self.push(format::fixstr_header(str.len()).bytes());
        self.push(str);
    }

    /// Makes room for two more items, flushing if the buffer is nearly full.
    ///
    /// Two rather than one because a dict entry writes its key and its value
    /// between checks.
    #[inline]
    pub fn make_room(&mut self) {
        if self.remaining() < 2 * ITEM_SIZE {
            self.flush();
        }
    }

    /// Packs `bytes` as a msgpack string.
    pub fn str(&mut self, bytes: &[u8]) {
        let header = format::str_header(bytes.len()).expect("string too long for msgpack");
        self.push(header.bytes());
        self.raw(bytes);
    }

    /// Packs `bytes` as a msgpack binary.
    pub fn bin(&mut self, bytes: &[u8]) {
        let header = format::bin_header(bytes.len()).expect("blob too long for msgpack");
        self.push(header.bytes());
        self.raw(bytes);
    }

    /// Copies opaque bytes, flushing as often as it takes.
    ///
    /// Leaves the buffer ready for another item, so callers that follow a payload
    /// with more structure do not need their own check.
    #[inline]
    fn raw(&mut self, data: &[u8]) {
        // The common case: it fits.
        if data.len() <= self.remaining() {
            self.push(data);
            self.make_room();
            return;
        }
        let mut rest = data;
        while !rest.is_empty() {
            let (now, later) = rest.split_at(rest.len().min(self.remaining()));
            self.push(now);
            rest = later;
            if !rest.is_empty() {
                self.flush();
            }
        }
        self.make_room();
    }

    /// An extension object: the header, the type byte, then the raw bytes.
    pub fn ext(&mut self, bytes: &[u8], ext_type: i8) {
        let header =
            format::ext_header(bytes.len(), ext_type).expect("extension too long for msgpack");
        self.push(header.bytes());
        self.raw(bytes);
    }

    /// A buffer, window or tabpage handle. `ext_type` is the msgpack extension
    /// type the wire gives that kind of handle: the variant's distance from
    /// [`Object::Buffer`], so the three are 0, 1 and 2.
    #[inline]
    pub fn handle(&mut self, ext_type: i8, handle: i32) {
        self.push(format::handle(ext_type, handle).bytes());
    }

    /// Packs an array's elements without wrapping them in another object.
    pub fn objects(&mut self, arr: &mut Array) {
        self.array(container_len(arr.len()));
        for item in arr.iter_mut() {
            self.object(item);
        }
    }

    /// Packs `root` and everything below it, iteratively. A luaref in it is
    /// released and packs as its `<Lua …>` hint.
    ///
    /// `container` is where to resume once the current object is done; deeper
    /// containers are remembered on a stack that stays off the heap for the
    /// first two levels. A container whose last element is being walked is not
    /// remembered at all, which is what keeps deeply nested one-element arrays
    /// from growing the stack.
    pub fn object(&mut self, root: &mut Object) {
        let mut stack: format::SmallStack<Resume<'_>> = format::SmallStack::default();
        let mut container: Option<Resume<'_>> = None;
        let mut current = root;
        loop {
            self.make_room();
            // Everything that is not a container writes itself here and moves on.
            let opened = match current {
                Object::LuaRef(reference) => {
                    // A Lua function has no msgpack form: it goes out as the
                    // `<Lua N: file:line>` hint `:map` shows for one. The
                    // reference is released, and the slot overwritten so a
                    // second pass cannot free it twice.
                    let repr = luaref::describe(*reference)
                        .unwrap_or_else(|| format!("<Lua {reference}>").into_bytes());
                    luaref::release(*reference);
                    *reference = luaref::NOREF;
                    self.str(&repr);
                    None
                }
                Object::Nil => {
                    self.nil();
                    None
                }
                Object::Boolean(value) => {
                    self.bool(*value);
                    None
                }
                Object::Integer(value) => {
                    self.integer(*value);
                    None
                }
                Object::Float(value) => {
                    self.float(*value);
                    None
                }
                Object::String(value) => {
                    self.str(value.as_bytes());
                    None
                }
                Object::Buffer(handle) => {
                    self.handle(EXT_BUFFER, low_half(*handle));
                    None
                }
                Object::Window(handle) => {
                    self.handle(EXT_WINDOW, low_half(*handle));
                    None
                }
                Object::Tabpage(handle) => {
                    self.handle(EXT_TABPAGE, low_half(*handle));
                    None
                }
                Object::Array(array) => {
                    self.array(container_len(array.len()));
                    (!array.is_empty()).then(|| Resume::Array(array.iter_mut()))
                }
                Object::Dict(dict) => {
                    self.map(container_len(dict.len()));
                    (!dict.is_empty()).then(|| Resume::Dict(dict.iter_mut()))
                }
            };
            if let Some(opened) = opened {
                if let Some(parent) = container.take()
                    && !parent.is_exhausted()
                {
                    stack.push(parent);
                }
                container = Some(opened);
            }

            // The next element of the innermost unfinished container.
            current = loop {
                let Some(resume) = container.as_mut() else {
                    match stack.pop() {
                        Some(parent) => {
                            container = Some(parent);
                            continue;
                        }
                        None => return,
                    }
                };
                match resume {
                    Resume::Array(items) => match items.next() {
                        Some(item) => break item,
                        None => container = None,
                    },
                    Resume::Dict(entries) => match entries.next() {
                        Some(entry) => {
                            self.make_room();
                            self.str(entry.key.bytes());
                            break &mut entry.value;
                        }
                        None => container = None,
                    },
                }
            };
        }
    }
}

/// The initial window of a [`packer_string_buffer`].
const STRING_BUFFER_INITIAL: usize = 64;

/// A buffer that grows on the heap instead of flushing anywhere, for callers
/// that want the packed bytes rather than a stream.
pub fn packer_string_buffer<A: Default>() -> PackerBuffer<A> {
    PackerBuffer::new(
        Vec::with_capacity(STRING_BUFFER_INITIAL),
        Some(flush_string_buffer),
    )
}

/// Doubles a [`packer_string_buffer`]'s block, keeping what was packed.
fn flush_string_buffer<A>(buffer: &mut PackerBuffer<A>) {
    buffer.grow();
}

/// Pack with `pack` into a fresh [`packer_string_buffer`] and answer the
/// bytes, which keep the buffer's own allocation.
pub fn pack_to_bytes<A: Default>(pack: impl FnOnce(&mut PackerBuffer<A>)) -> Vec<u8> {
    let mut packer = packer_string_buffer::<A>();
    pack(&mut packer);
    packer.take()
}
