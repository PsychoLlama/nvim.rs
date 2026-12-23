//! `json_decode()` as the editor calls it: the [`codec`] crate's decoder,
//! with its refusal shown to the user.

#![forbid(unsafe_code)]

use crate::message_fmt::emsg_text;
use crate::types::{Failed, TypVal};

/// Decode `bytes` of JSON into `result`, which is left alone when they hold
/// none. `Err` once the refusal has been reported.
pub fn json_decode_string(bytes: &[u8], result: &mut TypVal) -> Result<(), Failed> {
    match codec::json::decode(bytes) {
        Ok(decoded) => {
            result.overwrite(decoded);
            Ok(())
        }
        Err(refusal) => {
            emsg_text(refusal.to_string());
            Err(Failed)
        }
    }
}
