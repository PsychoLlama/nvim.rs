#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

//! The decisions the streaming unpacker makes, separated from the buffers it
//! makes them about: the parse stages and the shapes a message may have.

use crate::types::api::MESSAGE_TYPE_NOTIFICATION;
use core::ffi::c_int;

// Parse stages. The unpacker resumes mid-message whenever the stream runs
// out, so its position is one of these plus the byte offset it stopped at.

/// The stream is not msgpack-rpc and the channel is finished.
pub(crate) const INVALID: c_int = -1;

/// Between messages: expecting `[type, ...]`.
pub(crate) const HEADER: c_int = 0;
/// A response's error slot, which is followed by its result.
pub(crate) const RESPONSE_ERROR: c_int = 1;
/// A request's arguments, a notification's arguments, or a response's
/// result — whatever the header left to read.
pub(crate) const BODY: c_int = 2;

/// A `redraw` notification's batch, as far as the UI client's decoder reads
/// it.
pub(crate) const REDRAW: c_int = 10;
/// The arguments of one of its events, which that decoder leaves to the tree
/// parser.
pub(crate) const REDRAW_ARGS: c_int = 11;

/// Whether a message header of `array_length` elements may carry this type.
///
/// Three elements means a notification and nothing else; four means a request
/// or a response. Anything else has already been rejected by the caller.
pub fn header_shape_is_valid(array_length: usize, message_type: u32) -> bool {
    if array_length == 3 {
        message_type == MESSAGE_TYPE_NOTIFICATION as u32
    } else {
        message_type < MESSAGE_TYPE_NOTIFICATION as u32
    }
}

/// The longest method name the header parser will look at. A longer one
/// is treated as a decoding failure rather than an unknown method.
pub(crate) const METHOD_NAME_MAX: u32 = 100;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_shapes() {
        // [2, method, args]
        assert!(header_shape_is_valid(3, 2));
        assert!(!header_shape_is_valid(3, 0));
        assert!(!header_shape_is_valid(3, 1));
        // [0, id, method, args] and [1, id, error, result]
        assert!(header_shape_is_valid(4, 0));
        assert!(header_shape_is_valid(4, 1));
        assert!(!header_shape_is_valid(4, 2));
        assert!(!header_shape_is_valid(4, 3));
    }
}
