//! Ex ranges: one address, the pair around a `,` or `;`, and the defaults a
//! command supplies when it was given none.
//!
//! An address is not always a line number. `cmd_addr_type` decides whether
//! it counts lines, windows, buffers, arguments, tab pages or quickfix
//! entries, and the same syntax means different things for each — `.` is
//! the current *window* for `:wincmd`, the current *buffer* for `:bdelete`
//! and the cursor line for `:print`. Every function here therefore has one
//! arm per address kind, and c2rust rendered those arms as bare numbers;
//! they are named now.
//!
//! Each function is a walk over the command line the caller owns, by
//! offset.
#![forbid(unsafe_code)]

use super::addrtype::{arglist_len, get_cmd_default_range, loaded_buffer_range};
use crate::cstr::byte_at;
use crate::ex_docmd::{CmdError, ex_msg, is_user_cmd};
use crate::mark::{MARK_ALL, MARK_BUF_LOCAL};
use crate::mark::{mark_check, mark_get, mark_get_visual, mark_move_to};
use crate::mbyte::Codepoint;
use crate::narrow::{len_as_int, number_as_lnum};
use crate::search::{do_search_in, search_last_pattern};
use crate::strings::has_char;
use crate::types::CmdIdx;
use crate::winlayer::TabPage;

use core::ffi::c_int;
use std::ffi::CString;

use crate::buffer::get_highest_fnum;
use crate::charset::{getdigits_at, getdigits_int_at, skip};

use crate::cursor::{check_cursor, check_cursor_col};

use crate::ex_docmd::window::{current_tab_nr, current_win_nr};
use crate::ex_docmd::{
    E_BACKSLASH, E_INVRANGE, E_LINE_NUMBER_OUT_OF_RANGE, E_NO_ERRORS, E_NORANGE, SEARCH_CMDLEN,
};

use crate::option::magic_isset;
use crate::option::vars::p_magic;
use crate::pos::MAXLNUM;
use crate::quickfix::{qf_get_cur_idx, qf_get_cur_valid_idx, qf_get_size, qf_get_valid_size};

use crate::cmdexpand::defs::ExpandContext;
use crate::mark::defs::{FileMark, MarkGet, MarkMove};
use crate::regexp::{RE_SEARCH, RE_SUBST, skip_regexp_at};
use crate::search::{BACKWARD, FORWARD, SEARCH_HIS, SEARCH_KEEP, SEARCH_MSG};
use crate::types::{CmdAddr, ColNr, Direction, ExArg, ExArgt, LineNr, Pos};
use crate::winlayer::{Buf, Win, first_buffer, last_buffer};

/// Where a `+N`/`-N` offset lands when the addresses count buffers.
///
/// Buffer numbers are not contiguous, so an offset is a *walk* over the
/// buffer list rather than arithmetic. `CmdAddr::LoadedBuffers` skips the
/// unloaded ones on the way, and then — the tail loop below — walks back
/// the other way if it ended on one anyway.
pub(crate) fn compute_buffer_local_count(addr_type: CmdAddr, lnum: LineNr, offset: c_int) -> c_int {
    let loaded_only = addr_type == CmdAddr::LoadedBuffers;
    let mut count = offset;
    let mut buf = head();
    while LineNr::new(buf.handle().get()) < lnum {
        let Some(next) = buf.next() else { break };
        buf = next;
    }
    let step = |b: Buf| if offset < 0 { b.prev() } else { b.next() };
    while count != 0 {
        count += if count < 0 { 1 } else { -1 };
        let Some(next) = step(buf) else { break };
        buf = next;
        if loaded_only {
            while buf.ml().ml_mfp.is_none() {
                let Some(next) = step(buf) else { break };
                buf = next;
            }
        }
    }
    // Landing on an unloaded buffer is still possible — the walk above
    // gives up at the end of the list. Back out in the *opposite*
    // direction to the one the offset asked for.
    if loaded_only {
        while buf.ml().ml_mfp.is_none() {
            let next = if offset >= 0 { buf.prev() } else { buf.next() };
            let Some(next) = next else { break };
            buf = next;
        }
    }
    buf.handle().get()
}

/// The head of the buffer list, which upstream dereferences here without
/// checking: the editor has a buffer from startup to exit, and everything
/// below runs from a command line.
pub(super) fn head() -> Buf {
    first_buffer().expect("the editor always has a buffer")
}

/// The tail of the buffer list. [`head`].
pub(super) fn tail() -> Buf {
    last_buffer().expect("the editor always has a buffer")
}

/// Where the command word ends, without consuming the range. `None` is
/// `find_ex_command`'s ambiguous user command.
pub(crate) fn find_excmd_after_range(excmd: &mut ExArg) -> Option<usize> {
    let cmd = excmd.line.cmd;
    // SAFETY: `cmd` walks the command's own NUL-terminated line.
    // SAFETY: a null context is "not completing".
    excmd.line.cmd = cmd + skip_range(excmd.line.tail(cmd), None);
    let end = excmd.find_command(None);
    excmd.line.cmd = cmd;
    end
}

/// [`mark_check`]'s refusal as a [`CmdError`].
fn check_mark(fm: Option<&FileMark>) -> Result<(), CmdError> {
    let mut errormsg = None;
    if mark_check(fm, &mut errormsg) {
        Ok(())
    } else {
        Err(errormsg.map_or(CmdError::Quiet, CmdError::Message))
    }
}

/// Read the whole range — one address, or a pair around `,` or `;` — into
/// `args.line1`/`line2`/`addr_count`.
///
/// `;` differs from `,` in moving the cursor to the first address before
/// the second is resolved, which is what makes `:.;+3` mean "three lines
/// from here" however the first address was spelled.
pub(crate) fn parse_cmd_address(excmd: &mut ExArg, silent: bool) -> Result<(), CmdError> {
    let mut need_check_cursor = false;
    let read = read_range(excmd, silent, &mut need_check_cursor);
    // The `;` above may have left the cursor on a line the command is
    // about to delete; putting it back is the caller's problem, so this
    // only re-clamps it.
    if need_check_cursor {
        check_cursor(Win::current());
    }
    read
}

/// [`parse_cmd_address`]'s walk, saying whether a `;` moved the cursor.
fn read_range(
    excmd: &mut ExArg,
    silent: bool,
    need_check_cursor: &mut bool,
) -> Result<(), CmdError> {
    let mut address_count = 1;
    let mut lnum: LineNr;
    loop {
        // Kind-blind: each address shifts the last one into the first
        // place, in whichever pair the kind keeps its range.
        let (_, last) = excmd.range_numbers();
        let here = get_cmd_default_range(excmd);
        excmd.set_range_numbers(last, here);
        excmd.line.cmd = excmd.line.skip_white(excmd.line.cmd);
        // The scan walks a cursor of its own, and the buffer it walks is
        // the command's, so everything it needs of the command is read
        // out before the line is lent.
        let (cmdidx, addr_type, skip) = (excmd.cmdidx, excmd.addr_type, excmd.skip);
        let to_other_file = excmd.addr_count == 0;
        let mut at = excmd.line.cmd;
        lnum = get_address(
            Some(cmdidx),
            excmd.line.buffer(),
            &mut at,
            addr_type,
            skip,
            silent,
            to_other_file,
            address_count,
        )?;
        excmd.line.cmd = at;
        address_count += 1;
        if lnum != MAXLNUM {
            let (first, _) = excmd.range_numbers();
            // The parser counts every kind in line arithmetic; this is
            // where a non-line kind's address becomes its number.
            excmd.set_range_numbers(first, lnum.get());
        } else if excmd.line.byte_at(excmd.line.cmd) == b'%' {
            // `%` is not an address, it is a whole range, so it is
            // only recognised where an address was expected and
            // none was found.
            excmd.line.cmd += 1;
            whole_range(excmd)?;
            excmd.addr_count += 1;
        } else if excmd.line.byte_at(excmd.line.cmd) == b'*' {
            if excmd.addr_type != CmdAddr::Lines {
                return Err(CmdError::Message(ex_msg(E_INVRANGE)));
            }
            excmd.line.cmd += 1;
            if !excmd.skip {
                // The Visual marks are never adjusted and have no
                // store: each is computed on the spot.
                let first = mark_get_visual(Buf::current(), b'<');
                check_mark(first.as_ref())?;
                excmd.line1 = first.map_or(LineNr::ZERO, |fm| fm.mark.lnum);
                let last = mark_get_visual(Buf::current(), b'>');
                check_mark(last.as_ref())?;
                excmd.line2 = last.map_or(LineNr::ZERO, |fm| fm.mark.lnum);
                excmd.addr_count += 1;
            }
        }
        excmd.addr_count += 1;
        if excmd.line.byte_at(excmd.line.cmd) == b';' {
            if !excmd.skip {
                // Upstream moves the cursor to the first address whatever
                // the kind counts, so `:2;3close` leaves it on line 2.
                let (_, last) = excmd.range_numbers();
                Win::current().cursor().set_lnum(LineNr::new(last));
                // A zero line number is not a position, so only the
                // column is worth correcting there.
                if last > 0 {
                    check_cursor(Win::current());
                } else {
                    check_cursor_col(Win::current());
                }
                *need_check_cursor = true;
            }
        } else if excmd.line.byte_at(excmd.line.cmd) != b',' {
            break;
        }
        excmd.line.cmd += 1;
    }
    if excmd.addr_count == 1 {
        let (_, last) = excmd.range_numbers();
        excmd.set_range_numbers(last, last);
        // One address that resolved to nothing is no address.
        if lnum == MAXLNUM {
            excmd.addr_count = 0;
        }
    }
    Ok(())
}

/// Fill in the range `%` means for this address kind: E16 when the kind has
/// no "all".
fn whole_range(excmd: &mut ExArg) -> Result<(), CmdError> {
    match excmd.addr_type {
        CmdAddr::Lines => {
            excmd.line1 = LineNr::ONE;
            excmd.line2 = Buf::current().line_count();
        }
        // `%` over an "other" kind still means every line of the buffer.
        CmdAddr::Other => {
            excmd.number1 = 1;
            excmd.number2 = Buf::current().line_count().get();
        }
        CmdAddr::LoadedBuffers => {
            (excmd.number1, excmd.number2) = loaded_buffer_range();
        }
        CmdAddr::Buffers => {
            excmd.number1 = head().handle().get();
            excmd.number2 = tail().handle().get();
        }
        CmdAddr::Windows | CmdAddr::Tabs => {
            // Only a *user* command may say `%` over windows or tab
            // pages; a builtin one would not know what to do with it.
            if !is_user_cmd(excmd.cmdidx) {
                return Err(CmdError::Message(ex_msg(E_INVRANGE)));
            }
            excmd.number1 = 1;
            excmd.number2 = if excmd.addr_type == CmdAddr::Windows {
                current_win_nr(None)
            } else {
                current_tab_nr(None)
            };
        }
        CmdAddr::TabsRelative | CmdAddr::Unsigned | CmdAddr::Quickfix => {
            return Err(CmdError::Message(ex_msg(E_INVRANGE)));
        }
        CmdAddr::Arguments => {
            let len = arglist_len();
            excmd.number1 = c_int::from(len != 0);
            excmd.number2 = len;
        }
        CmdAddr::QuickfixValid => {
            excmd.number1 = 1;
            excmd.number2 = len_as_int(qf_get_valid_size(excmd.cmdidx)).max(1);
        }
        // `NoRange` reaches here for a user command and is accepted
        // without setting anything, as upstream does.
        CmdAddr::NoRange => {}
    }
    Ok(())
}

/// Step over a range without resolving it, answering how many bytes of
/// `text` it took. Used wherever the command word has to be found before
/// the range can mean anything — the modifier scan, completion, and
/// [`find_excmd_after_range`].
///
/// The walk stops at the first NUL, so `text` may be a command line's cheap
/// tail rather than one measured string. `ctx`, when completing, is told
/// when the range leaves nothing to complete.
pub fn skip_range(text: &[u8], mut ctx: Option<&mut ExpandContext>) -> usize {
    let byte = |at: usize| text.get(at).copied().unwrap_or(0);
    let mut nothing = || {
        if let Some(ctx) = ctx.as_deref_mut() {
            *ctx = ExpandContext::Nothing;
        }
    };
    let mut at = 0;
    while has_char(c" \t0123456789.$%'/?-+,;\\", Codepoint::from(byte(at))) {
        if byte(at) == b'\\' {
            // Only `\/`, `\?` and `\&` are addresses; any other
            // backslash ends the range.
            if !matches!(byte(at + 1), b'?' | b'/' | b'&') {
                break;
            }
            at += 1;
        } else if byte(at) == b'\'' {
            at += 1;
            if byte(at) == 0 {
                nothing();
            }
        } else if byte(at) == b'/' || byte(at) == b'?' {
            // Skipped as a pattern, so a delimiter inside a `[]`
            // collection does not end it.
            let delim = c_int::from(byte(at));
            let magic = c_int::from(p_magic());
            let tail = &text[at + 1..];
            at += 1 + if tail.contains(&0) {
                skip_regexp_at(tail, delim, magic)
            } else {
                let mut terminated = tail.to_vec();
                terminated.push(0);
                skip_regexp_at(&terminated, delim, magic)
            };
            if byte(at) == 0 {
                nothing();
            }
        }
        if byte(at) != 0 {
            at += 1;
        }
    }
    while byte(at) == b':' {
        at += 1 + skip::white(&text[(at + 1).min(text.len())..]);
    }
    // `:*` is the "last Visual area" range, spelled after the colons.
    if byte(at) == b'*' {
        at += 1 + skip::white(&text[(at + 1).min(text.len())..]);
    }
    at
}

/// E493 or E481, depending on whether the command takes a range at all.
pub(crate) fn addr_error(addr_type: CmdAddr) -> CString {
    if addr_type == CmdAddr::NoRange {
        ex_msg(E_NORANGE)
    } else {
        ex_msg(E_INVRANGE)
    }
}

/// Read one address, including any `+N`/`-N` offsets after it.
///
/// `text` is the buffer the address is written in — a command line, or an
/// item of `'diffanchors'` — and `at` says where to start and, when the
/// address was read, comes back saying where it ended (upstream wrote a
/// null cursor for a malformed one). A `/pat/` address hands the pattern
/// to `do_search` as a slice, so nothing here writes the buffer.
///
/// `cmdidx` names the command asking. Only the quickfix address kinds look
/// at it — they ask which list `:cdo` and friends would count — and only a
/// quickfix command can name one, so an address parsed outside a command
/// passes `None` and never reaches them.
///
/// Answers `MAXLNUM` for "there was no address here", which is not the same
/// as an address that resolved to nothing.
#[allow(clippy::too_many_arguments)]
pub(crate) fn get_address(
    cmdidx: Option<CmdIdx>,
    text: &[u8],
    at: &mut usize,
    addr_type: CmdAddr,
    skip: bool,
    silent: bool,
    to_other_file: bool,
    address_count: c_int,
) -> Result<LineNr, CmdError> {
    let mut cmd = *at;
    cmd = cmd + skip::white(&text[cmd.min(text.len())..]);
    let mut lnum: LineNr = MAXLNUM;
    loop {
        match byte_at(text, cmd) {
            b'.' | b'$' => {
                let want_last = byte_at(text, cmd) == b'$';
                cmd += 1;
                let addr = if want_last {
                    last_lnum(cmdidx, addr_type)
                } else {
                    dot_lnum(cmdidx, addr_type)
                };
                match addr {
                    Addr::At(n) => lnum = n,
                    Addr::Unchanged => {}
                    Addr::Refused => return Err(CmdError::Message(addr_error(addr_type))),
                }
            }
            b'\'' => {
                cmd += 1;
                if let Some(found) = mark_address(text, &mut cmd, addr_type, skip, to_other_file)? {
                    lnum = found;
                }
            }
            delim @ (b'/' | b'?') => {
                cmd += 1;
                if let Some(found) =
                    search_address(text, &mut cmd, delim, addr_type, skip, silent, lnum)?
                {
                    lnum = found;
                }
            }
            b'\\' => {
                cmd += 1;
                if let Some(found) = last_pattern_address(text, &mut cmd, addr_type, skip, lnum)? {
                    lnum = found;
                }
            }
            digit if digit.is_ascii_digit() => {
                let (number, past) = getdigits_at(text, cmd, false, 0);
                lnum = number_as_lnum(number);
                cmd = past;
            }
            _ => {}
        }

        // Offsets. A `+`/`-` with no address before it counts from the
        // address kind's "here".
        lnum = apply_offsets(text, &mut cmd, cmdidx, addr_type, address_count, lnum)?;

        // A search address may be followed by another one, which
        // searches on from where the first landed.
        if !matches!(byte_at(text, cmd), b'/' | b'?') {
            break;
        }
    }
    *at = cmd;
    Ok(lnum)
}

/// A `'x` mark address, `cmd` just past the `'`. `None` when skipping:
/// the mark name is stepped over and nothing is looked up.
fn mark_address(
    text: &[u8],
    cmd: &mut usize,
    addr_type: CmdAddr,
    skip: bool,
    to_other_file: bool,
) -> Result<Option<LineNr>, CmdError> {
    if byte_at(text, *cmd) == 0 {
        return Err(CmdError::Quiet);
    }
    if addr_type != CmdAddr::Lines {
        return Err(CmdError::Message(addr_error(addr_type)));
    }
    if skip {
        *cmd += 1;
        return Ok(None);
    }
    // A mark in another file is only followed when it is the whole address
    // and the command can change file; otherwise only this buffer's marks
    // count.
    let flag: MarkGet = if to_other_file && byte_at(text, *cmd + 1) == 0 {
        MARK_ALL
    } else {
        MARK_BUF_LOCAL
    };
    // The mark's name. A high byte matches nothing, as the C's signed
    // `*cmd` did.
    let name = byte_at(text, *cmd);
    let found = mark_get(Buf::current(), Win::current(), flag, name);
    *cmd += 1;
    match &found {
        Some(fm) if fm.fnum() != Some(Buf::current().handle()) => {
            mark_move_to(Some(fm), 0 as MarkMove);
            Ok(Some(Win::current().cursor().lnum()))
        }
        _ => {
            check_mark(found.as_ref())?;
            Ok(Some(found.as_ref().map_or(LineNr::ZERO, |fm| fm.mark.lnum)))
        }
    }
}

/// A `/pat/` or `?pat?` search address, `cmd` just past the opening
/// `delim`. The search starts from the address read so far (`lnum`), so
/// `:3/pat/` searches from line 3. `None` when skipping: the pattern is
/// stepped over and nothing is searched.
fn search_address(
    text: &[u8],
    cmd: &mut usize,
    delim: u8,
    addr_type: CmdAddr,
    skip: bool,
    silent: bool,
    lnum: LineNr,
) -> Result<Option<LineNr>, CmdError> {
    let c = c_int::from(delim);
    if addr_type != CmdAddr::Lines {
        return Err(CmdError::Message(addr_error(addr_type)));
    }
    if skip {
        *cmd += skip_regexp_at(&text[*cmd..], c, c_int::from(magic_isset()));
        if byte_at(text, *cmd) == delim {
            *cmd += 1;
        }
        return Ok(None);
    }
    let pos = Win::current().w_cursor();
    if lnum > LineNr::ZERO && lnum != MAXLNUM {
        Win::current()
            .cursor()
            .set_lnum(lnum.min(Buf::current().line_count()));
    }
    Win::current().cursor().set_col(
        if delim == b'/' && Win::current().cursor().lnum() > LineNr::ZERO {
            ColNr::MAX
        } else {
            ColNr::ZERO
        },
    );
    SEARCH_CMDLEN.set(0);
    let flags = if silent {
        SEARCH_KEEP as c_int
    } else {
        SEARCH_HIS as c_int | SEARCH_MSG as c_int
    };
    if do_search_in(&text[*cmd..], c, c, flags).is_none() {
        Win::current().set_w_cursor(pos);
        return Err(CmdError::Quiet);
    }
    let found = Win::current().cursor().lnum();
    Win::current().set_w_cursor(pos);
    // What `do_search` consumed. Wrapping, as upstream's pointer
    // arithmetic: the unescaping copy can leave this negative.
    *cmd =
        cmd.wrapping_add_signed(isize::try_from(SEARCH_CMDLEN.get()).expect("an int is an isize"));
    Ok(Some(found))
}

/// `\/` and `\?` repeat the last search pattern, `\&` the last substitute
/// pattern; `cmd` is just past the backslash. The search starts from the
/// address read so far (`lnum`), or the cursor. `None` when skipping.
fn last_pattern_address(
    text: &[u8],
    cmd: &mut usize,
    addr_type: CmdAddr,
    skip: bool,
    lnum: LineNr,
) -> Result<Option<LineNr>, CmdError> {
    if addr_type != CmdAddr::Lines {
        return Err(CmdError::Message(addr_error(addr_type)));
    }
    let which = byte_at(text, *cmd);
    let pattern = match which {
        b'&' => RE_SUBST as c_int,
        b'?' | b'/' => RE_SEARCH as c_int,
        _ => return Err(CmdError::Message(ex_msg(E_BACKSLASH))),
    };
    *cmd += 1;
    if skip {
        return Ok(None);
    }
    let mut pos = Pos {
        lnum: if lnum != MAXLNUM {
            lnum
        } else {
            Win::current().cursor().lnum()
        },
        col: if which != b'?' {
            ColNr::MAX
        } else {
            ColNr::ZERO
        },
        coladd: 0,
    };
    let dir = if which == b'?' {
        BACKWARD as c_int
    } else {
        FORWARD as c_int
    } as Direction;
    if search_last_pattern(&mut pos, dir, SEARCH_MSG as c_int, pattern).is_err() {
        return Err(CmdError::Quiet);
    }
    Ok(Some(pos.lnum))
}

/// The `+N`/`-N` offsets after an address (or in place of one: a bare
/// offset counts from the address kind's "here"), applied to `lnum`.
fn apply_offsets(
    text: &[u8],
    cmd: &mut usize,
    cmdidx: Option<CmdIdx>,
    addr_type: CmdAddr,
    address_count: c_int,
    mut lnum: LineNr,
) -> Result<LineNr, CmdError> {
    loop {
        *cmd += skip::white(&text[(*cmd).min(text.len())..]);
        if !matches!(byte_at(text, *cmd), b'-' | b'+' | b'0'..=b'9') {
            break;
        }
        if lnum == MAXLNUM
            && let Addr::At(n) = offset_base(cmdidx, addr_type)
        {
            lnum = n;
        }
        let sign = if byte_at(text, *cmd).is_ascii_digit() {
            b'+'
        } else {
            let sign = byte_at(text, *cmd);
            *cmd += 1;
            sign
        };
        let n: i32 = if !byte_at(text, *cmd).is_ascii_digit() {
            1
        } else {
            let (n, past) = getdigits_int_at(text, *cmd, false, MAXLNUM.get());
            *cmd = past;
            if n == MAXLNUM.get() {
                return Err(CmdError::Message(ex_msg(E_LINE_NUMBER_OUT_OF_RANGE)));
            }
            n
        };
        if addr_type == CmdAddr::TabsRelative {
            return Err(CmdError::Message(ex_msg(E_INVRANGE)));
        } else if addr_type == CmdAddr::LoadedBuffers || addr_type == CmdAddr::Buffers {
            let offset = if sign == b'-' { -n } else { n };
            lnum = LineNr::new(compute_buffer_local_count(addr_type, lnum, offset));
        } else {
            // An offset in the *second* address of a range counts
            // from the end of a closed fold, so `:.,+1d` deletes
            // the whole fold and the line after it.
            if addr_type == CmdAddr::Lines && matches!(sign, b'-' | b'+') && address_count >= 2 {
                Win::current().has_folding(lnum, None, Some(&mut lnum));
            }
            if sign == b'-' {
                lnum -= n;
            } else if lnum >= LineNr::ZERO && n >= i32::MAX - lnum.get() {
                return Err(CmdError::Message(ex_msg(E_LINE_NUMBER_OUT_OF_RANGE)));
            } else {
                lnum += n;
            }
        }
    }
    Ok(lnum)
}

/// What an address kind answers for `.`, `$` or a bare offset.
///
/// The three are *not* the same table, and the difference is exactly the
/// three kinds that have no cursor: `.` and `$` report E481/E493 for
/// relative tabs, `CmdAddr::NoRange` and `CmdAddr::Unsigned`, while a bare `+N`
/// counts from 1 for relative tabs and from 0 for the other two. The
/// transpile wrote the three tables out separately and it is worth keeping
/// them apart.
#[derive(Debug)]
enum Addr {
    /// Use this line number.
    At(LineNr),
    /// Report `addr_error` and give up on the address.
    Refused,
    /// Leave whatever the caller had. Only reachable for an address kind
    /// outside the enumeration, which nothing in the command table holds.
    Unchanged,
}

/// What `.` means for this address kind.
fn dot_lnum(cmdidx: Option<CmdIdx>, addr_type: CmdAddr) -> Addr {
    // Only the quickfix kinds read the command, and only a quickfix command
    // can name one: `get_address` with no command never reaches them.
    let quickfix = || cmdidx.expect("a quickfix address is asked by a quickfix command");
    Addr::At(match addr_type {
        CmdAddr::Lines | CmdAddr::Other => Win::current().cursor().lnum(),
        CmdAddr::Windows => LineNr::new(current_win_nr(Win::current_or_none())),
        CmdAddr::Arguments => LineNr::new(Win::current().w_arg_idx() + 1),
        CmdAddr::LoadedBuffers | CmdAddr::Buffers => LineNr::new(Buf::current().handle().get()),
        CmdAddr::Tabs => LineNr::new(current_tab_nr(TabPage::current_or_none())),
        CmdAddr::Quickfix => LineNr::new(len_as_int(qf_get_cur_idx(quickfix()))),
        CmdAddr::QuickfixValid => LineNr::new(qf_get_cur_valid_idx(quickfix())),
        t if t == CmdAddr::NoRange || t == CmdAddr::TabsRelative || t == CmdAddr::Unsigned => {
            return Addr::Refused;
        }
        _ => return Addr::Unchanged,
    })
}

/// What `$` means for this address kind.
fn last_lnum(cmdidx: Option<CmdIdx>, addr_type: CmdAddr) -> Addr {
    // As [`dot_lnum`].
    let quickfix = || cmdidx.expect("a quickfix address is asked by a quickfix command");
    Addr::At(match addr_type {
        CmdAddr::Lines | CmdAddr::Other => Buf::current().line_count(),
        CmdAddr::Windows => LineNr::new(current_win_nr(None)),
        CmdAddr::Arguments => LineNr::new(arglist_len()),
        CmdAddr::LoadedBuffers => LineNr::new(loaded_buffer_range().1),
        CmdAddr::Buffers => LineNr::new(tail().handle().get()),
        CmdAddr::Tabs => LineNr::new(current_tab_nr(None)),
        // An empty quickfix list still has a last entry, numbered 1.
        CmdAddr::Quickfix => LineNr::new(len_as_int(qf_get_size(quickfix()))).max(LineNr::ONE),
        CmdAddr::QuickfixValid => {
            LineNr::new(len_as_int(qf_get_valid_size(quickfix()))).max(LineNr::ONE)
        }
        t if t == CmdAddr::NoRange || t == CmdAddr::TabsRelative || t == CmdAddr::Unsigned => {
            return Addr::Refused;
        }
        _ => return Addr::Unchanged,
    })
}

/// What a bare `+N`/`-N` counts from. Unlike `.`, the three cursor-less
/// kinds answer a number here rather than an error.
fn offset_base(cmdidx: Option<CmdIdx>, addr_type: CmdAddr) -> Addr {
    match addr_type {
        CmdAddr::TabsRelative => Addr::At(LineNr::ONE),
        CmdAddr::NoRange | CmdAddr::Unsigned => Addr::At(LineNr::ZERO),
        _ => dot_lnum(cmdidx, addr_type),
    }
}

/// Is the range this command was given out of bounds? Refuses with the
/// message to report.
pub(crate) fn invalid_range(excmd: &mut ExArg) -> Result<(), CmdError> {
    let invrange = || Err(CmdError::Message(ex_msg(E_INVRANGE)));
    let (first, last) = excmd.range_numbers();
    if first < 0 || last < 0 || first > last {
        return invrange();
    }
    if !excmd.argt.has(ExArgt::RANGE) {
        return Ok(());
    }
    match excmd.addr_type {
        CmdAddr::Lines => {
            // `:diffget`/`:diffput` accept one line past the end: they
            // may add a line there.
            let extra =
                c_int::from(excmd.cmdidx == CmdIdx::diffget || excmd.cmdidx == CmdIdx::diffput);
            if excmd.line2 > Buf::current().line_count() + extra {
                return invrange();
            }
        }
        CmdAddr::Arguments => {
            // An empty argument list still accepts line 1, which is
            // what makes `:argdelete` on it report a better message.
            let len = arglist_len();
            if excmd.number2 > len + c_int::from(len == 0) {
                return invrange();
            }
        }
        CmdAddr::Buffers => {
            if excmd.number1 < 1 || excmd.number2 > get_highest_fnum() {
                return invrange();
            }
        }
        CmdAddr::LoadedBuffers => {
            let mut buf = head();
            while buf.ml().ml_mfp.is_none() {
                let Some(next) = buf.next() else {
                    return invrange();
                };
                buf = next;
            }
            if excmd.number1 < buf.handle().get() {
                return invrange();
            }
            let mut buf = tail();
            while buf.ml().ml_mfp.is_none() {
                let Some(prev) = buf.prev() else {
                    return invrange();
                };
                buf = prev;
            }
            if excmd.number2 > buf.handle().get() {
                return invrange();
            }
        }
        CmdAddr::Windows => {
            if excmd.number2 > current_win_nr(None) {
                return invrange();
            }
        }
        CmdAddr::Tabs => {
            if excmd.number2 > current_tab_nr(None) {
                return invrange();
            }
        }
        CmdAddr::Quickfix => {
            debug_assert!(excmd.number2 >= 0);
            if excmd.number2 <= 0 {
                // "no errors" reads better than "invalid range" when
                // the user did not ask for a particular entry.
                if excmd.addr_count == 0 {
                    return Err(CmdError::Message(ex_msg(E_NO_ERRORS)));
                }
                return invrange();
            }
        }
        CmdAddr::QuickfixValid => {
            let last = excmd.number2;
            if (last != 1
                && usize::try_from(last).map_or(true, |l| l > qf_get_valid_size(excmd.cmdidx)))
                || last < 0
            {
                return invrange();
            }
        }
        _ => {}
    }
    Ok(())
}

/// Turn line 0 into line 1 for a command that does not accept a zero
/// address. `:0read` does, `:0print` does not.
pub(crate) fn correct_range(excmd: &mut ExArg) {
    if excmd.argt.has(ExArgt::ZEROR) {
        return;
    }
    if excmd.counts_lines() {
        if excmd.line1 == LineNr::ZERO {
            excmd.line1 = LineNr::ONE;
        }
        if excmd.line2 == LineNr::ZERO {
            excmd.line2 = LineNr::ONE;
        }
    } else {
        if excmd.number1 == 0 {
            excmd.number1 = 1;
        }
        if excmd.number2 == 0 {
            excmd.number2 = 1;
        }
    }
}
