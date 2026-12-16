//! Showing formatted messages: the Rust-side face of the message.rs entry
//! points.
//!
//! A call site writes [`semsg!`] or [`smsg!`] with a *Rust* format string,
//! which is checked against its arguments at compile time and doubles as the
//! msgid: `nvim-i18n` has the text in the user's language, and what is here
//! is each way of showing it. A message that is suppressed is never
//! formatted, which is why it arrives as a closure.
//!
//! # What is left of the C dialect
//!
//! The `vim_snprintf` formatter ([`format_into`](crate::strings::format_into))
//! stays: `printf()`, `:echo`'s formatting and the `'statusline'` evaluator
//! hand it format strings that are *data*, not literals, and those are its
//! floor. The `_c` message macros that used to sit on top of it are gone.
#![forbid(unsafe_code)]

use crate::message::{
    MSG_IOBUFF_LEN, SEMSG_ERRBUF_LEN, SEMSG_MULTILINE_ERRBUF_LEN, emsg, emsg_multiline_text,
    emsg_not_now, msg, msg_keep_text, msg_schedule_semsg_text, swmsg_text,
};
use core::ffi::{CStr, c_int};
pub(crate) use logmsg::arg::{
    BytesDisplay, CDisplay, msg_addr, msg_bytes, msg_bytes_opt, msg_cstr, msg_cstr_opt, to_bytes,
};
use std::ffi::CString;

// ---------------------------------------------------------------------------
// Reporting

/// The formatted message as the C string the message layer takes, truncated
/// where the C wrapper's scratch buffer truncated it.
///
/// `capacity` is that buffer's size, terminator included. An interior NUL from an
/// argument ends the message there, as it did in the C caller.
pub(crate) fn to_message(text: String, capacity: usize) -> CString {
    let mut bytes = to_bytes(&text);
    if let Some(nul) = bytes.iter().position(|&b| b == 0) {
        bytes.truncate(nul);
    }
    bytes.truncate(capacity - 1);
    CString::new(bytes).unwrap_or_default()
}

/// `semsg()`: format and report an error. Skipped, unformatted, when errors
/// are suppressed -- which is why the message arrives as a closure.
#[doc(hidden)]
pub(crate) fn report_emsg(message: impl FnOnce() -> String) -> bool {
    if emsg_not_now() {
        return true;
    }
    emsg(&to_message(message(), SEMSG_ERRBUF_LEN))
}

/// Report an already-formatted message as an error: [`semsg!`] for a caller
/// that built the text somewhere else, typically because two call sites share
/// the reporting but not the message.
pub(crate) fn emsg_text(text: String) -> bool {
    report_emsg(|| text)
}

/// `semsg_multiline()`: [`report_emsg`] keeping embedded newlines, reported
/// under the `ext_messages` kind `kind`.
#[doc(hidden)]
pub(crate) fn report_emsg_multiline(kind: &CStr, message: impl FnOnce() -> String) -> bool {
    if emsg_not_now() {
        return true;
    }
    emsg_multiline_text(&to_message(message(), SEMSG_MULTILINE_ERRBUF_LEN), kind)
}

/// `msg_schedule_semsg()`: hand the formatted error to the main loop, for a
/// caller that cannot show one where it is.
#[doc(hidden)]
pub(crate) fn report_schedule_emsg(message: impl FnOnce() -> String) {
    msg_schedule_semsg_text(&to_message(message(), MSG_IOBUFF_LEN), false);
}

/// [`report_schedule_emsg`] keeping embedded newlines.
#[doc(hidden)]
pub(crate) fn report_schedule_emsg_multiline(message: impl FnOnce() -> String) {
    msg_schedule_semsg_text(&to_message(message(), MSG_IOBUFF_LEN), true);
}

/// `smsg()`: show a formatted message with the given highlight id.
#[doc(hidden)]
pub(crate) fn report_msg(hl_id: c_int, message: impl FnOnce() -> String) -> bool {
    msg(&to_message(message(), MSG_IOBUFF_LEN), hl_id)
}

/// `smsg_keep()`: [`report_msg`], keeping the message displayed.
#[doc(hidden)]
pub(crate) fn report_msg_keep(hl_id: c_int, message: impl FnOnce() -> String) -> bool {
    msg_keep_text(&to_message(message(), MSG_IOBUFF_LEN), hl_id)
}

/// `swmsg()`: show a formatted warning, `hl` selecting `'warningmsg'`
/// highlighting.
#[doc(hidden)]
pub(crate) fn report_warning(hl: bool, message: impl FnOnce() -> String) {
    swmsg_text(&to_message(message(), MSG_IOBUFF_LEN), hl);
}

// ---------------------------------------------------------------------------
// The macros

/// `semsg()`: report a formatted error. Evaluates to `bool`, `true` when the
/// message was output or errors are suppressed.
#[macro_export]
macro_rules! semsg {
    ($($arg:tt)*) => {
        ::i18n::__message!($crate::message_fmt::report_emsg, $($arg)*)
    };
}

/// `siemsg()`: report a formatted *internal* error. Same effect as
/// [`semsg!`] -- the name is the intent.
#[macro_export]
macro_rules! siemsg {
    ($($arg:tt)*) => {{
        let _: bool = $crate::semsg!($($arg)*);
    }};
}

/// `semsg_multiline()`: report a formatted error of `ext_messages` kind
/// `kind`, keeping embedded newlines.
#[macro_export]
macro_rules! semsg_multiline {
    ($kind:expr, $($arg:tt)*) => {{
        let kind = $kind;
        ::i18n::__message!(
            |message| $crate::message_fmt::report_emsg_multiline(kind, message),
            $($arg)*
        )
    }};
}

/// `msg_schedule_semsg()`: report a formatted error from the main loop, for
/// callers that cannot show one where they are.
#[macro_export]
macro_rules! msg_schedule_semsg {
    ($($arg:tt)*) => {
        ::i18n::__message!($crate::message_fmt::report_schedule_emsg, $($arg)*)
    };
}

/// [`msg_schedule_semsg!`] keeping embedded newlines.
#[macro_export]
macro_rules! msg_schedule_semsg_multiline {
    ($($arg:tt)*) => {
        ::i18n::__message!($crate::message_fmt::report_schedule_emsg_multiline, $($arg)*)
    };
}

/// `swmsg()`: show a formatted warning, `hl` selecting `'warningmsg'`
/// highlighting.
#[macro_export]
macro_rules! swmsg {
    ($hl:expr, $($arg:tt)*) => {{
        let hl = $hl;
        ::i18n::__message!(|message| $crate::message_fmt::report_warning(hl, message), $($arg)*)
    }};
}

/// `smsg()`: show a formatted message with the given highlight id.
#[macro_export]
macro_rules! smsg {
    ($hl_id:expr, $($arg:tt)*) => {{
        let hl_id = $hl_id;
        ::i18n::__message!(|message| $crate::message_fmt::report_msg(hl_id, message), $($arg)*)
    }};
}

/// `smsg_keep()`: [`smsg!`], keeping the message displayed.
#[macro_export]
macro_rules! smsg_keep {
    ($hl_id:expr, $($arg:tt)*) => {{
        let hl_id = $hl_id;
        ::i18n::__message!(|message| $crate::message_fmt::report_msg_keep(hl_id, message), $($arg)*)
    }};
}

#[cfg(test)]
mod tests {
    use super::to_message;

    #[test]
    fn bytes_that_are_not_utf8_survive_the_round_trip() {
        // A file name vim would quote verbatim. `format_args!` can only carry
        // a `&str`, so the byte goes through as a private-use character and
        // comes back out of `to_message` as itself.
        let name = super::msg_bytes(b"caf\xe9.txt");
        let text = i18n::tr!("E484: Can't open file {name}");
        assert_eq!(
            to_message(text, 1025).to_bytes(),
            b"E484: Can't open file caf\xe9.txt"
        );
        // A byte that is not UTF-8 in the middle of text that is.
        let mixed = super::msg_bytes("\u{2026}\u{c2}".as_bytes());
        assert_eq!(
            to_message(i18n::tr!("{mixed}"), 1025).to_bytes(),
            "\u{2026}\u{c2}".as_bytes()
        );
    }

    #[test]
    fn a_message_is_cut_where_the_c_buffer_cut_it() {
        let long = "a".repeat(2000);
        assert_eq!(to_message(long, 1025).to_bytes().len(), 1024);
        // An argument's interior NUL ends the message, as it did in C.
        assert_eq!(to_message("a\0b".to_owned(), 1025).to_bytes(), b"a");
        // The cut lands on a character boundary rather than inside one.
        let wide = "é".repeat(600);
        let cut = to_message(wide, 1025);
        assert!(cut.to_bytes().len() <= 1024 && core::str::from_utf8(cut.to_bytes()).is_ok());
    }
}
