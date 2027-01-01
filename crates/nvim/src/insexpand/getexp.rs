//! The collection driver: one pass over `'complete'`, one source at a time.
//!
//! [`ins_compl_get_exp`] is the loop — it asks [`process_next_cpt_value`] for
//! the next `'complete'` entry, calls the `get_next_*_completion` function
//! that entry names, and keeps going until it has enough matches or runs out
//! of sources.

#![forbid(unsafe_code)]

use super::*;
use crate::cmdexpand::Expanded;
use crate::cstr;
use crate::ex_getln::tilde_replace_matches;
use crate::formatted;
use crate::mbyte::Codepoint;
use crate::memory::XString;
use crate::message::IOSIZE;
use crate::message::IdMsgStyle;
use crate::narrow::len_as_int;
use crate::option::defs::ShmFlag;
use crate::option::next_option_part;
use crate::option::vars::{P_DICT, P_TSR, P_TSRFU};
use crate::optionstr::{OptString, OptStringRef, local_or_global};
use crate::path::ExpandFlags;
use crate::path::SEPARATOR;
use crate::search::FIND_ANY;
use crate::search::FIND_DEFINE;
use crate::search::FindAction;
use crate::strings::has_char;
use crate::winlayer::BufId;
use crate::winlayer::{Buf, buffers};

/// In large buffers a timeout can miss nearby matches, so the search starts
/// this many lines above the cursor.
const LOOKBACK_LINE_COUNT: i32 = 1000;

/// The running completion's own copy of `'complete'`, and how far the scan
/// through it has got.
///
/// Upstream keeps two fields for this: `st.e_cpt_copy`, the `xstrdup`ed
/// copy, and `st.e_cpt`, a bare `char *` walking it. Here the copy is owned
/// and the cursor is a byte offset into it, so a fresh copy frees the old
/// one in the same step -- at exactly the point upstream's `xfree` ran --
/// and no cursor survives the buffer.
///
/// The copy is taken at all because `'complete'` belongs to a buffer, and a
/// completion runs user code that can wipe that buffer out.
#[derive(Debug)]
pub(crate) struct CptScan {
    /// The copy, `None` before the first completion.
    option: Option<XString>,
    /// Where the entry being scanned starts, as a byte offset into
    /// `option`.
    cursor: usize,
}

impl CptScan {
    /// No copy taken yet: what C's zeroed `static` starts out as.
    pub(crate) const EMPTY: CptScan = CptScan {
        option: None,
        cursor: 0,
    };

    /// Take a fresh copy of `option`, without its `^N` max-matches suffixes,
    /// positioned on its first entry. This is upstream's `xfree`/`xstrdup`
    /// pair at the start of a completion.
    pub(crate) fn restart(&mut self, option: &[u8]) {
        *self = CptScan {
            option: Some(strip_caret_numbers(option)),
            cursor: 0,
        };
    }

    /// What is left of `'complete'`, empty before the first completion.
    pub(crate) fn rest(&self) -> &[u8] {
        self.option
            .as_ref()
            .map_or(&[], |option| &option[self.cursor..])
    }

    /// The byte the scan is on, `NUL` once `'complete'` is used up.
    pub(crate) fn at(&self) -> u8 {
        self.rest().first().copied().unwrap_or(0)
    }

    /// Step over one byte: C's `*++st->e_cpt` reaching the name after a
    /// `k`/`s` flag.
    pub(crate) fn bump(&mut self) {
        self.cursor += 1;
    }

    /// Step over what separates two entries -- `'complete'` allows spaces
    /// after its commas.
    pub(crate) fn skip_separators(&mut self) {
        while matches!(self.at(), b',' | b' ') {
            self.bump();
        }
    }

    /// Step to the entry after this one -- C's
    /// `copy_option_part(&st->e_cpt, ...)` with the copy thrown away.
    pub(crate) fn next_entry(&mut self) {
        let rest = self.rest();
        let after = next_option_part(rest, &mut Vec::new()).len();
        self.cursor += rest.len() - after;
    }
}

/// Thesaurus completion goes through a function rather than a word list:
/// `'thesaurusfunc'` is set.
pub(crate) fn thesaurus_func_complete(type_0: CtrlXMode) -> bool {
    type_0 == CtrlXMode::Thesaurus && (Buf::current().read().b_p_tsrfu.is_set() || P_TSRFU.is_set())
}

/// Is there another `'complete'` entry in `rest`, so the source index should
/// move on?
pub(crate) fn may_advance_cpt_index(rest: &[u8]) -> bool {
    cpt_sources().index() != -1 && rest.iter().any(|&b| b != b',' && b != b' ')
}

/// What [`process_next_cpt_value`] makes of the next `'complete'` entry.
#[derive(Debug)]
pub(crate) struct CptValue {
    /// `INS_COMPL_CPT_OK` when the entry is ready to collect from,
    /// `INS_COMPL_CPT_CONT` to skip it, `INS_COMPL_CPT_END` when
    /// `'complete'` is exhausted.
    pub(crate) status: c_int,
    /// The CTRL-X mode the entry stands for, `None` for none.
    pub(crate) compl_type: Option<CtrlXMode>,
    /// Whether the source index should move on.
    pub(crate) advance: bool,
}

/// Get the next entry from `'complete'` (`st.cpt`) and set up `st` for it.
pub(crate) fn process_next_cpt_value(
    st: &mut InsComplNextState,
    start_match_pos: Pos,
    fuzzy_collect: bool,
) -> CptValue {
    let skip_source = COMPL_AUTOCOMPLETE.get() && COMPL_FROM_NONKEYWORD.get();

    st.found_all = false;
    st.cpt.skip_separators();

    let flag = st.cpt.at();
    if flag == b'.'
        && !Buf::current().b_scanned()
        && !skip_source
        && !COMPL_TIME_SLICE_EXPIRED.get()
    {
        scan_current_buffer(st, start_match_pos, fuzzy_collect);
        return CptValue::ready(CtrlXMode::Normal);
    }
    if !skip_source
        && !COMPL_TIME_SLICE_EXPIRED.get()
        && has_char(c"buwU", Codepoint::from(flag))
        && {
            // The scan's buffer outlives every autocommand and user
            // function a pass through this loop runs, so it may have been
            // wiped since it was stored. Restarting the walk at the
            // current buffer is what `ins_compl_get_exp` does for the
            // same case one level up.
            let from = st.ins_buf.and_then(BufId::get).unwrap_or_else(Buf::current);
            let next = ins_compl_next_buf(from, flag);
            st.ins_buf = Some(next.id());
            next != Buf::current()
        }
    {
        return match scan_other_buffer(st) {
            Some(compl_type) => CptValue::ready(compl_type),
            None => CptValue {
                status: INS_COMPL_CPT_CONT,
                compl_type: None,
                advance: false,
            },
        };
    }
    if flag == 0 {
        return CptValue {
            status: INS_COMPL_CPT_END,
            compl_type: None,
            advance: false,
        };
    }

    let compl_type = flag_source(st, flag, skip_source);
    // In any case the scan advances to the next entry.
    st.cpt.next_entry();
    let advance = may_advance_cpt_index(st.cpt.rest());
    st.found_all = true;
    CptValue {
        status: if compl_type.is_none() {
            INS_COMPL_CPT_CONT
        } else {
            INS_COMPL_CPT_OK
        },
        compl_type,
        advance,
    }
}

impl CptValue {
    /// An entry ready to collect from, in `compl_type`'s mode, that does not
    /// move the source index.
    fn ready(compl_type: CtrlXMode) -> Self {
        CptValue {
            status: INS_COMPL_CPT_OK,
            compl_type: Some(compl_type),
            advance: false,
        }
    }
}

/// `.`: scan the current buffer from `start_match_pos`.
fn scan_current_buffer(st: &mut InsComplNextState, start_match_pos: Pos, fuzzy_collect: bool) {
    st.ins_buf = Some(Buf::current().id());
    st.first_match_pos = start_match_pos;
    // Move the cursor back one character so that CTRL-N can match
    // the word immediately after the cursor.
    if ctrl_x_mode_normal() && !fuzzy_collect && dec(&mut st.first_match_pos).is_stuck() {
        // Move to after the last character in the buffer, so that
        // a word at the start of it is found correctly.
        let lnum = Buf::current().line_count();
        st.first_match_pos.lnum = lnum;
        st.first_match_pos.col = Buf::current().lines().line_len(lnum);
    }
    st.last_match_pos = st.first_match_pos;
    // Remember the first match, so the loop stops when the search wraps
    // and comes back to it a second time.
    st.set_match_pos = true;
}

/// `b`, `u`, `w` or `U`: scan the buffer just picked into `st.ins_buf`, which
/// is not the current one — as text when it is loaded, as a dictionary file
/// when it is not. `None` when an unloaded buffer has no name to read.
fn scan_other_buffer(st: &mut InsComplNextState) -> Option<CtrlXMode> {
    let compl_type;
    // Scan a buffer, but not the current one: the one just picked,
    // which nothing since has had a chance to wipe.
    let buf = st
        .ins_buf
        .and_then(BufId::get)
        .expect("ins_compl_next_buf answered a live buffer");
    if buf.ml().is_open() {
        // Loaded buffer.
        COMPL_STARTED.set(true);
        st.first_match_pos.col = ColNr::ZERO;
        st.last_match_pos.col = ColNr::ZERO;
        st.first_match_pos.lnum = buf.line_count() + 1;
        st.last_match_pos.lnum = LineNr::ZERO;
        compl_type = CtrlXMode::Normal;
    } else {
        // Unloaded buffer: scan it like a dictionary.
        st.found_all = true;
        let held = buf.read();
        let name = held.name.shown()?;
        compl_type = CtrlXMode::Dictionary;
        // A copy: the progress message below can run Lua, and that
        // can wipe the buffer the name belongs to.
        st.dict = Some(XString::from_cstr(name));
        drop(held);
        st.dict_f = DICT_EXACT;
    }
    if !shortmess(ShmFlag::COMPLETIONSCAN) && !COMPL_AUTOCOMPLETE.get() {
        let held = buf.read();
        let special = held.name.is_unnamed().then(|| buf_spname(&buf)).flatten();
        let name = if held.name.is_unnamed() {
            special.as_deref()
        } else if held.name.short().is_none() {
            held.name.shown()
        } else {
            held.name.short()
        };
        // Upstream formats into `IObuff`, which cuts it there. The
        // name is copied into the message before anything runs.
        let fmt = gettext(c"Scanning: %s");
        let message = formatted!(IOSIZE as usize, fmt.to_bytes(), name);
        scan_progress(XString::from_vec(message).as_cstr());
    }
    Some(compl_type)
}

/// Any other `'complete'` flag: the mode it stands for, or `None` to skip it
/// (CTRL-X CTRL-L, a skipped source, a 'completefunc' that is not set, a flag
/// that means nothing).
fn flag_source(st: &mut InsComplNextState, flag: u8, skip_source: bool) -> Option<CtrlXMode> {
    let mut compl_type = None;
    if ctrl_x_mode_line_or_eval() {
        // compl_type stays `None`.
    } else if flag == b'F' || flag == b'o' {
        compl_type = Some(CtrlXMode::Function);
        st.func_cb = get_callback_if_cpt_func(st.cpt.rest(), cpt_sources().index());
        if st.func_cb.is_none() {
            compl_type = None;
        }
    } else if !skip_source {
        if flag == b'k' || flag == b's' {
            compl_type = Some(if flag == b'k' {
                CtrlXMode::Dictionary
            } else {
                CtrlXMode::Thesaurus
            });
            // C's `*++st->e_cpt`: a name may follow the flag.
            st.cpt.bump();
            if !matches!(st.cpt.at(), b',' | 0) {
                st.dict = Some(XString::from_bytes(st.cpt.rest()));
                st.dict_f = DICT_FIRST;
            }
        } else if flag == b'i' {
            compl_type = Some(CtrlXMode::PathPatterns);
        } else if flag == b'd' {
            compl_type = Some(CtrlXMode::PathDefines);
        } else if flag == b'f' {
            compl_type = Some(CtrlXMode::Bufnames);
        } else if flag == b']' || flag == b't' {
            compl_type = Some(CtrlXMode::Tags);
            if !shortmess(ShmFlag::COMPLETIONSCAN) && !COMPL_AUTOCOMPLETE.get() {
                // Upstream copies it through `IObuff`, which cuts it there.
                let text = gettext(c"Scanning tags.").to_bytes();
                let text = &text[..text.len().min(IOSIZE as usize - 1)];
                scan_progress(XString::from_bytes(text).as_cstr());
            }
        }
    }

    compl_type
}

/// Identifiers (`i`) or defines (`d`) from included files.
pub(crate) fn get_next_include_file_completion(compl_type: CtrlXMode) {
    // A copy: the search checks for typed keys, and what that runs can
    // reset the completion's pattern.
    let pattern = compl_pattern().to_vec();
    let what = if compl_type == CtrlXMode::PathDefines && COMPL_CONT_STATUS.get() & CONT_SOL == 0 {
        FIND_DEFINE
    } else {
        FIND_ANY
    };
    let pat: &[u8] = &pattern;
    let dir = Some(COMPL_DIRECTION.get());
    let end = MAXLNUM;
    let auto = COMPL_AUTOCOMPLETE.get();
    {
        let action = FindAction::Expand;
        find_pattern_in_path(
            pat,
            dir,
            false,
            false,
            what,
            1,
            action,
            LineNr::ONE,
            end,
            false,
            auto,
        )
    };
}

/// Words from `'dictionary'` (`k`) or `'thesaurus'` (`s`) files: `dict`, or
/// the option's value when the entry names none.
pub(crate) fn get_next_dict_tsr_completion(
    compl_type: CtrlXMode,
    dict: Option<XString>,
    dict_f: c_int,
) {
    if thesaurus_func_complete(compl_type) {
        // No `'complete'` callback.
        expand_by_function(compl_type, compl_pattern(), None);
        return;
    }
    let thesaurus = compl_type == CtrlXMode::Thesaurus;
    let flags = if dict.is_none() { 0 } else { dict_f };
    let files = dict.unwrap_or_else(|| {
        if thesaurus {
            local_or_global(&Buf::current().read().b_p_tsr, P_TSR).get()
        } else {
            local_or_global(&Buf::current().read().b_p_dict, P_DICT).get()
        }
    });
    // A copy: the scan checks for typed keys, and what that runs can reset
    // the completion's pattern.
    let pattern = compl_pattern().with_cstr(CStr::to_owned);
    ins_compl_dictionaries(&files, &pattern, flags, thesaurus);
}

/// Tag names matching `compl_pattern`, up to `TAG_MANY` of them.
pub(crate) fn get_next_tag_completion() {
    // Set `p_ic` from `p_ic`, `p_scs` and the pattern, for `find_tags`.
    let save_p_ic = p_ic();
    P_IC.set(compl_pattern().with_bytes(ignorecase));
    G_TAG_AT_CURSOR.set(true);

    // Bounded to TAG_MANY, which is what stops an empty pattern finding
    // an enormous number of matches.
    let mut flags = TagFlags::REGEXP | TagFlags::NOIC | TagFlags::INS_COMP;
    if ctrl_x_mode_not_default() {
        flags |= TagFlags::VERBOSE;
    }
    // Copies: the search checks for typed keys and may call 'tagfunc'.
    let pattern = compl_pattern().to_owned();
    let fname = Buf::current().read().name.full().map(XString::from_cstr);
    let fname = fname.as_ref().map(XString::as_cstr);
    if let Some(matches) = find_tag_names(pattern.as_bytes(), flags, TAG_MANY, fname) {
        ins_compl_add_match_list(&matches, p_ic());
    }

    G_TAG_AT_CURSOR.set(false);
    P_IC.set(save_p_ic);
}

/// File names matching `compl_pattern`, fuzzily when `'completeopt'` asks.
pub(crate) fn get_next_filename_completion() {
    // A copy: the expansion below can run user code.
    let full_leader = ins_compl_leader_str().to_vec();
    let mut leader: &[u8] = cstr::until_nul(&full_leader);
    let mut in_fuzzy_collect = cot_fuzzy() && ins_compl_leader_len() > 0;
    let need_collect_bests = in_fuzzy_collect && COMPL_GET_LONGEST.get();
    let mut max_score = 0;
    let mut dir = COMPL_DIRECTION.get();

    // Fuzzy matching is done over the whole directory, so the pattern is
    // widened to a wildcard and the leader keeps only the last component.
    if in_fuzzy_collect {
        let last_sep = leader.iter().rposition(|&b| b == SEPARATOR);
        match last_sep {
            // No path separator: match everything in the current dir.
            None => compl_pattern().replace(ApiString::from_bytes(b"*")),
            // The leader ends in a separator: nothing to fuzzy-match.
            Some(sep) if sep + 1 == leader.len() => in_fuzzy_collect = false,
            Some(sep) => {
                // The directory part of the leader, then a `*`.
                let mut with_wildcard = XString::from_bytes(&leader[..=sep]);
                with_wildcard.push_byte(b'*');
                compl_pattern().set_string(with_wildcard);
                // Restrict the leader to the file-name part.
                leader = &leader[sep + 1..];
            }
        }
    }
    let leader = XString::from_bytes(leader);

    // A copy: the expansion can run user code, which may complete again.
    let pattern = compl_pattern().with_cstr(XString::from_cstr);
    let mut flags =
        ExpandFlags::FILE | ExpandFlags::DIR | ExpandFlags::ADDSLASH | ExpandFlags::SILENT;
    if completeopt_flags() & OPT_COT_FLAG_PATHOPT != 0 {
        // 'completeopt' "pathopt": also look in 'path'.
        flags |= ExpandFlags::PATH;
    }
    let Ok(mut matches) = expand_wildcards(&[pattern.as_cstr()], flags) else {
        return;
    };

    // Expand `~/` so the completion shows the shortened name.
    tilde_replace_matches(&pattern, &mut matches);

    if in_fuzzy_collect {
        // The score of every candidate that matched, by its index, and the
        // indices that matched.
        let mut scores = vec![FUZZY_SCORE_NONE; matches.len()];
        let mut fuzzy_indices: Vec<usize> = Vec::new();
        for (i, candidate) in matches.iter().enumerate() {
            let score = fuzzy_match_str(candidate.as_cstr(), leader.as_cstr());
            if score != FUZZY_SCORE_NONE {
                fuzzy_indices.push(i);
                scores[i] = score;
            }
        }

        if !fuzzy_indices.is_empty() {
            sort_by_fuzzy_score(&scores, &mut fuzzy_indices);
            for (i, &idx) in fuzzy_indices.iter().enumerate() {
                let current_score = scores[idx];
                let text: &[u8] = &matches[idx];
                let flags = CP_FAST | if p_fic() || p_wic() { CP_ICASE } else { 0 };
                let (none, score) = (NO_EXTRA, current_score);
                let added = ins_compl_add(
                    text,
                    None,
                    none,
                    None,
                    Some(dir),
                    flags,
                    false,
                    NO_HL,
                    score,
                    NO_PROPS,
                );
                if added == Added::Linked {
                    dir = FORWARD;
                }
                if need_collect_bests && (i == 0 || current_score == max_score) {
                    COMPL_NUM_BESTS.set(COMPL_NUM_BESTS.get() + 1);
                    max_score = current_score;
                }
            }
        }

        if COMPL_NUM_BESTS.get() > 0 && COMPL_GET_LONGEST.get() {
            fuzzy_longest_match();
        }
        return;
    }

    if !matches.is_empty() {
        ins_compl_add_match_list(&matches, p_fic() || p_wic());
    }
}

/// Order `indices` (into `scores`) best score first, the lower index first
/// between equal scores. The order is total, so this is the permutation
/// upstream's `qsort` produced.
pub(crate) fn sort_by_fuzzy_score(scores: &[c_int], indices: &mut [usize]) {
    let score = |idx: usize| scores[idx];
    indices.sort_unstable_by(|&a, &b| score(b).cmp(&score(a)).then(a.cmp(&b)));
}

/// Vim command-line completion (`CTRL-X CTRL-V`).
pub(crate) fn get_next_cmdline_completion() {
    let col = len_as_int(compl_pattern().len());
    // Moved out for the expansion, which can run a user completion function.
    let mut xp = COMPL_XP.take().unwrap_or_default();
    let (expanded, matches) = expand_cmdline(&mut xp, col);
    // What a `customlist` function said about the matches goes with them.
    let extras = xp.extras.take();
    COMPL_XP.set(Some(xp));
    if expanded != Expanded::Ok {
        return;
    }
    let mut dir = COMPL_DIRECTION.get();
    for (i, text) in matches.iter().enumerate() {
        let mut extra = NO_EXTRA;
        if let Some(e) = extras.as_ref().and_then(|extras| extras.get(i)) {
            extra[CPT_ABBR] = e.abbr.clone();
            extra[CPT_KIND] = e.kind.clone();
            extra[CPT_MENU] = e.menu.clone();
            extra[CPT_INFO] = e.info.clone();
        }
        let text = text.as_cstr().to_bytes();
        match ins_compl_add(
            text,
            None,
            extra,
            None,
            Some(dir),
            CP_FAST,
            false,
            NO_HL,
            FUZZY_SCORE_NONE,
            NO_PROPS,
        ) {
            Added::Refused => break,
            // If dir was BACKWARD then honor it just once.
            Added::Linked => dir = FORWARD,
            Added::Duplicate => {}
        }
    }
}

/// Spelling suggestions for the bad word at `lnum`.
pub(crate) fn get_next_spell_completion(lnum: LineNr) {
    // A copy: the suggestions can run a user function.
    let pat = compl_pattern().with_cstr(::core::ffi::CStr::to_owned);
    let matches = expand_spelling(lnum, &pat);
    ins_compl_add_match_list(&matches, p_ic());
}

/// Collect one source's worth of matches for `type_0`, `ini` being where
/// the completion started.
///
/// Returns true when a new match was found.
pub(crate) fn get_next_completion_match(
    type_0: Option<CtrlXMode>,
    st: &mut InsComplNextState,
    ini: Pos,
) -> bool {
    let mut found_new_match = false;
    match type_0 {
        // No source: `process_next_cpt_value` rejected this entry.
        None => {}
        Some(mode @ (CtrlXMode::PathPatterns | CtrlXMode::PathDefines)) => {
            get_next_include_file_completion(mode);
        }
        Some(mode @ (CtrlXMode::Dictionary | CtrlXMode::Thesaurus)) => {
            get_next_dict_tsr_completion(mode, st.dict.take(), st.dict_f);
        }
        Some(CtrlXMode::Tags) => get_next_tag_completion(),
        Some(CtrlXMode::Files) => get_next_filename_completion(),
        Some(CtrlXMode::Cmdline | CtrlXMode::CmdlineCtrlX) => get_next_cmdline_completion(),
        Some(CtrlXMode::Function) => {
            if ctrl_x_mode_normal() {
                // Invoked by an `F`/`o` entry in 'complete': the callback
                // `process_next_cpt_value` found, held by the scan.
                if let Some(cb) = &st.func_cb {
                    get_cpt_func_completion_matches(cb);
                }
            } else {
                expand_by_function(CtrlXMode::Function, compl_pattern(), None);
            }
        }
        Some(CtrlXMode::Omni) => {
            expand_by_function(CtrlXMode::Omni, compl_pattern(), None);
        }
        Some(CtrlXMode::Spell) => get_next_spell_completion(st.first_match_pos.lnum),
        Some(CtrlXMode::Bufnames) => get_next_bufname_token(),
        Some(CtrlXMode::Register) => get_register_completion(),
        // Normal CTRL-P/CTRL-N and CTRL-X CTRL-L.
        _ => {
            found_new_match = get_next_default_completion(st, ini);
            if !found_new_match && st.ins_buf == Some(Buf::current().id()) {
                st.found_all = true;
            }
        }
    }
    if type_0 != Some(CtrlXMode::Normal) && COMPL_CURR_MATCH.get() != COMPL_OLD_MATCH.get() {
        found_new_match = true;
    }
    found_new_match
}

/// Start the per-source time slice, where a timeout is configured at all.
pub(crate) fn compl_source_start_timer(source_idx: c_int) {
    if COMPL_AUTOCOMPLETE.get() || p_cto() > 0 {
        let now = os_hrtime();
        cpt_sources().update(source_idx, |source| source.compl_start_tv = now);
        COMPL_TIME_SLICE_EXPIRED.set(false);
    }
}

/// Collect the next expansions using `compl_pattern`, starting at `ini` and
/// running in `COMPL_DIRECTION`.
///
/// With `COMPL_STARTED` false the search starts at that position, otherwise it
/// continues where the previous call stopped. May return before every match is
/// found; the answer is the total number of matches, or `None` while that is
/// still unknown. -- Acevedo
pub(crate) fn ins_compl_get_exp(ini: Pos) -> Option<c_int> {
    // Upstream's function-scope `static InsComplNextState st`: the scan is
    // collected over many calls, so it outlives each one. Moved out for
    // this one, as the sources run user code: a nested collection (which
    // nothing reaches today) would start from a fresh scan rather than
    // write into this one.
    let mut st = SCAN.replace(INS_COMPL_NEXT_STATE_INIT);
    let count = collect_matches(&mut st, ini);
    SCAN.set(st);
    count
}

impl InsComplNextState {
    /// The position the search moves.
    pub(crate) fn cur_match_pos(&mut self) -> &mut Pos {
        if self.cur_is_last {
            &mut self.last_match_pos
        } else {
            &mut self.first_match_pos
        }
    }
}

/// [`ins_compl_get_exp`] over its scan state.
fn collect_matches(st: &mut InsComplNextState, ini: Pos) -> Option<c_int> {
    debug_assert!(Buf::current_or_none().is_some());
    let start_pos = start_scan(st, ini);

    // Remember the last current match.
    COMPL_OLD_MATCH.set(COMPL_CURR_MATCH.get());
    st.cur_is_last = compl_dir_forward();

    let normal_mode_strict = ctrl_x_mode_normal()
        && !ctrl_x_mode_line_or_eval()
        && COMPL_CONT_STATUS.get() & CONT_LOCAL == 0
        && !cpt_sources().is_unset();
    if normal_mode_strict {
        arm_source_timers();
    }

    let found_new_match = scan_sources(st, start_pos, normal_mode_strict);
    finish_collection(st, found_new_match)
}

/// Start the scan over (with `COMPL_STARTED` off) at `ini`, or carry on the
/// one in `st`: answers where the search starts.
fn start_scan(st: &mut InsComplNextState, ini: Pos) -> Pos {
    let mut start_pos = ini;
    if !COMPL_STARTED.get() {
        for buf in buffers() {
            buf.set_b_scanned(false);
        }
        st.found_all = false;
        st.ins_buf = Some(Buf::current().id());
        // Copy 'complete', in case the buffer is wiped out.
        if COMPL_CONT_STATUS.get() & CONT_LOCAL != 0 {
            st.cpt.restart(b".");
        } else {
            st.cpt.restart(Buf::current().read().b_p_cpt.bytes());
        }

        if COMPL_AUTOCOMPLETE.get() && is_nearest_active() {
            start_pos.lnum = (start_pos.lnum - LOOKBACK_LINE_COUNT).max(LineNr::ONE);
            start_pos.col = ColNr::ZERO;
        }
        st.first_match_pos = start_pos;
        st.last_match_pos = start_pos;
    } else if st.ins_buf.and_then(BufId::get).is_none() {
        // In case the buffer was wiped out.
        st.ins_buf = Some(Buf::current().id());
    }
    debug_assert!(st.ins_buf.is_some());
    start_pos
}

/// Start the first source's time slice and set the budget: the
/// autocompletion's when it is on, 'completetimeout' otherwise.
fn arm_source_timers() {
    cpt_sources().set_index(0);
    if COMPL_AUTOCOMPLETE.get() || p_cto() > 0 {
        compl_source_start_timer(0);
        COMPL_TIME_SLICE_EXPIRED.set(false);
        COMPL_TIMEOUT_MS.set(if COMPL_AUTOCOMPLETE.get() {
            COMPL_INITIAL_TIMEOUT_MS.max(p_act()).cast_unsigned()
        } else {
            p_cto().cast_unsigned()
        });
    }
}

/// Whether the source about to run is a function source collected under a
/// time budget, which gets a timeout of its own.
fn function_source_timed(normal_mode_strict: bool, compl_type: Option<CtrlXMode>) -> bool {
    normal_mode_strict
        && compl_type == Some(CtrlXMode::Function)
        && (COMPL_AUTOCOMPLETE.get() || p_cto() > 0)
}

/// Collect from the sources in turn until one finds a match, the sources run
/// out or the user interrupts: answers whether the last source collected
/// from found a new match.
fn scan_sources(st: &mut InsComplNextState, start_pos: Pos, normal_mode_strict: bool) -> bool {
    let mut found_new_match;
    let mut compl_type = Some(CTRL_X_MODE.get());
    let mut may_advance_cpt_idx = false;
    // For CTRL-N/CTRL-P, loop over all the flags/windows/buffers in
    // 'complete'.
    loop {
        found_new_match = false;
        st.set_match_pos = false;

        // For CTRL-N/CTRL-P pick a new entry from `e_cpt` when
        // `COMPL_STARTED` is off, or when `found_all` says this entry is
        // done. For CTRL-X CTRL-L only the entries that look in loaded
        // buffers are used.
        if (ctrl_x_mode_normal() || ctrl_x_mode_line_or_eval())
            && (!COMPL_STARTED.get() || st.found_all)
        {
            let value = process_next_cpt_value(st, start_pos, cot_fuzzy());
            let status = value.status;
            (compl_type, may_advance_cpt_idx) = (value.compl_type, value.advance);
            if status == INS_COMPL_CPT_END {
                break;
            }
            if status == INS_COMPL_CPT_CONT {
                if may_advance_cpt_idx {
                    if advance_cpt_sources_index_safe().is_err() {
                        break;
                    }
                    compl_source_start_timer(cpt_sources().index());
                }
                continue;
            }
        }

        // LSP servers may sporadically take over a second to respond (for
        // instance while loading modules) but other sources may already
        // have matches, so keyword completion uses a short timeout and
        // non-keyword completion — where only function sources are active
        // — a longer one.
        let mut compl_timeout_save = 0;
        if function_source_timed(normal_mode_strict, compl_type) {
            compl_timeout_save = COMPL_TIMEOUT_MS.get();
            COMPL_TIMEOUT_MS.set(if COMPL_FROM_NONKEYWORD.get() {
                COMPL_FUNC_TIMEOUT_NON_KW_MS as uint64_t
            } else {
                COMPL_FUNC_TIMEOUT_MS as uint64_t
            });
        }

        found_new_match = get_next_completion_match(compl_type, st, start_pos);

        // If complete() was called then `compl_pattern` has been reset and
        // the rest of this cannot work; bail out.
        if compl_pattern().is_unset() {
            break;
        }

        if may_advance_cpt_idx {
            if advance_cpt_sources_index_safe().is_err() {
                break;
            }
            compl_source_start_timer(cpt_sources().index());
        }

        // Break out for the specialised modes — 'complete' is only for the
        // generic CtrlXMode::Normal — or when a new match has been found.
        if (ctrl_x_mode_not_default() && !ctrl_x_mode_line_or_eval()) || found_new_match {
            if GOT_INT.get() {
                break;
            }
            // Fill the popup menu as soon as possible.
            if compl_type.is_some() {
                ins_compl_check_keys(0, false);
            }
            if (ctrl_x_mode_not_default() && !ctrl_x_mode_line_or_eval()) || COMPL_INTERRUPTED.get()
            {
                break;
            }
            COMPL_STARTED.set(!COMPL_TIME_SLICE_EXPIRED.get());
        } else {
            // Mark a buffer scanned when it has been scanned completely.
            if matches!(
                compl_type,
                Some(CtrlXMode::Normal | CtrlXMode::PathPatterns)
            ) && let Some(buf) = st.ins_buf.and_then(BufId::get)
            {
                buf.set_b_scanned(true);
            }
            COMPL_STARTED.set(false);
        }

        // Restore the timeout after collecting from a function source.
        // Re-tested rather than remembered: the source just run can be a
        // user function, and that can have changed either operand.
        if function_source_timed(normal_mode_strict, compl_type) {
            COMPL_TIMEOUT_MS.set(compl_timeout_save);
        }

        // For CTRL-P completion, reset `COMPL_CURR_MATCH` to the head, to
        // avoid mixing matches from different sources.
        if !compl_dir_forward() {
            rewind_to_first_match();
        }
    }

    found_new_match
}

/// Move `COMPL_CURR_MATCH` back to the first match after the original text.
fn rewind_to_first_match() {
    // Upstream dereferences `COMPL_CURR_MATCH` here without checking.
    let mut curr = curr_match().expect("a running completion has a current match");
    while let Some(prev) = curr.prev().filter(|prev| !prev.is_original()) {
        curr = prev;
    }
    COMPL_CURR_MATCH.set(Some(curr));
}

/// End a round of collecting: make the list cyclic when the search is done,
/// move the current match past what was added and sort. Answers the total
/// number of matches, `None` while that is still unknown.
fn finish_collection(st: &InsComplNextState, mut found_new_match: bool) -> Option<c_int> {
    cpt_sources().set_index(-1);
    COMPL_STARTED.set(true);

    if (ctrl_x_mode_normal() || ctrl_x_mode_line_or_eval()) && st.cpt.at() == 0 {
        // Got to the end of 'complete'.
        found_new_match = false;
    }

    // Total number of matches; `None` while unknown.
    let mut match_count = None;
    if !found_new_match || (ctrl_x_mode_not_default() && !ctrl_x_mode_line_or_eval()) {
        match_count = Some(ins_compl_make_cyclic());
    }

    if cot_fuzzy() && COMPL_GET_LONGEST.get() && COMPL_NUM_BESTS.get() > 0 {
        fuzzy_longest_match();
    }

    if let Some(old) = old_match() {
        // If several matches were added (FORWARD), or the search failed
        // and the list has just been made cyclic, `COMPL_CURR_MATCH` has
        // to move to the next or previous entry, if any. -- Acevedo
        let next = if compl_dir_forward() {
            old.next()
        } else {
            old.prev()
        };
        COMPL_CURR_MATCH.set(Some(next.unwrap_or(old)));
    }
    may_trigger_modechanged();

    if match_count.is_some_and(|n| n > 0) && !ctrl_x_mode_spell() {
        if is_nearest_active() && !ins_compl_has_preinsert() {
            sort_compl_match_list(MatchOrder::Nearest);
        }
        if cot_fuzzy() && ins_compl_leader_len() > 0 {
            ins_compl_fuzzy_sort();
        }
    }

    match_count
}

/// Expire the current source's time slice, halving the budget each time so a
/// slow source cannot hold up the rest.
pub(crate) fn check_elapsed_time() {
    let start_tv = cpt_sources().current().compl_start_tv;
    let elapsed_ms = (os_hrtime() - start_tv) / 1_000_000;
    if elapsed_ms > COMPL_TIMEOUT_MS.get() {
        COMPL_TIME_SLICE_EXPIRED.set(true);
        if COMPL_TIMEOUT_MS.get() > COMPL_MIN_TIMEOUT_MS as uint64_t {
            COMPL_TIMEOUT_MS.set(COMPL_TIMEOUT_MS.get() / 2);
        }
    }
}

/// `msg_progress` for the scan, with the kind and state every caller here
/// passes.
pub(crate) fn scan_progress(msg: &CStr) {
    let style = IdMsgStyle {
        hl_id: HLF_R,
        trunc: true,
        ..IdMsgStyle::default()
    };
    msg_progress(Some(msg), c"nvim.completion", c"running", -1, style);
}
