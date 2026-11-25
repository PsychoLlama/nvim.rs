//! What both engines ask of the running match rather than answering
//! themselves: the lines it reads, the capture slots it clears, and the
//! position tests (`\%V`, `\<`, a back-reference across lines).
//!
//! The match itself is a [`Rex`] — see [`super::rex`] for what it holds and
//! for the contract the lines it reads are borrowed under.

#![forbid(unsafe_code)]

use crate::RegCompiler;
use crate::cstr;
use crate::host::Host;
use core::ffi::{CStr, c_int};
use unicode::Codepoint;

use super::{
    CompileError, Compiled, MatchPos, Multi, NSUBEXP, PosKind, Rex, Verdict, cstrncmp, head_off_at,
    multi_kind, peekchr, prefix_at,
};
use crate::{ColNr, LineNr};
use unicode::strnicmp_in;

/// Let the user interrupt a long match, unless the caller asked for an
/// uninterruptible one (`RE_NOBREAK`, for matches run where input cannot
/// be read).
pub(crate) fn reg_breakcheck<H: Host>(rex: Rex<'_, H>) {
    if !rex.reg_nobreak() {
        rex.host().breakcheck();
    }
}

/// Is `c` a keyword character? 'iskeyword' is buffer-local and the buffer
/// being matched is not always the current one.
pub(crate) fn reg_iswordc<H: Host>(rex: Rex<'_, H>, c: c_int) -> bool {
    rex.host().words().contains(Codepoint::new(c))
}

/// What an empty line past the match's last one reads as.
const PAST_THE_END: &[u8] = b"\0";

/// Line `lnum` of the match, counted from its first line, with its NUL:
/// `None` above line 1 of the buffer, an empty line past the match's last
/// line.
///
/// A string match asks this only from `\%'m`, and then — as upstream — of
/// the current buffer, from the line the last buffer match started on.
pub(crate) fn reg_getline<'t, H: Host>(rex: Rex<'t, H>, lnum: LineNr) -> Option<&'t [u8]> {
    let first = rex.reg_firstlnum();
    if first + lnum.get() < LineNr::ONE {
        None
    } else if lnum > rex.reg_maxline() {
        Some(PAST_THE_END)
    } else {
        Some(rex.buffer_line(first + lnum.get()))
    }
}

/// The length of [`reg_getline`]'s line, its NUL left out; 0 for either
/// stand-in.
pub(crate) fn reg_getline_len<H: Host>(rex: Rex<'_, H>, lnum: LineNr) -> ColNr {
    reg_getline(rex, lnum).map_or(ColNr::ZERO, |line| {
        ColNr::try_from(line.len() - 1).unwrap_or(ColNr::MAX)
    })
}

/// The `\z1`..`\z9` captures of a syntax region's start match.
///
/// A syntax item keeps them for as long as it is on the parser's state
/// stack, and the state cache keeps a copy per cached line, so a set is
/// shared: [`ExtMatchRef`]. The end and skip patterns of the region read
/// them back through [`ExtMatchIo::input`].
#[derive(Default, Debug, PartialEq, Eq)]
pub struct ExtMatch {
    /// Slot `n` is what `\z(` group `n` matched; slot 0 is never set.
    pub(crate) matches: [Option<::std::ffi::CString>; NSUBEXP as usize],
}

/// A shared [`ExtMatch`].
pub type ExtMatchRef = ::std::rc::Rc<ExtMatch>;

/// Where a successful run leaves its `\z(` captures: the caller's slot, lent
/// for the run. A `Cell` because the run holds it through a shared borrow.
#[derive(Clone, Copy)]
pub struct ExtOut<'t>(&'t ::core::cell::Cell<Option<ExtMatchRef>>);

impl<'t> ExtOut<'t> {
    /// Lends `slot` to a run.
    #[inline]
    pub fn new(slot: &'t mut Option<ExtMatchRef>) -> Self {
        Self(::core::cell::Cell::from_mut(slot))
    }

    /// Stores a run's captures in the caller's slot.
    #[inline]
    pub(crate) fn set(self, captures: Option<ExtMatchRef>) {
        self.0.set(captures);
    }
}

/// By hand: the slot is a `Cell` of a non-`Copy` value, which cannot be read
/// through `&self`; and it is the caller's, written once at the end.
impl ::core::fmt::Debug for ExtOut<'_> {
    #[inline]
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        f.debug_tuple("ExtOut").finish_non_exhaustive()
    }
}

impl ExtMatch {
    /// Every slot: what each `\z(` group matched, slot 0 never set.
    #[inline]
    pub fn captures(&self) -> &[Option<::std::ffi::CString>] {
        &self.matches
    }

    /// What `\z(` group `no` matched, if it matched on one line.
    #[inline]
    pub fn capture(&self, no: usize) -> Option<&CStr> {
        self.matches[no].as_deref()
    }

    /// Record `text` as group `no`'s match. The capture is a C string to
    /// the matcher that reads it back, so it ends at a NUL in `text`.
    #[inline]
    pub fn set(&mut self, no: usize, text: &[u8]) {
        self.matches[no] = Some(cstr::owned(cstr::until_nul(text)));
    }
}

/// The `\z` traffic of one syntax match: the captures of the region's
/// start match that `\z1`..`\z9` read, and the slot, if any, the match's own
/// `\z(` captures go to when it succeeds.
#[derive(Debug)]
pub struct ExtMatchIo<'a> {
    pub input: Option<&'a ExtMatch>,
    pub output: Option<&'a mut Option<ExtMatchRef>>,
}

/// The character class of the character before the cursor; `None` at the
/// start of the line. Backs `\<` and `\>`.
pub(crate) fn reg_prev_class<H: Host>(rex: Rex<'_, H>) -> Option<c_int> {
    if rex.at_bol() {
        return None;
    }
    // The cursor is past the start of the line, so the byte before it is on
    // the line and the walk back stops at the line's start.
    let line = rex.line();
    let prev = rex.input() - 1;
    Some(
        rex.host()
            .words()
            .class_at(&line[prev - head_off_at(line, prev, rex.joins())..]),
    )
}

/// Is the position being matched inside the Visual area? Backs `\%V`.
pub(crate) fn reg_match_visual<H: Host>(rex: Rex<'_, H>) -> bool {
    // `\%V` is a buffer-position test: a string match has no position, and
    // must not go looking for a buffer line.
    if !rex.multi() {
        return false;
    }
    rex.host().in_visual(rex.buf_lnum(), rex.col(), rex.line())
}

/// Reset the `\1`..`\9` slots, or with `z` the `\z1`..`\z9` ones. Lazy: an
/// engine only pays for this if a match reaches a back-reference.
fn cleanup<H: Host>(rex: Rex<'_, H>, z: bool) {
    let need = if z {
        rex.need_clear_zsubexpr()
    } else {
        rex.need_clear_subexpr()
    };
    if !need {
        return;
    }
    // An unset slot is line -1 column -1 in either kind of match: upstream
    // memset a buffer match's to 0xff and a string match's to NULL.
    let unset = MatchPos::unset(PosKind::Buf).as_pos();
    let (starts, ends) = if z {
        (rex.zstarts(), rex.zends())
    } else {
        (rex.starts(), rex.ends())
    };
    starts.set([unset; NSUBEXP as usize]);
    ends.set([unset; NSUBEXP as usize]);
    if z {
        rex.set_need_clear_zsubexpr(false);
    } else {
        rex.set_need_clear_subexpr(false);
    }
}

pub(crate) fn cleanup_subexpr<H: Host>(rex: Rex<'_, H>) {
    cleanup(rex, false);
}

pub(crate) fn cleanup_zsubexpr<H: Host>(rex: Rex<'_, H>) {
    cleanup(rex, true);
}

/// Step the match on to the next line.
pub(crate) fn reg_nextline<H: Host>(rex: Rex<'_, H>) {
    rex.set_lnum(rex.lnum() + 1);
    rex.set_line(reg_getline(rex, rex.lnum()).unwrap_or(PAST_THE_END));
    rex.set_input(0);
    reg_breakcheck(rex);
}

/// Match the text a back-reference captured, which may span lines. On
/// success `*bytelen` is the length matched on the *last* line, which is
/// what the caller advances by.
pub(crate) fn match_with_backref<H: Host>(
    rex: Rex<'_, H>,
    start_lnum: LineNr,
    start_col: ColNr,
    end_lnum: LineNr,
    end_col: ColNr,
    mut bytelen: Option<&mut c_int>,
) -> Verdict {
    let mut clnum = start_lnum;
    let mut ccol = start_col;
    if let Some(n) = bytelen.as_deref_mut() {
        *n = 0;
    }
    loop {
        // Reading the captured line moves the one the match stands on, so
        // the captured text is copied out (to its line's end, as the
        // compare may look past the capture at combining characters) and
        // the match's own line fetched again after.
        let captured_line = reg_getline(rex, clnum).unwrap_or(PAST_THE_END);
        let mut len = if clnum == end_lnum {
            end_col - ccol
        } else {
            reg_getline_len(rex, clnum) - ccol
        };
        let mut captured = usize::try_from(ccol)
            .ok()
            .and_then(|at| captured_line.get(at..))
            .unwrap_or(PAST_THE_END)
            .to_vec();
        if captured.last() != Some(&0) {
            captured.push(0);
        }
        rex.set_line(reg_getline(rex, rex.lnum()).unwrap_or(PAST_THE_END));

        // `cstrncmp` can shorten `len` when a fold changed the encoded
        // length, and the caller is told how far to advance from it.
        let differs = if rex.reg_ic() {
            // A negative length was a huge `size_t` upstream: no bound.
            let n = usize::try_from(len).unwrap_or(usize::MAX);
            strnicmp_in(
                prefix_at(&captured, 0, n),
                prefix_at(rex.line(), rex.input(), n),
            ) != 0
        } else {
            cstrncmp(rex, &captured, rex.rest(), &mut len) != 0
        };
        if differs {
            return Verdict::NoMatch;
        }
        if let Some(n) = bytelen.as_deref_mut() {
            *n += len;
        }
        if clnum == end_lnum {
            return Verdict::Match;
        }
        if rex.lnum() >= rex.reg_maxline() {
            return Verdict::NoMatch;
        }
        // The capture continues on the next line, so the match must too, and
        // `*bytelen` restarts from that line's column 0.
        reg_nextline(rex);
        if let Some(n) = bytelen.as_deref_mut() {
            *n = 0;
        }
        clnum += 1;
        ccol = ColNr::ZERO;
        if rex.host().interrupted() {
            return Verdict::Fail;
        }
    }
}

/// Reject a repeat applied to `\zs`, or `\ze` when `ze`.
#[inline]
pub(crate) fn re_mult_next(rc: &mut RegCompiler, ze: bool) -> Compiled {
    if multi_kind(peekchr(rc)) == Some(Multi::Many) {
        return Err(CompileError::CannotRepeat { ze });
    }
    Ok(())
}
