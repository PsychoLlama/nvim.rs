//! Bytes a format calls a string, as a value.

#![forbid(unsafe_code)]

use memory::ThinCString;
use typval::{TypVal, tv_blob_alloc};

/// `bytes` as a String, or as a Blob when they cannot be one.
///
/// A Vimscript string ends at its first NUL, so bytes that hold one become a
/// Blob; `force_blob` asks for a Blob either way. The bytes are copied.
pub fn string_or_blob(bytes: &[u8], force_blob: bool) -> TypVal {
    if force_blob || bytes.contains(&0) {
        let blob = tv_blob_alloc();
        blob.edit().extend(bytes);
        return TypVal::blob(Some(blob));
    }
    TypVal::string(Some(ThinCString::from_bytes(bytes)))
}

/// [`string_or_blob`] for bytes the caller hands over: they become the value
/// as they stand, rather than being copied.
pub fn string_or_blob_from_vec(bytes: Vec<u8>) -> TypVal {
    if bytes.contains(&0) {
        let blob = tv_blob_alloc();
        blob.edit().bv_data = bytes;
        return TypVal::blob(Some(blob));
    }
    TypVal::string(Some(ThinCString::from_vec(bytes)))
}
