//! `msgpackdump()` and ShaDa's variables: a value as msgpack.
//!
//! Functions are refused, and so is a container inside itself.

#![forbid(unsafe_code)]

use core::ffi::CStr;

use apivalue::pack::PackerBuffer;
use i18n::tr;
use typval::{Float, TypVal};

use crate::place::Place;
use crate::sink::{Container, Flow, Frames, Refused, Sink};
use crate::walk::walk;

/// A value msgpack has no form for.
#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    /// A function.
    #[error(
        "{}",
        tr!(
            "E5004: Error while dumping {}, {}: attempt to dump function reference",
            .0.what(),
            .0.path()
        )
    )]
    Funcref(Box<Place>),
    /// A container that holds itself.
    #[error(
        "{}",
        tr!(
            "E5005: Unable to dump {}: container references itself in {}",
            .0.what(),
            .0.path()
        )
    )]
    SelfReference(Box<Place>),
}

#[derive(Debug)]
struct MsgpackSink<'a, A> {
    packer: &'a mut PackerBuffer<A>,
    /// What is being dumped, for a refusal to name.
    what: &'a CStr,
}

impl<A> Sink for MsgpackSink<'_, A> {
    type Refusal = EncodeError;
    const READ_SPECIAL: bool = true;

    /// msgpack is written straight into a fixed buffer, so every item starts
    /// by making sure there is room for a header.
    fn before_value(&mut self) -> Result<(), EncodeError> {
        self.packer.make_room();
        Ok(())
    }

    fn nil(&mut self) {
        self.packer.nil();
    }

    fn bool(&mut self, num: bool) {
        self.packer.bool(num);
    }

    fn number(&mut self, num: i64) {
        self.packer.integer(num);
    }

    fn unsigned(&mut self, num: u64) {
        self.packer.uint64(num);
    }

    fn float(&mut self, flt: Float) -> Flow<EncodeError> {
        self.packer.float(flt);
        Flow::Go
    }

    /// A Vimscript string is bytes, not text: it can hold NULs and invalid
    /// UTF-8, so it goes out as `bin`.
    fn string(&mut self, bytes: &[u8]) -> Flow<EncodeError> {
        self.packer.bin(bytes);
        Flow::Go
    }

    /// A dictionary key, or a `{_TYPE: string}` payload: text, so `str`.
    fn text(&mut self, bytes: &[u8]) -> Flow<EncodeError> {
        self.packer.str(bytes);
        Flow::Go
    }

    fn ext(&mut self, bytes: &[u8], ext_type: i8) -> Flow<EncodeError> {
        self.packer.ext(bytes, ext_type);
        Flow::Go
    }

    fn blob(&mut self, bytes: &[u8]) {
        self.packer.bin(bytes);
    }

    fn func_start(
        &mut self,
        _name: Option<&CStr>,
        _prefix: &'static CStr,
        path: &Frames<'_>,
    ) -> Flow<EncodeError> {
        Flow::Refuse(EncodeError::Funcref(Place::new(self.what, path)))
    }

    fn empty_list(&mut self) {
        self.packer.array(0);
    }

    fn empty_dict(&mut self) {
        self.packer.map(0);
    }

    fn list_start(&mut self, len: usize) -> Flow<EncodeError> {
        let len = u32::try_from(len).expect("a list never holds four billion items");
        self.packer.array(len);
        Flow::Go
    }

    fn dict_start(&mut self, len: usize) -> Flow<EncodeError> {
        let len = u32::try_from(len).expect("a dict never holds four billion keys");
        self.packer.map(len);
        Flow::Go
    }

    /// msgpack has no way to spell a cycle, so this is where a dump gives up.
    fn recurse(&mut self, _container: Container<'_>, path: &Frames<'_>) -> Flow<EncodeError> {
        Flow::Refuse(EncodeError::SelfReference(Place::new(self.what, path)))
    }
}

/// Pack `tv` into `packer`. `what` names it in a refusal, which leaves
/// everything up to the refused value packed.
pub fn encode<A>(
    packer: &mut PackerBuffer<A>,
    tv: &TypVal,
    what: &CStr,
) -> Result<(), Refused<EncodeError>> {
    walk(&mut MsgpackSink { packer, what }, tv)
}
