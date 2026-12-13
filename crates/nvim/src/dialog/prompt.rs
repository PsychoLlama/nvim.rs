//! The ways nvim asks the user something outside the normal input loop: a
//! yes/no question ([`ask_yesno`]), a number ([`prompt_for_input`]) or a
//! single key ([`prompt_for_key`]), all through one cmdline prompt.
//!
//! None of these goes through `vgetc().code()`, which would sync undo and consume
//! mapped characters; the price is that typeahead is ignored. The raw
//! keystroke reader they sit beside upstream, `get_keystroke`, is input's
//! ([`crate::input::get_keystroke`]).

#![forbid(unsafe_code)]

use crate::ui::ui_call_busy_stop;
use crate::ui::{MOUSE_COMMAND, ui_mouse_has};

use crate::cmdexpand::defs::ExpandContext;
use crate::drawscreen::state::CMDLINE_ROW;
use crate::ex_getln::getcmdline_prompt;
use crate::guard::{Keys, Suppress};
use crate::highlight_group::HLF_R;
use crate::mbyte::char_at;
use crate::memory::XString;
use crate::message::IOSIZE;
use crate::message::msg_put_ascii;
use crate::message::set_keep_msg;
use crate::message::state::{KEEP_MSG, KEEP_MSG_HL_ID, MSG_ROW, MSG_SCROLLED, NEED_WAIT_RETURN};
use crate::mouse::setmouse;
use crate::os::cshim::gettext;
use crate::state::mode::STATE;
use crate::types::{Callback, Key};
use crate::ui::state::UI_MESSAGES;
use crate::ui::{ui_flush, ui_has};
use crate::{cstr, formatted};
use core::ffi::{CStr, c_int};

/// The unset callback, as `CALLBACK_NONE`.
const CALLBACK_NONE: Callback = Callback::None;

/// Ask for a `y` or an `n`, with `str` (already translated) as the question;
/// it is always followed by `" (y/n)?"` and repeated until one of the two —
/// or `CTRL-C`, which answers `n` — is typed. Answers whether it was `y`.
pub(crate) fn ask_yesno(question: &CStr) -> bool {
    let save_state = STATE.get();
    let no_prompt = Suppress::wait_return();

    // The question, owned by this frame: upstream builds it in the shared
    // `IObuff`, which `prompt_for_input` writes again. The room is that
    // buffer's.
    let fmt = gettext(c"%s (y/n)?");
    let prompt = cstr::owned(&formatted!(IOSIZE as usize, fmt.to_bytes(), question));

    let yes = loop {
        // Same highlighting as for wait_return().
        let r = prompt_for_key(&prompt, HLF_R);
        if r.is('y') {
            break true;
        }
        if r.is('n') {
            break false;
        }
        if r == Key::CTRL_C || r == Key::ESC {
            if !ui_has(UI_MESSAGES) {
                msg_put_ascii(b'n');
            }
            break false;
        }
    };

    NEED_WAIT_RETURN.set(MSG_SCROLLED.get() != 0);
    drop(no_prompt);
    STATE.set(save_state);
    setmouse();
    yes
}

/// Ask the user for input through a cmdline prompt.
///
/// [`prompt_for_input`] for a number from a list on screen, which a mouse
/// click may pick instead of a typed number: `mouse_used` says which.
pub(crate) fn prompt_for_number(mouse_used: &mut bool) -> c_int {
    prompt_for_input(None, 0, Some(mouse_used))
}

/// Ask for a number; `mouse_used`, when given, lets the user click a number
/// instead of typing it. No `prompt` gets the default "type a number"
/// wording, which depends on `mouse_used`. An empty or cancelled answer is 0.
pub(crate) fn prompt_for_input(
    prompt: Option<&CStr>,
    hl_id: c_int,
    mouse_used: Option<&mut bool>,
) -> c_int {
    prompt_line(prompt, hl_id, false, mouse_used)
        .map_or(0, |resp| crate::charset::atoi(resp.as_cstr().to_bytes()))
}

/// Ask with `prompt` and answer after a single key press: the key, or
/// `ESC` when there was no command line to read it from.
pub(crate) fn prompt_for_key(prompt: &CStr, hl_id: c_int) -> Key {
    // One key is one character, multibyte or not: upstream answers the
    // first *byte* through a signed `char`, which `do_dialog` drops as a
    // special key whenever the hotkey is not ASCII.
    prompt_line(Some(prompt), hl_id, true, None).map_or(Key::ESC, |resp| {
        Key::from_code(char_at(resp.as_cstr().to_bytes()))
    })
}

/// The prompt both of the above read through.
fn prompt_line(
    prompt: Option<&CStr>,
    hl_id: c_int,
    one_key: bool,
    mouse_used: Option<&mut bool>,
) -> Option<XString> {
    // A copy: the prompt's own messages replace the kept one.
    let kmsg = KEEP_MSG.with(Clone::clone);

    let prompt = match prompt {
        Some(prompt) => prompt,
        // Only when 'mouse' covers command-line mode: a click is offered
        // only where it can be made.
        None if mouse_used.is_some() && ui_mouse_has(MOUSE_COMMAND) => {
            gettext(c"Type number and <Enter> or click with the mouse (q or empty cancels): ")
        }
        None => gettext(c"Type number and <Enter> (q or empty cancels): "),
    };

    CMDLINE_ROW.set(MSG_ROW.get());
    ui_call_busy_stop(); // show the cursor, e.g. if a prompt interrupts :write
    ui_flush();

    // Don't map prompt input, but do allow special keys.
    let raw_key = Keys::unmapped_with_codes();
    let resp = getcmdline_prompt(
        None,
        Some(prompt),
        hl_id,
        ExpandContext::Nothing,
        None,
        CALLBACK_NONE,
        one_key,
        mouse_used,
    );
    drop(raw_key);

    if let Some(kmsg) = kmsg {
        set_keep_msg(Some(kmsg.as_cstr()), KEEP_MSG_HL_ID.get());
    }
    resp
}
