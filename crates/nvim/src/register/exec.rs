//! Recording a register, and replaying one.
//!
//! [`do_record`] is `q`: it turns recording on, and on the second `q` moves
//! what `get_recorded` collected into the register (appending for an
//! uppercase name).
//!
//! Replay is the other half, and the thing to know about it is that
//! **[`do_execreg`] does not run anything**: it stuffs the register's text
//! into the typeahead buffer so that the normal-mode loop reads it as if
//! typed. That is why the register is pushed *backwards*, why an interrupted
//! `@` leaves the rest of it queued, and why [`put_reedit_in_typebuf`] has to
//! re-enter Insert mode by queueing an `i`. [`insert_reg`] is CTRL-R in Insert
//! mode and [`cmdline_paste_reg`] CTRL-R on the command line; both go through
//! the read buffer rather than the typeahead one.

#![forbid(unsafe_code)]
use crate::keycodes::{SpecialKey, key_escape};
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::charset::skip;
use crate::cstr::{self, until_nul};
use crate::input::Remap;
use crate::mbyte::Codepoint;
use crate::mbyte::char_count;
use crate::mcursor::mc_ins_cascading;
use crate::normal::defs::MotionType;
use crate::register::defs::RegLines;
use crate::types::{Failed, Key};
use crate::winlayer::{Buf, Win};
use core::ffi::c_int;

use super::*;
use crate::normal::visual_active;

/// Put `p` in register `regname` as a single charwise line, appending for an
/// uppercase name.
fn stuff_yank(regname: RegName, p: XString) -> Result<(), Failed> {
    if !regname.is_unnamed() && !regname.is_valid(true) {
        return Err(Failed);
    }
    if regname == b'_' {
        return Ok(()); // the black hole just drops it
    }

    get_yank_register(regname, YREG_YANK).write(|reg| {
        if is_append_register(regname) && reg.lines.is_set() {
            // Append to the register's last line rather than replacing it.
            // An unset register has no lines, and a set one at least one --
            // except one the provider set to none, which the append then
            // starts.
            let lines = reg.lines.lines_mut();
            match lines.last_mut() {
                Some(last) => last.push_bytes(&p),
                None => lines.push(p),
            }
        } else {
            reg.clear();
            reg.lines = RegLines::new(vec![p]);
            reg.kind = MotionType::CharWise;
        }
        reg.timestamp = reg_write_time();
    });
    Ok(())
}

/// Build the `v:event` dictionary RecordingLeave sees, and fire the event.
///
/// `contents` is what was recorded, with its `K_SPECIAL` escaping already
/// undone. Runs arbitrary autocommands.
fn fire_recording_leave(regname: RegName, contents: &XString) {
    let mut save_v_event = SaveVEvent {
        sve_did_save: false,
        sve_hashtab: DictTab::new(),
    };
    let dict = get_v_event(&mut save_v_event);
    let _ = dict
        .edit()
        .add_str(b"regcontents", Some(contents.as_cstr()));
    let name = [regname.byte(), 0];
    let _ = dict.edit().add_str(b"regname", Some(cstr::in_bytes(&name)));
    dict.edit().set_keys_readonly();
    apply_autocmds(
        AutoEvent::RecordingLeave,
        None,
        None,
        false,
        Buf::current_or_none(),
    );
    restore_v_event(dict, &mut save_v_event);
}

/// `q`: start recording into the register key `c` names, or stop and store
/// what was recorded.
///
/// Answers `Err` for an invalid register name, or when the recording
/// produced nothing.
pub fn do_record(c: Key) -> Result<(), Failed> {
    /// Which register the recording in progress goes into; kept across
    /// the two calls because `REG_RECORDING` is cleared before the store.
    static REGNAME: GlobalCell<RegName> = GlobalCell::new(RegName::UNNAMED);

    if REG_RECORDING.get() == 0 {
        // Start recording. A letter or a digit, and `"` -- note that
        // this is *not* `is_literal_register`, which also takes `*`/`+`.
        let Some(c) = register_name(c).filter(|&c| c.byte().is_ascii_alphanumeric() || c == b'"')
        else {
            return Err(Failed);
        };
        REG_RECORDING.set(c);
        REGNAME.set(c);
        apply_autocmds(
            AutoEvent::RecordingEnter,
            None,
            None,
            false,
            Buf::current_or_none(),
        );
        // After the autocommand, so a highlight it sets (ModeMsg) shows.
        showmode();
        return Ok(());
    }

    // Stop recording.
    let mut recorded = get_recorded();
    let unescaped = unescape_k_special_in_place(&mut recorded);
    recorded.truncate(unescaped);
    let p = XString::from_vec(recorded);
    // The autocommands this fires are the ones the caller allows.
    fire_recording_leave(REGNAME.get(), &p);
    REG_RECORDED.set(REG_RECORDING.get());
    REG_RECORDING.set(RegName::UNNAMED);
    if p_ch() == 0 || ui_has(UI_MESSAGES) {
        showmode();
    } else {
        // Clear the "recording @a" message.
        msg(c"", 0);
    }
    // Recording into a register must not move `""`.
    let old_y_previous = Y_PREVIOUS.get();
    let retval = stuff_yank(REGNAME.get(), p);
    Y_PREVIOUS.set(old_y_previous);
    retval
}

/// Queue `s` in the typeahead buffer so that it is read back as if typed.
///
/// `esc` escapes `K_SPECIAL` and turns mapping off; `colon` wraps the text in
/// `:` and `<CR>` so that it runs as an Ex command line. `s` is read as a C
/// string, to its first NUL.
fn put_in_typebuf(s: &[u8], esc: bool, colon: bool, silent: bool) -> Result<(), Failed> {
    let mut retval = Ok(());
    put_reedit_in_typebuf(silent);

    // Pushed backwards: the `<CR>` first, then the text, then the `:`.
    if colon {
        retval = ins_typebuf(b"\n", Remap::No, 0, true, silent);
    }
    if retval.is_ok() {
        let text = until_nul(s);
        let escaped;
        let p: &[u8] = if esc {
            escaped = escape_k_special(text);
            &escaped
        } else {
            text
        };
        let remap = if esc { Remap::No } else { Remap::Yes };
        retval = ins_typebuf(p, remap, 0, true, silent);
    }
    if colon && retval.is_ok() {
        retval = ins_typebuf(b":", Remap::No, 0, true, silent);
    }
    retval
}

/// Queue whatever will re-enter Insert mode, so that a register replayed from
/// Insert mode returns there afterwards.
///
/// `RESTART_EDIT` holds the mode as a key: `i`/`a`/`R`, or `V` for Virtual
/// Replace, which is two keys.
fn put_reedit_in_typebuf(silent: bool) {
    if RESTART_EDIT.get().is_nul() {
        return;
    }
    // A `<Cmd>` running the command that restarts the mode: typed keys
    // would land in the text when the register already ended in Insert
    // mode (vim 9.2.0415).
    let restart = RESTART_EDIT.get();
    let cmd: &[u8] = if restart.is('R') {
        b"startr\r"
    } else if restart.is('V') {
        b"startg\r"
    } else if restart.is('A') {
        b"start!\r"
    } else {
        b"starti\r"
    };
    let mut buf = key_escape(Key::from(SpecialKey::Command)).to_vec();
    buf.extend_from_slice(cmd);
    buf.push(0);
    let queued = ins_typebuf(&buf, Remap::No, 0, true, silent);
    if queued.is_ok() {
        RESTART_EDIT.set(Key::NUL);
    }
}

/// Join the line at `*idx` with the `\`-continuation lines in front of it.
///
/// The register is replayed backwards, so this walks *up* from `*idx` to the
/// first line that is not a continuation, concatenates the run, and leaves
/// `*idx` at that first line. A `"\ ` line is a comment inside a continuation
/// and contributes nothing. `*idx` must be above 0 and a line of `lines`.
fn execreg_line_continuation(lines: &[XString], idx: &mut usize) -> Vec<u8> {
    let mut cmd_start = *idx;
    debug_assert!(cmd_start > 0);
    let cmd_end = cmd_start;

    // Find the first line of the run.
    loop {
        cmd_start -= 1;
        if cmd_start == 0 {
            break;
        }
        let p = skip::past_white(&lines[cmd_start]);
        if cstr::byte_at(p, 0) != b'\\' && !is_continuation_comment(p) {
            break;
        }
    }

    // Then concatenate it, dropping each continuation's leading `\`.
    let mut joined = Vec::<u8>::new();
    joined.extend_from_slice(&lines[cmd_start]);
    for line in &lines[cmd_start + 1..=cmd_end] {
        let p = skip::past_white(line);
        if cstr::byte_at(p, 0) == b'\\' {
            joined.extend_from_slice(&p[1..]);
        }
    }
    *idx = cmd_start;
    joined
}

/// Whether `p` is a `"\ ` line -- a comment inside a `\`-continuation.
fn is_continuation_comment(p: &[u8]) -> bool {
    p.starts_with(b"\"\\ ")
}

/// Queue the *contents* of register `regname` in the typeahead buffer, so
/// that the main loop reads it as if typed.
///
/// `colon` wraps every line in `:`/`<CR>`, which is what `:@a` wants; `addcr`
/// adds a final `<CR>` even to a charwise register; `silent` keeps the
/// queued text out of `'showcmd'`.
pub fn do_execreg(regname: RegName, colon: bool, addcr: bool, silent: bool) -> Result<(), Failed> {
    let mut regname = regname;
    if regname == b'@' {
        // `@@` repeats the last `@`.
        if EXECREG_LASTC.get() == 0 {
            emsg(gettext(c"E748: No previously used register"));
            return Err(Failed);
        }
        regname = EXECREG_LASTC.get();
    }
    if regname == b'%' || regname == b'#' || !regname.is_valid(false) {
        emsg_invreg(Codepoint::from(regname.byte()));
        return Err(Failed);
    }
    EXECREG_LASTC.set(regname);

    if regname == b'_' {
        return Ok(()); // black hole: nothing to do
    }

    if regname == b':' {
        // The last command line, re-run. Control characters have to be
        // escaped with CTRL-V or the typeahead buffer would act on them.
        let Some(last) = LAST_CMDLINE.with(Clone::clone) else {
            emsg(gettext(E_NOLASTCMD));
            return Err(Failed);
        };
        NEW_LAST_CMDLINE.set(None);
        let p = escaped_with(
            &last,
            b"\x01\x02\x03\x04\x05\x06\x07\x08\t\n\x0B\x0C\r\x0E\x0F\x10\x11\x12\x13\x14\x15\x16\x17\x18\x19\x1A\x1B\x1C\x1D\x1E\x1F",
            Key::CTRL_V.as_byte().expect("CTRL-V is a byte"),
            false,
        );
        // A Visual-mode `@:` re-applies to the *current* selection, so
        // drop the `'<,'>` the command line was recorded with.
        let text = match p.strip_prefix(b"'<,'>") {
            Some(rest) if visual_active() => rest,
            _ => &p[..],
        };
        return put_in_typebuf(text, true, true, silent);
    }

    if regname == b'=' {
        // Evaluating the expression register runs Vimscript, which this
        // function's own caller allows.
        let Some(p) = get_expr_line() else {
            return Err(Failed);
        };
        return put_in_typebuf(&p, true, colon, silent);
    }

    if regname == b'.' {
        let Some(p) = get_last_insert_save() else {
            emsg(gettext(E_NOINSTEXT));
            return Err(Failed);
        };
        return put_in_typebuf(&p, false, colon, silent);
    }

    // A share of the register's lines: queueing them runs nothing, but the
    // borrow of the store stays as short as the rule says.
    let reg = get_yank_register(regname, YREG_PASTE).snapshot();
    if !reg.lines.is_set() {
        return Err(Failed);
    }
    let lines = reg.lines.as_slice();
    let remap = if colon { Remap::No } else { Remap::Yes };
    put_reedit_in_typebuf(silent);

    // The typeahead buffer is a stack, so the register goes in last line
    // first.
    let mut retval = Ok(());
    let mut i = lines.len();
    while i > 0 {
        i -= 1;
        // A linewise register, and every line of a charwise one but the
        // last, is followed by a newline.
        let nl_failed = (reg.kind == MotionType::LineWise || i < lines.len() - 1 || addcr)
            && ins_typebuf(b"\n", remap, 0, true, silent).is_err();
        if nl_failed {
            return Err(Failed);
        }

        let line = &lines[i];
        let joined;
        let mut text: &[u8] = line;
        if colon && i > 0 {
            // A `\`-continued Ex command has to be joined back up before
            // it is queued; `i` is moved to the first line of the run.
            let p = skip::past_white(until_nul(line));
            if cstr::byte_at(p, 0) == b'\\' || is_continuation_comment(p) {
                joined = execreg_line_continuation(lines, &mut i);
                text = &joined;
            }
        }
        // Escaping reads the text as a C string, to its first NUL.
        let escaped = escape_k_special(text);
        retval = ins_typebuf(&escaped, remap, 0, true, silent);
        retval?;
        if colon && ins_typebuf(b":", remap, 0, true, silent).is_err() {
            return Err(Failed);
        }
    }
    REG_EXECUTING.set(if regname.is_unnamed() {
        RegName::QUOTE
    } else {
        regname
    });
    PENDING_END_REG_EXECUTING.set(false);
    retval
}

/// CTRL-R in Insert mode: queue register `regname` in the read buffer.
///
/// `literally_arg` inserts the text as-is rather than as if typed; a register
/// whose contents are always literal ([`is_literal_register`]) forces it.
/// `reg` may be a register already fetched by the caller. May run arbitrary
/// Vimscript.
pub fn insert_reg(
    regname: RegName,
    reg: Option<&YankReg>,
    literally_arg: bool,
) -> Result<(), Failed> {
    let literally = literally_arg || is_literal_register(regname);

    // A register may be a long list of lines; let CTRL-C out.
    os_breakcheck();
    if GOT_INT.get() {
        return Err(Failed);
    }
    if !regname.is_unnamed() && !regname.is_valid(false) {
        return Err(Failed);
    }

    if regname == b'.' {
        // The last insert is re-inserted rather than stuffed, so that it
        // can be repeated.
        return stuff_inserted(Key::NUL, 1, true);
    }

    // Reading a special register may run Vimscript, which the caller allows.
    if let Some(arg) = get_spec_reg(regname, true) {
        let Some(arg) = arg else {
            return Err(Failed);
        };
        stuffescaped(&arg, literally);
        return Ok(());
    }

    // The register as it is now: each `"-` line below goes in through a
    // put, which may run code that writes it.
    let reg = match reg {
        Some(reg) => reg.clone(),
        None => get_yank_register(regname, YREG_PASTE).snapshot(),
    };
    if !reg.lines.is_set() {
        return Err(Failed);
    }
    let lines = reg.lines.as_slice();
    // Put, not stuffed: redo holds `<C-R>x` instead of the literal text.
    // The small-delete register always (Replace mode's stack and the redo
    // stay right); during a multicursor insert cascade also a one-line
    // named or unnamed register, which is each cursor's own.
    let byte = regname.byte();
    let put = reg.kind == MotionType::CharWise
        && (regname == b'-'
            || (mc_ins_cascading()
                && lines.len() == 1
                && (byte.is_ascii_alphanumeric() || byte == b'"')));
    for (i, line) in lines.iter().enumerate() {
        if put {
            let mut dir = BACKWARD;
            if STATE.get() & REPLACE_FLAG != 0 {
                // Saves the cursor line for undo.
                u_save_cursor()?;
                // As many characters as the register's first line holds, as
                // a C string reads it.
                let count = char_count(until_nul(&lines[0]));
                let _ = del_chars(c_int::try_from(count).unwrap_or(c_int::MAX), 1);
                let curpos = Win::current().w_cursor();
                if oneright().is_err() {
                    dir = FORWARD;
                }
                Win::current().set_w_cursor(curpos);
            }
            redo_append_char(Key::ctrl(b'R'));
            redo_append_char(register_key(regname));
            // `do_put` takes the text from the register `regname` names; it
            // may run Vimscript, which the caller allows.
            do_put(regname, None, dir, 1, PUT_CURSEND);
        } else {
            stuffescaped(line, literally);
            if reg.kind == MotionType::LineWise || i < lines.len() - 1 {
                stuff_readbuf_char(Key::ascii(b'\n'));
            }
        }
    }
    Ok(())
}

/// CTRL-R on the command line: insert register `regname` there.
pub fn cmdline_paste_reg(regname: RegName, literally_arg: bool, remcr: bool) -> bool {
    let literally = literally_arg || is_literal_register(regname);
    let reg = get_yank_register(regname, YREG_PASTE).snapshot();
    if !reg.lines.is_set() {
        return false;
    }
    let lines = reg.lines.as_slice();
    for (i, line) in lines.iter().enumerate() {
        cmdline_paste_str(line.as_cstr(), literally);
        // Add a <CR> between lines, unless the caller is going to.
        if i < lines.len() - 1 && !remcr {
            cmdline_paste_str(c"\r", literally);
        }
        os_breakcheck();
        if GOT_INT.get() {
            return false;
        }
    }
    true
}
