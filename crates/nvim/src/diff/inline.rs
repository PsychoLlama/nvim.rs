//! Which columns of a changed line changed.
//!
//! [`diff_find_change`] answers, for one line of one window, the list of
//! changed column ranges the drawer paints `DiffText` over, and
//! [`DiffLine::change`] is how the drawer reads a range back out.  [`f_diff_hl_id`] is the Vimscript front
//! door to the same answer, and the only way to observe any of it without a
//! screen.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use super::*;
use crate::narrow::as_index;
use crate::narrow::len_as_int;
use crate::narrow::number_as_int;
use crate::winlayer::{Buf, TabPage, Win};
use ::diffblocks::{Engine, Inline, LineChanges, LineKind};
use core::ffi::c_int;

/// Throw away the cached inline changes of the block holding `lnum`.
///
/// Only the `inline:char`/`inline:word` modes cache anything; the simple rule
/// is recomputed per line.
pub fn diff_update_line(lnum: LineNr) {
    if !DIFF_FLAGS.get().has(ALL_INLINE_DIFF) {
        return;
    }
    let tp = TabPage::current();
    let idx = tp.diff_index(Buf::current());
    if idx == DB_COUNT {
        return;
    }
    let idx = as_index(idx);
    tp.with_diff(|blocks| blocks.forget_inside(idx, lnum));
}

/// What has changed in one drawn line.
///
/// The drawer holds it across decoration providers, which run Lua that may
/// rebuild the block list of the tab page. It answers nothing then.
#[derive(Default, Debug)]
pub(crate) struct DiffLine(LineChanges);

impl DiffLine {
    /// How many changed ranges the line has.
    pub(crate) fn num_changes(&self) -> c_int {
        len_as_int(self.0.len())
    }

    /// Where change `i` starts, in the line that it starts in: the column
    /// the drawer compares against to step to the next one. Past every column
    /// when the change can no longer be read.
    pub(crate) fn raw_start(&self, i: c_int) -> c_int {
        let tp = TabPage::current().read();
        self.0.start(as_index(i), &tp.tp_diff).get()
    }

    /// Change `i`'s column range on this line: `(start, end, added)`.
    ///
    /// `added` says the range is an *addition* rather than a change, which the
    /// caller paints `DiffTextAdd` instead of `DiffText`. Past every column
    /// when the change can no longer be read.
    pub(crate) fn change(&self, i: c_int) -> (c_int, c_int, bool) {
        let tp = TabPage::current().read();
        let range = self.0.range(as_index(i), &tp.tp_diff);
        drop(tp);
        (range.start.get(), range.end.get(), range.is_added)
    }
}

/// How 'diffopt' says to look for changes inside a line.
fn inline_option() -> Inline {
    let flags = DIFF_FLAGS.get();
    if flags.has(DiffFlags::INLINE_WORD) {
        Inline::Words
    } else if flags.has(DiffFlags::INLINE_CHAR) {
        Inline::Chars
    } else if flags.has(DiffFlags::INLINE_NONE) {
        Inline::None
    } else {
        Inline::Simple
    }
}

/// The changed column ranges of `lnum` in `window`, and whether the line is an
/// addition rather than a change.
pub(crate) fn diff_find_change(window: Win, lnum: LineNr) -> (DiffLine, bool) {
    let tp = TabPage::current();
    let idx = tp.diff_index(window.buffer());
    if idx == DB_COUNT {
        return (DiffLine::default(), false);
    }
    let texts = tp.diff_texts();
    let (rules, inline) = (diff_rules(), inline_option());
    // Always slide diff splits along whitespace.
    let engine = || Engine {
        indent_heuristic: true,
        ..diff_engine()
    };
    let found = tp
        .with_diff(|blocks| blocks.look_inside(&texts, rules, inline, engine, as_index(idx), lnum));
    match found {
        Ok((changes, is_added)) => (DiffLine(changes), is_added),
        Err(_) => {
            emsg(gettext(E_PROBLEM_CREATING_INTERNAL_DIFF));
            (DiffLine::default(), false)
        }
    }
}

/// `diff_hlID(lnum, col)`: the highlight group one column of one line takes.
///
/// The answer is cached across calls, because the drawer asks it once per
/// column of a line -- but only under `inline:none`/`inline:simple`, where
/// one line has one range.  With `inline:char`/`inline:word` a line can carry
/// several, so the cache is bypassed and `diffline` is walked per column.
pub fn f_diff_hl_id(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    static PREV_LNUM: GlobalCell<LineNr> = GlobalCell::new(LineNr::ZERO);
    static CHANGEDTICK: GlobalCell<VarNumber> = GlobalCell::new(0);
    static FNUM: GlobalCell<c_int> = GlobalCell::new(0);
    static PREV_DIFF_FLAGS: GlobalCell<DiffFlags> = GlobalCell::new(DiffFlags::NONE);
    static CHANGE_START: GlobalCell<c_int> = GlobalCell::new(0);
    static CHANGE_END: GlobalCell<c_int> = GlobalCell::new(0);
    static HL_ID: GlobalCell<Hlf> = GlobalCell::new(HLF_NONE);

    let mut diffline = DiffLine::default();
    let cache_results = !DIFF_FLAGS.get().has(ALL_INLINE_DIFF);
    let lnum = tv_get_lnum(&args[0]).max(LineNr::ZERO);

    let stale = !cache_results
        || lnum != PREV_LNUM.get()
        || CHANGEDTICK.get() != Buf::current().b_changedtick()
        || FNUM.get() != Buf::current().handle().get()
        || DIFF_FLAGS.get() != PREV_DIFF_FLAGS.get();
    if stale {
        HL_ID.set(match diff_status(Win::current(), lnum).line {
            LineKind::Changed => {
                CHANGE_START.set(MAXCOL);
                CHANGE_END.set(-1);
                let added;
                (diffline, added) = diff_find_change(Win::current(), lnum);
                if added {
                    HLF_ADD
                } else {
                    // Only `inline:simple` caches: it has one range.
                    if cache_results && diffline.num_changes() > 0 {
                        let (start, end, _) = diffline.change(0);
                        CHANGE_START.set(start);
                        CHANGE_END.set(end);
                    }
                    HLF_CHD
                }
            }
            // The line has no counterpart at all.
            LineKind::Added => HLF_ADD,
            LineKind::Same => HLF_NONE,
        });
        if cache_results {
            PREV_LNUM.set(lnum);
            CHANGEDTICK.set(Buf::current().b_changedtick());
            FNUM.set(Buf::current().handle().get());
            PREV_DIFF_FLAGS.set(DIFF_FLAGS.get());
        }
    }

    if HL_ID.get() == HLF_CHD || HL_ID.get() == HLF_TXD {
        // Saturated: an `INT_MIN` column is before every change, not after.
        let col = number_as_int(tv_get_number(&args[1])).saturating_sub(1);
        if cache_results {
            HL_ID.set(if col >= CHANGE_START.get() && col < CHANGE_END.get() {
                HLF_TXD
            } else {
                HLF_CHD
            });
        } else {
            HL_ID.set(HLF_CHD);
            for i in 0..diffline.num_changes() {
                let (start, end, added) = diffline.change(i);
                if col >= start && col < end {
                    HL_ID.set(if added { HLF_TXA } else { HLF_TXD });
                    break;
                }
                // The ranges are in column order, so a column left of
                // this one's start is left of all the rest too.
                if col < start {
                    break;
                }
            }
        }
    }
    let id = VarNumber::from(HL_ID.get());
    result.write_number(id);
}
