//! Reading entries out of a ShaDa file.
//!
//! Every entry on the wire is four things in a row: a type, a timestamp, a
//! byte length, and that many bytes of msgpack. The three integers are
//! unpacked one byte at a time by [`read_uint64`] so that nothing has to be
//! buffered or seeked over; the payload is then handed to `parse`, which
//! walks it with a [`Cursor`].
//!
//! The length is what makes an unknown entry skippable, and it is why an
//! entry this Nvim does not understand can still be copied through to the
//! file it writes: see `merge`.

#![forbid(unsafe_code)]

use apivalue::{ApiString, Integer};
use core::ffi::c_int;
use msgpack::claim::read_claimed;
use msgpack::{Stop, Token};
use std::borrow::Cow;
use std::ffi::CString;

use crate::Value;
use crate::entry::{Entry, EntryData, Extra, ReadKinds, UnknownItem, WANT_UNKNOWN, kind};
use crate::error::{Error, ReadStatus};
use crate::fields::{Fields, Slot};
use crate::parse::{Malformed, parse_known};

/// A file entries are read from: what the reader needs of one, so that
/// nothing has to be buffered twice or seeked over.
pub trait Input {
    /// Whether everything has been read.
    fn at_eof(&self) -> bool;
    /// How many bytes reading and skipping have consumed so far.
    fn bytes_read(&self) -> u64;
    /// Read into `buf`: how many bytes came (fewer only at the end), or a
    /// negative error code.
    fn read(&mut self, buf: &mut [u8]) -> isize;
    /// Step over `size` bytes: how many went, or a negative error code.
    fn skip(&mut self, size: usize) -> isize;
    /// How many bytes the file holds without reading.
    fn buffered(&self) -> usize;
    /// The next `len` bytes, consumed, when the file already holds them.
    fn try_read_buffered(&mut self, len: usize) -> Option<&[u8]>;
}

/// The file of a [`Source`] that only ever reads bytes: there is none.
#[derive(Debug)]
pub enum NoFile {}

impl Input for NoFile {
    fn at_eof(&self) -> bool {
        match *self {}
    }
    fn bytes_read(&self) -> u64 {
        match *self {}
    }
    fn read(&mut self, _: &mut [u8]) -> isize {
        match *self {}
    }
    fn skip(&mut self, _: usize) -> isize {
        match *self {}
    }
    fn buffered(&self) -> usize {
        match *self {}
    }
    fn try_read_buffered(&mut self, _: usize) -> Option<&[u8]> {
        match *self {}
    }
}

/// A negative read or skip count, which is libuv's error code.
fn uv_code(count: isize) -> c_int {
    c_int::try_from(count).expect("a libuv error code")
}

/// What `mpack_parse` made of a value it was asked to step over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Parsed {
    /// The whole value was there.
    Ok,
    /// The bytes ran out part way through it.
    Eof,
    /// A byte that is not msgpack, or a value nested deeper than the parser
    /// goes.
    Error,
}

/// A msgpack cursor over the bytes of one entry.
#[derive(Debug)]
pub(crate) struct Cursor<'a> {
    rest: &'a [u8],
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Cursor<'a> {
        Cursor { rest: bytes }
    }

    /// What has not been read yet.
    pub(crate) fn rest(&self) -> &'a [u8] {
        self.rest
    }

    /// How many bytes of the entry are still unread.
    pub(crate) fn left(&self) -> usize {
        self.rest.len()
    }

    /// One whole token, consumed. A type byte whose payload is short, or a
    /// byte that is not msgpack, is consumed and answers `None`, as
    /// `mpack_rtoken` steps over it; at the end nothing is consumed.
    fn token(&mut self) -> Option<Token> {
        let token = Token::take(&mut self.rest).ok();
        if token.is_none() && !self.rest.is_empty() {
            self.rest = &self.rest[1..];
        }
        token
    }

    /// The element count of an array, or `None` if the next token is not one.
    pub(crate) fn array(&mut self) -> Option<usize> {
        match self.token()? {
            Token::Array(len) => Some(len as usize),
            _ => None,
        }
    }

    /// A string or binary token's bytes, or `None` (consuming nothing) if
    /// the next token is neither, or its bytes are not all there.
    pub(crate) fn string(&mut self) -> Option<&'a [u8]> {
        let mut body = self.rest;
        let Ok(Token::Str(len) | Token::Bin(len)) = Token::take(&mut body) else {
            return None;
        };
        let (string, rest) = body.split_at_checked(len as usize)?;
        self.rest = rest;
        Some(string)
    }

    /// An integer token, or `None` if the next token is not one.
    pub(crate) fn integer(&mut self) -> Option<Integer> {
        match self.token()? {
            // One past `i64::MAX` wraps, as it always has here.
            Token::Uint(value) => Some(value.cast_signed()),
            Token::Int(value) => Some(value),
            _ => None,
        }
    }

    /// Step over one whole value, however deep the codec's default depth
    /// allows. On [`Parsed::Error`] the cursor is left before the token
    /// that failed; on [`Parsed::Eof`] it has consumed everything.
    pub(crate) fn skip(&mut self) -> Parsed {
        match msgpack::skip(&mut self.rest) {
            Ok(()) => Parsed::Ok,
            Err(Stop::Pending) => Parsed::Eof,
            Err(_) => Parsed::Error,
        }
    }

    /// One value as the caller's variable value, or why it is not one.
    pub(crate) fn value<V: Value>(&mut self) -> Result<V, Stop> {
        let mut data = self.rest;
        let value = V::unpack(&mut data);
        self.rest = data;
        value
    }

    /// A map, into the keyset `into`. Keys the keyset does not name are
    /// kept in `extra`, to be written back out unchanged.
    ///
    /// The error is the reason the map was refused, or `None` when a value
    /// under an unknown key was not msgpack at all -- which upstream reports
    /// as a null `%s`.
    pub(crate) fn keydict(
        &mut self,
        into: &mut dyn Fields,
        extra: &mut Option<Extra>,
    ) -> Result<(), Option<CString>> {
        let Some(Token::Map(pairs)) = self.token() else {
            return Err(Some(c"is not a dict".to_owned()));
        };

        // The fields filled so far, for the duplicate-key check: a keyset
        // the caller pre-filled (a search pattern arrives holding its
        // defaults) is already `Some` before the map is read at all.
        let mut filled: Vec<usize> = Vec::new();
        for _ in 0..pairs {
            let item_start = self.rest;
            let Some(key) = self.string() else {
                return Err(Some(complaint(b"has key value which is not a string", b"")));
            };
            if key.is_empty() {
                return Err(Some(complaint(b"has empty key", key)));
            }
            let Some((field, slot)) = into.field(key) else {
                if self.skip() != Parsed::Ok {
                    return Err(None);
                }
                let used = item_start.len() - self.rest.len();
                Extra::push(extra, &item_start[..used]);
                continue;
            };
            if filled.contains(&field) {
                return Err(Some(c"duplicate key".to_owned()));
            }
            filled.push(field);
            if let Err(message) = self.field(slot) {
                return Err(Some(complaint(message, key)));
            }
        }
        Ok(())
    }

    /// One keyset field's value into `slot`. The error is the complaint,
    /// whose `%.*s` the caller fills with the key.
    fn field(&mut self, slot: Slot<'_>) -> Result<(), &'static [u8]> {
        match slot {
            Slot::Boolean(slot) => {
                // Read straight off the wire: both boolean encodings differ
                // only in their low bit.
                let Some(&byte) = self.rest.first().filter(|&&b| b & 0xfe == 0xc2) else {
                    return Err(b"has %.*s key value which is not a boolean");
                };
                *slot = Some(byte & 1 != 0);
                self.rest = &self.rest[1..];
            }
            Slot::Integer(slot) => {
                let Some(number) = self.integer() else {
                    return Err(b"has %.*s key value which is not an integer");
                };
                *slot = Some(number);
            }
            Slot::String(slot) => {
                let Some(val) = self.string() else {
                    return Err(b"has %.*s key value which is not a binary");
                };
                *slot = Some(ApiString::from_bytes(val));
            }
            Slot::Strings(slot) => {
                let Some(len) = self.array() else {
                    return Err(b"has %.*s key with non-array value");
                };
                // Built beside the slot and stored whole, a partial one too:
                // the field is unset when this reaches it.
                let mut array = Vec::new();
                let mut read = Ok(());
                for _ in 0..len {
                    let Some(item) = self.string() else {
                        read = Err(&b"has %.*s array with non-binary value"[..]);
                        break;
                    };
                    array.push(ApiString::from_bytes(item));
                }
                *slot = Some(array);
                return read;
            }
        }
        Ok(())
    }
}

/// One of [`Cursor::keydict`]'s complaints, with its `%.*s` (if it has one)
/// the key -- as `printf` puts it, up to the key's first NUL.
fn complaint(message: &[u8], key: &[u8]) -> CString {
    let key = key.split(|&b| b == 0).next().unwrap_or(&[]);
    let mut text = Vec::with_capacity(message.len() + key.len());
    match message.windows(4).position(|w| w == b"%.*s") {
        Some(at) => {
            text.extend_from_slice(&message[..at]);
            text.extend_from_slice(key);
            text.extend_from_slice(&message[at + 4..]);
        }
        None => text.extend_from_slice(message),
    }
    CString::new(text).expect("a complaint with no NUL")
}

/// Where the entries come from: a file, or a ShaDa string the context stack
/// holds in memory.
#[derive(Debug)]
pub enum Source<'a, F = NoFile> {
    File(F),
    Bytes { data: &'a [u8], read: usize },
}

impl<'a, F: Input> Source<'a, F> {
    /// Whether everything has been read.
    fn at_eof(&self) -> bool {
        match self {
            Source::File(file) => file.at_eof(),
            Source::Bytes { data, read } => *read == data.len(),
        }
    }

    /// How many bytes reading and skipping have consumed so far.
    fn bytes_read(&self) -> u64 {
        match self {
            Source::File(file) => file.bytes_read(),
            Source::Bytes { read, .. } => *read as u64,
        }
    }

    /// Read into `buf`: how many bytes came (fewer only at the end), or a
    /// negative libuv error code.
    fn read(&mut self, buf: &mut [u8]) -> isize {
        match self {
            Source::File(file) => file.read(buf),
            Source::Bytes { data, read } => {
                let n = buf.len().min(data.len() - *read);
                buf[..n].copy_from_slice(&data[*read..*read + n]);
                *read += n;
                n.cast_signed()
            }
        }
    }

    /// Step over `size` bytes: how many went, or a negative libuv error.
    fn skip(&mut self, size: usize) -> isize {
        match self {
            Source::File(file) => file.skip(size),
            Source::Bytes { data, read } => {
                let n = size.min(data.len() - *read);
                *read += n;
                n.cast_signed()
            }
        }
    }

    /// How many bytes the source holds without reading.
    fn held(&self) -> usize {
        match self {
            Source::File(file) => file.buffered(),
            Source::Bytes { data, read } => data.len() - *read,
        }
    }

    /// The bytes of one entry: borrowed when the source holds them all, read
    /// into a buffer of their own when it does not.
    fn body(&mut self, len: usize) -> Result<Cow<'_, [u8]>, ReadStatus> {
        if self.held() >= len {
            let held = match self {
                Source::File(file) => file.try_read_buffered(len),
                Source::Bytes { data, read } => {
                    let held = &data[*read..*read + len];
                    *read += len;
                    Some(held)
                }
            };
            return Ok(Cow::Borrowed(
                held.expect("the source holds the whole entry"),
            ));
        }
        // The length is the entry header's claim: read it piece by piece
        // rather than allocating it, and say the whole claim when the
        // file ends short of it.
        let owned = read_claimed(len, |piece| {
            self.read_exact(piece).map_err(|status| match status {
                ReadStatus::NotShada(Error::ReadShort(_)) => {
                    ReadStatus::NotShada(Error::ReadShort(len as u64))
                }
                other => other,
            })
        })?;
        Ok(Cow::Owned(owned))
    }

    /// Fill `buf`, complaining if the file is shorter.
    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), ReadStatus> {
        let read_bytes = self.read(buf);
        if read_bytes < 0 {
            return Err(ReadStatus::ReadError(Error::Read(uv_code(read_bytes))));
        }
        if read_bytes.cast_unsigned() != buf.len() {
            return Err(ReadStatus::NotShada(Error::ReadShort(buf.len() as u64)));
        }
        Ok(())
    }

    /// Step over `size` bytes, complaining if the file is shorter.
    fn skip_exact(&mut self, size: usize) -> Result<(), ReadStatus> {
        let skip_bytes = self.skip(size);
        if skip_bytes < 0 {
            return Err(ReadStatus::ReadError(Error::Skip(uv_code(skip_bytes))));
        }
        if skip_bytes.cast_unsigned() != size {
            assert!(
                skip_bytes.cast_unsigned() < size,
                "skipped past end of file"
            );
            return Err(ReadStatus::NotShada(if self.at_eof() {
                Error::SkipEnded(size as u64)
            } else {
                Error::SkipShort
            }));
        }
        Ok(())
    }

    /// Read one unsigned integer, one byte at a time.
    ///
    /// Unlike msgpack's own reader this consumes *exactly* the bytes the
    /// value needs, which is what lets the entry header be read without a
    /// buffer or a seek. One byte is always consumed, even when it turns out
    /// to be wrong.
    ///
    /// `Err(Finished)` means end of file, and is only produced when
    /// `allow_eof` -- i.e. for the first of the three header integers.
    fn read_uint64(&mut self, allow_eof: bool) -> Result<u64, ReadStatus> {
        let fpos = self.bytes_read();
        let mut first = [0u8; 1];
        let read_bytes = self.read(&mut first);
        if read_bytes < 0 {
            return Err(ReadStatus::ReadError(Error::ReadInteger(uv_code(
                read_bytes,
            ))));
        }
        if read_bytes == 0 {
            if allow_eof && self.at_eof() {
                return Err(ReadStatus::Finished);
            }
            return Err(ReadStatus::NotShada(Error::NoInteger(fpos)));
        }

        // A positive fixint is its own value; the four uint formats say how
        // many big-endian bytes follow.
        let first = first[0];
        if first & 0x80 == 0 {
            return Ok(u64::from(first));
        }
        let length: usize = match first {
            0xcc => 1,
            0xcd => 2,
            0xce => 4,
            0xcf => 8,
            _ => return Err(ReadStatus::NotShada(Error::NotInteger(fpos))),
        };
        let mut bytes = [0u8; 8];
        self.read_exact(&mut bytes[8 - length..])?;
        Ok(u64::from_be_bytes(bytes))
    }

    /// The type, timestamp and length that head every entry.
    fn read_header(&mut self) -> Result<Header, ReadStatus> {
        let fpos = self.bytes_read();
        let kind = self.read_uint64(true)?;
        let timestamp = self.read_uint64(false)?;
        let length = self.read_uint64(false)?;

        if length > isize::MAX as u64 {
            return Err(ReadStatus::NotShada(Error::TooLong(fpos)));
        }
        if kind == 0 {
            // The internal "missing" kind would otherwise be skipped
            // silently, because `1 << 0` is never in the flags.
            return Err(ReadStatus::NotShada(Error::MissingKind(fpos)));
        }
        Ok(Header {
            kind,
            timestamp,
            length: usize::try_from(length).expect("checked against isize::MAX above"),
            fpos,
        })
    }

    /// The file of a file source, to be closed; a string has none.
    pub fn into_file(self) -> Option<F> {
        match self {
            Source::File(file) => Some(file),
            Source::Bytes { .. } => None,
        }
    }

    /// Read the next entry.
    ///
    /// `kinds` says which kinds the caller wants (see [`crate::want`]);
    /// anything else is skipped. `max_kbyte`, if non-zero, skips entries
    /// longer than that many kilobytes.
    ///
    /// # Errors
    /// [`ReadStatus::Finished`] at the end, and otherwise why no entry
    /// came: the file could not be read, is not ShaDa, or this one entry
    /// is malformed.
    pub fn next_entry<V: Value>(
        &mut self,
        kinds: ReadKinds,
        max_kbyte: usize,
    ) -> Result<Entry<V>, ReadStatus> {
        loop {
            if self.at_eof() {
                return Err(ReadStatus::Finished);
            }
            let header = self.read_header()?;

            let disposition = disposition(&header, kinds, max_kbyte);
            if let Disposition::Skip = disposition {
                self.skip_exact(header.length)?;
                continue;
            }

            let parse_pos = self.bytes_read();
            let body = self.body(header.length)?;
            let mut cursor = Cursor::new(&body);

            if let Disposition::VerifyOnly = disposition {
                let status = cursor.skip();
                check_status(parse_pos, status, cursor.left())?;
                continue;
            }

            if header.kind > kind::LAST {
                // A strange *first* entry has to be proved to be msgpack
                // before the file is believed to be ShaDa at all.
                if header.fpos == 0 {
                    let status = cursor.skip();
                    check_status(parse_pos, status, cursor.left())?;
                }
                let item = UnknownItem {
                    kind: header.kind,
                    contents: body.into_owned(),
                };
                return Ok(Entry::new(header.timestamp, EntryData::Unknown(item)));
            }

            return parse_known(&header, &mut cursor)
                .map_err(|Malformed(why)| ReadStatus::Malformed(why));
        }
    }
}

/// What the msgpack parser made of an entry's payload.
pub(crate) fn check_status(
    initial_fpos: u64,
    status: Parsed,
    remaining: usize,
) -> Result<(), ReadStatus> {
    let at = initial_fpos;
    match status {
        Parsed::Ok if remaining != 0 => Err(ReadStatus::NotShada(Error::ExtraBytes(at))),
        Parsed::Ok => Ok(()),
        Parsed::Eof => Err(ReadStatus::NotShada(Error::Incomplete(at))),
        Parsed::Error => Err(ReadStatus::NotShada(Error::NotMsgpack(at))),
    }
}

/// The type, timestamp and length that head every entry.
#[derive(Debug)]
pub(crate) struct Header {
    /// The raw kind: not yet known to be one this Nvim reads.
    pub(crate) kind: u64,
    pub(crate) timestamp: u64,
    length: usize,
    /// Where in the file the entry started, for the error messages.
    pub(crate) fpos: u64,
}

/// Whether the caller asked for this entry type at this size.
fn wanted(header: &Header, kinds: ReadKinds, max_kbyte: usize) -> bool {
    let by_type = if header.kind > kind::LAST {
        kinds & WANT_UNKNOWN != 0
    } else {
        (1u32 << header.kind) & kinds != 0
    };
    by_type && (max_kbyte == 0 || header.length <= max_kbyte.wrapping_mul(1024))
}

/// What to do with an entry once its header has been read.
#[derive(Debug)]
enum Disposition {
    /// Parse it into an entry.
    Parse,
    /// Skip its bytes without looking at them.
    Skip,
    /// Parse it only far enough to prove the file is msgpack at all, then
    /// throw it away. This is the "is this a ShaDa file?" check: the first
    /// entry of a real one is a header, so an unknown first entry (or a
    /// literal `\n`, i.e. a Vim viminfo file) is most likely not ShaDa, and
    /// a non-msgpack payload proves it.
    VerifyOnly,
}

fn disposition(header: &Header, kinds: ReadKinds, max_kbyte: usize) -> Disposition {
    if wanted(header, kinds, max_kbyte) {
        Disposition::Parse
    } else if header.fpos == 0 && (header.kind == u64::from(b'\n') || header.kind > kind::LAST) {
        Disposition::VerifyOnly
    } else {
        Disposition::Skip
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skip(bytes: &[u8]) -> (Parsed, usize) {
        let mut cursor = Cursor::new(bytes);
        let status = cursor.skip();
        (status, cursor.left())
    }

    #[test]
    fn skip_steps_over_one_whole_value() {
        assert_eq!(skip(&[0x01, 0x02]), (Parsed::Ok, 1));
        assert_eq!(skip(&[0x92, 0x01, 0xc4, 0x01, b'u', 0x07]), (Parsed::Ok, 1));
        assert_eq!(skip(&[0x81, 0xa1, b'k', 0x90]), (Parsed::Ok, 0));
        assert_eq!(skip(&[0xc4, 0x00]), (Parsed::Ok, 0));
    }

    #[test]
    fn skip_reports_short_and_foreign_input() {
        assert_eq!(skip(&[]), (Parsed::Eof, 0));
        assert_eq!(skip(&[0x92, 0x01]), (Parsed::Eof, 0));
        assert_eq!(skip(&[0xc4, 0x05, b'a']), (Parsed::Eof, 0));
        assert_eq!(skip(&[0xcd, 0x01]), (Parsed::Eof, 0));
        // The cursor stops before the byte that is not msgpack.
        assert_eq!(skip(&[0x92, 0x01, 0xc1]), (Parsed::Error, 1));
    }

    #[test]
    fn skip_gives_up_past_thirty_two_frames() {
        let mut deep = vec![0x91; 31];
        deep.push(0x01);
        assert_eq!(skip(&deep), (Parsed::Ok, 0));
        let mut deeper = vec![0x91; 32];
        deeper.push(0x01);
        assert_eq!(skip(&deeper), (Parsed::Error, 1));
        // A string's chunk takes a frame of its own.
        let mut chunked = vec![0x91; 31];
        chunked.extend([0xa1, b'x']);
        assert_eq!(skip(&chunked), (Parsed::Error, 1));
    }

    #[test]
    fn a_string_whose_bytes_are_short_is_not_one() {
        let mut cursor = Cursor::new(&[0xd9, 0x05, b'a', b'b', b'c']);
        assert_eq!(cursor.string(), None);
        assert_eq!(cursor.left(), 5);
        let mut cursor = Cursor::new(&[0xa3, b'a', b'b', b'c', 0x01]);
        assert_eq!(cursor.string(), Some(&b"abc"[..]));
        assert_eq!(cursor.integer(), Some(1));
    }

    #[test]
    fn complaints_name_the_key_up_to_its_first_nul() {
        assert_eq!(
            complaint(b"has %.*s key value which is not a boolean", b"sm\0x"),
            c"has sm key value which is not a boolean"
        );
        assert_eq!(complaint(b"has empty key", b""), c"has empty key");
    }
}
