//! Arguments of a log line or a message that are not UTF-8 text: C strings,
//! raw bytes, addresses.
//!
//! A `format!` template only takes `Display`s and only produces a `&str`,
//! and what the tree logs and reports -- file names, patterns, document
//! text -- is bytes. These adaptors carry a byte that is not UTF-8 through
//! the template as a private-use character, and [`to_bytes`] turns the
//! rendered text back into the bytes it names.

use core::ffi::CStr;
use core::fmt;
use core::fmt::Write as _;

/// A C string as a message argument, or `[NULL]` for none -- which is
/// exactly what the `vim_snprintf` formatter writes for a null `%s`, so a
/// call site converted from a pointer keeps its bytes.
///
/// Bytes that are not UTF-8 render as U+FFFD, as everywhere else the tree
/// puts a C string into a Rust message.
#[derive(Debug)]
pub struct CDisplay<'a>(Option<&'a CStr>);

impl fmt::Display for CDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            None => f.write_str("[NULL]"),
            Some(s) => write_bytes(f, s.to_bytes()),
        }
    }
}

/// Write `bytes` into a Rust message, keeping the bytes that are not UTF-8.
///
/// The messages this tree formats quote file names, patterns and document
/// text, none of which is guaranteed to be UTF-8, and vim's `printf` copied
/// whatever bytes it was given. A `fmt::Formatter` only takes `&str`, so a
/// byte that is not UTF-8 goes through as a private-use character
/// (`U+F700 + byte`) that [`to_bytes`] turns back into the byte on the way
/// out. Nothing else in the tree uses that block, and a message that really
/// held one would only be rendering it as itself.
///
/// A precision truncates to that many *bytes*, which is what `%.*s` means.
fn write_bytes(f: &mut fmt::Formatter<'_>, bytes: &[u8]) -> fmt::Result {
    let mut rest = match f.precision() {
        Some(p) => &bytes[..bytes.len().min(p)],
        None => bytes,
    };
    loop {
        match core::str::from_utf8(rest) {
            Ok(text) => return f.write_str(text),
            Err(bad) => {
                let (good, tail) = rest.split_at(bad.valid_up_to());
                f.write_str(core::str::from_utf8(good).unwrap_or(""))?;
                let len = bad.error_len().unwrap_or(tail.len()).max(1);
                for &byte in &tail[..len] {
                    let escaped = char::from_u32(ESCAPE_BASE + u32::from(byte));
                    f.write_char(escaped.unwrap_or(char::REPLACEMENT_CHARACTER))?;
                }
                rest = &tail[len..];
            }
        }
    }
}

/// The private-use block [`write_bytes`] escapes a raw byte into.
const ESCAPE_BASE: u32 = 0xf700;

/// A `&CStr` as a message argument, keeping bytes that are not UTF-8.
pub fn msg_cstr(text: &CStr) -> CDisplay<'_> {
    CDisplay(Some(text))
}

/// An optional `&CStr` as a message argument: `None` renders `[NULL]`, which
/// is what vim's printf writes for a null pointer -- so a call site that has
/// replaced its pointer with an `Option<&CStr>` keeps its bytes.
pub fn msg_cstr_opt(text: Option<&CStr>) -> CDisplay<'_> {
    CDisplay(text)
}

/// Bytes as a message argument, rendered like [`CDisplay`]. `None` is a null
/// pointer, which vim's printf writes as `[NULL]` whatever the precision.
#[derive(Debug)]
pub struct BytesDisplay<'a>(Option<&'a [u8]>);

impl fmt::Display for BytesDisplay<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            None => f.write_str("[NULL]"),
            Some(bytes) => write_bytes(f, bytes),
        }
    }
}

/// A `%p` argument: the address `p` holds, written as C's `%p` writes it.
///
/// A `Display` and not a `Pointer`, because that is the one thing a message
/// argument is allowed to be.
pub fn msg_addr<T: ?Sized>(p: *const T) -> AddrDisplay {
    AddrDisplay(p.cast::<()>().addr())
}

/// An address as a message argument. See [`msg_addr`].
#[derive(Debug)]
pub struct AddrDisplay(usize);

impl fmt::Display for AddrDisplay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#x}", self.0)
    }
}

/// `bytes` as a message argument.
pub fn msg_bytes(bytes: &[u8]) -> BytesDisplay<'_> {
    BytesDisplay(Some(bytes))
}

/// [`msg_bytes`], with `None` standing for the null pointer a C caller would
/// have passed: `[NULL]`, as vim's printf writes one.
pub fn msg_bytes_opt(bytes: Option<&[u8]>) -> BytesDisplay<'_> {
    BytesDisplay(bytes)
}

/// The bytes a formatted message names.
///
/// `format_args!` can only carry a `&str`, so [`write_bytes`] puts a byte
/// that is not valid UTF-8 through as `U+F700 + byte`; this is the other
/// half, and it is why a file name or a pattern reaches the screen — or the
/// log — byte for byte rather than as a run of `U+FFFD`.
pub fn to_bytes(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len());
    for ch in text.chars() {
        match u32::from(ch)
            .checked_sub(ESCAPE_BASE)
            .and_then(|byte| u8::try_from(byte).ok())
        {
            Some(byte) => bytes.push(byte),
            None => {
                let mut buf = [0u8; 4];
                bytes.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    bytes
}
