//! A dictionary key: a short byte string kept inline, a long one boxed.
//!
//! The key of an API dictionary's pair, and of a Vimscript dictionary's
//! item: one type, so a key crosses between the two without a copy.

/// A dictionary item's key: its own bytes, NUL-terminated.
///
/// Short keys -- which in practice is nearly all of them, and *every* key of
/// the four kinds of item that are embedded in something bigger rather than
/// allocated by the dictionary -- live in the item.  Upstream got that by
/// over-allocating the item and letting the hash table's slot point into the
/// tail, so the item could be recovered by subtracting an offset from the
/// slot's key pointer; the slot names the item directly now, and the key is
/// the item's own.
///
/// The bytes are always NUL-terminated, whichever arm holds them, because
/// the probe compares NUL-terminated keys and always has.
///
/// `#[repr(u8)]` for one reason: it puts a real tag byte in the value and
/// fixes `Inline`'s discriminant at zero, so **all-zero storage is a valid
/// empty key** -- and dropping one is a no-op.  That is what lets a
/// `DictItem` sit in `xcalloc`'d memory and be filled in field by field: a
/// funccall's twelve fixed variables, a buffer's `b:changedtick`, a scope's
/// own entry.  It costs nothing: the tag lands in the tail padding either
/// way (asserted below).
#[derive(Clone)]
#[repr(u8)]
pub enum DictKey {
    /// Up to [`DictKey::INLINE_MAX`] bytes plus the NUL, in the item itself.
    ///
    /// First, and with a zero length, so that all-zero storage is a valid
    /// empty key: a `FuncCall`'s twelve fixed variables arrive `xcalloc`'d.
    Inline {
        len: u8,
        bytes: [u8; DictKey::INLINE_CAP],
    },
    /// A longer key, NUL included.
    Heap(Box<[u8]>),
}

impl DictKey {
    /// How many bytes the inline arm holds, NUL included.  Sized so that the
    /// enum is no larger than the boxed arm forces it to be, and so that
    /// every embedded item's key fits: the longest is a funccall's
    /// twenty-character short name.
    pub const INLINE_CAP: usize = 22;
    /// The longest key that stays in the item.
    pub const INLINE_MAX: usize = Self::INLINE_CAP - 1;

    /// The empty key, which is what an uninitialised item carries.
    pub const EMPTY: Self = DictKey::Inline {
        len: 0,
        bytes: [0; Self::INLINE_CAP],
    };

    /// A key holding a copy of `bytes`, NUL-terminated.
    #[inline]
    pub fn new(bytes: &[u8]) -> Self {
        if bytes.len() <= Self::INLINE_MAX {
            let mut inline = [0; Self::INLINE_CAP];
            inline[..bytes.len()].copy_from_slice(bytes);
            DictKey::Inline {
                len: u8::try_from(bytes.len()).expect("an inline key is at most 21 bytes"),
                bytes: inline,
            }
        } else {
            let mut heap = Vec::with_capacity(bytes.len() + 1);
            heap.extend_from_slice(bytes);
            heap.push(0);
            DictKey::Heap(heap.into_boxed_slice())
        }
    }

    /// The key's bytes, without the terminating NUL.
    #[inline]
    pub fn bytes(&self) -> &[u8] {
        match self {
            DictKey::Inline { len, bytes } => &bytes[..usize::from(*len)],
            DictKey::Heap(boxed) => &boxed[..boxed.len() - 1],
        }
    }

    /// How many bytes the key is, without the NUL.
    #[inline]
    pub fn len(&self) -> usize {
        self.bytes().len()
    }

    /// Whether the key is the empty string, which is a key like any other:
    /// `{'': 1}` is a dictionary of one entry.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The key's first byte, NUL-terminated: upstream's `di_key`.
    ///
    /// This is what every hash-table probe reads, so it is a match and a
    /// field address and nothing else.  Going through
    /// [`as_c_str`](Self::as_c_str) instead cost `evalbench` two and a half
    /// per cent: `CStr::from_bytes_with_nul` *validates*, which is a scan of
    /// the key on every lookup.
    #[inline]
    pub fn as_ptr(&self) -> *const ::core::ffi::c_char {
        match self {
            DictKey::Inline { bytes, .. } => bytes.as_ptr().cast(),
            DictKey::Heap(boxed) => boxed.as_ptr().cast(),
        }
    }

    /// The key as a C string, for a caller that wants one rather than a
    /// pointer.  Validating, and therefore linear: not for a probe.
    ///
    /// A key from an API dictionary may hold a NUL of its own (`{["a\0b"] =
    /// 1}` from Lua); the C string stops there, as C's `strlen` read it.
    #[inline]
    pub fn as_c_str(&self) -> &::core::ffi::CStr {
        let with_nul = match self {
            DictKey::Inline { len, bytes } => &bytes[..usize::from(*len) + 1],
            DictKey::Heap(boxed) => boxed,
        };
        ::core::ffi::CStr::from_bytes_until_nul(with_nul).expect("a key ends in a NUL")
    }
    /// A key of `len` bytes, every one of them NUL, and a pointer the
    /// caller may write those `len` bytes through.
    ///
    /// For the decoders that learn a key's length from a header and then
    /// receive its bytes in chunks: the storage is the key's own from the
    /// start, so a message that ends early leaves a short key rather than a
    /// dangling one.
    #[inline]
    pub fn zeroed(len: usize) -> Self {
        if len <= Self::INLINE_MAX {
            DictKey::Inline {
                len: u8::try_from(len).expect("an inline key is at most 21 bytes"),
                bytes: [0; Self::INLINE_CAP],
            }
        } else {
            DictKey::Heap(vec![0; len + 1].into_boxed_slice())
        }
    }

    /// The key's bytes, writable, without the terminating NUL. Pairs with
    /// [`zeroed`](Self::zeroed); the NUL past them is not writable through
    /// this.
    #[inline]
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        match self {
            DictKey::Inline { len, bytes } => &mut bytes[..usize::from(*len)],
            DictKey::Heap(boxed) => {
                let end = boxed.len() - 1;
                &mut boxed[..end]
            }
        }
    }
}

impl PartialEq for DictKey {
    /// Byte equality, whichever arm each side is in.
    fn eq(&self, other: &Self) -> bool {
        self.bytes() == other.bytes()
    }
}

impl Eq for DictKey {}

impl ::core::fmt::Debug for DictKey {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        ::core::fmt::Debug::fmt(&self.bytes().escape_ascii().to_string(), f)
    }
}

impl From<&::core::ffi::CStr> for DictKey {
    fn from(key: &::core::ffi::CStr) -> Self {
        Self::new(key.to_bytes())
    }
}

impl From<&[u8]> for DictKey {
    fn from(key: &[u8]) -> Self {
        Self::new(key)
    }
}

impl From<&str> for DictKey {
    fn from(key: &str) -> Self {
        Self::new(key.as_bytes())
    }
}

#[cfg(not(randomized_layout))]
const _: () = assert!(::core::mem::size_of::<DictKey>() == 24);
