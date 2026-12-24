//! Inserting and deleting text, in bytes, characters and lines.
//!
//! The primitives every operator eventually calls. [`ins_char_bytes`] is the
//! one with the substance: it is also Replace mode's insert, so it pushes the
//! bytes it overwrites onto the replace stack, and under Virtual Replace it
//! has to count *cells* rather than bytes, which can consume several
//! characters or none at all. [`del_bytes`] is its mirror and carries the
//! `fixpos`/'virtualedit' question of where the cursor lands when the last
//! character of a line goes away, plus 'delcombine'. [`truncate_line`] and
//! [`del_lines`] are the line-level pair.
//!
//! Under them all are [`write_line`] and [`replace_in_line`], which change part
//! of one line and move the extmarks with it, and [`change_line`] and
//! [`change_in_line`], which also tell the watchers. Marks always move before
//! the watchers hear of the change.

#![forbid(unsafe_code)]

use crate::buffer::buf_is_empty;
use crate::cstr;
use crate::mbyte::Codepoint;
use crate::mbyte::{char_at, char_len, cluster_len, encode_char, head_off, iscomposing};
use crate::memline::{MlFlags, book_deleted, deleted_counts};
use crate::memory::XString;
use crate::narrow::len_as_int;
use crate::siemsg;
use core::ffi::c_int;

use super::*;
use crate::extmark::EXTMARK_UNDO;
use crate::memline::ml_replace_buf_owned;
use crate::option::cpo_has;
use crate::option::defs::CpoFlag;
use crate::types::Failed;
use crate::winlayer::{Buf, Win};

/// Insert `bytes` at the cursor, one character at a time, so that Replace
/// mode overwrites -- and the replace stack records -- each in turn.
///
/// The caller must have prepared for undo.
pub fn ins_bytes(bytes: &[u8]) {
    let mut i = 0;
    while i < bytes.len() {
        // Bounded by the bytes left, so that a truncated sequence at the end
        // is a character of its own.
        let n = cluster_len(&bytes[i..]);
        ins_char_bytes(&bytes[i..i + n]);
        i += n;
    }
}

/// Insert or replace the single character `c` at the cursor.
pub fn ins_char(c: Codepoint) {
    let mut buf = [0u8; 7];
    let n = encode_char(c, &mut buf);
    // `c` being 0x100, 0x200, ... would encode to a leading NUL byte, which
    // must not go into the line; CTRL-V u9900 reaches this.
    if buf[0] == 0 {
        buf[0] = b'\n';
    }
    ins_char_bytes(&buf[..n]);
}

/// How many bytes at the cursor Virtual Replace mode has to consume to make
/// room for `new`, and how many bytes the new text takes once padded.
///
/// Each typed character replaces one or more existing ones, or none at all for
/// a TAB, because what is being matched is screen cells. Overshooting the
/// column the new character ends at means the difference has to be filled with
/// spaces, which is what the returned `newlen` carries.
fn vreplace_extent(new: &[u8], col: usize) -> (usize, usize) {
    // Disable 'list' while measuring, unless 'cpo' has the `L` flag: it
    // changes how wide a TAB looks.
    let old_list = Win::current().wo_list();
    if old_list != 0 && !cpo_has(CpoFlag::LISTWM) {
        Win::current().set_wo_list(c_int::from(false));
    }

    let mut oldlen = 0;
    let mut newlen = new.len();
    let win = Win::current();
    let mut vcol: ColNr = win.vcol_triple(win.cursor()).1;
    let new_vcol = vcol + win_chartabsize(win, new, vcol);
    // The line is read here, not handed in: `getvcol` above reads the
    // memline too, so a slice taken in front of it is not one to hold.
    let mut lines = Buf::current().lines();
    let line = lines.line(Win::current().cursor().lnum());
    while col + oldlen < line.len() && vcol < new_vcol {
        let at = &line[col + oldlen..];
        vcol += win_chartabsize(win, at, vcol);
        // A TAB that lands exactly where the new character ends does not
        // need removing.
        if vcol > new_vcol && at[0] == TAB {
            break;
        }
        oldlen += cluster_len(at);
        // Took off a bit too much: pad with spaces.
        if vcol > new_vcol {
            newlen += usize::try_from(vcol - new_vcol)
                .expect("the padding is taken only when vcol is past new_vcol");
        }
    }
    drop(line);

    Win::current().set_wo_list(old_list);
    (oldlen, newlen)
}

/// Insert `new` -- one whole character -- at the cursor, replacing what is
/// there in Replace and Virtual Replace modes.
///
/// The caller has already turned bytes into a character; this only ever writes
/// one. The caller must have prepared for undo.
pub fn ins_char_bytes(new: &[u8]) {
    // Break tabs if needed.
    if virtual_active(Win::current()) && Win::current().cursor().coladd() > 0 {
        coladvance_force(getviscol());
    }

    let col = Win::current().cursor().col().as_usize();
    let lnum = Win::current().cursor().lnum();
    let charlen = new.len();

    // The defaults are the values for when not replacing: nothing deleted,
    // the whole character inserted.
    let mut oldlen = 0;
    let mut newlen = charlen;

    if STATE.get() & REPLACE_FLAG != 0 {
        if STATE.get() & VREPLACE_FLAG != 0 {
            // Measures the line for itself: the screen-column walk it does
            // reads the memline, so a line taken before it is not one to
            // hold across it.
            (oldlen, newlen) = vreplace_extent(new, col);
        } else {
            let mut lines = Buf::current().lines();
            let tail = &lines.line(lnum)[col..];
            if !tail.is_empty() {
                oldlen = cluster_len(tail);
            }
        }
        // Push the replaced bytes onto the replace stack so BS can put them
        // back. A multi-byte character goes on the other way around, so
        // that its first byte -- which carries the length -- pops first.
        replace_push_nul();
        let mut lines = Buf::current().lines();
        replace_push(&lines.line(lnum)[col..col + oldlen]);
    }

    // The new line is the head, the character, whatever padding Virtual
    // Replace asked for, and the tail the replaced bytes left behind.
    let newline = {
        let mut lines = Buf::current().lines();
        let old = lines.line(lnum);
        let mut newline = XString::with_capacity(old.len() + newlen - oldlen);
        newline.push_bytes(&old[..col]);
        newline.push_bytes(new);
        // Fill the rest with spaces when Virtual Replace took off too much.
        for _ in charlen..newlen {
            newline.push_byte(b' ');
        }
        newline.push_bytes(&old[col + oldlen..]);
        newline
    };

    let _ = change_line(lnum, newline, ColNr::from_index(col), oldlen, newlen);

    // In Insert or Replace mode with 'showmatch', briefly show the match
    // for a closing bracket.
    if p_sm() && STATE.get() & MODE_INSERT != 0 && MSG_SILENT.get() == 0 && !ins_compl_active() {
        showmatch(char_at(new).get());
    }

    if !p_ri() || STATE.get() & REPLACE_FLAG != 0 {
        // Normal insert: move the cursor right.
        Win::current()
            .cursor()
            .set_col(Win::current().cursor().col() + len_as_int(charlen));
    }
}

/// Put `line` in the place of line `lnum`, and move the extmarks along: the
/// two differ in the `old_len` bytes from column `at`, which are now `new_len`
/// bytes. Under [`Suppress::splice`](crate::guard::Suppress::splice) the marks
/// stay, for the caller to move.
///
/// The caller has saved the line for undo, and still has to call one of the
/// `changed_*` functions.
pub(crate) fn write_line(
    buffer: Buf,
    lnum: LineNr,
    line: XString,
    at: ColNr,
    old_len: usize,
    new_len: usize,
) -> Result<(), Failed> {
    ml_replace_buf_owned(buffer, lnum, line)?;
    if CURBUF_SPLICE_PENDING.get() == 0 {
        extmark_splice_cols(
            buffer,
            lnum.get() - 1,
            at,
            ColNr::from_index(old_len),
            ColNr::from_index(new_len),
            EXTMARK_UNDO,
        );
    }
    Ok(())
}

/// [`write_line`] on the current buffer, telling everyone who watches it
/// ([`changed_bytes`]).
pub(crate) fn change_line(
    lnum: LineNr,
    line: XString,
    at: ColNr,
    old_len: usize,
    new_len: usize,
) -> Result<(), Failed> {
    write_line(Buf::current(), lnum, line, at, old_len, new_len)?;
    changed_bytes(lnum, at);
    Ok(())
}

/// Replace the `old_len` bytes from column `at` of line `lnum` with `new`, and
/// move the extmarks along ([`write_line`]). Both are cut to what the line
/// holds.
pub(crate) fn replace_in_line(
    buffer: Buf,
    lnum: LineNr,
    at: ColNr,
    old_len: usize,
    new: &[u8],
) -> Result<(), Failed> {
    let (line, at, old_len) = {
        let mut lines = buffer.lines();
        let old = lines.line(lnum);
        let at = usize::try_from(at).unwrap_or(0).min(old.len());
        let old_len = old_len.min(old.len() - at);
        let mut line = XString::with_capacity(old.len() - old_len + new.len());
        line.push_bytes(&old[..at]);
        line.push_bytes(new);
        line.push_bytes(&old[at + old_len..]);
        drop(old);
        (line, at, old_len)
    };
    let at = ColNr::from_index(at);
    write_line(buffer, lnum, line, at, old_len, new.len())
}

/// [`replace_in_line`] on the current buffer, telling everyone who watches it
/// ([`changed_bytes`]).
pub(crate) fn change_in_line(
    lnum: LineNr,
    at: ColNr,
    old_len: usize,
    new: &[u8],
) -> Result<(), Failed> {
    replace_in_line(Buf::current(), lnum, at, old_len, new)?;
    changed_bytes(lnum, at);
    Ok(())
}

/// Insert `text` at the cursor, all at once.
///
/// Unlike [`ins_char_bytes`] this does *not* handle Replace mode. The caller
/// must have prepared for undo.
pub fn ins_str(text: &[u8]) {
    let lnum = Win::current().cursor().lnum();

    if virtual_active(Win::current()) && Win::current().cursor().coladd() > 0 {
        coladvance_force(getviscol());
    }

    let _ = change_in_line(lnum, Win::current().cursor().col(), 0, text);
    Win::current()
        .cursor()
        .set_col(Win::current().cursor().col() + len_as_int(text.len()));
}

/// Delete the character under the cursor.
///
/// With `fixpos`, don't leave the cursor on the NUL past the end of the line.
pub fn del_char(fixpos: bool) -> Result<(), Failed> {
    // Make sure the cursor is at the start of a character.
    mb_adjust_cursor();
    let cursor = Win::current().w_cursor();
    let mut lines = Buf::current().lines();
    if cstr::byte_at(&lines.line(cursor.lnum), cursor.col.as_usize()) == b'\0' {
        return Err(Failed);
    }
    del_chars(1, c_int::from(fixpos))
}

/// [`del_bytes`] counted in characters rather than bytes.
pub fn del_chars(count: c_int, fixpos: c_int) -> Result<(), Failed> {
    let cursor = Win::current().w_cursor();
    let col = cursor.col.as_usize();
    let bytes = {
        let mut lines = Buf::current().lines();
        let line = lines.line(cursor.lnum);
        let mut at = col;
        let mut i = 0;
        while i < count && at < line.len() {
            at += cluster_len(&line[at..]);
            i += 1;
        }
        drop(line);
        at - col
    };
    del_bytes(len_as_int(bytes), fixpos != 0, true)
}

/// Whether the character at byte `next` of `line` belongs to the grapheme
/// cluster of the one at byte `at` -- upstream's `utf_composinglike`, with
/// the walk state it carries.
fn composes_with(line: &[u8], at: usize, next: usize, state: &mut GraphemeState) -> bool {
    // ASCII never combines, and this is the hot answer; the end of the line
    // reads as its NUL.
    cstr::byte_at(line, next) >= 0x80
        && iscomposing(char_at(&line[at..]), char_at(&line[next..]), Some(state))
}

/// Delete `count` bytes at the cursor.
///
/// With `fixpos_arg`, don't leave the cursor on the NUL past the end of the
/// line; with `use_delcombine`, 'delcombine' applies, so that deleting a
/// character that carries combining marks takes only the last mark.
///
/// Answers `Err` on the NUL past the end of the line or for a negative
/// `count`, `Ok` otherwise.
pub fn del_bytes(mut count: i32, fixpos_arg: bool, use_delcombine: bool) -> Result<(), Failed> {
    let lnum = Win::current().cursor().lnum();
    let mut col = Win::current().cursor().col();
    let mut fixpos = fixpos_arg;
    let oldlen = Buf::current().lines().line_len(lnum);

    // Nothing to do on the NUL after the line.
    if col >= oldlen {
        return Err(Failed);
    }
    if count == 0 {
        return Ok(());
    }
    if count < 1 {
        siemsg!(
            "E292: Invalid count for del_bytes(): {}",
            int64_t::from(count)
        );
        return Err(Failed);
    }

    // With 'delcombine', deleting (less than) one character takes only the
    // last combining character off it -- and then the cursor must not move,
    // because the base character is still there.
    if p_deco() && use_delcombine {
        let mut lines = Buf::current().lines();
        let line = lines.line(lnum);
        let at = col.as_usize();
        if cluster_len(&line[at..])
            >= usize::try_from(count).expect("a character count to delete is never negative")
        {
            let mut state: GraphemeState = GRAPHEME_STATE_INIT as GraphemeState;
            let mut n = at + char_len(&line[at..]);
            if composes_with(&line, at, n, &mut state) {
                // Walk to the last composing character; there can be several.
                // Continue from the second character: the first pair already
                // advanced the state.
                loop {
                    col = ColNr::from_index(n);
                    count = len_as_int(char_len(&line[n..]));
                    n += usize::try_from(count)
                        .expect("a character's byte length is never negative");
                    if !composes_with(&line, col.as_usize(), n, &mut state) {
                        break;
                    }
                }
                fixpos = false;
            }
        }
        drop(line);
    }

    // What is left to move up, including the trailing NUL.
    let mut movelen = oldlen - col - count + 1;
    if movelen <= 1 {
        // The count reached the end of the line, so clamp it. Taking off
        // the last character of a non-blank line would leave the cursor on
        // the NUL, which `fixpos` forbids unless Insert mode is about to
        // restart or 'virtualedit' contains "onemore".
        if col > ColNr::ZERO
            && fixpos
            && RESTART_EDIT.get().is_nul()
            && get_ve_flags(Win::current()) & OPT_VE_FLAG_ONEMORE == 0
        {
            Win::current()
                .cursor()
                .set_col(Win::current().cursor().col() - 1);
            Win::current().cursor().set_coladd(0);
            let at = Win::current().cursor().col().as_usize();
            let back = head_off(&Buf::current().lines().line(lnum), at);
            Win::current().cursor().set_col(
                Win::current().cursor().col() - ColNr::try_from(back).unwrap_or(ColNr::ZERO).get(),
            );
        }
        count = oldlen - col;
        movelen = 1;
    }
    let newlen = oldlen - count;

    // An already-allocated line can be edited in place; one that is still
    // in its block has to be copied.
    if ml_line_alloced() {
        // The cached line is this buffer's own, `oldlen + 1` bytes of it, so
        // the tail moves up inside it. `movelen` counts the NUL.
        let buffer = Buf::current();
        let counts = {
            let cached = buffer.lend_line(buffer.ml(), false);
            deleted_counts(buffer, &cached, oldlen.as_usize())
        };
        book_deleted(buffer, counts);
        let mut held = buffer.ml();
        let line = held
            .owned_bytes_with_nul_mut()
            .expect("an allocated line is owned");
        let (at, gone, moved) = (
            col.as_usize(),
            usize::try_from(count).expect("a character count to delete is never negative"),
            usize::try_from(movelen).expect("the bytes after the deletion are never negative"),
        );
        line.copy_within(at + gone..at + gone + moved, at);
        drop(held);
        buffer.ml().set_cached_len(newlen + 1);
        inserted_bytes(lnum, col, count, 0);
    } else {
        let count = usize::try_from(count).expect("a character count to delete is never negative");
        let _ = change_in_line(lnum, col, count, b"");
    }
    Ok(())
}

/// Delete everything on the cursor line from the cursor onwards.
pub fn truncate_line(fixpos: c_int) {
    let lnum = Win::current().cursor().lnum();
    let col = Win::current().cursor().col();
    let _ = change_in_line(lnum, col, usize::MAX, b"");

    // Don't leave the cursor past the end of the line.
    if fixpos != 0 && Win::current().cursor().col() > ColNr::ZERO {
        Win::current()
            .cursor()
            .set_col(Win::current().cursor().col() - 1);
    }
}

/// Delete `nlines` lines at the cursor, with the "N fewer lines" message.
///
/// The cursor column is reset and the line clamped into the buffer; the
/// cursor's line is *not* otherwise moved.
pub fn del_lines(nlines: i32, undo: bool) {
    let first = Win::current().cursor().lnum();
    // A buffer of one empty line has nothing to delete: no change, and no
    // on_lines/on_bytes for one.
    if nlines <= 0 || buf_is_empty(Buf::current()) {
        return;
    }
    if undo && u_savedel(first, nlines).is_err() {
        return;
    }

    let mut n = 0;
    while n < nlines {
        if Buf::current().ml_flags().has(MlFlags::EMPTY) {
            break; // nothing to delete
        }
        let _ = ml_delete_flags(first, ML_DEL_MESSAGE);
        n += 1;
        // Delete the *same* line over and over, until the buffer runs out.
        if first > Buf::current().line_count() {
            break;
        }
    }

    Win::current().cursor().set_col(ColNr::ZERO);
    check_cursor_lnum(Win::current());
    deleted_lines_mark(first, n);
}
