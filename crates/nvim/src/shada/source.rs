//! The format's reader over the editor's file, and its variables as
//! Vimscript values.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};
use std::ffi::CString;

use ::shada::{Input, Unwritable, Value};
use msgpack::Stop;

use super::ShadaError;
use crate::eval::decode::{decode_string, unpack_typval};
use crate::eval::encode::encode_vim_to_msgpack;
use crate::fileio::buffered::ReadFile;
use crate::message_fmt::msg_cstr;
use crate::msgpack_rpc::packer::pack_to_bytes;
use crate::os::fs::os_strerror;
use crate::semsg;
use crate::types::{TypVal, VAR_BLOB};

/// Where entries come from: a ShaDa file, or a ShaDa string the context
/// stack holds in memory.
pub(crate) type Source<'a> = ::shada::Source<'a, ReadFile>;

impl Input for ReadFile {
    fn at_eof(&self) -> bool {
        ReadFile::at_eof(self)
    }
    fn bytes_read(&self) -> u64 {
        ReadFile::bytes_read(self)
    }
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, &'static CStr> {
        counted(ReadFile::read(self, buf))
    }
    fn skip(&mut self, size: usize) -> Result<usize, &'static CStr> {
        counted(ReadFile::skip(self, size))
    }
    fn buffered(&self) -> usize {
        ReadFile::buffered(self)
    }
    fn try_read_buffered(&mut self, len: usize) -> Option<&[u8]> {
        ReadFile::try_read_buffered(self, len)
    }
}

/// A count of bytes, or what libuv calls the negative code in its place.
fn counted(count: isize) -> Result<usize, &'static CStr> {
    usize::try_from(count)
        .map_err(|_| os_strerror(c_int::try_from(count).expect("a libuv error code")))
}

/// Close a file source, saying so if that fails: the file was read, so
/// there is nothing to do about it but say. A string has nothing to close.
pub(crate) fn close(source: Source<'_>) {
    if let Some(file) = source.into_file()
        && let Err(error) = file.close()
    {
        ShadaError::Close(error).report();
    }
}

/// A Vimscript value as a ShaDa entry holds it: the value model is a crate
/// of its own, so the ShaDa crate's [`Value`] is implemented on this.
#[derive(Debug)]
pub struct ShadaValue(pub TypVal);

impl Value for ShadaValue {
    fn unpack(bytes: &mut &[u8]) -> Result<Self, Stop> {
        unpack_typval(bytes).map(ShadaValue)
    }

    fn from_string(bytes: &[u8], is_blob: bool) -> Self {
        ShadaValue(decode_string(bytes, is_blob))
    }

    fn is_blob(&self) -> bool {
        self.0.v_type() == VAR_BLOB
    }

    fn pack(&self, name: &CStr) -> Result<Vec<u8>, Unwritable> {
        // What the encoder calls the value in its complaints.
        let mut vardesc = b"variable g:".to_vec();
        vardesc.extend_from_slice(name.to_bytes());
        let vardesc = CString::new(vardesc).expect("a name up to its first NUL");
        let mut encoded = true;
        let value = pack_to_bytes(|packer| {
            encoded = encode_vim_to_msgpack(packer, &self.0, &vardesc);
        });
        if !encoded {
            let name = msg_cstr(name);
            semsg!("E574: Failed to write variable {name}");
            return Err(Unwritable);
        }
        Ok(value)
    }
}
