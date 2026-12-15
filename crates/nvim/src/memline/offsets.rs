//! Byte offsets, as the editor asks for them: `line2byte`, `byte2line` and
//! `:goto`.
//!
//! The walk is the line store's ([`::memline::MemLine::find_line_or_offset`]);
//! what a line break counts for comes from the buffer's options.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use ::memline::Breaks;

use super::{low32, ml_flush_line, with_memline};
use crate::cursor::{check_cursor, coladvance};
use crate::fileio::EOL_DOS;
use crate::mark::setpcmark;
use crate::mbyte::mb_adjust_cursor;
use crate::option::get_fileformat;
use crate::types::{ColNr, LineNr};
use crate::winlayer::{Buf, Win};

impl Buf {
    /// Translate between line numbers and byte offsets, in whichever direction
    /// the caller left blank.
    ///
    /// With `lnum > 0` this returns the byte offset of the start of that line
    /// (and `offp` should be `None`). With `lnum == 0` it returns the line holding
    /// byte offset `*offp`, and writes the remaining column offset back through
    /// `offp`.
    ///
    /// `no_ff` counts one byte per line break whatever `'fileformat'` says, which
    /// is what byte tracking wants.
    ///
    /// `None` when there is nothing to answer from: no memline, a line past
    /// the end, or an offset one byte beyond it.
    pub fn find_line_or_offset(
        self,
        lnum: LineNr,
        offp: Option<&mut c_int>,
        no_ff: bool,
    ) -> Option<c_int> {
        let b = self;
        let crlf = !no_ff && get_fileformat(b) == EOL_DOS;

        // Take care of the cached line first, and only if it is before the
        // requested line. The value for the cached line is then cached in
        // turn: the extmark code wants the byte offset of the line being
        // edited, so a run of small edits to one line computes it once.
        //
        // Caching does not work with 'fileformat', which is no problem for
        // byte tracking (it ignores 'fileformat'), but a line2byte() call
        // does invalidate the cache for the time being.
        let can_cache = lnum != LineNr::ZERO && !crlf && b.ml().cached_lnum() == lnum;
        if lnum == LineNr::ZERO || b.ml().cached_lnum() < lnum || !no_ff {
            ml_flush_line(Buf::current());
        } else if can_cache && b.ml().cached_offset() > 0 {
            // Cut to the callers' `int`, as the walk's answer is.
            return Some(
                low32(i64::try_from(b.ml().cached_offset()).unwrap_or(i64::MAX)).cast_signed(),
            );
        }

        let breaks = Breaks {
            plain: no_ff,
            crlf,
            // Do not count the last line break with 'noeol' and either
            // 'bin' or 'nofixeol'.
            last_missing: (b.b_p_fixeol() == 0 || b.b_p_bin() != 0) && b.b_p_eol() == 0,
        };
        with_memline(b, |ml, host| {
            ml.find_line_or_offset(lnum, offp, breaks, can_cache, host)
        })
    }
}

/// Move the cursor to byte `cnt` of the buffer.
pub fn goto_byte(cnt: c_int) {
    let mut boff = cnt;
    ml_flush_line(Buf::current()); // the cached line may be dirty
    setpcmark();
    if boff != 0 {
        boff -= 1;
    }
    let found = Buf::current().find_line_or_offset(LineNr::ZERO, Some(&mut boff), false);
    if let Some(lnum) = found.filter(|&lnum| lnum >= 1) {
        Win::current().cursor().set_lnum(LineNr::new(lnum));
        Win::current().cursor().set_col(ColNr::new(boff));
        Win::current().cursor().set_coladd(0);
        Win::current().set_w_set_curswant(true);
    } else {
        // Past the end.
        Win::current()
            .cursor()
            .set_lnum(Buf::current().line_count());
        Win::current().set_w_curswant(ColNr::MAX);
        coladvance(Win::current(), ColNr::MAX);
    }
    check_cursor(Win::current());

    // Make sure the cursor is on the first byte of a multi-byte char.
    mb_adjust_cursor();
}
