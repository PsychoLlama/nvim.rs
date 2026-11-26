//! `vim.diff()`: the Lua binding over the bundled xdiff.
//!
//! The three shapes the binding can answer in are [`Mode`]: a unified-diff
//! *string* (the default), *nothing* with an `on_hunk` callback run per hunk,
//! or a *list* of `{start_a, count_a, start_b, count_b}` tuples
//! (`result_type = 'indices'`). The engine runs over the two strings where
//! they sit on the stack; a hunk callback is called once the diff is made,
//! over its hunks in order, and stops the walk by answering below zero.

#![forbid(unsafe_code)]

use crate::types::api::ERROR_TYPE_EXCEPTION;
use core::ffi::c_int;

use crate::api::keysets::KeyDict_xdl_diff;
use crate::api_error;
use crate::diff::locale_spaces;
use crate::lua::converter::pop_keydict;
use crate::lua::executor::until_nul;
use crate::lua::refs::StackRefs;
use crate::message_fmt::msg_bytes_opt;
use crate::types::{Error, Object};
use linematch::{Decision, skip_lines};
use luajit::abi::lua_Integer;
use luajit::lua_functions;
use luajit::stack::{At, CFunction, Kind, Raise, Stack};

lua_functions! {
    /// `vim.diff`.
    enum Diff in DIFF_FUNCTION {
        0 => c"diff": xdl_diff,
    }
}

/// `vim.diff`, for the state that registers it.
pub(crate) fn diff_function() -> CFunction {
    DIFF_FUNCTION[0].entry()
}

/// What `vim.diff` was asked to produce.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    /// A unified-diff string.
    Unified,
    /// Nothing: `on_hunk` is called once per hunk instead.
    OnHunk,
    /// A list of `{start_a, count_a, start_b, count_b}` tuples.
    Locations,
}

/// A hunk's four coordinates: where the change starts in each document and
/// how many lines it covers there. Zero-based, as the engine reports them;
/// the `+ 1` that makes a non-empty side one-based happens on the way out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hunk {
    start_a: c_int,
    count_a: c_int,
    start_b: c_int,
    count_b: c_int,
}

impl Hunk {
    fn from_cb(start_a: c_int, count_a: c_int, start_b: c_int, count_b: c_int) -> Self {
        Hunk {
            start_a,
            count_a,
            start_b,
            count_b,
        }
    }

    /// The four numbers as Lua sees them: a non-empty side is one-based,
    /// an empty one keeps its start where it is.
    fn one_based(self) -> [c_int; 4] {
        [
            if self.count_a > 0 {
                self.start_a + 1
            } else {
                self.start_a
            },
            self.count_a,
            if self.count_b > 0 {
                self.start_b + 1
            } else {
                self.start_b
            },
            self.count_b,
        ]
    }
}

/// What the options table asked of the engine, beyond the [`Mode`].
#[derive(Default, Debug)]
struct Config {
    options: xdiff::Options,
    context: xdiff::Context,
    linematch: i64,
}

/// A context length as the engine counts one. A negative length is none: it
/// is not "less than none", and upstream's arithmetic on one describes a
/// hunk that is nowhere near the body it then writes (O-B15-1).
fn context_len(given: i64) -> usize {
    usize::try_from(given.max(0)).unwrap_or(usize::MAX)
}

/// A hunk as the engine reports it, in the `int`s the answer is made of.
/// Both documents are at most `INT_MAX` bytes, so no line number saturates.
fn as_hunk(hunk: &xdiff::Hunk) -> Hunk {
    let int = |n: usize| c_int::try_from(n).unwrap_or(c_int::MAX);
    Hunk::from_cb(
        int(hunk.before.start),
        int(hunk.before.len()),
        int(hunk.after.start),
        int(hunk.after.len()),
    )
}

/// The finer hunks `linematch` finds inside `hunk`, reported to `emit`. Runs
/// only when `linematch` is on and the hunk is small enough.
fn linematch_hunks(text_a: &[u8], text_b: &[u8], hunk: Hunk, iwhite: bool, emit: impl FnMut(Hunk)) {
    let count = |n: c_int| usize::try_from(n).unwrap_or(0);
    let block_a = skip_lines(text_a, count(hunk.start_a)).unwrap_or_default();
    let block_b = skip_lines(text_b, count(hunk.start_b)).unwrap_or_default();
    let lines = [count(hunk.count_a), count(hunk.count_b)];
    let decisions = linematch::align(&[block_a, block_b], &lines, iwhite);
    walk_decisions(hunk, &decisions, emit);
}

/// The finer hunks a run of `linematch` decisions carves `hunk` into.
///
/// Each decision says which of the two buffers its step consumed a line
/// from, so runs of the same decision are one hunk: the walk closes a hunk
/// when the decision changes and once more at the end. It therefore always
/// emits at least one hunk, even for no decisions at all.
fn walk_decisions(hunk: Hunk, decisions: &[Decision], mut emit: impl FnMut(Hunk)) {
    let mut lnuma = hunk.start_a;
    let mut lnumb = hunk.start_b;
    let mut current = Hunk::from_cb(lnuma, 0, lnumb, 0);
    for (i, &decision) in decisions.iter().enumerate() {
        if i != 0 && decisions[i - 1] != decision {
            emit(current);
            current = Hunk::from_cb(lnuma, 0, lnumb, 0);
        }
        if decision.takes(0) {
            lnuma += 1;
            current.count_a += 1;
        }
        if decision.takes(1) {
            lnumb += 1;
            current.count_b += 1;
        }
    }
    emit(current);
}

/// Read the options table at slot 3 into `config`, and answer which shape
/// the caller asked for, plus why a bad option stopped the read where it
/// was. An `on_hunk` callback is left on top of the stack.
fn process_xdl_diff_opts(stack: &mut Stack, config: &mut Config) -> (Mode, Option<Error>) {
    let mut opts = KeyDict_xdl_diff::default();
    let mut blame = None;
    let popped = pop_keydict(stack, &mut opts, &mut blame);

    // A bad option outranks a failed pop, which is the order the two had
    // when both wrote through one slot.
    let (mode, why) = apply_opts(stack, &opts, config);

    // The reference is in the registry of the state that made it, which on
    // a luv thread is not the main one: give it back there.
    if let Some(on_hunk) = opts.on_hunk {
        stack.unreference(on_hunk);
    }
    (mode, why.or(popped.err()))
}

/// The body of [`process_xdl_diff_opts`], split out so the keydict is freed
/// on every path — upstream's `goto exit`.
fn apply_opts(
    stack: &mut Stack,
    opts: &KeyDict_xdl_diff,
    config: &mut Config,
) -> (Mode, Option<Error>) {
    let mut had_result_type_indices = false;
    if let Some(result_type) = opts.result_type.as_ref()
        && result_type.as_cstr() != c"unified"
    {
        if result_type.as_cstr() == c"indices" {
            had_result_type_indices = true;
        } else {
            let why = Error::validation(c"not a valid result_type");
            return (Mode::Unified, Some(why));
        }
    }

    if let Some(named) = opts.algorithm.as_ref()
        && named.as_cstr() != c"myers"
    {
        let algorithm = [
            (c"minimal", xdiff::Algorithm::Minimal),
            (c"patience", xdiff::Algorithm::Patience),
            (c"histogram", xdiff::Algorithm::Histogram),
        ]
        .into_iter()
        .find(|(name, _)| *name == named.as_cstr());
        match algorithm {
            Some((_, algorithm)) => config.options.algorithm = algorithm,
            None => {
                let why = Error::validation(c"not a valid algorithm");
                return (Mode::Unified, Some(why));
            }
        }
    }

    if let Some(ctxlen) = opts.ctxlen {
        config.context.lines = context_len(ctxlen);
    }
    if let Some(interhunkctxlen) = opts.interhunkctxlen {
        config.context.interhunk = context_len(interhunkctxlen);
    }
    if let Some(given) = opts.linematch.as_ref() {
        match given {
            Object::Boolean(on) => config.linematch = if *on { i64::MAX } else { 0 },
            Object::Integer(n) => config.linematch = *n,
            _ => {
                let why = Error::validation(c"linematch must be a boolean or integer");
                return (Mode::Unified, Some(why));
            }
        }
    }

    let on = |given: Option<bool>| given.unwrap_or(false);
    config.options.ignore = xdiff::Ignore {
        whitespace: on(opts.ignore_whitespace),
        whitespace_change: on(opts.ignore_whitespace_change),
        whitespace_at_eol: on(opts.ignore_whitespace_change_at_eol),
        cr_at_eol: on(opts.ignore_cr_at_eol),
        blank_lines: on(opts.ignore_blank_lines),
    };
    config.options.indent_heuristic = on(opts.indent_heuristic);

    if let Some(on_hunk) = opts.on_hunk {
        // The callback is left on the stack for the hunk walk to copy.
        stack.push_reference(on_hunk);
        let is_function = stack.kind(At::TOP) == Kind::Function;
        let why = (!is_function).then(|| Error::validation(c"on_hunk is not a function"));
        return (Mode::OnHunk, why);
    }
    if had_result_type_indices {
        return (Mode::Locations, None);
    }
    (Mode::Unified, None)
}

/// One of the two document arguments, checked: a string of at most
/// `INT_MAX` bytes.
fn check_document(stack: &Stack, at: c_int) -> Result<(), Raise> {
    let Some(text) = stack.string(At::arg(at)) else {
        return Err(Raise::argument(at, "expected string"));
    };
    if c_int::try_from(text.len()).is_err() {
        return Err(Raise::argument(at, "string too long"));
    }
    Ok(())
}

/// Call the `on_hunk` callback (on top of the stack) for each of `hunks`, in
/// order. A number it answers below zero stops the walk, and so does a
/// failing callback -- whose error is then the answer.
fn call_on_hunk(stack: &mut Stack, hunks: &[Hunk]) -> Result<(), Option<Error>> {
    let callback = stack.top();
    for hunk in hunks {
        stack.push_value(callback);
        for value in hunk.one_based() {
            stack.push_integer(value as lua_Integer);
        }
        if stack.pcall(4, 1, None).is_err() {
            let why = stack.to_bytes(At::TOP).map(until_nul);
            return Err(Some(api_error!(
                ERROR_TYPE_EXCEPTION,
                "on_hunk: {}",
                msg_bytes_opt(why)
            )));
        }
        // `lua_tonumber(..)` as the C `int` it was cast to.
        #[allow(clippy::cast_possible_truncation)]
        let answer = if stack.is_number(At::TOP) {
            stack.to_number(At::TOP) as c_int
        } else {
            0
        };
        stack.set_top(callback);
        if answer < 0 {
            return Err(None);
        }
    }
    Ok(())
}

/// `vim.diff(a, b[, opts])`.
fn xdl_diff(stack: &mut Stack) -> Result<c_int, Raise> {
    if stack.top().index() < 2 {
        return Err(Raise::message("Expected at least 2 arguments"));
    }
    // Both stay on the stack for the whole call.
    check_document(stack, 1)?;
    check_document(stack, 2)?;

    let mut err = Error::none();
    let mut config = Config::default();
    let mut mode = Mode::Unified;

    if stack.top().index() == 3 {
        if stack.kind(At::arg(3)) != Kind::Table {
            return Err(Raise::argument(3, "expected table"));
        }
        let why;
        (mode, why) = process_xdl_diff_opts(stack, &mut config);
        if let Some(why) = why {
            err = why;
        }
    }

    // What the diff came to, pushed or called back once it is made.
    let mut unified = Vec::new();
    let mut hunks = Vec::new();
    if !err.is_set() {
        let text_a = stack.string(At::arg(1)).unwrap_or_default();
        let text_b = stack.string(At::arg(2)).unwrap_or_default();
        config.options.spaces = locale_spaces();
        let iwhite = config.options.ignore.whitespace;
        let linematch = config.linematch;
        match xdiff::diff(text_a, text_b, &config.options) {
            Err(_) => err = Error::exception(c"diff operation failed"),
            Ok(diff) if mode == Mode::Unified => unified = diff.unified(config.context),
            Ok(diff) => {
                for hunk in diff.hunks(config.context) {
                    let hunk = as_hunk(&hunk);
                    // A hunk wider than `linematch` is not worth refining.
                    if mode == Mode::Locations
                        && linematch > 0
                        && i64::from(hunk.count_a) + i64::from(hunk.count_b) <= linematch
                    {
                        linematch_hunks(text_a, text_b, hunk, iwhite, |finer| hunks.push(finer));
                    } else {
                        hunks.push(hunk);
                    }
                }
            }
        }
    }
    if !err.is_set()
        && mode == Mode::OnHunk
        && let Err(why) = call_on_hunk(stack, &hunks)
    {
        err = why.unwrap_or_else(|| Error::exception(c"diff operation failed"));
    }

    if err.is_set() {
        return Err(Raise::message(err.message_or_empty().to_bytes()));
    }
    match mode {
        Mode::Unified => {
            stack.push_bytes(&unified);
            Ok(1)
        }
        Mode::Locations => {
            stack.new_table(0, 0);
            for (n, hunk) in (1..).zip(hunks) {
                stack.new_table(0, 0);
                for (slot, value) in (1..).zip(hunk.one_based()) {
                    stack.push_integer(value as lua_Integer);
                    stack.raw_set_index(At::from_top(2), slot);
                }
                stack.raw_set_index(At::from_top(2), n);
            }
            Ok(1)
        }
        Mode::OnHunk => Ok(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A decision consuming a line from each of `buffers`.
    fn takes(buffers: &[usize]) -> Decision {
        Decision::of(buffers).expect("a decision names a buffer")
    }

    /// The step consumed a line from the first buffer, the second, or both
    /// (an unchanged line).
    fn first() -> Decision {
        takes(&[0])
    }
    fn second() -> Decision {
        takes(&[1])
    }
    fn both() -> Decision {
        takes(&[0, 1])
    }

    /// The hunks `walk_decisions` carves out of `hunk`, collected.
    fn walk(hunk: Hunk, decisions: &[Decision]) -> Vec<Hunk> {
        let mut hunks = Vec::new();
        walk_decisions(hunk, decisions, |finer| hunks.push(finer));
        hunks
    }

    /// A non-empty side is reported one-based; an empty one keeps its start,
    /// because a zero count means "before this line" rather than "at it".
    #[test]
    fn only_a_non_empty_side_shifts_to_one_based() {
        assert_eq!(Hunk::from_cb(3, 2, 7, 4).one_based(), [4, 2, 8, 4]);
        // A pure deletion: nothing in the second document.
        assert_eq!(Hunk::from_cb(3, 2, 7, 0).one_based(), [4, 2, 7, 0]);
        // A pure addition: nothing in the first.
        assert_eq!(Hunk::from_cb(3, 0, 7, 4).one_based(), [3, 0, 8, 4]);
        assert_eq!(Hunk::from_cb(0, 0, 0, 0).one_based(), [0, 0, 0, 0]);
    }

    /// A negative count cannot come out of `xdl_diff`, but the rule is
    /// `> 0` rather than `!= 0` and this is what says so.
    #[test]
    fn a_zero_count_is_the_only_thing_that_holds_the_start() {
        assert_eq!(Hunk::from_cb(5, 1, 5, 1).one_based(), [6, 1, 6, 1]);
        assert_eq!(Hunk::from_cb(5, 0, 5, 0).one_based(), [5, 0, 5, 0]);
    }

    /// No decisions still closes a hunk: `linematch` answering nothing
    /// leaves the empty hunk the walk started with, at the original start.
    #[test]
    fn an_empty_decision_run_still_emits_one_hunk() {
        assert_eq!(
            walk(Hunk::from_cb(4, 0, 9, 0), &[]),
            [Hunk::from_cb(4, 0, 9, 0)]
        );
    }

    /// One run of one decision is one hunk, and the counts are the run's
    /// length in whichever documents it consumed from.
    #[test]
    fn one_run_is_one_hunk() {
        assert_eq!(
            walk(Hunk::from_cb(0, 3, 0, 3), &[both(); 3]),
            [Hunk::from_cb(0, 3, 0, 3)]
        );
        assert_eq!(
            walk(Hunk::from_cb(0, 2, 0, 0), &[first(); 2]),
            [Hunk::from_cb(0, 2, 0, 0)]
        );
        assert_eq!(
            walk(Hunk::from_cb(0, 0, 0, 2), &[second(); 2]),
            [Hunk::from_cb(0, 0, 0, 2)]
        );
    }

    /// A change of decision closes a hunk and opens the next one where the
    /// closed one left the two line numbers -- which advance only in the
    /// document the decision consumed from.
    #[test]
    fn a_changed_decision_closes_the_hunk_at_the_lines_consumed() {
        let hunk = Hunk::from_cb(10, 2, 20, 2);
        let deletion_then_addition = [first(), first(), second(), second()];
        assert_eq!(
            walk(hunk, &deletion_then_addition),
            [Hunk::from_cb(10, 2, 20, 0), Hunk::from_cb(12, 0, 20, 2),]
        );
    }

    /// Three runs, each one step long: every hunk carries exactly the one
    /// line its decision consumed, and the starts chain through.
    #[test]
    fn every_alternation_is_its_own_hunk() {
        let alternating = [first(), second(), first()];
        assert_eq!(
            walk(Hunk::from_cb(0, 2, 0, 1), &alternating),
            [
                Hunk::from_cb(0, 1, 0, 0),
                Hunk::from_cb(1, 0, 0, 1),
                Hunk::from_cb(1, 1, 1, 0),
            ]
        );
    }

    /// The finer hunks cover the outer one exactly: the counts add up to
    /// what `xdl_diff` reported, and nothing overlaps.
    #[test]
    fn the_finer_hunks_tile_the_original() {
        let hunk = Hunk::from_cb(7, 3, 11, 3);
        let decisions = [both(), first(), second(), both()];
        let hunks = walk(hunk, &decisions);
        assert_eq!(hunks.iter().map(|h| h.count_a).sum::<c_int>(), hunk.count_a);
        assert_eq!(hunks.iter().map(|h| h.count_b).sum::<c_int>(), hunk.count_b);
        let (mut lnuma, mut lnumb) = (hunk.start_a, hunk.start_b);
        for finer in hunks {
            assert_eq!((finer.start_a, finer.start_b), (lnuma, lnumb));
            lnuma += finer.count_a;
            lnumb += finer.count_b;
        }
    }
}
