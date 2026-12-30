//! The command-line window (`q:`, `q/`, `'cedit'`) and the locks that keep
//! the text from changing under a command line.
//!
//! The window itself is an ordinary buffer and window that
//! `vim._core.cmdwin` opens and closes; this side keeps only the record of
//! which buffer it is (`CMDWIN_TYPE`/`CMDWIN_BUF`, set by
//! `nvim__cmdwin_set`) and the three calls into that module: open (deferred
//! from `c_CTRL-F` until the command line has unwound), confirm and cancel.

#![forbid(unsafe_code)]

use super::*;
use crate::buffer::buf_is_cmdwin;
use crate::cstr;
use crate::keycodes::SpecialKey;
use crate::lua::executor::nlua_call_typval;
use crate::mbyte::Codepoint;
use crate::option::defs::OptError;
use crate::winlayer::{Buf, windows};
use core::ffi::CStr;

/// True when the text must not be changed and we cannot switch to another
/// window or buffer — editing the command line, and the like.
pub fn text_locked() -> bool {
    if expr_map_locked() {
        return true;
    }
    TEXTLOCK.get() != 0
}

/// Report a command that is not allowed while the text is locked.
pub fn text_locked_msg() {
    emsg(gettext(get_text_locked_msg()));
}

/// The message [`text_locked_msg`] gives.
pub fn get_text_locked_msg() -> &'static CStr {
    E_TEXTLOCK
}

/// Check for text, window or buffer locked; report and answer true if it is.
pub fn text_or_buf_locked() -> bool {
    if text_locked() {
        text_locked_msg();
        return true;
    }
    curbuf_locked()
}

/// Check `CURBUF->b_ro_locked` and `ALLBUF_LOCK`; report and answer true if
/// either is set.
pub fn curbuf_locked() -> bool {
    if Buf::current().b_ro_locked() > 0 {
        emsg(gettext(E_CANNOT_EDIT_OTHER_BUF));
        return true;
    }
    allbuf_locked()
}

/// Check `ALLBUF_LOCK`; report and answer true if it is set.
pub fn allbuf_locked() -> bool {
    if ALLBUF_LOCK.get() > 0 {
        emsg(gettext(
            c"E811: Not allowed to change buffer information now",
        ));
        return true;
    }
    false
}

/// Zero the command-line state at startup.
pub fn cmdline_init() {
    CCLINE.set(CMDLINE_INFO_INIT);
}

/// `'cedit'`: empty, or a key that is not a printable character.
pub fn validate_cedit(args: &OptSet) -> Result<(), OptError> {
    let value = args
        .os_newval
        .as_string()
        .expect("the table installs this callback on a string option only")
        .as_bytes();
    if !value.is_empty() {
        let n = string_to_key(value);
        if n == 0 || cells::is_printable(Codepoint::new(n)) {
            return Err(E_INVARG.into());
        }
    }
    Ok(())
}

/// `'cedit'` changed: re-derive the key that opens the command-line window.
pub fn did_set_cedit(_args: &mut OptSet) -> Result<(), OptError> {
    derive_cedit_key();
    Ok(())
}

/// The `'cedit'` key itself, for the startup sweep, which has no option
/// frame to hand a callback.
pub(crate) fn derive_cedit_key() {
    if p_cedit(CStr::is_empty) {
        CEDIT_KEY.set(None);
    } else {
        // The option names the key the way `'wildchar'` does: by its code.
        let n = p_cedit(|value| string_to_key(value.to_bytes()));
        CEDIT_KEY.set(Some(Key::from_raw(n)));
    }
}

/// Call `vim._core.cmdwin.<action>()`, with the command line's type, text
/// and 1-based cursor column when `line` gives them.
fn cmdwin_invoke(action: &str, line: Option<(u8, &[u8], c_int)>) {
    let args: Vec<TypVal> = match line {
        Some((firstc, text, pos)) => vec![
            TypVal::string_from(&[firstc]),
            TypVal::string_from(text),
            TypVal::Number(VarNumber::from(pos) + 1),
        ],
        None => Vec::new(),
    };
    nlua_call_typval("vim._core.cmdwin", action, &args, None);
}

/// Call `vim._core.cmdwin.<action>()` (`confirm`, `cancel`), synchronously.
pub(crate) fn cmdwin_do_action(action: &str) {
    cmdwin_invoke(action, None);
}

/// `c_CTRL-F`: schedule the command-line window to open on this command
/// line once the command line has unwound, and answer CTRL-C so that it
/// does.
///
/// The open is a deferred main-loop event, neither synchronous (the command
/// line is still being read) nor `vim.schedule` (which could run in the
/// middle of typeahead). The line is captured and then emptied, so that
/// abandoning it adds nothing to the history; confirming or cancelling in
/// the window feeds it back.
pub(crate) fn open_cmdwin() -> Key {
    // Not while the text is locked or a password is typed.
    if text_locked() || CMDLINE_STAR.get() > 0 {
        beep_flush();
        return Key::from(SpecialKey::Ignore);
    }
    // Already open in this tab page (`vim._core.cmdwin` refuses it too; this
    // saves scheduling it).
    if cmdwin_in_curtab() {
        beep_flush();
        return Key::from(SpecialKey::Ignore);
    }
    // Not for the expression register or `input()`: there is no way back
    // into those.
    let firstc = get_cmdline_type();
    if !matches!(firstc, b':' | b'/' | b'?') {
        beep_flush();
        return Key::from(SpecialKey::Ignore);
    }

    let cc = Cc::current();
    let pos = cc.cmdpos();
    let text = if cc.in_use() {
        cstr::until_nul(&cc.bytes()).to_vec()
    } else {
        Vec::new()
    };
    if cc.in_use() {
        cc.set_text(&[]);
    }
    cc.set_cmdpos(0);

    eventloop::schedule_deferred_job(Box::new(move || {
        cmdwin_invoke("open", Some((firstc, &text, pos)));
    }));
    Key::CTRL_C
}

/// True when the current buffer is the cmdwin's and no command line is being
/// edited.
pub fn is_in_cmdwin() -> bool {
    buf_is_cmdwin(Buf::current_or_none()) && get_cmdline_type() == 0
}

/// True when the cmdwin's buffer is shown in the current tab page.
pub(crate) fn cmdwin_in_curtab() -> bool {
    let Some(cmdwin_buf) = CMDWIN_BUF.get() else {
        return false;
    };
    windows().any(|w| w.buffer_or_none().map(Buf::id) == Some(cmdwin_buf))
}
