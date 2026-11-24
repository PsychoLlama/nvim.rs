//! The position assertions: `\%23l`, `\%23c`, `\%23v`, `\%'m`, `\%#` and
//! `\%V`, each in its bare, `\%<` and `\%>` forms.
//!
//! None of them consume input; they only say whether the position the match
//! has reached is the one asked for.

#![forbid(unsafe_code)]

use super::program::NfaState;
use crate::narrow::const_len_as_int;
use crate::regexp::NfaOp;
use crate::regexp::host::Host;

use super::run::nfa_re_num_cmp;
use crate::mbyte::MB_MAXBYTES;
use crate::regexp::{Rex, reg_getline, reg_getline_len, reg_match_visual};
use crate::types::{ColNr, LineNr};

/// The column the match has reached, in bytes from the start of the line.
fn col<H: Host>(rex: Rex<'_, H>) -> ColNr {
    rex.col()
}

/// The buffer line the match has reached.
fn lnum<H: Host>(rex: Rex<'_, H>) -> LineNr {
    rex.buf_lnum()
}

/// `\%23l`: the line number, counted in the buffer rather than in the match.
///
/// Only a buffer match has line numbers, so a string match never satisfies
/// it.
pub(crate) fn at_line<H: Host>(rex: Rex<'_, H>, state: &NfaState) -> bool {
    let want = state.val;
    assert!(
        want >= 0 && rex.buf_lnum() >= LineNr::ZERO,
        "line assertion out of range"
    );
    rex.multi()
        && nfa_re_num_cmp(
            u64::from(want.cast_unsigned()),
            state.c - NfaOp::Lnum.code(),
            u64::from(lnum(rex).get().cast_unsigned()),
        )
}

/// `\%23c`: the byte column, counted from one.
pub(crate) fn at_col<H: Host>(rex: Rex<'_, H>, state: &NfaState) -> bool {
    debug_assert!(state.val >= 0, "column assertion out of range");
    nfa_re_num_cmp(
        u64::from(state.val.cast_unsigned()),
        state.c - NfaOp::Col.code(),
        u64::from(col(rex).get().cast_unsigned()) + 1,
    )
}

/// `\%23v`: the virtual column, counted from one — what the character looks
/// like it is at once tabs are expanded.
pub(crate) fn at_vcol<H: Host>(rex: Rex<'_, H>, state: &NfaState) -> bool {
    let op = state.c - NfaOp::Vcol.code();
    let want = state.val;
    let col = col(rex);
    // A virtual column is never smaller than the byte column divided by
    // the widest a character can be, so a `\%<` can be answered without
    // measuring anything.
    if op != 1 && col > ColNr::new(want * const_len_as_int(MB_MAXBYTES)) {
        return false;
    }
    // Likewise for `\%>`, but the bound is the tab width: no character
    // expands to more columns than one tab does.
    if op == 1 && col - 1 > ColNr::new(want) && col > ColNr::new(100) {
        let ts = rex.host().tabstop().max(4);
        if i64::from(col) > i64::from(want) * ts {
            return true;
        }
    }
    let lnum = rex.multi().then(|| lnum(rex));
    let vcol = rex.host().virtual_col(lnum, rex.line(), col);
    assert!(want >= 0, "virtual column assertion out of range");
    nfa_re_num_cmp(
        u64::from(want.cast_unsigned()),
        op,
        u64::from(vcol.get().cast_unsigned()) + 1,
    )
}

/// `\%'m`: the position of mark `m`.
pub(crate) fn at_mark<H: Host>(rex: Rex<'_, H>, state: &NfaState) -> bool {
    let col = if rex.multi() { col(rex) } else { ColNr::ZERO };
    let mark = u8::try_from(state.val)
        .ok()
        .and_then(|name| rex.host().mark(name));
    // Looking a mark up can move the memline's buffer out from under
    // the match.
    if rex.multi() {
        rex.seek(reg_getline(rex, rex.lnum()).unwrap_or(b"\0"), col);
    }
    let Some(pos) = mark.filter(|mark| mark.lnum > LineNr::ZERO) else {
        return false;
    };
    let here = lnum(rex);
    // A mark parked at MAXCOL means the end of its line.
    let pos_col = if pos.lnum == here && pos.col == ColNr::MAX {
        reg_getline_len(rex, LineNr::new(pos.lnum - rex.reg_firstlnum()))
    } else {
        pos.col
    };
    let want = state.c;
    if pos.lnum == here {
        if pos_col == col {
            want == NfaOp::Mark.code()
        } else if pos_col < col {
            want == NfaOp::MarkGt.code()
        } else {
            want == NfaOp::MarkLt.code()
        }
    } else if pos.lnum < here {
        want == NfaOp::MarkGt.code()
    } else {
        want == NfaOp::MarkLt.code()
    }
}

/// `\%#`: the cursor's own position.
pub(crate) fn at_cursor<H: Host>(rex: Rex<'_, H>) -> bool {
    rex.host()
        .cursor()
        .is_some_and(|cursor| lnum(rex) == cursor.lnum && col(rex) == cursor.col)
}

/// `\%V`: inside the Visual area.
pub(crate) fn in_visual<H: Host>(rex: Rex<'_, H>) -> bool {
    reg_match_visual(rex)
}
