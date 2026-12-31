//! Going to the position an entry names.
//!
//! [`qf_jump_newwin`] is the entry point. It picks the entry, finds a window
//! to show it in (`switchbuf.rs`), opens the buffer (`qf_jump_edit_buffer`),
//! moves the cursor (`qf_jump_goto_line`) and reports what it did
//! (`qf_jump_print_msg`).
//!
//! Every one of those steps can run autocommands, and an autocommand may
//! replace or free the very list being jumped through. So the entry is held
//! by position, the list by its slot, and the list's identity, its change
//! tick and the entry's presence are re-checked after each step;
//! [`Jumped::Aborted`] is what says the list must not be written back to at
//! all.

#![forbid(unsafe_code)]

use super::*;
use crate::charset::{ptr2cells_at, skip};
use crate::ex_cmds::{EcmdFlags, edit_buffer_number};
use crate::ex_docmd::cmdmod_tab;
use crate::insert::BeginlineOpts;
use crate::mbyte::cluster_len;
use crate::memline::Lines;
use crate::message::msg_keep_text;
use crate::option::defs::ShmFlag;
use crate::search::search_forward_keep;
use crate::types::Handle;
use crate::window::SplitFlags;
use crate::winlayer::prev_window;
use core::ffi::{CStr, c_char, c_int, c_uint};
use i18n::tr;

/// What became of one jump.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Jumped {
    /// Went there.
    Done,
    /// Could not; the current entry should go back to what it was.
    Restore,
    /// The entry names no file, so there was nowhere to go — but the walk
    /// still counts, or `:cnext` would stick on it forever.
    Nowhere,
    /// An autocommand replaced or freed the list.
    Aborted,
}

/// The list a jump step started on, to check it against afterwards.
#[derive(Debug)]
struct Started {
    qfl: Qfl,
    curlist: c_int,
    changedtick: c_int,
}

impl Started {
    fn now(qi: Qi) -> Started {
        let qfl = qi.current_slot();
        Started {
            qfl,
            curlist: qi.current(),
            changedtick: qfl.changedtick(),
        }
    }

    /// Whether the list is still the one the step started on, and still
    /// holds entry `at`. Reports E925 or E926 when it is not.
    fn still_current(&self, at: usize) -> Result<(), Failed> {
        let qi = self.qfl.stack();
        if self.curlist == qi.current()
            && self.changedtick == self.qfl.changedtick()
            && is_qf_entry_present(&self.qfl.read(), at)
        {
            return Ok(());
        }
        emsg_list_changed(self.qfl.kind());
        Err(Failed)
    }
}

/// Open the file (or help file) entry `at` names in the current window.
fn qf_jump_edit_buffer(
    qi: Qi,
    at: usize,
    forceit: bool,
    prev_winid: c_int,
    opened_window: &mut bool,
) -> Jumped {
    let started = Started::now(qi);
    let (kind, save_qfid) = (started.qfl.kind(), started.qfl.id());
    let (entry_kind, fnum) = {
        let list = started.qfl.read();
        let entry = &list.entries[at];
        let out = (entry.kind, entry.fnum);
        drop(list);
        out
    };

    let opened = if entry_kind == 1 {
        // A help file: `do_ecmd` sets 'buftype', `readfile` sets
        // 'readonly'.
        if !can_abandon(Buf::current(), forceit) {
            no_write_message();
            return Jumped::Restore;
        }
        // Set the previous context mark when going to another buffer, like
        // `buflist_getfile` does for a normal file (vim 9.2.1359).
        if fnum != Some(Buf::current().handle()) {
            setpcmark();
        }
        let oldwin = (prev_winid == Win::current().handle().get()).then(|| Win::current().id());
        edit_buffer_number(
            fnum,
            LineNr::ONE,
            EcmdFlags::HIDE | EcmdFlags::SET_HELP,
            oldwin,
        )
        .is_ok()
    } else {
        match escape_winfixbuf(qi, fnum, forceit, opened_window) {
            None => return Jumped::Restore,
            Some(false) => false,
            Some(true) => buflist_getfile(
                fnum,
                LineNr::ONE,
                GETF_SETMARK | GETF_SWITCH,
                c_int::from(forceit),
            )
            .is_ok(),
        }
    };

    // For a location list, the window it belongs to may be gone.
    if kind == QFLT_LOCATION
        && win_by_id(prev_winid).is_none()
        && Win::current().w_llist() != Some(qi.id())
    {
        emsg(gettext(c"E924: Current window was closed"));
        *opened_window = false;
        return Jumped::Aborted;
    }
    if kind == QFLT_QUICKFIX && !qflist_valid(None, save_qfid) {
        emsg(gettext(E_QUICKFIX_LIST_CHANGED));
        return Jumped::Aborted;
    }
    if started.still_current(at).is_err() {
        return Jumped::Aborted;
    }
    if opened {
        Jumped::Done
    } else {
        Jumped::Restore
    }
}

/// Get out of a `'winfixbuf'` window, so that another buffer can be opened
/// at all.
///
/// Answers `None` when the jump must be given up straight away, and
/// otherwise whether the window will take the buffer. A window that is
/// still `'winfixbuf'` reports E1513 but does not return early: the
/// autocommands that got us here may have changed the list, and the caller
/// has to notice that.
fn escape_winfixbuf(
    qi: Qi,
    fnum: Option<Handle>,
    forceit: bool,
    opened_window: &mut bool,
) -> Option<bool> {
    if forceit || !Win::current().wo_wfb() || Some(Buf::current().handle()) == fnum {
        return Some(true);
    }
    if qi.kind() == QFLT_LOCATION {
        // A location list cannot split or reassign its window.
        qf_emsg(E_WINFIXBUF_CANNOT_GO_TO_BUFFER);
        return None;
    }
    // Try the previously used window, if it can take another buffer.
    let usable = prev_window()
        .filter(|p| win_valid(p.id()) && !p.wo_wfb() && !buf_is_quickfix(p.buffer_or_none()));
    if let Some(prev) = usable {
        win_goto(prev);
    }
    if !Win::current().wo_wfb() {
        return Some(true);
    }
    // Split off a window, which is 'nowinfixbuf'.
    if win_split(0, SplitFlags::NONE).is_ok() {
        *opened_window = true;
    }
    if !Win::current().wo_wfb() {
        return Some(true);
    }
    // The split failed, or autocommands set 'winfixbuf' again or sent
    // us to another window that has it.
    qf_emsg(E_WINFIXBUF_CANNOT_GO_TO_BUFFER);
    Some(false)
}

/// Where an entry sends the cursor, copied out of the list before the
/// cursor moves: a search can print, and printing can run user code.
#[derive(Debug)]
struct Position {
    lnum: LineNr,
    col: c_int,
    viscol: c_char,
    pattern: Option<Vec<u8>>,
}

/// Put the cursor on the position an entry names: its line and column, or
/// wherever its search pattern matches.
fn qf_jump_goto_line(position: &Position) {
    if let Some(pattern) = &position.pattern {
        // Search from before the first line, and stay put if the
        // pattern is not there any more.
        let save_cursor = Win::current().w_cursor();
        Win::current().cursor().set_lnum(LineNr::ZERO);
        if !search_forward_keep(pattern) {
            Win::current().set_w_cursor(save_cursor);
        }
        return;
    }

    // A line number of 0 means the entry names no line.
    if position.lnum > LineNr::ZERO {
        Win::current()
            .cursor()
            .set_lnum(position.lnum.min(Buf::current().line_count()));
    }
    if position.col <= 0 {
        beginline(BeginlineOpts::WHITE | BeginlineOpts::FIX);
        return;
    }
    Win::current().cursor().set_coladd(0);
    if c_int::from(position.viscol) == 1 {
        let col = screen_col_to_idx(position.col - 1);
        Win::current().cursor().set_col(col);
    } else {
        Win::current()
            .cursor()
            .set_col(ColNr::new(position.col - 1));
    }
    Win::current().set_w_set_curswant(true);
    check_cursor(Win::current());
}

/// The byte index in the cursor line of zero-based screen column `vcol`.
///
/// A tab always counts as 8 columns, matching the column numbers compilers
/// report for the "%v" item of 'errorformat', whatever 'tabstop' the buffer
/// has (vim 9.2.0547).
fn screen_col_to_idx(vcol: c_int) -> ColNr {
    let mut lines = Lines::current();
    let line = lines.line(Win::current().cursor().lnum());
    let mut at = 0;
    let mut col = 0;
    while at < line.len() && col < vcol {
        if line[at] == b'\t' {
            col += 8 - col % 8;
        } else {
            col += ptr2cells_at(&line[at..]);
        }
        if col > vcol {
            break;
        }
        at += cluster_len(&line[at..]);
    }
    drop(line);
    ColNr::from_index(at)
}

/// Say which entry of how many the jump landed on, and what it said.
fn qf_jump_print_msg(qi: Qi, qf_index: c_int, at: usize, old_curbuf: Buf, old_lnum: LineNr) {
    if MSG_SCROLLED.get() == 0 {
        Win::current().update_topline();
        if MUST_REDRAW.get() != 0 {
            let _ = update_screen();
        }
    }
    // Copied out: building the text runs nothing, but showing it can. A
    // redraw can run user code too, so the entry may have gone.
    let (count, cleared, types, text) = {
        let stack = qi.read();
        let qfl = stack.current_list();
        let Some(entry) = qfl.entries.get(at) else {
            return;
        };
        let out = (
            qfl.count(),
            entry.cleared,
            qf_types(c_int::from(entry.kind), entry.nr),
            entry.text.clone(),
        );
        drop(stack);
        out
    };
    let deleted = if cleared {
        gettext(c" (line deleted)")
    } else {
        c""
    };
    let head = tr!(
        "({} of {}){}{}: ",
        qf_index,
        count,
        deleted.to_string_lossy(),
        types.to_string_lossy()
    );
    let mut line = head.into_bytes();
    // The message itself, without leading whitespace or newlines.
    qf_fmt_text(&mut line, skip::past_white(&text));
    line.push(0);
    let line = CStr::from_bytes_until_nul(&line).expect("terminated above");

    // Overwrite rather than scroll when 'shortmess' holds "O" — but
    // print the whole message when the jump did not actually move.
    let old_msg_scroll = MSG_SCROLL.get();
    if Buf::current_or_none() == Some(old_curbuf) && Win::current().cursor().lnum() == old_lnum {
        MSG_SCROLL.set(c_int::from(true));
    } else if (MSG_SCROLLED.get() == 0 || p_ch() == 0 && MSG_SCROLLED.get() == 1)
        && shortmess(ShmFlag::OVERALL)
    {
        MSG_SCROLL.set(c_int::from(false));
    }
    msg_ext_set_kind(c"quickfix");
    msg_keep_text(line, 0);
    MSG_SCROLL.set(old_msg_scroll);
}

/// Find a window to show entry `at` in, when the jump starts from a
/// quickfix or location list window.
fn qf_jump_open_window(qi: Qi, at: usize, newwin: bool, opened_window: &mut bool) -> Jumped {
    let started = Started::now(qi);

    // A `:helpgrep` entry wants a help window.
    if started.qfl.read().entries[at].kind == 1
        && (!buf_is_help(Win::current().buffer_or_none()) || cmdmod_tab() != 0)
        && jump_to_help_window(qi, newwin, opened_window).is_err()
    {
        return Jumped::Restore;
    }
    if started.still_current(at).is_err() {
        return Jumped::Aborted;
    }

    if buf_is_quickfix(Buf::current_or_none()) && !*opened_window {
        let fnum = started.qfl.read().entries[at].fnum;
        if fnum.is_none() {
            return Jumped::Nowhere;
        }
        if qf_jump_to_usable_window(fnum, newwin, opened_window).is_err() {
            return Jumped::Restore;
        }
    }
    if started.still_current(at).is_err() {
        return Jumped::Aborted;
    }
    Jumped::Done
}

/// Open entry `at`'s file, go to its position, and say so.
#[allow(clippy::too_many_arguments)]
fn qf_jump_to_buffer(
    qi: Qi,
    qf_index: c_int,
    at: usize,
    forceit: bool,
    prev_winid: c_int,
    opened_window: &mut bool,
    openfold: bool,
    print_message: bool,
) -> Jumped {
    // Held, not re-derived: `qf_jump_edit_buffer` below runs autocommands
    // that can wipe this buffer, and everything downstream only compares it.
    let old_curbuf = Buf::current();
    let old_lnum = Win::current().cursor().lnum();

    if qi.read().current_list().entries[at].fnum.is_some() {
        let edited = qf_jump_edit_buffer(qi, at, forceit, prev_winid, opened_window);
        if edited != Jumped::Done {
            return edited;
        }
    }
    // Staying in the same buffer still sets the previous-context mark.
    if Buf::current_or_none() == Some(old_curbuf) {
        setpcmark();
    }
    let position = {
        let stack = qi.read();
        let entry = &stack.current_list().entries[at];
        let position = Position {
            lnum: entry.lnum,
            col: entry.col,
            viscol: entry.viscol,
            pattern: entry.pattern.as_ref().map(|p| p.to_vec()),
        };
        drop(stack);
        position
    };
    qf_jump_goto_line(&position);
    if FDO_FLAGS.get() & OPT_FDO_FLAG_QUICKFIX as c_uint != 0 && openfold {
        fold_open_cursor();
    }
    if print_message {
        qf_jump_print_msg(qi, qf_index, at, old_curbuf, old_lnum);
    }
    Jumped::Done
}

/// Jump to an entry, reusing a window where possible.
pub(crate) fn qf_jump(qi: Qi, dir: c_int, errornr: c_int, forceit: bool) {
    qf_jump_newwin(qi, dir, errornr, forceit, false);
}

/// `qf_jump(NULL, 0, 0, FALSE)`: go to the current entry of the quickfix
/// list, as `-q` asks at startup.
pub fn qf_jump_to_current() {
    qf_jump(Qi::global(), 0, 0, false);
}

/// Jump to an entry.
///
/// `dir` is `FORWARD`/`BACKWARD` to move `errornr` entries, or
/// `FORWARD_FILE`/`BACKWARD_FILE` to move that many *files*; with `dir` 0,
/// `errornr` names the entry to go to, and 0 redisplays the current one.
/// `forceit` allows abandoning a changed buffer, and `newwin` always splits
/// a new window.
pub(crate) fn qf_jump_newwin(qi: Qi, dir: c_int, errornr: c_int, forceit: bool, newwin: bool) {
    if qi.is_empty() || qi.read().current_list().is_empty() {
        qf_emsg(E_NO_ERRORS);
        return;
    }
    // A copy of 'switchbuf', to put back if the jump empties it: the split
    // path below clears the option so that the *next* entry does not split
    // again, and the option owning nothing is how that is recognised.
    let old_swb = (!P_SWB.is_unset()).then(|| P_SWB.get());
    let old_swb_flags = SWB_FLAGS.get();
    // Getting the file may reset it.
    let old_key_typed = KEY_TYPED.get();

    let busy = QuickfixBusy::hold();
    let qfl = qi.current_slot();
    let old_cursor = qfl.cursor();
    let old_index = qfl.index();
    let mut qf_index = old_index;
    let found = qf_get_entry(&qfl.read(), errornr, dir, &mut qf_index);
    if found == Err(NoEntry::NoMoreItems) {
        emsg(gettext(E_NO_MORE_ITEMS));
    }

    // Which entry the list should be left pointing at. `None` means the
    // list is not ours to write to any more.
    let mut settle = Some((old_cursor, old_index));
    if let Ok(at) = found {
        qfl.edit().index = qf_index;
        qfl.edit().cursor = at;
        settle = Some((at, qf_index));

        // No need to print the message when the quickfix window shows it.
        let print_message = !qf_win_pos_update(qi, old_index);
        let prev_winid = Win::current().handle();
        let names_a_file = qfl.read().entries[at].fnum.is_some();
        let mut opened_window = false;

        match qf_jump_open_window(qi, at, newwin, &mut opened_window) {
            // No window could be found. A window opened on the way is
            // deliberately left open, as upstream does.
            Jumped::Restore => settle = Some((old_cursor, old_index)),
            Jumped::Aborted => settle = None,
            // The entry named no file: stay on it, so that the next
            // `:cnext` moves past it.
            Jumped::Nowhere => {}
            Jumped::Done => {
                let jumped = qf_jump_to_buffer(
                    qi,
                    qf_index,
                    at,
                    forceit,
                    prev_winid.get(),
                    &mut opened_window,
                    old_key_typed,
                    print_message,
                );
                if jumped != Jumped::Done {
                    if opened_window {
                        let _ = win_close(Win::current(), true, false);
                    }
                    if jumped == Jumped::Aborted {
                        settle = None;
                    } else if names_a_file {
                        // The file would not open — it was readonly and
                        // something had been changed, say. Put the
                        // current entry back where it was.
                        settle = Some((old_cursor, old_index));
                    }
                }
            }
        }
    }
    if let Some((cursor, index)) = settle {
        qfl.edit().cursor = cursor;
        qfl.edit().index = index;
    }

    // Put 'switchbuf' back, unless an autocommand or a modeline changed
    // it meanwhile -- in which case it owns a value of its own.
    if P_SWB.is_unset() {
        P_SWB.restore(old_swb);
        SWB_FLAGS.set(old_swb_flags);
    }
    drop(busy);
}

/// Jump to the first entry of the list with the given id, after making that
/// list current again.
pub(crate) fn qf_jump_first(qi: Qi, save_qfid: c_uint, forceit: bool) {
    if qf_restore_list(qi, save_qfid).is_err() || check_can_set_curbuf_forceit(forceit).is_err() {
        return;
    }
    // Autocommands may have cleared the list.
    if !qi.read().current_list().is_empty() {
        qf_jump(qi, 0, 0, forceit);
    }
}
