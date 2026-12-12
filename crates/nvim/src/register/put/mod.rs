//! `do_put` -- `p`, `P`, `gp`, `gP`, `]p`, `[p` and `zp`.
//!
//! The driver here does four things in order: work out what text is being
//! put, get it into a shape the three inserters can use, save for undo, and
//! then hand off by motion type:
//!
//! | register | where |
//! | --- | --- |
//! | blockwise | [`block`] |
//! | charwise, one line | [`lines`]'s `charwise_one_line` |
//! | charwise over several lines, or linewise | [`lines`]'s `multiline` |
//!
//! Two of the sources are not registers at all. `".` is handled by
//! [`put_last_insert`], which does not put anything: it stuffs an Insert-mode
//! command into the read buffer, because the last insert is *keys*, not text.
//! And a computed register (`"%`, `":`, `"=`, ...) is turned into one line
//! of its own -- `"=` being the exception, since its result may hold
//! newlines and has to be split.
//!
//! A put holds its lines as a share of the register's (see `RegLines`): the
//! splices below send `on_bytes`/`on_lines` callbacks, which may write the
//! very register being put, and the put goes on with the text it started
//! with.

#![forbid(unsafe_code)]

use crate::cstr;
use crate::ex_docmd::cmdmod_has;
use crate::mbyte::Codepoint;
use crate::mbyte::c_cluster_len;
use crate::message_fmt::msg_cstr;
use crate::narrow::len_as_int;
use crate::normal::defs::MotionType;
use crate::register::defs::RegLines;
use crate::semsg;
use crate::types::Key;
use crate::winlayer::{Buf, Win};
use core::ffi::{c_int, c_uint};

use super::*;
use crate::normal::{exec_stuffed, set_visual_active, visual_active, visual_mode};

use self::autocmd::{PutText, has_put_event, put_do_autocmd};
use crate::input::{
    begin_stuff_capture, end_stuff_capture, stuff_readbuf_len, without_stuff_capture,
};
use crate::keycodes::SpecialKey;

mod autocmd;
mod block;
mod lines;

/// The state a put carries between its phases.
///
/// `kind`, `width` and `lines` are the text being put, which may come from a
/// real register or from a computed one.
#[derive(Debug)]
pub(crate) struct Put {
    /// `FORWARD` for `p`, `BACKWARD` for `P`. A `PUT_LINE_SPLIT` or
    /// `PUT_LINE_FORWARD` put rewrites it to `FORWARD`.
    dir: c_int,
    count: c_int,
    /// The `PUT_*` set.
    flags: PutFlags,
    /// 'virtualedit', read once because it does not change under the put.
    ve_flags: c_uint,

    kind: MotionType,
    width: c_int,
    lines: RegLines,

    /// Lines the put added, for `msgmore` and `mark_adjust`.
    nr_lines: i32,
    /// Where a `PUT_LINE_SPLIT` broke the cursor line, for the extmark
    /// splice.
    split_pos: ColNr,
}

/// `".p` -- putting the last inserted text.
///
/// Nothing is put directly. The register holds the *keys* of the last
/// insert, newlines and all, so the only way to reproduce it is to re-enter
/// Insert mode and replay them: this stuffs a command into the read buffer
/// and executes it before returning.
fn put_last_insert(dir: Direction, mut count: c_int, flags: PutFlags, ve_flags: c_uint) {
    let non_linewise_vis = visual_active() && !visual_mode().is_line();

    // A Visual selection is replaced (`c`); `PUT_LINE` opens its own line
    // below, so it inserts at the start of it.
    let command_start_char = Key::ascii(if non_linewise_vis {
        b'c'
    } else if flags & PUT_LINE != 0 {
        b'i'
    } else if dir == FORWARD {
        b'a'
    } else {
        b'i'
    });

    // TextPutPre/TextPutPost report the keys stuffed below.
    let has_textput_events = has_put_event(false) || has_put_event(true);
    if has_textput_events {
        begin_stuff_capture();
    }

    if flags & PUT_LINE != 0 {
        // Open the line with a black-hole `:put _`, so that 'autoindent'
        // does not reach the text. It is stuffed ahead of the insert rather
        // than run now, and is not part of the text the autocommands see.
        without_stuff_capture(|| {
            stuff_readbuf_char(Key::from(SpecialKey::Command));
            stuff_readbuf_len(if dir == FORWARD { b"put _" } else { b"put! _" });
            stuff_readbuf_char(Key::CAR);
        });

        stuff_readbuf_char(command_start_char);
        while count > 0 {
            let _ = stuff_inserted(Key::NUL, 1, count != 1);
            if count != 1 {
                // `<CR>` then CTRL-U, to take off the indent 'autoindent'
                // would add. CTRL-U on its own would go back to the
                // previous line under 'nobackspace'-`eol`, so it is given
                // a space to consume. One stuffing, so that the
                // autocommands see it as part of the text.
                stuff_readbuf_len(b"\n \x15");
            }
            count -= 1;
        }
    } else {
        let _ = stuff_inserted(command_start_char, count, false);
    }

    // The text goes in only when the stuffed keys run, at the end, so
    // TextPutPost follows TextPutPre straight away.
    for post in [false, true] {
        if has_put_event(post) {
            put_do_autocmd(RegName::LAST_INSERTED, PutText::LastInsert, post, dir);
        }
    }
    if has_textput_events {
        end_stuff_capture();
    }

    // The text is not in yet, so the cursor cannot be moved past it here;
    // motion commands stuffed after the insert do it instead.
    if flags & PUT_CURSEND != 0 {
        if flags & PUT_LINE != 0 {
            stuff_readbuf(b"j0");
        } else {
            // Stuffing `l` would ring the bell at the end of a line, so
            // only do it when the cursor can actually move right:
            // 'virtualedit' allows it, or the cursor is neither at the
            // end of the line nor one past the end of the last line. The
            // last case is a Visual put over a selection reaching past
            // the end of the line, which joins the line below.
            let (one_past_line, eol) = with_cursor_text(|rest| {
                let one_past_line = cstr::byte_at(rest, 0) == 0;
                let eol = !one_past_line && cstr::byte_at(rest, c_cluster_len(rest)) == 0;
                (one_past_line, eol)
            });
            let ve_allows =
                ve_flags == OPT_VE_FLAG_ALL as c_uint || ve_flags == OPT_VE_FLAG_ONEMORE as c_uint;
            let eof =
                Buf::current().line_count() == Win::current().cursor().lnum() && one_past_line;
            if ve_allows || !(eol || eof) {
                stuff_readbuf_char(Key::ascii(b'l'));
            }
        }
    } else if flags & PUT_LINE != 0 {
        stuff_readbuf(b"g'[");
    }

    // Save the cursor position now (though no text), so that `u` after
    // `".p` restores it.
    if command_start_char.is('a') {
        let lnum = Win::current().cursor().lnum();
        if u_save(lnum, lnum + 1).is_err() {
            return;
        }
    }

    // Execute the stuffed keys here: the put resolves within the current
    // command.
    exec_stuffed(None);
}

/// The cursor line from the cursor on, as a C string reads it: empty past the
/// end.
fn with_cursor_text<R>(f: impl FnOnce(&[u8]) -> R) -> R {
    let win = Win::current();
    let mut lines = win.buffer().lines();
    let line = lines.line(win.cursor().lnum());
    let col = usize::try_from(win.cursor().col()).unwrap_or(0);
    f(line.get(col..).unwrap_or_default())
}

/// The length of the character under the cursor, its composing characters
/// included; 0 at the end of the line.
fn cursor_char_len() -> ColNr {
    with_cursor_text(|rest| ColNr::try_from(c_cluster_len(rest)).unwrap_or(ColNr::ZERO))
}

/// Where a put's text came from, for TextPutPost.
enum PutSource<'a> {
    /// A computed register's value, before `"=` split it.
    Computed(XString),
    /// The register the caller handed over.
    Given(&'a YankReg),
    /// The register the name resolved to.
    Register(Reg),
}

/// What TextPutPre/TextPutPost report for a computed register's `text`.
///
/// For `"=` that is only its first line, charwise: upstream splits the value
/// in place by writing a NUL over each `\n` and reports the string that
/// leaves.
fn computed_text(regname: RegName, text: &[u8]) -> PutText<'_> {
    if regname == b'=' {
        let first = text.split(|&b| b == b'\n').next().unwrap_or_default();
        return PutText::Computed(first);
    }
    PutText::Computed(text)
}

/// Split a `"=` result into lines at each `\n`.
///
/// Answers the lines and whether a trailing newline made the register
/// linewise.
fn split_expr_result(insert_string: &XString) -> (Vec<XString>, MotionType) {
    // Each line is its own string now, so the walk is one pass over the
    // bytes rather than upstream's count-then-fill over one allocation it
    // punched NULs into.
    let mut y_type = MotionType::CharWise;
    let mut lines: Vec<XString> = Vec::new();
    let mut rest: &[u8] = insert_string;
    loop {
        match rest.iter().position(|&b| b == b'\n') {
            None => {
                lines.push(XString::from_bytes(rest));
                break;
            }
            Some(at) => {
                lines.push(XString::from_bytes(&rest[..at]));
                rest = &rest[at + 1..];
                // A trailing newline makes the register linewise.
                if rest.is_empty() {
                    y_type = MotionType::LineWise;
                    break;
                }
            }
        }
    }
    (lines, y_type)
}

impl Put {
    /// `p`/`P` in Visual mode over a linewise register: break the cursor line
    /// in two so that the text goes *between* the halves.
    ///
    /// Answers false when undo could not be saved.
    fn split_current_line(&mut self) -> bool {
        if u_save_cursor().is_err() {
            return false;
        }
        let lnum = Win::current().cursor().lnum();
        let col = usize::try_from(Win::current().cursor().col()).unwrap_or(0);
        let (split, tail) = {
            let mut lines = Buf::current().lines();
            let line = lines.line(lnum);
            // The second half starts after the cursor's character for `p`,
            // at it for `P`.
            let mut split = col;
            if self.dir == FORWARD && cstr::byte_at(&line, col) != 0 {
                split += c_cluster_len(&line[col..]);
            }
            (split, XString::from_bytes(&line[split..]))
        };
        // Kept for the extmark_splice() the multiline put emits.
        self.split_pos = ColNr::try_from(split).unwrap_or(ColNr::MAX);
        let _ = ml_append_terminated(lnum, tail.as_bytes_with_nul(), false);

        // The head of the line stays where it is, cut short at the split.
        // The line is re-read because `ml_append` may have moved it.
        let head = XString::from_bytes(&Buf::current().lines().line(lnum)[..split]);
        let _ = ml_replace_owned(lnum, head);
        self.nr_lines += 1;
        self.dir = FORWARD;

        let lnum = Win::current().cursor().lnum();
        buf_updates_send_changes(Buf::current(), lnum, 1, 1);
        true
    }

    /// Save for undo and put the cursor where the text goes.
    ///
    /// Answers false when undo could not be saved.
    fn save_for_undo(&self) -> bool {
        if self.kind == MotionType::BlockWise {
            let mut lnum = Win::current().cursor().lnum() + len_as_int(self.lines.len()) + 1;
            lnum = lnum.min(Buf::current().line_count() + 1);
            // `lnum` is capped at one past the last line.
            return u_save(Win::current().cursor().lnum() - 1, lnum).is_ok();
        }

        if self.kind != MotionType::LineWise {
            return u_save_cursor().is_ok();
        }

        // Correct for a closed fold. The cursor must not move yet:
        // u_save() reads it.
        let cursor_lnum = Win::current().cursor().lnum();
        let mut lnum = if self.dir == BACKWARD {
            Win::current()
                .fold_first(cursor_lnum)
                .unwrap_or(cursor_lnum)
        } else {
            Win::current().fold_last(cursor_lnum)
        };
        if self.dir == FORWARD {
            lnum += 1;
        }
        // An empty buffer's one empty line is going to be replaced, so it
        // has to be part of what is saved.
        //
        let saved = if buf_is_empty(Buf::current()) {
            u_save(LineNr::ZERO, LineNr::new(2))
        } else {
            u_save(lnum - 1, lnum)
        };
        if saved.is_err() {
            return false;
        }
        Win::current()
            .cursor()
            .set_lnum(if self.dir == FORWARD { lnum - 1 } else { lnum });
        Buf::current().edit().b_op_start = Win::current().w_cursor(); // for mark_adjust()
        true
    }

    /// With 'virtualedit' "all", make the cursor a real position before the
    /// text goes in: break a tab into spaces, or pad out past the end of the
    /// line.
    fn make_room_for_virtualedit(&self) {
        if self.ve_flags != OPT_VE_FLAG_ALL as c_uint || self.kind != MotionType::CharWise {
            return;
        }
        if gchar_cursor() == TAB {
            let viscol = getviscol();
            // No spaces needed for `p` on the last position of a tab, or
            // `P` on the first.
            let splits_tab = if self.dir == FORWARD {
                Buf::current().tab_padding(viscol) != 1
            } else {
                Win::current().cursor().coladd() > 0
            };
            if splits_tab {
                coladvance_force(viscol);
            } else {
                Win::current().cursor().set_coladd(0);
            }
        } else if Win::current().cursor().coladd() > 0 || gchar_cursor() == Codepoint::NUL {
            let to = getviscol() + c_int::from(self.dir == FORWARD);
            coladvance_force(to);
        }
    }

    /// Put the text, now that it has been read: into a terminal, or as a
    /// block, a run of characters or whole lines, leaving the `'[`/`']`
    /// marks and the cursor where the put says. Returns early (with any
    /// message already out) when there is nothing to put or the line could
    /// not be split or saved for undo.
    fn run(&mut self, regname: RegName) {
        if Buf::current().terminal().is_some() {
            terminal_paste(&self.lines, self.count);
            return;
        }

        if self.kind == MotionType::LineWise {
            let split_failed = self.flags & PUT_LINE_SPLIT != 0 && !self.split_current_line();
            if split_failed {
                return;
            }
            if self.flags & PUT_LINE_FORWARD != 0 {
                // `p` over a Visual block puts the lines below the block.
                Win::current().set_w_cursor(Buf::current().b_visual().vi_end);
                self.dir = FORWARD;
            }
            Buf::current().set_b_op_start(Win::current().w_cursor());
            Buf::current().set_b_op_end(Win::current().w_cursor());
        }

        if self.flags & PUT_LINE != 0 {
            // `:put`, or `p` in Visual line mode.
            self.kind = MotionType::LineWise;
        }

        if self.lines.is_empty() {
            let display = transchar(Codepoint::from(regname.byte()));
            let name = if !regname.is_unnamed() {
                cstr::in_bytes(&display)
            } else {
                c"\""
            };
            let name = msg_cstr(name);
            semsg!("E353: Nothing in register {name}");
            return;
        }

        if !self.save_for_undo() {
            return;
        }
        self.make_room_for_virtualedit();

        let mut lnum = Win::current().cursor().lnum();
        let mut col = Win::current().cursor().col();

        if self.kind == MotionType::BlockWise {
            self.blockwise(lnum);
        } else {
            if self.kind == MotionType::CharWise {
                // For charwise text, FORWARD is BACKWARD on the next
                // character.
                if self.dir == FORWARD && gchar_cursor() != Codepoint::NUL {
                    let bytelen = cursor_char_len();
                    col += bytelen.get();
                    if !self.lines[0].is_empty() {
                        Win::current()
                            .cursor()
                            .set_col(Win::current().cursor().col() + bytelen.get());
                        Buf::current().edit().b_op_end.col += bytelen.get();
                    }
                }
                Buf::current().set_b_op_start(Win::current().w_cursor());
            } else if self.dir == BACKWARD {
                // Linewise: BACKWARD is FORWARD on the previous line.
                lnum -= 1;
            }
            let new_cursor = Win::current().w_cursor();

            if self.kind == MotionType::CharWise && self.lines.len() == 1 {
                self.charwise_one_line(lnum, col);
            } else {
                self.multiline(lnum, col, new_cursor);
            }
        }

        msgmore(self.nr_lines);
        Win::current().set_w_set_curswant(true);

        // Don't leave the cursor after the NUL.
        let len = get_cursor_line_len();
        if Win::current().cursor().col() > len {
            if self.ve_flags == OPT_VE_FLAG_ALL as c_uint {
                Win::current()
                    .cursor()
                    .set_coladd(Win::current().cursor().col() - len);
            }
            Win::current().cursor().set_col(len);
        }
    }
}

/// [`do_put`] of register `regname` at the cursor, which is first put back
/// on a line of the current buffer if it is not on one.
pub(crate) fn put_at_cursor(regname: RegName, dir: Direction, count: c_int, flags: PutFlags) {
    crate::cursor::check_cursor_lnum(Win::current());
    do_put(regname, None, dir, count, flags);
}

/// Put the contents of register `regname` into the text.
///
/// The caller must check that `regname` is valid, and the cursor must be on a
/// valid line. `reg` may be a register the caller already fetched --
/// Visual-mode replace does that, so that the text it just deleted is not
/// what gets put back.
///
/// `dir` is `BACKWARD` for `P` and `FORWARD` for `p`; `flags` is the `PUT_*`
/// set: `PUT_FIXINDENT` reindents (`]p`), `PUT_CURSEND` leaves the cursor
/// after the new text, `PUT_LINE` forces a linewise put (`:put`), and
/// `PUT_BLOCK_INNER` leaves a block's trailing spaces off.
///
/// May run the clipboard provider and, by way of `"=`, arbitrary Vimscript.
pub fn do_put(
    regname: RegName,
    reg: Option<&YankReg>,
    dir: Direction,
    count: c_int,
    flags: PutFlags,
) {
    let orig_start = Buf::current().b_op_start();
    let orig_end = Buf::current().b_op_end();
    let ve_flags = get_ve_flags(Win::current());

    // Remove any preinserted completion text (vim/vim#19329).
    if ins_compl_preinsert_effect() {
        ins_compl_delete(false);
    }

    // Defaults for the `'[` and `']` marks.
    Buf::current().set_b_op_start(Win::current().w_cursor());
    Buf::current().set_b_op_end(Win::current().w_cursor());

    if regname == b'.' && reg.is_none() {
        put_last_insert(dir, count, flags, ve_flags);
        return;
    }

    // A computed register becomes one line of its own. The register is only
    // read when the caller did not hand one over, and `"=` running Vimscript
    // is this function's own promise.
    let insert_string = match reg {
        Some(_) => None,
        None => match get_spec_reg(regname, true) {
            Some(None) => return, // nothing to put
            Some(Some(mut text)) => {
                // Read as the C string it was, to its first NUL.
                if let Some(nul) = text.iter().position(|&b| b == 0) {
                    text.truncate(nul);
                }
                Some(text)
            }
            None => None,
        },
    };

    if Buf::current().terminal().is_none() {
        // Saving for undo can run autocommands, which may write the register,
        // so it happens before the register is read.
        let lnum = Win::current().cursor().lnum();
        if u_save(lnum, lnum + 1).is_err() {
            return;
        }
    }

    let mut put = Put {
        dir,
        count,
        flags,
        ve_flags,
        kind: MotionType::CharWise,
        width: 0,
        lines: RegLines::NONE,
        nr_lines: 0,
        split_pos: ColNr::ZERO,
    };

    // Where the text came from, for TextPutPost to report.
    let source = if let Some(text) = insert_string {
        if regname == b'=' {
            // Only `"=` can produce more than one line.
            let (lines, kind) = split_expr_result(&text);
            put.kind = kind;
            put.lines = RegLines::new(lines);
        } else {
            put.lines = RegLines::new(vec![text.clone()]);
        }
        if has_put_event(false) {
            put_do_autocmd(regname, computed_text(regname, &text), false, dir);
        }
        PutSource::Computed(text)
    } else {
        if has_put_event(false) {
            // Before the text is read: an autocommand may write the
            // register, and what is put is what it holds afterwards.
            match reg {
                Some(reg) => put_do_autocmd(regname, PutText::Register(reg), false, dir),
                None => {
                    let reg = get_yank_register(regname, YREG_PASTE).snapshot();
                    put_do_autocmd(regname, PutText::Register(&reg), false, dir);
                }
            }
        }
        // Visual-mode replace may have handed us the register already, so
        // that the deleted text is not what comes back.
        let share = |reg: &YankReg| (reg.kind, reg.width, reg.lines.clone());
        match reg {
            Some(reg) => {
                (put.kind, put.width, put.lines) = share(reg);
                PutSource::Given(reg)
            }
            None => {
                let slot = get_yank_register(regname, YREG_PASTE);
                (put.kind, put.width, put.lines) = slot.read(share);
                PutSource::Register(slot)
            }
        }
    };

    put.run(regname);

    if cmdmod_has(CmdModFlags::LOCKMARKS) {
        Buf::current().set_b_op_start(orig_start);
        Buf::current().set_b_op_end(orig_end);
    }

    if has_put_event(true) {
        match source {
            PutSource::Computed(text) => {
                put_do_autocmd(regname, computed_text(regname, &text), true, dir);
            }
            PutSource::Given(reg) => put_do_autocmd(regname, PutText::Register(reg), true, dir),
            // The register as it is now, which the put's own callbacks may
            // have written.
            PutSource::Register(slot) => {
                let reg = slot.snapshot();
                put_do_autocmd(regname, PutText::Register(&reg), true, dir);
            }
        }
    }

    if Buf::current().terminal().is_none() {
        set_visual_active(false);
    }

    adjust_cursor_eol();
}
