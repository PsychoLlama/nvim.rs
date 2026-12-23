//! Why a value has no JSON.

#![forbid(unsafe_code)]

use i18n::tr;
use logmsg::arg::msg_cstr;
use memory::ThinCString;

use crate::place::Place;

/// A value JSON cannot spell, or a string that cannot be JSON.
#[derive(Debug, thiserror::Error)]
pub enum EncodeError {
    #[error("{}", tr!("E474: Unable to represent NaN value in JSON"))]
    /// A NaN.
    Nan,
    #[error("{}", tr!("E474: Unable to represent infinity in JSON"))]
    /// An infinity.
    Infinity,
    #[error("{}", tr!("E474: Unable to convert EXT string to JSON"))]
    /// A msgpack extension value.
    ExtString,
    #[error("{}", tr!("E474: Invalid key in special dictionary"))]
    /// A special map's key that is not a string.
    InvalidKey,
    /// A byte that starts no UTF-8 character, quoting the string from it on.
    #[error(
        "{}",
        tr!(
            "E474: String \"{}\" contains byte that does not start any UTF-8 character",
            msg_cstr(.0.as_cstr())
        )
    )]
    BadUtf8(ThinCString),
    /// A UTF-16 surrogate spelled as UTF-8, quoting the string from it on.
    #[error(
        "{}",
        tr!(
            "E474: UTF-8 string contains code point which belongs to a surrogate pair: {}",
            msg_cstr(.0.as_cstr())
        )
    )]
    Surrogate(ThinCString),
    /// A function.
    #[error(
        "{}",
        tr!(
            "E474: Error while dumping {}, {}: attempt to dump function reference",
            .0.what(),
            .0.path()
        )
    )]
    Funcref(Box<Place>),
}

#[cfg(not(randomized_layout))]
const _: () = assert!(size_of::<EncodeError>() <= 16);
