#![forbid(unsafe_code)]

//! The packer as the RPC layer uses it: `nvim-apivalue`'s, addressed to
//! channels.

pub use apivalue::pack::*;

/// A block the msgpack packer writes into, whose flush hook knows which
/// channels the bytes are for.
pub type PackerBuffer = apivalue::pack::PackerBuffer<Addressees>;

/// Who an RPC message goes to: almost always one channel, which needs no
/// allocation; a broadcast names them all.
#[derive(Default, Debug)]
pub enum Addressees {
    #[default]
    Nobody,
    One(u64),
    Many(Vec<u64>),
}

impl Addressees {
    /// The channel ids.
    pub fn as_slice(&self) -> &[u64] {
        match self {
            Addressees::Nobody => &[],
            Addressees::One(id) => core::slice::from_ref(id),
            Addressees::Many(ids) => ids,
        }
    }
}
