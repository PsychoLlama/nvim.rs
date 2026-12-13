//! The pike VM: advance a list of threads over the input one character at a
//! time.
//!
//! Two lists are alive at once — the threads at the current position and the
//! threads that survive to the next — and they swap each step. A thread is a
//! state plus the capture positions it reached it with, so a state can be on
//! the list more than once with different captures, and the order of the
//! list is the priority order the submatch rules need: the first thread to
//! reach `NFA_MATCH` wins.
//!
//! What each thread's state *says* lives in [`super::step`]; this is the
//! loop that asks and the bookkeeping around it.

#![forbid(unsafe_code)]

use crate::host::Host;
use crate::{ColNr, LineNr};
use crate::{NfaOp, TIME_CHECK_INTERVAL};
use core::ffi::c_int;
use unicode::Codepoint;

use super::list::{BLANK_SUBS, NfaPim, ThreadList, addstate, addstate_here};
use super::program::{NfaRegProg, NfaState, StateId};
use super::run::nfa_did_time_out;
use super::step::{Run, Step, lookaround_held, step};
use super::sub::{copy_sub, copy_sub_off, has_zsubexpr, match_follows_from};
use crate::{
    NFA_MAX_STATES, NFA_TOO_EXPENSIVE, PimResult, RegSubs, Rex, recursive_regmatch, reg_breakcheck,
    reg_getline, reg_nextline, skip_to_start,
};

/// Run the machine `start` over the input, from `rex.input`.
///
/// `submatch` receives the captures of a successful match and `m` is the
/// scratch set the threads carry; `listids` is scratch for a nested
/// lookaround's generation counters. Returns 1 on a match, 0 on none, or
/// `NFA_TOO_EXPENSIVE` when the pattern outgrew the automatic engine.
pub(crate) fn nfa_regmatch<H: Host>(
    rex: Rex<'_, H>,
    prog: &NfaRegProg,
    start: StateId,
    submatch: &mut RegSubs,
    m: &mut RegSubs,
    listids: &mut Vec<c_int>,
) -> c_int {
    reg_breakcheck(rex);
    if rex.host().interrupted() || nfa_did_time_out(rex) {
        return 0;
    }
    rex.set_nfa_match(0);

    let nstate = prog.nstate;
    let capacity = usize::try_from(nstate + 1).expect("a program's state count is never negative");
    let mut list = [
        ThreadList::new(rex, prog.nfa(), &prog.spare, capacity),
        ThreadList::new(rex, prog.nfa(), &prog.spare, capacity),
    ];

    // The whole pattern is wrapped in group 0, and when it is the
    // machine's own entry the match's start is recorded here rather
    // than by walking into it.
    let states = prog.nfa();
    let start = states.state(start);
    let toplevel = start.c == NfaOp::Mopen.code();
    // Where every thread starts, here and at each restart: past the
    // group-0 bracket when it is the entry.
    let entry = if toplevel {
        states.state(start.out)
    } else {
        start
    };
    list[0].id = rex.nfa_listid() + 1;
    if toplevel {
        record_match_start(rex, m, 0);
        m.norm.in_use = 1;
    }
    let seeded = addstate(&mut list[0], entry, m, None, 0);

    if !seeded {
        rex.set_nfa_match(NFA_TOO_EXPENSIVE);
    } else {
        // Scratch for the one call that may not hand `addstate` a capture
        // set that lives in the list it is adding to — see `deliver`.
        let mut here = BLANK_SUBS;
        let mut run = Run {
            prog,
            submatch,
            m,
            listids,
            here: &mut here,
        };
        scan(rex, &mut list, entry, toplevel, &mut run);
    }
    let [a, b] = list;
    a.release(&prog.spare);
    b.release(&prog.spare);
    rex.nfa_match()
}

/// Record where group 0 starts, `off` bytes past the input.
fn record_match_start<H: Host>(rex: Rex<'_, H>, m: &mut RegSubs, off: c_int) {
    m.norm.list[0].start = rex.at_offset(off);
    if rex.multi() {
        // The column a `:substitute` resumes scanning from.
        m.norm.orig_start_col = rex.col() + off;
    }
}

/// The main loop: one pass per input character, restarting threads at
/// `entry`.
fn scan<'p, H: Host>(
    rex: Rex<'_, H>,
    list: &mut [ThreadList<'_, 'p, H>; 2],
    entry: &'p NfaState,
    toplevel: bool,
    run: &mut Run<'_, 'p>,
) {
    let prog = run.prog;
    let states = prog.nfa();
    // Which of the two lists holds the threads at the current position.
    let mut current = 0;
    let mut go_to_nextline = false;

    loop {
        let curc = rex.char_here();
        let mut clen = rex.char_len();
        if curc == 0 {
            clen = 0;
            go_to_nextline = false;
        }

        // A pattern, not `split_at_mut`: the same two borrows, without the
        // slice calls a debug build makes of it at every position.
        let [first, second] = &mut *list;
        let (thislist, nextlist) = if current == 0 {
            (first, second)
        } else {
            (second, first)
        };
        current ^= 1;
        nextlist.clear();

        // Every position gets a fresh generation, which is how a state
        // knows whether it is already on a list.
        rex.set_nfa_listid(rex.nfa_listid() + 1);
        if prog.automatic && rex.nfa_listid() >= NFA_MAX_STATES {
            rex.set_nfa_match(NFA_TOO_EXPENSIVE);
            return;
        }
        thislist.id = rex.nfa_listid();
        nextlist.id = rex.nfa_listid() + 1;
        if thislist.len() == 0 {
            // Nothing alive: the match is over.
            return;
        }

        let mut matched = false;
        let mut listidx: c_int = 0;
        while usize::try_from(listidx).is_ok_and(|idx| idx < thislist.len()) {
            reg_breakcheck(rex);
            if rex.host().interrupted() || out_of_time(rex) {
                break;
            }
            let outcome = step(
                rex,
                states,
                thislist,
                nextlist,
                &mut listidx,
                run,
                curc,
                &mut clen,
                &mut go_to_nextline,
            );
            match outcome {
                Step::Dead => {}
                Step::Matched => {
                    matched = true;
                    break;
                }
                Step::TooExpensive => {
                    rex.set_nfa_match(NFA_TOO_EXPENSIVE);
                    return;
                }
                add => {
                    if !deliver(rex, thislist, nextlist, &mut listidx, run, clen, add) {
                        rex.set_nfa_match(NFA_TOO_EXPENSIVE);
                        return;
                    }
                }
            }
            listidx += 1;
        }

        if !matched && !restart(rex, entry, toplevel, nextlist, run, clen) {
            return;
        }

        if clen != 0 {
            rex.advance(clen);
        } else {
            // At the end of a line: carry on only if something still
            // wants the next one.
            if !go_to_nextline && !sub_match_spans_lines(rex) {
                return;
            }
            reg_nextline(rex);
        }
        reg_breakcheck(rex);
        if rex.host().interrupted() || out_of_time(rex) {
            return;
        }
    }
}

/// Has the caller's time limit passed? Checked one character in
/// [`TIME_CHECK_INTERVAL`], because reading the clock is not free.
fn out_of_time<H: Host>(rex: Rex<'_, H>) -> bool {
    if !rex.host().has_deadline() || !rex.time_check_due(TIME_CHECK_INTERVAL) {
        return false;
    }
    nfa_did_time_out(rex)
}

/// Does the lookaround being matched still have input left on a later line?
fn sub_match_spans_lines<H: Host>(rex: Rex<'_, H>) -> bool {
    rex.nfa_endp()
        .is_some_and(|endp| rex.multi() && rex.lnum() < endp.as_pos().lnum)
}

/// Put the state a thread decided on onto a list.
///
/// A thread carrying a postponed lookaround has to settle it first: the
/// lookaround is run here, once whatever came after it has proved itself.
/// Returns false when the lists could not grow.
fn deliver<'p, H: Host>(
    rex: Rex<'_, H>,
    thislist: &mut ThreadList<'_, 'p, H>,
    nextlist: &mut ThreadList<'_, 'p, H>,
    listidx: &mut c_int,
    run: &mut Run<'_, 'p>,
    clen: c_int,
    add: Step<'p>,
) -> bool {
    let (add_state, add_here, add_off, add_count) = match add {
        Step::Here(state) => (state, true, 0, 0),
        Step::Next { state, off, count } => (state, false, off, count),
        _ => return true,
    };

    let idx = usize::try_from(*listidx).expect("the thread index counts up from zero");
    let mut carries_pim = thislist.thread(idx).pim.result != PimResult::Unused;

    // The lookaround was postponed to here: settle it now, either
    // because there is no more input to postpone past or because the
    // state we are about to add ends the pattern.
    let prog = run.prog;
    if carries_pim && (clen == 0 || match_follows_from(prog.nfa(), add_state, 0)) {
        let t = thislist.thread_mut(idx);
        let pim_state = t.pim.state;
        let result = if t.pim.result == PimResult::Todo {
            let result = recursive_regmatch(rex, pim_state, Some(t.pim.end), run);
            t.pim.result = if result != 0 {
                PimResult::Match
            } else {
                PimResult::NoMatch
            };
            if lookaround_held(pim_state, result) {
                // Keep what the lookaround captured, but not its idea
                // of where the whole match starts.
                copy_sub_off(&mut t.pim.subs.norm, &run.m.norm);
                if has_zsubexpr(rex) {
                    copy_sub_off(&mut t.pim.subs.synt, &run.m.synt);
                }
            }
            result
        } else {
            // Already decided, on an earlier thread.
            c_int::from(t.pim.result == PimResult::Match)
        };
        if !lookaround_held(pim_state, result) {
            // The lookaround failed: the thread dies rather than being
            // added anywhere.
            return true;
        }
        copy_sub_off(&mut t.subs.norm, &t.pim.subs.norm);
        if has_zsubexpr(rex) {
            copy_sub_off(&mut t.subs.synt, &t.pim.subs.synt);
        }
        carries_pim = false;
    }

    // A still-postponed lookaround travels with the thread, and the
    // thread it came from may be overwritten as the list grows, so it
    // is copied out first.
    let pim_copy;
    let pim: Option<&NfaPim> = if carries_pim {
        pim_copy = thislist.thread(idx).pim;
        Some(&pim_copy)
    } else {
        None
    };

    if add_here {
        // `addstate_here` rewrites the list this thread lives in, so it
        // may not be handed a capture set that lives in it.
        let has_z = has_zsubexpr(rex);
        let t = thislist.thread(idx);
        copy_sub(&mut run.here.norm, &t.subs.norm);
        if has_z {
            copy_sub(&mut run.here.synt, &t.subs.synt);
        }
        addstate_here(thislist, add_state, run.here, pim, listidx)
    } else {
        let subs = &mut thislist.thread_mut(idx).subs;
        if !addstate(nextlist, add_state, subs, pim, add_off) {
            return false;
        }
        if add_count > 0 && nextlist.len() > 0 {
            // The thread owes more input than this character supplies;
            // `NFA_SKIP` counts it down.
            let last = nextlist.len() - 1;
            nextlist.thread_mut(last).count = add_count;
        }
        true
    }
}

/// Seed the next list with the machine's entry state again, so that a match
/// may also start one character further on.
///
/// Returns false when the whole match should stop — either because there is
/// nowhere left for one to start, or because the list could not grow, which
/// is reported as `NFA_TOO_EXPENSIVE` so the caller falls back to the
/// backtracking engine rather than believing there was no match.
/// `entry` is where a thread starts.
fn restart<'p, H: Host>(
    rex: Rex<'_, H>,
    entry: &'p NfaState,
    toplevel: bool,
    nextlist: &mut ThreadList<'_, 'p, H>,
    run: &mut Run<'_, 'p>,
    clen: c_int,
) -> bool {
    let prog = run.prog;
    if rex.nfa_match() != 0 || !wants_restart(rex, toplevel, clen) {
        return true;
    }
    if !toplevel {
        // A lookaround's own machine has no start column to move. At the
        // end of a line its match can only start on the next one: seed it
        // there rather than at the line break, so a capture in it does not
        // start before its text (vim 9.2.0825).
        let saved = (rex.line(), rex.input(), rex.lnum());
        if clen == 0
            && sub_match_spans_lines(rex)
            && let Some(next) = reg_getline(rex, rex.lnum() + 1)
        {
            rex.set_line(next);
            rex.set_input(0);
            rex.set_lnum(rex.lnum() + 1);
        }
        let seeded = seed(rex, nextlist, entry, run, clen);
        rex.set_line(saved.0);
        rex.set_input(saved.1);
        rex.set_lnum(saved.2);
        return seeded;
    }

    // The program may know the character every match starts with, in
    // which case there is no point restarting anywhere else.
    let regstart = prog.regstart;
    if regstart != 0 && clen != 0 {
        if nextlist.len() == 0 {
            // Nothing is alive, so jump the input straight to the next
            // place that character occurs.
            let mut col = rex.col() + clen;
            if skip_to_start(rex, regstart, &mut col).is_err() {
                return false;
            }
            rex.set_col(col - clen);
        } else {
            let next = rex.char_at_offset(clen);
            if next != regstart
                && (!rex.reg_ic() || Codepoint::new(next).fold() != Codepoint::new(regstart).fold())
            {
                return true;
            }
        }
    }
    // Only reachable on the match's first line, where `rex.lnum` is
    // still what the seeding call recorded.
    record_match_start(rex, run.m, clen);
    seed(rex, nextlist, entry, run, clen)
}

/// Put `state` on the next list, reporting `NFA_TOO_EXPENSIVE` if it would
/// not fit.
fn seed<'p, H: Host>(
    rex: Rex<'_, H>,
    nextlist: &mut ThreadList<'_, 'p, H>,
    state: &'p NfaState,
    run: &mut Run<'_, 'p>,
    clen: c_int,
) -> bool {
    let added = addstate(nextlist, state, run.m, None, clen);
    if !added {
        rex.set_nfa_match(NFA_TOO_EXPENSIVE);
        return false;
    }
    true
}

/// Is there anywhere left for a match to start?
fn wants_restart<H: Host>(rex: Rex<'_, H>, toplevel: bool, clen: c_int) -> bool {
    // The outer match may start at any column of the first line, up to
    // 'reg_maxcol' where the caller set one.
    if toplevel
        && rex.lnum() == LineNr::ZERO
        && clen != 0
        && (rex.reg_maxcol() == ColNr::ZERO || (rex.col()) < rex.reg_maxcol())
    {
        return true;
    }
    // A lookaround's machine may start anywhere before the position the
    // outer match told it to stop at.
    rex.nfa_endp().is_some_and(|endp| rex.is_before(endp))
}
