//! `string()`, `:echo`, `json_encode()` and `msgpackdump()` as the editor
//! calls them: the [`codec`] crate's encoders, with what they refuse or
//! complain about shown to the user.

#![forbid(unsafe_code)]

use core::ffi::CStr;

use codec::text::{Complaint, Rendered};
use codec::{Refused, json, msgpack, text};
use i18n::gettext;

use crate::memory::ThinCString;
use crate::message::{emsg, internal_error};
use crate::message_fmt::emsg_text;
use crate::msgpack_rpc::packer::PackerBuffer;
use crate::types::TypVal;

/// Say that a container holds itself.
fn emsg_self_reference() {
    emsg(gettext(
        c"E724: unable to correctly dump variable with self-referencing container",
    ));
}

/// Say what `rendered` complains about, and answer its text. `converter` is
/// what an internal error blames.
fn reported(rendered: Rendered, converter: &CStr) -> Vec<u8> {
    for complaint in &rendered.complaints {
        match complaint {
            Complaint::SelfReference => emsg_self_reference(),
            Complaint::NullFunction => internal_error(c"string(): NULL function name"),
            Complaint::Unset => internal_error(converter),
        }
    }
    debug_assert!(!rendered.complaints.contains(&Complaint::Unset));
    rendered.bytes
}

/// The string representation of `tv`, quoted so `eval()` can read it back.
pub(crate) fn tv2string_bytes(tv: &TypVal) -> Vec<u8> {
    reported(
        text::string(tv),
        c"_typval_encode_string_convert_one_value()",
    )
}

/// `tv2string_bytes` as an owned C string.
pub fn encode_tv2string(tv: &TypVal) -> ThinCString {
    ThinCString::from_vec(tv2string_bytes(tv))
}

/// The string representation of `tv` as `:echo` displays it — no quotes.
pub(crate) fn tv2echo_bytes(tv: &TypVal) -> Vec<u8> {
    reported(text::echo(tv), c"_typval_encode_echo_convert_one_value()")
}

/// `tv2echo_bytes` as an owned C string.
pub fn encode_tv2echo(tv: &TypVal) -> ThinCString {
    ThinCString::from_vec(tv2echo_bytes(tv))
}

/// `tv` as JSON, or an empty string once the refusal has been reported.
pub fn encode_tv2json(tv: &TypVal) -> ThinCString {
    let encoded = json::encode(tv, c"encode_tv2json() argument");
    if encoded.self_reference {
        emsg_self_reference();
    }
    let text = encoded.text.unwrap_or_else(|refused| {
        match refused {
            Refused::Unset => internal_error(c"_typval_encode_json_convert_one_value()"),
            Refused::Sink(why) => {
                emsg_text(why.to_string());
            }
        }
        Vec::new()
    });
    ThinCString::from_vec(text)
}

/// Pack `tv` into `packer`, answering whether the whole value went; the
/// reason it did not has been reported.
///
/// `objname` names the value in any error message.
pub fn encode_vim_to_msgpack(packer: &mut PackerBuffer, tv: &TypVal, objname: &CStr) -> bool {
    let packed = msgpack::encode(packer, tv, objname);
    match &packed {
        Ok(()) => {}
        Err(Refused::Unset) => internal_error(c"_typval_encode_msgpack_convert_one_value()"),
        Err(Refused::Sink(why)) => {
            emsg_text(why.to_string());
        }
    }
    packed.is_ok()
}
