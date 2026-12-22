//! The public entry points: compiling a pattern and running it over a
//! string or a buffer.
//!
//! Two things happen here that the engines below do not see. One is
//! engine selection: `'regexpengine'` and a leading `\%#=` pick one, and
//! when the NFA engine gives up on a pattern (`NFA_TOO_EXPENSIVE`) the
//! pattern is recompiled for the backtracking engine and rerun. The other
//! is the match's context: each run builds its own [`RegExec`] on this
//! layer's stack — so a `\=` expression that starts a match of its own gets
//! a context of its own — and reads back what the engine left in it. A
//! caller that tries one pattern on line after line ([`walk_lines`]) has the
//! context built once and re-seated on each line, which is what a search
//! that fails on most lines would otherwise pay for per line.

#![forbid(unsafe_code)]

use core::cell::Cell;
use core::ffi::{CStr, c_int, c_uint};
use std::ffi::CString;

use ::regexp::{
    BtRegProg, CompileError, Engine, ExtMatchIo, ExtOut, GroupSlots, MatchSetup, NFA_TOO_EXPENSIVE,
    NfaRegProg, RE_AUTO, RE_NOBREAK, REX_ALL, REX_SET, RF_HAD_EOL, RF_HASNL, RegCompiler, RegExec,
    Rex, bt_regcomp, bt_regexec, nfa_regcomp, nfa_regexec,
};

use super::error::{refused, report};
use super::{AUTOMATIC_ENGINE, BACKTRACKING_ENGINE, NFA_ENGINE};
use super::{EditorEnv, EditorHost, Refused};
use crate::cstr;
use crate::global_cell::GlobalCell;
use crate::message::emsg_not_now;
use crate::message::{emsg, msg_str, verbose_enter, verbose_leave};
use crate::option::vars::{P_RE, p_re, p_verbose};
use crate::regexp::{RE_GROUPS, RegMMatch, RegMatch};
use crate::types::{ColNr, LPos, LineNr, OptInt, ProfTime};
use crate::winlayer::Buf;
use crate::winlayer::Win;
use i18n::gettext;
use unicode::WordSet;

/// The first line of the last buffer match, which upstream's `rex` kept
/// after the match was over: a string match never set it, so `\%'m` in one
/// compares the mark against that line. Kept here so that it still does.
static LAST_FIRSTLNUM: GlobalCell<LineNr> = GlobalCell::new(LineNr::ZERO);

/// How many matches (or expansions) are running, one inside another.
static MATCH_DEPTH: GlobalCell<c_int> = GlobalCell::new(0);

/// Run `f` as one of upstream's `rex` reservations: a buffer match or a
/// buffer expansion records its first line (`first`), and `f` is handed the
/// line in force. A nested reservation puts the outer one's line back when it
/// is done, as restoring the whole of `rex` around a nested match did.
#[inline(always)]
pub(crate) fn in_match_scope<R>(first: Option<LineNr>, f: impl FnOnce(LineNr) -> R) -> R {
    let depth = MATCH_DEPTH.get();
    let saved = LAST_FIRSTLNUM.get();
    if let Some(first) = first {
        LAST_FIRSTLNUM.set(first);
    }
    MATCH_DEPTH.set(depth + 1);
    let result = f(LAST_FIRSTLNUM.get());
    MATCH_DEPTH.set(depth);
    if depth > 0 {
        LAST_FIRSTLNUM.set(saved);
    }
    result
}

/// One engine's program.
#[derive(Clone, Debug)]
pub(crate) enum Program {
    Bt(BtRegProg),
    Nfa(NfaRegProg),
}

/// A compiled pattern: the engine's program, and what [`vim_regcomp`]
/// recorded about how it was asked for.
#[derive(Clone, Debug)]
struct Compiled {
    /// The engine 'regexpengine' or a `\%#=` named: automatic, backtracking
    /// or NFA. An automatic one may hand the pattern over mid-match.
    engine: c_uint,
    /// The `RE_*` flags the pattern was compiled with, which a recompile for
    /// the other engine repeats.
    re_flags: c_int,
    program: Program,
}

/// A compiled pattern, owned: dropped when its holder lets go, and replaced
/// in place when the NFA engine hands a pattern to the backtracking one.
///
/// Upstream shares a `regprog_T *` between whoever compiled it and whoever
/// matches with it, and a match may free it and put a recompiled program in
/// the caller's `regmatch_T`. Here the program is a box with one owner: a
/// match borrows it `&mut` from wherever it lives — a [`RegMatch`], a
/// [`RegMMatch`], a field of its own — and a recompile replaces it there,
/// so the owner gets the new program back through the same place.
///
/// `Clone` is a deep copy, for the one holder that needs a private program
/// per redraw (a window's match list).
#[derive(Clone, Debug)]
pub struct OwnedProg(Box<Compiled>);

impl OwnedProg {
    /// [`vim_regcomp`]: `None` when the pattern does not compile.
    pub fn compile(expr: &CStr, re_flags: c_int) -> Option<OwnedProg> {
        vim_regcomp(expr, re_flags)
    }

    /// The `RF_*` flags the compiler found.
    fn regflags(&self) -> c_uint {
        match &self.0.program {
            Program::Bt(bt) => bt.flags(),
            Program::Nfa(nfa) => nfa.flags(),
        }
    }

    /// Can the pattern match across a line break?
    pub fn is_multiline(&self) -> bool {
        self.regflags() & RF_HASNL as c_uint != 0
    }

    /// Did the pattern end with a `\n` that a search should treat as
    /// "match at end of line"? Read by the syntax code right after a compile.
    pub(crate) fn had_eol(&self) -> bool {
        self.regflags() & RF_HAD_EOL != 0
    }

    /// Does the program belong to the backtracking engine, and has its magic
    /// number not survived? Only that engine's programs carry one.
    pub(crate) fn magic_wrong(&self) -> bool {
        matches!(&self.0.program, Program::Bt(bt) if !bt.is_stamped())
    }

    /// Was it compiled with `RE_NOBREAK`?
    fn nobreak(&self) -> bool {
        self.0.re_flags & RE_NOBREAK != 0
    }

    /// May the NFA engine give the pattern up for the backtracking one?
    fn automatic(&self) -> bool {
        self.0.engine == AUTOMATIC_ENGINE
    }

    /// Does the program have `\z(` groups, and so need slots for them?
    #[inline(always)]
    fn has_z(&self) -> bool {
        match &self.0.program {
            Program::Bt(bt) => bt.z_groups() == REX_SET,
            Program::Nfa(nfa) => nfa.z_groups() == REX_SET,
        }
    }

    /// Run the program over the match `rex` is set up for, from column
    /// `col`: the engine the program came from runs it.
    #[inline(always)]
    fn run(&self, rex: Rex<'_, EditorHost>, col: ColNr) -> c_int {
        match &self.0.program {
            Program::Bt(bt) => bt_regexec(rex, bt, col).get(),
            Program::Nfa(nfa) => nfa_regexec(rex, nfa, col),
        }
    }

    /// [`vim_regexec`] of this pattern over `line` from byte `col`: the
    /// match (holding no program), or `None`.
    pub(crate) fn exec(&mut self, line: &CStr, col: usize, ignore_case: bool) -> Option<RegMatch> {
        let mut matches = RegMatch::new(None, ignore_case);
        regexec_string(self, &mut matches, line, col, false).then_some(matches)
    }

    /// [`vim_regexec_nl`] of this pattern over `line` from byte `col`: as
    /// [`OwnedProg::exec`], with a newline in `line` matched as one.
    pub(crate) fn exec_nl(
        &mut self,
        line: &CStr,
        col: usize,
        ignore_case: bool,
    ) -> Option<RegMatch> {
        let mut matches = RegMatch::new(None, ignore_case);
        regexec_string(self, &mut matches, line, col, true).then_some(matches)
    }

    /// [`vim_regexec_multi`] of this pattern over `buffer` from line `lnum`,
    /// column `col`, with `rmp`'s other settings (its own program, if it has
    /// one, is not the one run). Answers the number of lines the match spans,
    /// or zero.
    pub(crate) fn exec_multi(
        &mut self,
        rmp: &mut RegMMatch,
        win: Option<Win>,
        buffer: Buf,
        lnum: LineNr,
        col: ColNr,
    ) -> LineNr {
        let (_, out) = MultiOut::split(rmp);
        let io = ExtMatchIo {
            input: None,
            output: None,
        };
        walk_with(
            self,
            out,
            win,
            &buffer,
            None,
            io,
            None,
            Some(lnum),
            |lines| lines.exec_seated(lnum, col, &mut false),
        )
    }
}

/// Compile `expr` into a program. A leading `\%#=0`, `\%#=1` or `\%#=2`
/// overrides 'regexpengine' for this pattern; with the automatic setting
/// the NFA engine is tried first and a refusal that said nothing falls back
/// to the backtracking one.
///
/// Answers `None` when the pattern does not compile; why has been said.
pub fn vim_regcomp(expr_arg: &CStr, re_flags: c_int) -> Option<OwnedProg> {
    vim_regcomp_ext(expr_arg, re_flags, 0).ok()
}

/// [`vim_regcomp`] for a syntax pattern: `extmatch` says which `\z`
/// specials it may use -- `REX_SET` for a region's start pattern, which
/// defines `\z(` groups, `REX_USE` for its skip and end patterns, which
/// match them with `\z1`..`\z9`.
///
/// The one place a compile refusal is said: the answer tells the caller
/// whether what was said blamed the pattern.
pub(crate) fn vim_regcomp_ext(
    expr_arg: &CStr,
    re_flags: c_int,
    extmatch: c_int,
) -> Result<OwnedProg, Refused> {
    let mut expr = expr_arg;
    // 'regexpengine' is 0, 1 or 2: the option refuses anything else.
    let mut engine = c_uint::try_from(p_re()).unwrap_or(AUTOMATIC_ENGINE);
    if expr.to_bytes().starts_with(b"\\%#=") {
        // The prefix may be the whole pattern, and then the byte after it
        // is the terminator -- which is not a digit, so the error below is
        // what upstream reports for it too.
        let chosen =
            c_uint::from(cstr::byte_at(expr.to_bytes(), 4)).wrapping_sub(c_uint::from(b'0'));
        if chosen == AUTOMATIC_ENGINE || chosen == BACKTRACKING_ENGINE || chosen == NFA_ENGINE {
            engine = chosen;
            expr = cstr::suffix(expr, 5);
        } else {
            emsg(gettext(
                c"E864: \\%#= can only be followed by 0, 1, or 2. The automatic engine will be used ",
            ));
            engine = AUTOMATIC_ENGINE;
        }
    }
    // The pattern can name a buffer-local thing (`\k`, say) while it is
    // being compiled, so the compiler reads the current buffer's.
    let buf = Buf::current();

    let program = if engine == BACKTRACKING_ENGINE {
        bt_compile(expr, re_flags, &EditorEnv(buf), extmatch)?
    } else {
        let automatic = engine == AUTOMATIC_ENGINE;
        let auto = if automatic { RE_AUTO } else { 0 };
        match nfa_regcomp(&mut RegCompiler::new(
            expr,
            re_flags + auto,
            &EditorEnv(buf),
            extmatch,
        )) {
            Ok(mut nfa) => {
                nfa.set_automatic(automatic);
                Program::Nfa(nfa)
            }
            Err(err) => {
                // Only retry when the NFA engine said nothing: a refusal it
                // said means the pattern is bad, not merely too much for that
                // engine. Upstream told the two apart by counting messages,
                // so a refusal said while messages are off is retried too.
                let said = !matches!(err, CompileError::Declined) && !emsg_not_now();
                report(&err);
                if said || !automatic {
                    return Err(refused(&err, Engine::Nfa));
                }
                engine = BACKTRACKING_ENGINE;
                if p_verbose() > 0 as OptInt {
                    verbose_enter();
                    msg_str(gettext(
                        c"Switching to backtracking RE engine for pattern: ",
                    ));
                    msg_str(expr);
                    verbose_leave();
                }
                bt_compile(expr, re_flags, &EditorEnv(buf), extmatch)?
            }
        }
    };
    Ok(OwnedProg(Box::new(Compiled {
        engine,
        re_flags,
        program,
    })))
}

/// [`bt_regcomp`], saying why when it refuses. A refusal found after the
/// program outgrew the node offsets is said first and then the length:
/// upstream checked the length on the way out.
fn bt_compile(
    expr: &CStr,
    re_flags: c_int,
    env: &EditorEnv,
    extmatch: c_int,
) -> Result<Program, Refused> {
    let mut rc = RegCompiler::new(expr, re_flags, env, extmatch);
    bt_regcomp(&mut rc).map(Program::Bt).map_err(|err| {
        report(&err);
        if rc.too_long() && !matches!(err, CompileError::TooLong) {
            report(&CompileError::TooLong);
        }
        refused(&err, Engine::Backtracking)
    })
}

/// Recompile the NFA program `prog` for the backtracking engine, which is
/// what a `NFA_TOO_EXPENSIVE` result asks for.
fn recompile_backtracking(prog: &OwnedProg, extmatch: bool) -> Option<OwnedProg> {
    let Program::Nfa(nfa) = &prog.0.program else {
        return None;
    };
    let pat: CString = nfa.pattern().to_owned();
    let save_p_re = p_re();
    P_RE.set(OptInt::from(BACKTRACKING_ENGINE));
    if p_verbose() > 0 as OptInt {
        verbose_enter();
        msg_str(gettext(
            c"Switching to backtracking RE engine for pattern: ",
        ));
        msg_str(&pat);
        verbose_leave();
    }
    // A buffer match may be a syntax match, whose `\z(` groups have to
    // survive the recompile.
    let new = vim_regcomp_ext(&pat, prog.0.re_flags, if extmatch { REX_ALL } else { 0 });
    P_RE.set(save_p_re);
    new.ok()
}

/// Run `prog` over the whole of `line`, starting at byte `col`, leaving the
/// groups in `matches` (whose own program is not the one run). `nl` allows
/// a `$` to match at the end of the string.
///
/// The line is a `&CStr` and not a `&[u8]` on purpose. Both engines treat
/// the terminator as a *position* rather than a bound — `$` matches there,
/// `\n` is tested for there, and every character step reads it before
/// deciding it has run out — so a length alone would not tell them where
/// the line ends. Taking the terminated string says that, and hands the
/// callers a type they can hold.
fn regexec_string(
    prog: &mut OwnedProg,
    matches: &mut RegMatch,
    line: &CStr,
    col: usize,
    nl: bool,
) -> bool {
    debug_assert!(col <= line.count_bytes(), "col past the end of the line");
    let col = ColNr::try_from(col).unwrap_or(ColNr::MAX);
    let text = line.to_bytes_with_nul();
    // A string match has no buffer of its own, but `\k` and friends still
    // need an 'iskeyword' to read.
    let buf = Buf::current();
    let run = StringRun {
        buffer: &buf,
        text,
        col,
        nl,
    };
    let result = in_match_scope(None, |firstlnum| {
        let result = run.once(prog, matches, firstlnum);
        if result == NFA_TOO_EXPENSIVE && prog.automatic() {
            run.again_backtracking(prog, matches, firstlnum)
        } else {
            result
        }
    });
    result > 0
}

/// What one string match runs with, whichever program runs it.
#[derive(Debug)]
struct StringRun<'a> {
    /// The current buffer, whose 'iskeyword' `\k` and friends read.
    buffer: &'a Buf,
    /// The string, its NUL included.
    text: &'a [u8],
    col: ColNr,
    nl: bool,
}

impl StringRun<'_> {
    /// Run `prog` once, leaving its groups in `matches` (as offsets into the
    /// string) on a hit and clearing them on a miss.
    #[inline(always)]
    fn once(&self, prog: &OwnedProg, matches: &mut RegMatch, firstlnum: LineNr) -> i32 {
        let zslots;
        let host = EditorHost::new(*self.buffer, None, None);
        let setup = MatchSetup {
            host: &host,
            ic: matches.rm_ic,
            nobreak: prog.nobreak(),
            ext_in: None,
            ext_out: None,
            zslots: if prog.has_z() {
                zslots = GroupSlots::new();
                Some(&zslots)
            } else {
                None
            },
        };
        let slots = GroupSlots::new();
        let ctx = RegExec::for_string(setup, self.text, self.nl, firstlnum, &slots);
        let result = prog.run(ctx.rex(), self.col);
        if let Some(col) = ctx.matchcol() {
            matches.rm_matchcol = col;
        }
        if result > 0 {
            record_groups(matches, &slots.starts.get(), &slots.ends.get());
        } else {
            matches.clear_groups();
        }
        result
    }

    /// The NFA engine gave up on the pattern: recompile it for the
    /// backtracking one, in place, and run that. A failed recompile keeps
    /// the old program and reports no match.
    #[cold]
    #[inline(never)]
    fn again_backtracking(
        &self,
        prog: &mut OwnedProg,
        matches: &mut RegMatch,
        firstlnum: LineNr,
    ) -> i32 {
        let Some(new) = recompile_backtracking(prog, false) else {
            return NFA_TOO_EXPENSIVE;
        };
        *prog = new;
        self.once(prog, matches, firstlnum)
    }
}

/// Copy the slots the engine filled into `matches`, as offsets into the
/// string the match ran over — which for a string match holds every
/// position: nothing in either engine moves a string match onto another
/// line.
fn record_groups(matches: &mut RegMatch, starts: &[LPos; RE_GROUPS], ends: &[LPos; RE_GROUPS]) {
    let offset =
        |pos: &LPos| (pos.lnum >= LineNr::ZERO).then(|| usize::try_from(pos.col).unwrap_or(0));
    for no in 0..RE_GROUPS {
        matches.starts[no] = offset(&starts[no]);
        matches.ends[no] = offset(&ends[no]);
    }
}

/// Run `matches`'s program over `line`, starting at byte `col`.
///
/// On a hit `matches`'s groups are byte offsets into `line`; on a miss they
/// are all unset, and so they are when `matches` holds no program. This
/// re-enters the editor — a `\=` expression can start a match of its own —
/// so nothing may be held across it.
pub fn vim_regexec(matches: &mut RegMatch, line: &CStr, col: usize) -> bool {
    regexec_holder(matches, line, col, false)
}

/// [`vim_regexec`] with `$` allowed to match at the end of the string.
pub fn vim_regexec_nl(matches: &mut RegMatch, line: &CStr, col: usize) -> bool {
    regexec_holder(matches, line, col, true)
}

/// [`regexec_string`] of the program `matches` holds, which is taken out for
/// the match and put back -- recompiled, it may be.
fn regexec_holder(matches: &mut RegMatch, line: &CStr, col: usize, nl: bool) -> bool {
    let Some(mut prog) = matches.regprog.take() else {
        matches.clear_groups();
        return false;
    };
    let matched = regexec_string(&mut prog, matches, line, col, nl);
    matches.regprog = Some(prog);
    matched
}

/// [`vim_regexec`] against a program the caller keeps in a slot of its own,
/// which the fall back to the backtracking engine replaces in place. No
/// program, no match.
pub fn vim_regexec_prog(
    prog: &mut Option<OwnedProg>,
    ignore_case: bool,
    line: &CStr,
    col: usize,
) -> bool {
    let Some(prog) = prog else {
        return false;
    };
    let mut matches = RegMatch::new(None, ignore_case);
    regexec_string(prog, &mut matches, line, col, false)
}

/// Run `rmp`'s program over `buffer` starting at line `lnum`, column `col`.
/// Answers the number of lines the match spans, or zero for no match (and
/// for no program). `tm` bounds how long the NFA engine may spend; a
/// match that runs out of it sets `timed_out`.
// Kept out of line: inlined into `searchit` and `next_search_hl` (as the
// optimizer chose on its own once unrelated code moved), the body below
// leaves its closure as a call of its own and costs those loops ~0.8 % of
// the memline benchmark's instructions and ~1.3 % of its time.
#[inline(never)]
pub fn vim_regexec_multi(
    rmp: &mut RegMMatch,
    win: Option<Win>,
    buffer: Buf,
    lnum: LineNr,
    col: ColNr,
    tm: Option<&ProfTime>,
    timed_out: Option<&mut bool>,
) -> LineNr {
    let io = ExtMatchIo {
        input: None,
        output: None,
    };
    regexec_multi_io(rmp, win, buffer, lnum, col, tm, timed_out, io, None)
}

#[allow(
    clippy::too_many_arguments,
    reason = "vim_regexec_multi's, and the `\\z` traffic"
)]
/// [`vim_regexec_multi`] with a syntax match's `\z` traffic.
fn regexec_multi_io(
    rmp: &mut RegMMatch,
    win: Option<Win>,
    buffer: Buf,
    lnum: LineNr,
    col: ColNr,
    tm: Option<&ProfTime>,
    timed_out: Option<&mut bool>,
    io: ExtMatchIo<'_>,
    words: Option<WordSet>,
) -> LineNr {
    // The program is borrowed where it lives, beside the slots the match
    // writes: a recompile for the backtracking engine replaces it in place.
    let (Some(prog), out) = MultiOut::split(rmp) else {
        return LineNr::ZERO;
    };
    let mut flag = false;
    let result = walk_with(
        prog,
        out,
        win,
        &buffer,
        tm,
        io,
        words,
        Some(lnum),
        |lines| lines.exec_seated(lnum, col, &mut flag),
    );
    if flag && let Some(timed_out) = timed_out {
        *timed_out = true;
    }
    result
}

/// Run `f` with `rmp`'s program set up to match line after line of
/// `buffer`: the match context is built once here and only re-seated per
/// line, so a walk that fails on most lines pays for the setup once. `None`
/// (and `f` not run) when `rmp` holds no program.
///
/// `tm` bounds how long each line's match may spend. To a match nested in
/// it (a `\=` expression, a callout) the walk is one running match.
pub(crate) fn walk_lines<R>(
    rmp: &mut RegMMatch,
    win: Option<Win>,
    buffer: &Buf,
    tm: Option<&ProfTime>,
    f: impl FnOnce(&mut LineMatcher<'_>) -> R,
) -> Option<R> {
    let (Some(prog), out) = MultiOut::split(rmp) else {
        return None;
    };
    let io = ExtMatchIo {
        input: None,
        output: None,
    };
    Some(walk_with(prog, out, win, buffer, tm, io, None, None, f))
}

/// [`walk_lines`] of `prog` with `out`'s settings and slots, and a syntax
/// match's `\z` traffic. With `seat_on`, the match is built on that line
/// already, for a caller that runs it there once.
#[allow(
    clippy::too_many_arguments,
    reason = "walk_lines's, the `\\z` traffic and the seat"
)]
#[inline(always)]
fn walk_with<R>(
    prog: &mut OwnedProg,
    out: MultiOut<'_>,
    win: Option<Win>,
    buffer: &Buf,
    tm: Option<&ProfTime>,
    io: ExtMatchIo<'_>,
    words: Option<WordSet>,
    seat_on: Option<LineNr>,
    f: impl FnOnce(&mut LineMatcher<'_>) -> R,
) -> R {
    let MultiOut {
        starts,
        ends,
        matchcol,
        ic,
        maxcol,
    } = out;
    // A recompile keeps the pattern, and with it its `\z(` groups and its
    // `RE_NOBREAK`: what is set up for the first program serves the next.
    let zslots;
    let host = EditorHost::new(*buffer, win, tm.copied()).with_words(words);
    let setup = MatchSetup {
        host: &host,
        ic,
        nobreak: prog.nobreak(),
        ext_in: io.input,
        ext_out: io.output.map(ExtOut::new),
        zslots: if prog.has_z() {
            zslots = GroupSlots::new();
            Some(&zslots)
        } else {
            None
        },
    };
    // The match writes the caller's slots in place, as upstream's did.
    let (starts, ends) = (Cell::from_mut(starts), Cell::from_mut(ends));
    let ctx = match seat_on {
        Some(lnum) => RegExec::for_buffer(setup, lnum, maxcol, starts, ends),
        None => RegExec::for_lines(setup, maxcol, starts, ends),
    };
    let mut lines = LineMatcher {
        ctx: &ctx,
        prog,
        matchcol,
    };
    in_match_scope(seat_on, |_| f(&mut lines))
}

/// A buffer match set up by [`walk_lines`], run one line at a time.
#[derive(Debug)]
pub(crate) struct LineMatcher<'t> {
    ctx: &'t RegExec<'t, EditorHost>,
    prog: &'t mut OwnedProg,
    matchcol: &'t mut ColNr,
}

impl LineMatcher<'_> {
    /// Run the program over buffer line `lnum` from column `col`, falling
    /// back to the backtracking engine when the NFA one gives up. Answers
    /// the number of lines the match spans, or zero; a match that ran out of
    /// time sets `timed_out`.
    ///
    /// The line is read afresh each time, as a single match reads it.
    pub(crate) fn exec(&mut self, lnum: LineNr, col: ColNr, timed_out: &mut bool) -> LineNr {
        LAST_FIRSTLNUM.set(lnum);
        self.ctx.seat(lnum);
        self.exec_seated(lnum, col, timed_out)
    }

    /// [`LineMatcher::exec`] of a match already seated on `lnum`.
    #[inline(always)]
    fn exec_seated(&mut self, lnum: LineNr, col: ColNr, timed_out: &mut bool) -> LineNr {
        let result = self.run(col, timed_out);
        let result = if result == NFA_TOO_EXPENSIVE && self.prog.automatic() {
            self.again_backtracking(lnum, col, timed_out)
        } else {
            result
        };
        // `NFA_TOO_EXPENSIVE` from a pattern that could not be recompiled
        // is no match.
        LineNr::new(result.max(0))
    }

    /// Run the program once, from where the match is seated.
    #[inline(always)]
    fn run(&mut self, col: ColNr, timed_out: &mut bool) -> i32 {
        let ctx = self.ctx;
        let result = self.prog.run(ctx.rex(), col);
        ctx.release_line();
        if let Some(col) = ctx.matchcol() {
            *self.matchcol = col;
        }
        if ctx.timed_out() {
            *timed_out = true;
        }
        result
    }

    /// The NFA engine gave up on the pattern: recompile it for the
    /// backtracking one, in place, and run that. A failed recompile keeps
    /// the old program rather than leaving the caller without one.
    #[cold]
    #[inline(never)]
    fn again_backtracking(&mut self, lnum: LineNr, col: ColNr, timed_out: &mut bool) -> i32 {
        let Some(new) = recompile_backtracking(self.prog, true) else {
            return NFA_TOO_EXPENSIVE;
        };
        *self.prog = new;
        self.ctx.seat(lnum);
        self.run(col, timed_out)
    }

    /// The column the last match really starts at, `\zs` aside.
    pub(crate) fn matchcol(&self) -> ColNr {
        *self.matchcol
    }

    /// Where group `no` of the last match starts, relative to the line it
    /// was run from.
    #[inline(always)]
    pub(crate) fn start(&self, no: usize) -> LPos {
        self.ctx.start(no)
    }

    /// Where group `no` of the last match ends, relative to the line it
    /// was run from.
    #[inline(always)]
    pub(crate) fn end(&self, no: usize) -> LPos {
        self.ctx.end(no)
    }
}

/// What a buffer match reads from its `RegMMatch` and writes back to it,
/// borrowed apart from the program that runs.
#[derive(Debug)]
struct MultiOut<'a> {
    starts: &'a mut [LPos; RE_GROUPS],
    ends: &'a mut [LPos; RE_GROUPS],
    matchcol: &'a mut ColNr,
    /// Ignore case, unless the pattern says otherwise.
    ic: bool,
    /// Give up once a match starts past this column, or 0 for no bound.
    maxcol: ColNr,
}

impl<'a> MultiOut<'a> {
    /// `rmm`'s program, and the rest of it as a match's settings and slots.
    fn split(rmm: &'a mut RegMMatch) -> (Option<&'a mut OwnedProg>, MultiOut<'a>) {
        let RegMMatch {
            regprog,
            startpos,
            endpos,
            rmm_matchcol,
            rmm_ic,
            rmm_maxcol,
        } = rmm;
        let out = MultiOut {
            starts: startpos,
            ends: endpos,
            matchcol: rmm_matchcol,
            ic: *rmm_ic != 0,
            maxcol: *rmm_maxcol,
        };
        (regprog.as_mut(), out)
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "vim_regexec_multi's, and the `\\z` traffic"
)]
/// [`vim_regexec_multi`] for a syntax pattern: `io.input` is what `\z1`..
/// `\z9` match, and a successful match leaves its own `\z(` captures in
/// `io.output` (or `None` when it has none).
pub(crate) fn vim_regexec_syntax(
    rmp: &mut RegMMatch,
    win: Option<Win>,
    buffer: Buf,
    lnum: LineNr,
    col: ColNr,
    tm: Option<&ProfTime>,
    timed_out: Option<&mut bool>,
    io: ExtMatchIo<'_>,
    words: WordSet,
) -> LineNr {
    regexec_multi_io(rmp, win, buffer, lnum, col, tm, timed_out, io, Some(words))
}

impl RegMatch {
    /// [`vim_regcomp`] into a match structure. `None` when the pattern does
    /// not compile.
    pub(crate) fn compile(expr: &CStr, re_flags: c_int, ignore_case: bool) -> Option<RegMatch> {
        vim_regcomp(expr, re_flags).map(|prog| RegMatch::new(Some(prog), ignore_case))
    }
}

impl RegMMatch {
    /// Override the case rule the pattern was compiled with: `:s///i`.
    pub(crate) fn set_ignore_case(&mut self, ignore_case: bool) {
        self.rmm_ic = c_int::from(ignore_case);
    }

    /// Whether there is a program.
    pub(crate) fn has_program(&self) -> bool {
        self.regprog.is_some()
    }

    /// Can the pattern match a line break?
    pub(crate) fn is_multiline(&self) -> bool {
        self.regprog.as_ref().is_some_and(OwnedProg::is_multiline)
    }

    /// [`vim_regexec_multi`] over `buffer` from line `lnum`, column `col`,
    /// with no time limit: how many lines the match spans (counting the
    /// one it starts in), or 0 for no match.
    pub(crate) fn exec(
        &mut self,
        win: Option<Win>,
        buffer: Buf,
        lnum: LineNr,
        col: ColNr,
    ) -> LineNr {
        vim_regexec_multi(self, win, buffer, lnum, col, None, None)
    }
}
