//! `msgpackdump()`, ShaDa and the RPC wire format: a typval as msgpack.
//!
//! One [`TypvalSink`] over a [`PackerBuffer`], replacing the
//! `TYPVAL_ENCODE_NAME msgpack` instantiation of `typval_encode.c.h`.  This is
//! the sink that reads the `{_TYPE, _VAL}` special dictionaries as the msgpack
//! types they stand for — they exist so that a value msgpack can carry but
//! Vimscript cannot survives a round trip — and the one that refuses both
//! function references and self-referencing containers outright.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};

use crate::eval::encode::{Dump, conv_error};
use crate::eval::typval_encode::{
    Container, ConvPath, ConvType, Flow, Refused, TypvalSink, encode_typval,
};
use crate::msgpack_rpc::packer::PackerBuffer;
use crate::types::{Float, TypVal};

#[derive(Debug)]
struct MsgpackSink<'a> {
    packer: &'a mut PackerBuffer,
}

impl TypvalSink for MsgpackSink<'_> {
    const ALLOW_SPECIALS: bool = true;
    const CONVERT_FN_NAME: &'static CStr = c"_typval_encode_msgpack_convert_one_value()";

    /// msgpack is written straight into a fixed buffer, so every item starts
    /// by making sure there is room for a header.
    fn check_before(&mut self) -> Result<(), Refused> {
        self.packer.make_room();
        Ok(())
    }

    fn conv_nil(&mut self) {
        self.packer.nil();
    }

    fn conv_bool(&mut self, num: bool) {
        self.packer.bool(num);
    }

    fn conv_number(&mut self, num: i64) {
        self.packer.integer(num);
    }

    fn conv_unsigned_number(&mut self, num: u64) {
        self.packer.uint64(num);
    }

    fn conv_float(&mut self, flt: Float) -> Flow {
        self.packer.float(flt);
        Flow::Go
    }

    /// A Vimscript string is bytes, not text: it can hold NULs and invalid
    /// UTF-8, so it goes out as `bin`.
    fn conv_string(&mut self, bytes: &[u8]) -> Flow {
        self.packer.bin(bytes);
        Flow::Go
    }

    /// A dictionary key, or a `{_TYPE: string}` payload: text, so `str`.
    fn conv_str_string(&mut self, bytes: &[u8]) -> Flow {
        self.packer.str(bytes);
        Flow::Go
    }

    fn conv_ext_string(&mut self, bytes: &[u8], ext_type: i8) -> Flow {
        self.packer.ext(bytes, ext_type);
        Flow::Go
    }

    fn conv_blob(&mut self, bytes: &[u8]) {
        self.packer.bin(bytes);
    }

    fn conv_func_start(
        &mut self,
        _fun: Option<&CStr>,
        _prefix: &'static CStr,
        path: &ConvPath<'_, '_>,
    ) -> Flow {
        conv_error(Dump::MsgpackFuncref, path)
    }

    fn conv_empty_list(&mut self) {
        self.packer.array(0);
    }

    fn conv_empty_dict(&mut self) {
        self.packer.map(0);
    }

    fn conv_list_start(&mut self, len: c_int) -> Flow {
        let len = u32::try_from(len).expect("a list length is never negative");
        self.packer.array(len);
        Flow::Go
    }

    fn conv_dict_start(&mut self, len: usize) -> Flow {
        let len = u32::try_from(len).expect("a dict never holds four billion keys");
        self.packer.map(len);
        Flow::Go
    }

    /// msgpack has no way to spell a cycle, so this is where a dump gives up.
    fn conv_recurse(
        &mut self,
        _container: Container<'_>,
        _conv_type: ConvType,
        path: &ConvPath<'_, '_>,
    ) -> Flow {
        conv_error(Dump::MsgpackSelfReference, path)
    }
}

/// Pack `tv` into `packer`, answering whether the whole value went.
///
/// `objname` names the value in any error message.
pub fn encode_vim_to_msgpack(packer: &mut PackerBuffer, tv: &TypVal, objname: &CStr) -> bool {
    let mut sink = MsgpackSink { packer };
    encode_typval(&mut sink, tv, objname)
}
