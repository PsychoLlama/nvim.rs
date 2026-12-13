//! Matching a pattern against a string: the `match*()` family.
#![forbid(unsafe_code)]

use super::wrappers::arg_number_chk;
use super::{
    SOME_MATCH, SOME_MATCH_END, SOME_MATCH_LIST, SOME_MATCH_STR, SOME_MATCH_STR_POS, SomeMatchType,
    tv_get_buf,
};
use crate::eval::callback_call;
use crate::eval::encode::encode_tv2echo;
use crate::eval::funcs::builtin::EvalFuncData;
use crate::eval::typval::{
    ListRef, NumBuf, callback_free, dict_find, dict_get_callback, index_of, list_items,
    list_items_mut, list_uidx, tv_check_for_buffer_arg, tv_check_for_list_arg,
    tv_check_for_lnum_arg, tv_check_for_nonnull_dict_arg, tv_check_for_opt_dict_arg,
    tv_check_for_string_arg, tv_clear, tv_copy, tv_dict_alloc, tv_get_bool, tv_get_lnum_buf,
    tv_get_number_chk, tv_list_alloc, tv_list_alloc_ret,
};
use crate::fuzzy::{FUZZY_MATCH_MAX_LEN, fuzzy_match, matched_char_count};
use crate::mbyte::cluster_len;
use crate::memline::Lines;
use crate::memory::ThinCString;
use crate::message::state::DID_EMSG;
use crate::message::{E_BUFFER_IS_NOT_LOADED, emsg};
use crate::message_fmt::msg_cstr;
use crate::narrow::{as_index, len_as_integer, number_as_int};
use crate::option::SavedCpo;
use crate::option::vars::p_ic;
use crate::os::cshim::gettext;
use crate::regexp::{NSUBEXP, RegMatch};
use crate::regexp::{OwnedProg, RE_MAGIC, RE_STRING};
use crate::semsg;
use crate::types::{
    Callback, Failed, LIST_LEN_MAY_KNOW, LIST_LEN_UNKNOWN, LineNr, List, TypVal, VAR_BOOL,
    VAR_DICT, VAR_LIST, VAR_NUMBER, VAR_STRING, VarLock, VarNumber,
};
use core::ffi::{CStr, c_int};

/// A pattern compiled the way the whole family compiles one, with the
/// 'ignorecase' it was compiled under. `None` when it did not compile --
/// `vim_regcomp` has already reported why.
fn compile(pat: &CStr) -> Option<(OwnedProg, bool)> {
    OwnedProg::compile(pat, RE_MAGIC + RE_STRING).map(|prog| (prog, p_ic()))
}

/// The shared body of `match()`, `matchend()`, `matchlist()`, `matchstr()`
/// and `matchstrpos()`.
fn find_some_match(args: &[TypVal], result: &mut TypVal, kind: SomeMatchType) {
    let _cpo = SavedCpo::empty();
    result.write_number(-1);
    seed_answer(result, kind);

    // A List subject; `v:_null_list` is no subject at all.
    let is_list = args.first().is_some_and(|arg| arg.v_type() == VAR_LIST);
    let list: Option<&ListRef> = if is_list { args[0].list_shared() } else { None };
    if !(is_list && list.is_none()) {
        answer_some_match(args, list, result, kind);
    }

    // `matchstrpos()` on a String has no index to report, so the
    // placeholder seeded above comes back out.
    if kind == SOME_MATCH_STR_POS
        && list.is_none()
        && let Some(mut seeded) = result.list_mut()
    {
        drop(seeded.take_range(1, 1));
    }
}

/// Write the "no match" answer for `kind` into `result`, the one that stands
/// when the search is refused or finds nothing.
fn seed_answer(result: &mut TypVal, kind: SomeMatchType) {
    match kind {
        SOME_MATCH_LIST => {
            tv_list_alloc_ret(result, LIST_LEN_MAY_KNOW as isize);
        }
        SOME_MATCH_STR_POS => {
            // Seeded with the "no match" answer, which the caller trims
            // back to three items for a String subject.
            let mut seeded = tv_list_alloc_ret(result, 4);
            seeded.push_bytes(Some(b""));
            seeded.push_number(-1);
            seeded.push_number(-1);
            seeded.push_number(-1);
        }
        SOME_MATCH_STR => {
            result.write_string(None);
        }
        _ => {}
    }
}

/// Search the subject and overwrite the seeded `result` with what was found.
///
/// Answers `None`, leaving the seed, when an argument was refused (already
/// said), the pattern did not compile (`vim_regcomp` said why) or nothing
/// matched.
fn answer_some_match(
    args: &[TypVal],
    list: Option<&ListRef>,
    result: &mut TypVal,
    kind: SomeMatchType,
) -> Option<()> {
    let mut numbuf = NumBuf::new();
    let whole = if list.is_none() {
        numbuf.string(&args[0])
    } else {
        c""
    };
    let mut patbuf = NumBuf::new();
    let pat = patbuf.string_chk(&args[1]).ok()?;
    let mut walk = MatchWalk::new(list, whole, args.get(2..).unwrap_or(&[]))?;
    let (mut prog, ignore_case) = compile(pat)?;
    // The echo of the List item the walk is on.
    let mut echoed = ThinCString::empty();
    let hit = walk.find(&mut prog, ignore_case, &mut echoed)?;
    let subject = if list.is_some() {
        echoed.as_bytes()
    } else {
        whole[walk.skipped..].to_bytes()
    };
    walk.answer(kind, &hit, subject, result);
    Some(())
}

/// Where the search of a String or a List subject is.
#[derive(Debug)]
struct MatchWalk<'a> {
    list: Option<&'a ListRef>,
    /// A String subject (empty for a List).
    whole: &'a CStr,
    /// How far a `{start}` without a `{count}` moved a String subject on:
    /// the answers are counted from where it began.
    skipped: usize,
    /// The length of the String subject past `skipped`.
    len: usize,
    /// Where the List walk is; an index, because the echo is made afresh
    /// for every item.
    at: usize,
    /// `at` as the answer reports it.
    idx: c_int,
    /// Matches still to pass over before the one that answers.
    nth: VarNumber,
    /// The column the matcher starts at in a String subject.
    startcol: usize,
}

impl<'a> MatchWalk<'a> {
    /// Read `{start}` and `{count}` (`rest`, after the subject and the
    /// pattern). `None` when one was refused (already said) or the start is
    /// past the subject.
    fn new(list: Option<&'a ListRef>, whole: &'a CStr, rest: &[TypVal]) -> Option<Self> {
        let mut walk = MatchWalk {
            list,
            whole,
            skipped: 0,
            len: whole.count_bytes(),
            at: 0,
            idx: 0,
            nth: 1,
            startcol: 0,
        };
        let Some(start_arg) = rest.first() else {
            return Some(walk);
        };
        let mut error = false;
        let start = arg_number_chk(start_arg, Some(&mut error));
        if error {
            return None;
        }
        if let Some(list) = list {
            walk.idx = list_uidx(Some(&list.read()), number_as_int(start));
            walk.at = usize::try_from(walk.idx).ok()?;
        } else {
            let start = usize::try_from(start).unwrap_or(0);
            if start > walk.len {
                return None;
            }
            // With a `{count}` the start is a column the matcher is told
            // about, so that `^` still anchors to the real start of the
            // string; without one the string itself moves on.
            if rest.len() > 1 {
                walk.startcol = start;
            } else {
                walk.skipped = start;
                walk.len -= start;
            }
        }
        if let Some(count) = rest.get(1) {
            walk.nth = arg_number_chk(count, Some(&mut error));
        }
        if error {
            return None;
        }
        Some(walk)
    }

    /// Run `prog` over the String, or over each List item's echo (kept in
    /// `echoed`), until the `{count}`th match.
    fn find(
        &mut self,
        prog: &mut OwnedProg,
        ignore_case: bool,
        echoed: &mut ThinCString,
    ) -> Option<RegMatch> {
        loop {
            let subject = if let Some(list) = self.list {
                *echoed = encode_tv2echo(&list.read().items().get(self.at)?.li_tv);
                echoed.as_cstr()
            } else {
                &self.whole[self.skipped..]
            };
            let found = prog.exec_nl(subject, self.startcol, ignore_case);
            // `nth` counts down only on a match: the C spells this as
            // `match && (--nth <= 0)`, and the short circuit is what stops
            // a non-matching List item from consuming a count.
            if found.is_some() {
                self.nth -= 1;
                if self.nth <= 0 {
                    return found;
                }
            }
            if self.list.is_some() {
                self.at += 1;
                self.idx += 1;
                continue;
            }
            let hit = found?;
            // Same string, next match: step past the character the match
            // started on. A match that did not advance, or one past the
            // end, ends the search.
            let start = hit.starts[0].unwrap_or(0);
            self.startcol = start + cluster_len(&subject.to_bytes()[start..]);
            if self.startcol > self.len || self.startcol <= start {
                return None;
            }
        }
    }

    /// Overwrite the seeded `result` with `kind`'s answer for `hit` in
    /// `subject`.
    fn answer(&self, kind: SomeMatchType, hit: &RegMatch, subject: &[u8], result: &mut TypVal) {
        let skipped = self.skipped;
        match kind {
            SOME_MATCH_STR_POS => {
                // The four items seeded, overwritten in place.
                let mut seeded_list = result.list_mut();
                let seeded = list_items_mut(seeded_list.as_deref_mut());
                drop(seeded[0].li_tv.take_string());
                let span = hit.group(0).unwrap_or(0..0);
                seeded[0]
                    .li_tv
                    .write_string(Some(ThinCString::from_bytes(&subject[span.clone()])));
                seeded[2]
                    .li_tv
                    .write_number(len_as_integer(skipped + span.start));
                seeded[3]
                    .li_tv
                    .write_number(len_as_integer(skipped + span.end));
                if self.list.is_some() {
                    seeded[1].li_tv.write_number(VarNumber::from(self.idx));
                }
                drop(seeded_list);
            }
            SOME_MATCH_LIST => {
                let mut out = result.list_mut().expect("the list seeded");
                for i in 0..NSUBEXP as usize {
                    out.push_bytes(hit.group_bytes(i, subject));
                }
            }
            SOME_MATCH_STR => {
                if let Some(list) = self.list {
                    // A List subject answers with the whole item, not with
                    // the part that matched.
                    tv_copy(&list_items(Some(&list.read()))[self.at].li_tv, result);
                } else {
                    let span = hit.group(0).unwrap_or(0..0);
                    result.write_string(Some(ThinCString::from_bytes(&subject[span])));
                }
            }
            _ => {
                if self.list.is_some() {
                    result.write_number(VarNumber::from(self.idx));
                } else {
                    let edge = if kind == SOME_MATCH {
                        hit.starts[0]
                    } else {
                        hit.ends[0]
                    };
                    result.write_number(len_as_integer(skipped + edge.unwrap_or(0)));
                }
            }
        }
    }
}

/// Append one dict per match of `prog` in `text` to `out`.
fn get_matches_in_str(
    text: &CStr,
    (prog, ignore_case): (&mut OwnedProg, bool),
    out: &mut List,
    idx: c_int,
    submatches: bool,
    matchbuf: bool,
) {
    let bytes = text.to_bytes();
    let mut startidx = 0;
    while let Some(hit) = prog.exec_nl(text, startidx, ignore_case) {
        let held = tv_dict_alloc();
        let mut found = held.edit();
        // A buffer's matches are keyed by line number, a List's by the
        // index of the item they came from.
        let key: &[u8] = if matchbuf { b"lnum" } else { b"idx" };
        let _ = found.add_number(key, VarNumber::from(idx));
        let span = hit.group(0).unwrap_or(0..0);
        let _ = found.add_number(b"byteidx", len_as_integer(span.start));
        let _ = found.add_str_len(b"text", Some(&bytes[span.clone()]));
        if submatches {
            let groups = tv_list_alloc(isize::try_from(NSUBEXP).expect("ten sub-matches") - 1);
            for i in 1..NSUBEXP as usize {
                groups
                    .edit()
                    .push_bytes(Some(hit.group_bytes(i, bytes).unwrap_or(b"")));
            }
            let _ = found.add_list(b"submatches", Some(groups));
        }
        drop(found);
        out.push_dict(Some(held));
        // Resume past this match; stop at the end of the string, and
        // stop on a match that did not advance.
        startidx = span.end;
        if startidx >= bytes.len() || startidx <= span.start {
            return;
        }
    }
}

/// `matchbufline({buf}, {pat}, {lnum}, {end} [, {dict}])`.
pub fn f_matchbufline(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut numbuf = NumBuf::new();
    result.write_number(-1);
    tv_list_alloc_ret(result, LIST_LEN_UNKNOWN as isize);
    if tv_check_for_buffer_arg(args, 0).is_err()
        || tv_check_for_string_arg(args, 1).is_err()
        || tv_check_for_lnum_arg(args, 2).is_err()
        || tv_check_for_lnum_arg(args, 3).is_err()
        || tv_check_for_opt_dict_arg(args, 4).is_err()
    {
        return;
    }
    let prev_did_emsg = DID_EMSG.get();
    let buf = tv_get_buf(&args[0], 0);
    let Some(buf) = buf else {
        // Only report the name when `tv_get_buf` was silent about it.
        if DID_EMSG.get() == prev_did_emsg {
            let what = msg_cstr(numbuf.string(&args[0]));
            semsg!("E158: Invalid buffer name: {what}");
        }
        return;
    };
    if buf.ml().ml_mfp.is_none() {
        emsg(gettext(E_BUFFER_IS_NOT_LOADED));
        return;
    }
    let mut patbuf = NumBuf::new();
    let pat = patbuf.string(&args[1]);

    let did_emsg_before = DID_EMSG.get();
    let mut slnum: LineNr = tv_get_lnum_buf(&args[2], Some(buf));
    if DID_EMSG.get() > did_emsg_before {
        return;
    }
    if slnum < LineNr::ONE {
        let arg0 = "lnum";
        semsg!("E475: Invalid value for argument {arg0}");
        return;
    }
    let mut elnum: LineNr = tv_get_lnum_buf(&args[3], Some(buf));
    if DID_EMSG.get() > did_emsg_before {
        return;
    }
    if elnum < LineNr::ONE || elnum < slnum {
        let arg0 = "end_lnum";
        semsg!("E475: Invalid value for argument {arg0}");
        return;
    }
    elnum = elnum.min(buf.line_count());

    let Ok(submatches) = want_submatches(args, 4) else {
        return;
    };

    let _cpo = SavedCpo::empty();
    let Some((mut prog, ignore_case)) = compile(pat) else {
        return;
    };
    let mut out = result.list_mut().expect("the list allocated above");
    let mut lines = Lines::in_buffer(buf);
    while slnum <= elnum {
        let text = lines.line_cstr(slnum, 0);
        get_matches_in_str(
            &text,
            (&mut prog, ignore_case),
            &mut out,
            slnum.get(),
            submatches,
            true,
        );
        slnum += 1;
    }
}

/// The `{dict}` argument the two list-shaped matchers share: `submatches`
/// must be a Boolean if it is there at all. `None` means the argument was
/// rejected and the caller must stop.
fn want_submatches(args: &[TypVal], i: usize) -> Result<bool, Failed> {
    if args.len() <= i {
        return Ok(false);
    }
    let held = args[i].dict_ref();
    let Some(di) = dict_find(held.as_deref(), b"submatches") else {
        return Ok(false);
    };
    if di.di_tv.v_type() != VAR_BOOL {
        let arg0 = "submatches";
        semsg!("E475: Invalid value for argument {arg0}");
        return Err(Failed);
    }
    let out = Ok(tv_get_bool(&di.di_tv) != 0);
    drop(held);
    out
}

/// `match({expr}, {pat} [, {start} [, {count}]])`.
pub fn f_match(args: &[TypVal], result: &mut TypVal, _f: EvalFuncData) {
    find_some_match(args, result, SOME_MATCH)
}

/// `matchend({expr}, {pat} [, {start} [, {count}]])`.
pub fn f_matchend(args: &[TypVal], result: &mut TypVal, _f: EvalFuncData) {
    find_some_match(args, result, SOME_MATCH_END)
}

/// `matchlist({expr}, {pat} [, {start} [, {count}]])`.
pub fn f_matchlist(args: &[TypVal], result: &mut TypVal, _f: EvalFuncData) {
    find_some_match(args, result, SOME_MATCH_LIST)
}

/// `matchstr({expr}, {pat} [, {start} [, {count}]])`.
pub fn f_matchstr(args: &[TypVal], result: &mut TypVal, _f: EvalFuncData) {
    find_some_match(args, result, SOME_MATCH_STR)
}

/// `matchstrpos({expr}, {pat} [, {start} [, {count}]])`.
pub fn f_matchstrpos(args: &[TypVal], result: &mut TypVal, _f: EvalFuncData) {
    find_some_match(args, result, SOME_MATCH_STR_POS)
}

/// `matchstrlist({list}, {pat} [, {dict}])`.
pub fn f_matchstrlist(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_number(-1);
    tv_list_alloc_ret(result, LIST_LEN_UNKNOWN as isize);
    if tv_check_for_list_arg(args, 0).is_err()
        || tv_check_for_string_arg(args, 1).is_err()
        || tv_check_for_opt_dict_arg(args, 2).is_err()
    {
        return;
    }
    let Some(list) = args[0].list_ref() else {
        return;
    };
    let mut patbuf = NumBuf::new();
    let Ok(pat) = patbuf.string_chk(&args[1]) else {
        return;
    };
    let _cpo = SavedCpo::empty();
    let Some((mut prog, ignore_case)) = compile(pat) else {
        return;
    };
    // The `{dict}` is only read once the pattern compiled, as upstream
    // has it: a bad pattern is reported before a bad option.
    let Ok(submatches) = want_submatches(args, 2) else {
        return;
    };
    let mut out = result.list_mut().expect("the list allocated above");
    // Matching runs no user code, so the items can be walked in place.
    for (at, item) in list.items().iter().enumerate() {
        // A non-String item, and the null String, contribute nothing.
        if let Some(text) = item.li_tv.string_cstr() {
            let idx = index_of(at);
            get_matches_in_str(
                text,
                (&mut prog, ignore_case),
                &mut out,
                idx,
                submatches,
                false,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// `matchfuzzy()` and `matchfuzzypos()`.
//
// The scorer they drive is `crate::fuzzy`, which is now nothing but the
// scorer; these two are `match*()` functions like the rest of this file, and
// they read a List, a Dict argument and a Callback the way its neighbours do.
/// Where the string to match comes from: the list items are strings, and a
/// dict item then contributes nothing — or they are dicts, to look a key up
/// in or to hand to a callback.
#[derive(Debug)]
enum Source<'a> {
    Item,
    Key(&'a CStr),
    Callback(&'a Callback),
}

/// What one `matchfuzzy()`/`matchfuzzypos()` call was asked for: the pattern,
/// where each item's string comes from, whether the words of a multi-word
/// pattern have to match in sequence, whether the matching positions are
/// wanted too (that is `matchfuzzypos()`), and how many matches are enough.
#[derive(Debug)]
struct Request<'a> {
    pattern: &'a CStr,
    source: Source<'a>,
    matchseq: bool,
    retmatchpos: bool,
    limit: c_int,
}

/// One list item that matched.
#[derive(Debug)]
struct FuzzyItem {
    /// Where it sat among the matches, which is how ties are broken.
    idx: usize,
    /// Where the item is in the input list, which is where the result
    /// copies it from.  An index and not an address: the callback that
    /// produced the string may have edited the list.
    at: usize,
    score: c_int,
    /// Whether the pattern occurs literally at the first matched position.
    exact: bool,
    /// The matching positions, for `matchfuzzypos()`.
    positions: Option<ListRef>,
}

/// Fuzzy match `request`'s pattern against the strings of `list`: the
/// matches, best first.
///
/// The list is reached through its handle afresh for every item, because a
/// `text_cb` runs user code that may edit it. Only the items it had at the
/// start are visited, as upstream sized its result for: a `text_cb` that
/// appends one item per call would otherwise never finish.
fn fuzzy_match_in_list(list: &ListRef, request: &Request) -> Vec<FuzzyItem> {
    let mut numbuf = NumBuf::new();
    let pattern = request.pattern;
    let mut found: Vec<FuzzyItem> = Vec::new();
    let mut matches = [0u32; FUZZY_MATCH_MAX_LEN];
    let len = list.read().items().len();
    // The `text_cb` callback must not change the list, which could free
    // the current item upstream. `Fixed`, so that `:unlockvar` can't undo
    // it.
    let prev_lock = list.read().lock();
    list.edit().set_lock(VarLock::Fixed);
    let mut at = 0;
    while at < len.min(list.read().items().len()) {
        if request.limit > 0 && found.len() >= as_index(request.limit) {
            break;
        }
        let mut rettv = TypVal::Unknown;
        // A copy of the item, so that no borrow of the list spans the
        // callback below.
        let item = list.read().items()[at].li_tv.clone();
        let kind = item.v_type();
        let item_dict;
        let itemstr = if kind == VAR_STRING {
            item.string_cstr()
        } else if kind != VAR_DICT {
            None
        } else {
            match request.source {
                Source::Item => None,
                Source::Key(key) => {
                    item_dict = item.dict_ref();
                    numbuf.dict_string(item_dict.as_deref(), key.to_bytes())
                }
                Source::Callback(cb) => {
                    // The callback is handed the dict, which it must not be
                    // able to free out from under this loop: the argument
                    // holds a reference of its own for the call.
                    let argv = [TypVal::dict(item.dict_handle())];
                    let called = callback_call(cb, &argv, &mut rettv) == Ok(true);
                    drop(argv);
                    if called && rettv.v_type() == VAR_STRING {
                        rettv.string_cstr()
                    } else {
                        None
                    }
                }
            }
        };
        if let Some(itemstr) = itemstr {
            let (score, filled) = fuzzy_match(itemstr, pattern, request.matchseq, &mut matches);
            if filled != 0 {
                // Upstream reads the string at the first *character*
                // position as if it were a byte offset. Preserved: it is
                // only a tie-break between two equally scored items.
                let first = matches[0] as usize;
                let exact = itemstr
                    .to_bytes()
                    .get(first..)
                    .is_some_and(|tail| tail.starts_with(pattern.to_bytes()));
                let positions = request.retmatchpos.then(|| {
                    let positions = tv_list_alloc(LIST_LEN_MAY_KNOW as isize);
                    // One position per pattern character that took part
                    // in the match, i.e. all but the word separators.
                    let placed = matched_char_count(pattern, request.matchseq);
                    for at in matches.iter().take(placed) {
                        positions.edit().push_number(VarNumber::from(*at));
                    }
                    positions
                });
                found.push(FuzzyItem {
                    idx: found.len(),
                    at,
                    score,
                    exact,
                    positions,
                });
            }
        }
        tv_clear(&mut rettv);
        at += 1;
    }
    list.edit().set_lock(prev_lock);

    // Best score first; an exact match wins a tie, and the input order
    // settles the rest. No two items share an `idx`, so this is a total
    // order and the sort needs no stability of its own.
    found.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(b.exact.cmp(&a.exact))
            .then(a.idx.cmp(&b.idx))
    });
    found
}

/// The body of `matchfuzzy()` and, with `retmatchpos`, `matchfuzzypos()`.
fn do_fuzzymatch(args: &[TypVal], result: &mut TypVal, retmatchpos: bool) {
    let mut numbuf = NumBuf::new();
    let mut numbuf2 = NumBuf::new();
    let mut numbuf3 = NumBuf::new();
    let mut numbuf4 = NumBuf::new();
    let Some(list) = args[0].list_shared() else {
        let who = if retmatchpos {
            "matchfuzzypos()"
        } else {
            "matchfuzzy()"
        };
        semsg!("E686: Argument of {who} must be a List");
        return;
    };
    let pat = &args[1];
    if pat.string_ref().is_none() {
        let arg0 = msg_cstr(numbuf.string(pat));
        semsg!("E475: Invalid argument: {arg0}");
        return;
    }

    // The optional third argument says where to find the string of a
    // dict item, and how much of the list to bother with.
    let mut cb = Callback::None;
    let mut key = None;
    let mut matchseq = false;
    let mut limit = 0;
    if args.len() > 2 {
        if tv_check_for_nonnull_dict_arg(args, 2).is_err() {
            return;
        }
        let d = args[2].dict_ref().expect("checked to be a dictionary");
        if let Some(di) = d.find(b"key") {
            if di.di_tv.string_ref().is_none_or(ThinCString::is_empty) {
                let got = msg_cstr(numbuf2.string(&di.di_tv));
                semsg!("E475: Invalid value for argument {}: {got}", "key");
                return;
            }
            // Copied out: the dictionary is not held across the search.
            key = Some(ThinCString::from_cstr(numbuf3.string(&di.di_tv)));
        } else if let Err(refused) = dict_get_callback(args[2].dict_shared(), b"text_cb", &mut cb) {
            refused.report();
            semsg!("E475: Invalid value for argument {}", "text_cb");
            return;
        }
        if let Some(di) = d.find(b"limit") {
            if di.di_tv.v_type() != VAR_NUMBER {
                semsg!("E475: Invalid value for argument {}", "limit");
                return;
            }
            limit = number_as_int(tv_get_number_chk(&di.di_tv).unwrap_or(-1));
        }
        matchseq = d.has_key(b"matchseq");
        drop(d);
    }

    let request = Request {
        pattern: numbuf4.string(pat),
        source: if let Some(key) = &key {
            Source::Key(key.as_cstr())
        } else if cb.is_set() {
            Source::Callback(&cb)
        } else {
            Source::Item
        },
        matchseq,
        retmatchpos,
        limit,
    };
    let found = fuzzy_match_in_list(list, &request);
    callback_free(&mut cb);

    // matchfuzzy() answers just the strings; matchfuzzypos() answers them
    // in the first of three lists, the matching positions in the second and
    // the scores in the third.
    let strings = tv_list_alloc(LIST_LEN_UNKNOWN as isize);
    for item in &found {
        // A callback above may have shortened the list, in which case the
        // item it matched is simply gone.
        if let Some(li) = list.read().items().get(item.at) {
            strings.edit().push_copy(&li.li_tv);
        }
    }
    if !retmatchpos {
        result.write_list(Some(strings));
        return;
    }
    let mut out = tv_list_alloc_ret(result, 3);
    let positions = tv_list_alloc(LIST_LEN_UNKNOWN as isize);
    let scores = tv_list_alloc(LIST_LEN_UNKNOWN as isize);
    for item in found {
        positions
            .edit()
            .push_list(Some(item.positions.expect("fuzzy: positions were kept")));
        scores.edit().push_number(VarNumber::from(item.score));
    }
    out.push_list(Some(strings));
    out.push_list(Some(positions));
    out.push_list(Some(scores));
}

/// `matchfuzzy()`: the items of a list that fuzzy match a pattern.
pub(crate) fn f_matchfuzzy(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    do_fuzzymatch(args, result, false)
}

/// `matchfuzzypos()`: as [`f_matchfuzzy`], plus where each match landed and
/// what it scored.
pub(crate) fn f_matchfuzzypos(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    do_fuzzymatch(args, result, true)
}
