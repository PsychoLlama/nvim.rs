//! `nvim_paste()` and `nvim_put()`: bulk text insertion.
//!
//! `nvim_paste` is the streaming one -- it takes a chunk and a phase, so a
//! paste can arrive in pieces and be undone as a unit -- and it defers to
//! the `vim.paste()` Lua handler.  `nvim_put` is the register-style
//! insertion instead, taking a whole array of lines and a motion type.

#![forbid(unsafe_code)]
use super::*;
use crate::api::private::helpers::{api_object_to_lines, api_try};
use crate::api::private::validate::{err_bad_number, err_bad_value};
use crate::guard::Suppress;
use crate::input::PastePhase;
use crate::lua::executor::LuaRetMode;
use crate::memory::XString;
use crate::normal::defs::MotionType;
use crate::normal::{set_visual_active, visual_active};
use crate::register::RegName;
use crate::register::defs::{PUT_CURSEND, RegLines};
use crate::winlayer::Buf;

/// Hand `data` to the `vim.paste()` Lua handler as one chunk of a paste.
///
/// `phase` is `-1` for a whole paste at once, or `1`/`2`/`3` for the first,
/// a middle and the last chunk of a streamed one. The answer is whether the
/// paste is still wanted: a handler that answers `false` cancels the rest,
/// and every later chunk is dropped until the next `-1` or `1`.
pub fn nvim_paste(
    channel_id: uint64_t,
    data: ApiString,
    crlf: Boolean,
    phase: Integer,
) -> Result<Boolean, Error> {
    // A handler that throws still ends the paste, and answers its error
    // once the bookkeeping below is done.
    let mut failure: Option<Error> = None;
    /// Whether the handler declined this paste: set until the next one
    /// starts, and what makes a later chunk a no-op.
    static CANCELLED: GlobalCell<bool> = GlobalCell::new(false);
    if !(-1..=3).contains(&phase) {
        return Err(err_bad_number(c"phase", phase));
    }
    let whole = phase == -1;
    let starting = whole || phase == 1;
    if starting {
        CANCELLED.set(false);
        buf_terminal_set_streamed_paste(Buf::current(), true);
    }
    if !CANCELLED.get() {
        let lines = string_to_array(&data, crlf);
        let args = vec![Object::array(lines), Object::integer(phase)];
        // The handler re-enters the editor through Lua.
        let rv = match nlua_exec(
            b"return vim.paste(...)",
            None,
            args.into(),
            LuaRetMode::NilBool,
        ) {
            Ok(value) => value,
            Err(e) => {
                failure = Some(e);
                Object::Nil
            }
        };
        let refused = rv.as_boolean() == Some(false);
        if failure.is_some() || refused {
            CANCELLED.set(true);
        }
        if whole || phase == 3 || CANCELLED.get() {
            buf_terminal_set_streamed_paste(Buf::current(), false);
        }
        // The paste is recorded for `.` even when the handler declined it,
        // so that the redo carries the same text.
        if !CANCELLED.get() && starting {
            paste_store(channel_id, PastePhase::Start, &[], crlf);
        }
        if !CANCELLED.get() {
            paste_store(channel_id, PastePhase::Chunk, data.as_bytes(), crlf);
        }
        if phase == 3 || phase == if CANCELLED.get() { 2 } else { -1 } {
            paste_store(channel_id, PastePhase::End, &[], crlf);
        }
    }
    let retval = !CANCELLED.get();
    if whole || phase == 3 {
        CANCELLED.set(false);
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(retval),
    }
}

/// Insert `lines` at the cursor the way a register paste would, `type_0`
/// naming the motion type (`""`, `"v"`, `"V"` or `"b"`). `lines` is a list
/// of lines or a String split the way `setreg()` splits one: a final NL
/// ends the last line, unless the paste is charwise.
pub fn nvim_put(
    mut lines: Object,
    type_0: ApiString,
    after: Boolean,
    follow: Boolean,
) -> Result<(), Error> {
    let mut reg = YankReg::EMPTY;
    if !prepare_yankreg_from_object(&mut reg, type_0.as_bytes()) {
        return Err(err_bad_value(c"type", type_0.as_cstr()));
    }
    let binary = matches!(reg.kind, MotionType::CharWise | MotionType::Unknown);
    let lines = api_object_to_lines(&mut lines, c"lines", false, binary)?;
    if lines.is_empty() {
        return Ok(());
    }
    let mut owned: Vec<XString> = Vec::with_capacity(lines.len());
    for item in &lines {
        let line = item
            .as_string()
            .expect("api_object_to_lines answers only Strings");
        // A NUL in an API string stands for a newline, as it does in every
        // buffer line.
        let text = line
            .as_bytes()
            .iter()
            .map(|&b| if b == 0 { b'\n' } else { b })
            .collect();
        owned.push(XString::from_vec(text));
    }
    reg.lines = RegLines::new(owned);
    finish_yankreg_from_object(&mut reg, false);
    let dir = if after { FORWARD } else { BACKWARD };
    let flags = if follow { PUT_CURSEND } else { 0 };
    api_try(|| {
        // `do_put` can leave Visual mode; the caller's is put back.
        let visual_was_active = visual_active();
        let silenced = Suppress::messages();
        do_put(RegName::BLACK_HOLE, Some(&reg), dir, 1, flags);
        drop(silenced);
        set_visual_active(visual_was_active);
    })
}
