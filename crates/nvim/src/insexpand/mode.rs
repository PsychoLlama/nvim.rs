//! Which completion is running: the CTRL-X modes and the state queries.
//!
//! `CTRL_X_MODE` is the mode the user selected with a CTRL-X chord, and
//! [`vim_is_ctrl_x_key`] decides whether the key just typed still belongs to
//! it.  [`set_ctrl_x_mode`] is the chord dispatch itself.  The rest are the
//! one-line queries the editor asks about a completion in progress.

#![deny(unsafe_op_in_unsafe_fn)]
#![forbid(unsafe_code)]

use super::*;
use crate::guard::Suppress;
use crate::keycodes::SpecialKey;
use crate::mbyte::Codepoint;
use crate::option::vars::P_TSRFU;
use crate::optionstr::OptStringRef;
use crate::types::{Key, KeyKind};
use crate::winlayer::{Buf, Win};

/// The `'s'` of C's `case 's': case CTRL_S:` in [`set_ctrl_x_mode`].  A
/// constructor call is not a pattern, so the key needs a name to be matched
/// on.
const LOWER_S: Key = Key::ascii(b's');

/// Enter CTRL-X mode, or — already on the command line — its CTRL-X flavour.
pub fn ins_ctrl_x() {
    if ctrl_x_mode_cmdline() {
        CTRL_X_MODE.set(CtrlXMode::CmdlineCtrlX);
    } else {
        // CTRL-X after a completion that was interrupted keeps the ADDING
        // state; a fresh one clears it.
        if COMPL_CONT_STATUS.get() & CONT_N_ADDS != 0 {
            COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() | CONT_INTRPT);
        } else {
            COMPL_CONT_STATUS.set(0);
        }
        CTRL_X_MODE.set(CtrlXMode::NotDefinedYet);
        EDIT_SUBMODE.set(ctrl_x_msg(CTRL_X_MODE.get()));
        EDIT_SUBMODE_PRE.set(None);
        REDRAW_MODE.set(true);
    }
    may_trigger_modechanged();
}

pub fn ctrl_x_mode_none() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Normal
}

pub fn ctrl_x_mode_normal() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Normal
}

pub fn ctrl_x_mode_scroll() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Scroll
}

pub fn ctrl_x_mode_whole_line() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::WholeLine
}

pub fn ctrl_x_mode_files() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Files
}

pub fn ctrl_x_mode_tags() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Tags
}

pub fn ctrl_x_mode_path_patterns() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::PathPatterns
}

pub fn ctrl_x_mode_path_defines() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::PathDefines
}

pub fn ctrl_x_mode_dictionary() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Dictionary
}

pub fn ctrl_x_mode_thesaurus() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Thesaurus
}

pub fn ctrl_x_mode_cmdline() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Cmdline || CTRL_X_MODE.get() == CtrlXMode::CmdlineCtrlX
}

pub fn ctrl_x_mode_function() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Function
}

pub fn ctrl_x_mode_omni() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Omni
}

pub fn ctrl_x_mode_spell() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Spell
}

pub(crate) fn ctrl_x_mode_eval() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Eval
}

pub fn ctrl_x_mode_line_or_eval() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::WholeLine || CTRL_X_MODE.get() == CtrlXMode::Eval
}

pub fn ctrl_x_mode_register() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::Register
}

pub fn ctrl_x_mode_not_default() -> bool {
    CTRL_X_MODE.get() != CtrlXMode::Normal
}

pub fn ctrl_x_mode_not_defined_yet() -> bool {
    CTRL_X_MODE.get() == CtrlXMode::NotDefinedYet
}

pub fn compl_status_adding() -> bool {
    COMPL_CONT_STATUS.get() & CONT_ADDING != 0
}

pub fn compl_status_sol() -> bool {
    COMPL_CONT_STATUS.get() & CONT_SOL != 0
}

pub fn compl_status_local() -> bool {
    COMPL_CONT_STATUS.get() & CONT_LOCAL != 0
}

pub fn compl_status_clear() {
    COMPL_CONT_STATUS.set(0);
}

/// True if completion is collecting matches in the forward direction.
pub(crate) fn compl_dir_forward() -> bool {
    COMPL_DIRECTION.get() == FORWARD
}

/// True if the matches currently *shown* run forward.
pub(crate) fn compl_shows_dir_forward() -> bool {
    COMPL_SHOWS_DIR.get() == FORWARD
}

pub(crate) fn compl_shows_dir_backward() -> bool {
    COMPL_SHOWS_DIR.get() == BACKWARD
}

/// Check that `'dictionary'` (`dict_opt`) or `'thesaurus'` can be used;
/// complain, beep and leave CTRL-X mode when it cannot.
pub fn check_compl_option(dict_opt: bool) -> bool {
    let buffer = Buf::current();
    let empty = if dict_opt {
        let unset = buffer.read().b_p_dict.bytes().is_empty() && p_dict(CStr::is_empty);
        unset && Win::current().wo_spell() == 0
    } else {
        buffer.read().b_p_tsr.bytes().is_empty()
            && p_tsr(CStr::is_empty)
            && !buffer.read().b_p_tsrfu.is_set()
            && !P_TSRFU.is_set()
    };
    if !empty {
        return true;
    }
    CTRL_X_MODE.set(CtrlXMode::Normal);
    EDIT_SUBMODE.set(None);
    emsg(gettext(if dict_opt {
        c"'dictionary' option is empty"
    } else {
        c"'thesaurus' option is empty"
    }));
    if EMSG_SILENT.get() == 0 && !IN_ASSERT_FAILS.get() {
        vim_beep(OPT_BO_FLAG_COMPLETE);
        setcursor();
        msg_delay(2004, false);
    }
    false
}

/// Is `c` a key that goes to, or keeps us in, the current CTRL-X mode?
pub fn vim_is_ctrl_x_key(c: Key) -> bool {
    // Accept <PageUp> and <PageDown> if the popup menu is visible.
    if ins_compl_pum_key(c) {
        return true;
    }
    match CTRL_X_MODE.get() {
        // Not in any CTRL-X mode.
        CtrlXMode::Normal => c == Key::CTRL_N || c == Key::CTRL_P || c == Key::CTRL_X,
        CtrlXMode::NotDefinedYet | CtrlXMode::CmdlineCtrlX => {
            c == Key::CTRL_X
                || c == Key::CTRL_Y
                || c == Key::CTRL_E
                || c == Key::CTRL_L
                || c == Key::CTRL_F
                || c == Key::CTRL_RSB
                || c == Key::CTRL_I
                || c == Key::CTRL_D
                || c == Key::CTRL_P
                || c == Key::CTRL_N
                || c == Key::CTRL_T
                || c == Key::CTRL_V
                || c == Key::CTRL_Q
                || c == Key::CTRL_U
                || c == Key::CTRL_O
                || c == Key::CTRL_S
                || c == Key::CTRL_K
                || c == LOWER_S
                || c == Key::CTRL_Z
                || c == Key::CTRL_R
        }
        CtrlXMode::Scroll => c == Key::CTRL_Y || c == Key::CTRL_E,
        CtrlXMode::WholeLine => c == Key::CTRL_L || c == Key::CTRL_P || c == Key::CTRL_N,
        CtrlXMode::Files => c == Key::CTRL_F || c == Key::CTRL_P || c == Key::CTRL_N,
        CtrlXMode::Dictionary => c == Key::CTRL_K || c == Key::CTRL_P || c == Key::CTRL_N,
        CtrlXMode::Thesaurus => c == Key::CTRL_T || c == Key::CTRL_P || c == Key::CTRL_N,
        CtrlXMode::Tags => c == Key::CTRL_RSB || c == Key::CTRL_P || c == Key::CTRL_N,
        CtrlXMode::PathPatterns => c == Key::CTRL_P || c == Key::CTRL_N,
        CtrlXMode::PathDefines => c == Key::CTRL_D || c == Key::CTRL_P || c == Key::CTRL_N,
        CtrlXMode::Cmdline => {
            c == Key::CTRL_V
                || c == Key::CTRL_Q
                || c == Key::CTRL_P
                || c == Key::CTRL_N
                || c == Key::CTRL_X
        }
        CtrlXMode::Function => c == Key::CTRL_U || c == Key::CTRL_P || c == Key::CTRL_N,
        CtrlXMode::Omni => c == Key::CTRL_O || c == Key::CTRL_P || c == Key::CTRL_N,
        CtrlXMode::Spell => c == Key::CTRL_S || c == Key::CTRL_P || c == Key::CTRL_N,
        CtrlXMode::Eval => c == Key::CTRL_P || c == Key::CTRL_N,
        CtrlXMode::Bufnames => c == Key::CTRL_P || c == Key::CTRL_N,
        CtrlXMode::Register => c == Key::CTRL_R || c == Key::CTRL_P || c == Key::CTRL_N,
        // Left a moment ago: no key keeps us in it. Upstream's `default:`
        // reported an internal error for any number outside the table,
        // which the enum has none of.
        CtrlXMode::Finished => false,
    }
}

/// True if `m` is the first match in the completion list — C's
/// `is_first_match`, which compares addresses, so `None` is the head of an
/// empty list.
pub(crate) fn is_first_match(m: Option<MatchId>) -> bool {
    m == COMPL_FIRST_MATCH.get()
}

/// Is `c` part of the item being completed?  Decides whether typing it
/// abandons the completion while the menu is up.
/// Whether `c` is a commit character of the selected match (its
/// `commit_chars`, see `complete-items`): typing it accepts the match, then
/// `c` goes in as usual.
pub(crate) fn ins_compl_commit_char(c: Key) -> bool {
    // Control characters and special keys never are: CR and NL must keep
    // what `compl_enter_selects` makes of them.
    let Some(c) = c.codepoint().filter(|c| c.get() >= 0x20) else {
        return false;
    };
    shown_match().is_some_and(|shown| {
        shown.with(|m| {
            !m.is_original()
                && m.commit_chars
                    .as_ref()
                    .is_some_and(|chars| crate::strings::has_char(chars.as_cstr(), c))
        })
    })
}

pub fn ins_compl_accept_char(c: Codepoint) -> bool {
    if COMPL_AUTOCOMPLETE.get() && COMPL_FROM_NONKEYWORD.get() {
        return false;
    }
    if CTRL_X_MODE.get().wants_ident() {
        // Expanding an identifier: only identifier characters.
        return vim_is_ident_char(c);
    }
    match CTRL_X_MODE.get() {
        // File names, but not path separators, so that "proto/<Tab>"
        // expands files in "proto", not "proto/" as a whole.
        CtrlXMode::Files => {
            let isfilec = vim_isfilec(c);
            isfilec && c != ::filename::SEPARATOR
        }
        // Command line and omni completion take just about any printable
        // character, but do stop at white space.
        CtrlXMode::Cmdline | CtrlXMode::CmdlineCtrlX | CtrlXMode::Omni => {
            let isprintc = vim_isprintc(c);
            isprintc && !ascii_iswhite(c)
        }
        // For whole-line completion a space can be part of the line.
        CtrlXMode::WholeLine => vim_isprintc(c),
        _ => vim_iswordc(c),
    }
}

/// `'completeopt'` has `fuzzy` (and this is not thesaurus completion, which
/// never fuzzy-matches).
pub(crate) fn cot_fuzzy() -> bool {
    completeopt_flags() & OPT_COT_FLAG_FUZZY != 0 && !ctrl_x_mode_thesaurus()
}

/// Matches are ordered by distance from the cursor: `'completeopt'` has
/// `nearest`, or autocompletion is on, and `fuzzy` is not overriding it.
pub(crate) fn is_nearest_active() -> bool {
    (COMPL_AUTOCOMPLETE.get() || completeopt_flags() & OPT_COT_FLAG_NEAREST != 0) && !cot_fuzzy()
}

pub(crate) fn ins_compl_is_match_selected() -> bool {
    shown_match().is_some_and(|shown| !shown.is_first())
}

/// Autocompletion inserting the longest common prefix: `'completeopt'` has
/// `longest` without `preinsert` or `fuzzy`.
pub fn ins_compl_preinsert_longest() -> bool {
    COMPL_AUTOCOMPLETE.get()
        && completeopt_flags()
            & (OPT_COT_FLAG_LONGEST | OPT_COT_FLAG_PREINSERT | OPT_COT_FLAG_FUZZY)
            == OPT_COT_FLAG_LONGEST
}

/// [`ins_compl_leader`] as the string itself.
pub(crate) fn ins_compl_leader_str() -> ComplStr {
    if compl_leader().is_unset() {
        compl_orig_text()
    } else {
        compl_leader()
    }
}

pub(crate) fn ins_compl_leader_len() -> size_t {
    if compl_leader().is_unset() {
        compl_orig_text().len()
    } else {
        compl_leader().len()
    }
}

/// The shown match spans more than one line.
///
/// Upstream dereferences `COMPL_SHOWN_MATCH` here without checking it; no
/// shown match answers false.
pub(crate) fn ins_compl_has_multiple() -> bool {
    shown_match().is_some_and(|shown| shown.with(|m| m.text.contains(&b'\n')))
}

/// `lnum` is one of the lines a multi-line match is being inserted over.
///
/// A completion with a shown match is running, as for
/// [`ins_compl_has_multiple`], which this asks first.
pub(crate) fn ins_compl_lnum_in_range(lnum: LineNr) -> bool {
    ins_compl_has_multiple() && lnum >= COMPL_LNUM.get() && lnum <= Win::current().cursor().lnum()
}

pub(crate) fn ins_compl_has_shown_match() -> bool {
    match shown_match() {
        None => true,
        Some(shown) => shown.next() != Some(shown),
    }
}

/// The shown match is longer than what has been inserted so far.
pub(crate) fn ins_compl_long_shown_match() -> bool {
    let Some(shown) = shown_match() else {
        return false;
    };
    let typed = Win::current().cursor().col() - COMPL_COL.get();
    ColNr::try_from(shown.text_len()).unwrap_or(ColNr::MAX) > ColNr::new(typed)
}

/// `'completeopt'`, buffer-local value first.
///
/// With no current buffer (a lib test drives the match list without one)
/// the global value answers alone; the editor always has one.
pub(crate) fn completeopt_flags() -> c_uint {
    let local = Buf::current_or_none().map_or(0, |buf| buf.b_cot_flags());
    if local != 0 { local } else { COT_FLAGS.get() }
}

/// [`completeopt_flags`] under the name the rest of the editor calls it by.
pub fn get_cot_flags() -> c_uint {
    completeopt_flags()
}

pub fn ins_compl_active() -> bool {
    COMPL_STARTED.get()
}

/// A completion is running, and `window` is the window it started in.
///
/// Safe: [`Win`] is a live window, and the two globals hold only the
/// identities it is compared against.
pub fn ins_compl_win_active(window: Win) -> bool {
    ins_compl_active()
        && COMPL_CURR_WIN.get() == Some(window.id())
        && COMPL_CURR_BUF.get() == window.buffer_or_none().map(Buf::id)
}

pub fn ins_compl_used_match() -> bool {
    COMPL_USED_MATCH.get()
}

pub fn ins_compl_init_get_longest() {
    COMPL_GET_LONGEST.set(false);
}

pub fn ins_compl_interrupted() -> bool {
    COMPL_INTERRUPTED.get() || COMPL_TIME_SLICE_EXPIRED.get()
}

pub fn ins_compl_enter_selects() -> bool {
    COMPL_ENTER_SELECTS.get()
}

pub fn ins_compl_col() -> ColNr {
    COMPL_COL.get()
}

pub fn ins_compl_len() -> c_int {
    COMPL_LENGTH.get()
}

/// The match is previewed in the buffer rather than only in the menu:
/// `'completeopt'` has `preinsert` (with `menuone`, when autocompletion is
/// off) and not `fuzzy`.
pub fn ins_compl_has_preinsert() -> bool {
    let flags = completeopt_flags();
    if COMPL_AUTOCOMPLETE.get() && p_ic() && !p_inf() {
        return false;
    }
    if COMPL_AUTOCOMPLETE.get() {
        flags & (OPT_COT_FLAG_PREINSERT | OPT_COT_FLAG_FUZZY) == OPT_COT_FLAG_PREINSERT
    } else {
        flags & (OPT_COT_FLAG_PREINSERT | OPT_COT_FLAG_FUZZY | OPT_COT_FLAG_MENUONE)
            == OPT_COT_FLAG_PREINSERT | OPT_COT_FLAG_MENUONE
    }
}

/// A previewed match is currently in the buffer ahead of the cursor.
pub fn ins_compl_preinsert_effect() -> bool {
    let previewing = ins_compl_has_preinsert() || ins_compl_preinsert_longest();
    previewing && Win::current().cursor().col() < COMPL_INS_END_COL.get()
}

/// The completion function asked for its matches to be recomputed on every
/// keystroke (`refresh: 'always'`).
pub(crate) fn ins_compl_refresh_always() -> bool {
    (ctrl_x_mode_function() || ctrl_x_mode_omni()) && COMPL_OPT_REFRESH_ALWAYS.get()
}

pub(crate) fn ins_compl_need_restart() -> bool {
    COMPL_WAS_INTERRUPTED.get() || ins_compl_refresh_always()
}

/// `'autocomplete'`, buffer-local value first (`-1` means "unset").
pub(crate) fn ins_compl_has_autocomplete() -> bool {
    let local = Buf::current().b_p_ac();
    if local >= 0 { local != 0 } else { p_ac() }
}

/// How much of the leader has been typed: the cursor's distance from
/// `COMPL_COL`, never negative.
pub(crate) fn get_compl_len() -> usize {
    let off = Win::current().cursor().col() - COMPL_COL.get();
    usize::try_from(off).unwrap_or(0)
}

/// The CTRL-X chord dispatch: `c` is the key typed after CTRL-X.
///
/// Returns true when the completion should stop without inserting anything
/// (CTRL-X CTRL-Z).
pub(crate) fn set_ctrl_x_mode(c: Key) -> bool {
    let mode = match c.kind() {
        // Scroll the window one line up or down.
        KeyKind::Char(Key::CTRL_E | Key::CTRL_Y) => {
            CTRL_X_MODE.set(CtrlXMode::Scroll);
            EDIT_SUBMODE.set(Some(gettext(if STATE.get() & REPLACE_FLAG == 0 {
                c" (insert) Scroll (^E/^Y)"
            } else {
                c" (replace) Scroll (^E/^Y)"
            })));
            EDIT_SUBMODE_PRE.set(None);
            REDRAW_MODE.set(true);
            return false;
        }
        // Complete whole lines.
        KeyKind::Char(Key::CTRL_L) => CtrlXMode::WholeLine,
        // Complete file names.
        KeyKind::Char(Key::CTRL_F) => CtrlXMode::Files,
        // Complete words from a dictionary.
        KeyKind::Char(Key::CTRL_K) => CtrlXMode::Dictionary,
        KeyKind::Char(Key::CTRL_R) => {
            // CTRL-R followed by '=' is an expression register, not
            // register completion: leave the mode alone.
            if vpeekc().is('=') {
                return false;
            }
            CtrlXMode::Register
        }
        // Complete words from a thesaurus.
        KeyKind::Char(Key::CTRL_T) => CtrlXMode::Thesaurus,
        // User defined completion.
        KeyKind::Char(Key::CTRL_U) => CtrlXMode::Function,
        // Omni completion.
        KeyKind::Char(Key::CTRL_O) => CtrlXMode::Omni,
        // Complete spelling suggestions.
        KeyKind::Char(LOWER_S | Key::CTRL_S) => {
            CTRL_X_MODE.set(CtrlXMode::Spell);
            let _no_emsg = Suppress::emsg(); // avoid E756 twice
            spell_back_to_badword();
            return false;
        }
        // Complete tag names.
        KeyKind::Char(Key::CTRL_RSB) => CtrlXMode::Tags,
        // Complete keywords from included files.
        KeyKind::Special(SpecialKey::STab) | KeyKind::Char(Key::CTRL_I) => CtrlXMode::PathPatterns,
        // Complete definitions from included files.
        KeyKind::Char(Key::CTRL_D) => CtrlXMode::PathDefines,
        // Complete Vim commands.
        KeyKind::Char(Key::CTRL_V | Key::CTRL_Q) => CtrlXMode::Cmdline,
        // Stop completion.
        KeyKind::Char(Key::CTRL_Z) => {
            CTRL_X_MODE.set(CtrlXMode::Normal);
            EDIT_SUBMODE.set(None);
            REDRAW_MODE.set(true);
            return true;
        }
        // CTRL-X CTRL-P means LOCAL expansion if nothing interrupted (we
        // just started CTRL-X mode, or there were enough CTRL-X's to
        // cancel the previous mode, say ^X^F^X^X^P or ^P^X^X^X^P); normal
        // expansion when interrupting a different mode (^X^F^X^P or
        // ^P^X^X^P).  Nothing changes when interrupting mode 0 — the flag
        // does not change when going to ADDING mode.  -- Acevedo
        KeyKind::Char(Key::CTRL_P | Key::CTRL_N) => {
            if COMPL_CONT_STATUS.get() & CONT_INTRPT == 0 {
                COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() | CONT_LOCAL);
            } else if COMPL_CONT_MODE.get() != CtrlXMode::Normal {
                COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() & !CONT_LOCAL);
            }
            // C: FALLTHROUGH into `default`.
            leave_ctrl_x_mode(c);
            return false;
        }
        _ => {
            leave_ctrl_x_mode(c);
            return false;
        }
    };
    CTRL_X_MODE.set(mode);
    false
}

/// C's `default:` arm of [`set_ctrl_x_mode`], which CTRL-P and CTRL-N fall
/// into: back to plain CTRL-X mode.
///
/// After at least two CTRL-X's, for modes != 0 we clear `COMPL_CONT_STATUS`
/// (as if CTRL-X mode had just started); for mode 0 we set
/// `COMPL_CONT_MODE` to an impossible value.  Either way ^X^X restarts the
/// same mode, avoiding ADDING mode.  Undocumented: in a mode != 0, ^X^P and
/// ^X^X^P start 'complete' and local ^P expansions respectively; in mode 0
/// an extra ^X is needed, since ^X^P goes to ADDING mode.  -- Acevedo
fn leave_ctrl_x_mode(c: Key) {
    if c == Key::CTRL_X {
        if COMPL_CONT_MODE.get() != CtrlXMode::Normal {
            COMPL_CONT_STATUS.set(0);
        } else {
            COMPL_CONT_MODE.set(CtrlXMode::NotDefinedYet);
        }
    }
    CTRL_X_MODE.set(CtrlXMode::Normal);
    EDIT_SUBMODE.set(None);
    REDRAW_MODE.set(true);
}

/// The `mode` string `complete_info()` reports, empty when no completion is
/// running.
pub(crate) fn ins_compl_mode() -> Option<&'static CStr> {
    if ctrl_x_mode_not_defined_yet() || ctrl_x_mode_scroll() || COMPL_STARTED.get() {
        // Upstream indexes unconditionally: the two NULL rows of the table
        // answer a null pointer, which is what the caller then handles.
        return ctrl_x_mode_name(CTRL_X_MODE.get());
    }
    Some(c"")
}

/// The `complete_info()` name of CTRL-X mode `mode` (its identifier flag
/// ignored), `None` for the two modes that have none.
pub(crate) fn ctrl_x_mode_name(mode: CtrlXMode) -> Option<&'static CStr> {
    CTRL_X_MODE_NAMES[mode.row()]
}

/// Which way the key typed moves through the matches: BACKWARD or FORWARD.
pub(crate) fn ins_compl_key2dir(c: Key) -> Direction {
    if c == SpecialKey::Event || c == SpecialKey::Command || c == SpecialKey::Lua {
        return if PUM_WANT.get().item < COMPL_SELECTED_ITEM.get() {
            BACKWARD
        } else {
            FORWARD
        };
    }
    if c == Key::CTRL_P
        || c == Key::CTRL_L
        || c == SpecialKey::Pageup
        || c == SpecialKey::Kpageup
        || c == SpecialKey::SUp
        || c == SpecialKey::Up
    {
        return BACKWARD;
    }
    FORWARD
}

/// `c` is a completion key only while the popup menu is shown.
pub(crate) fn ins_compl_pum_key(c: Key) -> bool {
    pum_visible()
        && (c == SpecialKey::Pageup
            || c == SpecialKey::Kpageup
            || c == SpecialKey::SUp
            || c == SpecialKey::Pagedown
            || c == SpecialKey::Kpagedown
            || c == SpecialKey::SDown
            || c == SpecialKey::Up
            || c == SpecialKey::Down)
}

/// How many matches the key typed moves: one for most keys, a menu's height
/// for the page keys.
pub(crate) fn ins_compl_key2count(c: Key) -> c_int {
    if c == SpecialKey::Event || c == SpecialKey::Command || c == SpecialKey::Lua {
        return (PUM_WANT.get().item - COMPL_SELECTED_ITEM.get()).abs();
    }
    if ins_compl_pum_key(c) && c != SpecialKey::Up && c != SpecialKey::Down {
        let h = pum_get_height();
        return if h > 3 { h - 2 } else { h }; // keep some context
    }
    1
}

/// True when completing with `c` should insert the match, false when it only
/// changes which match is selected.
pub(crate) fn ins_compl_use_match(c: Key) -> bool {
    match c.kind() {
        KeyKind::Special(
            SpecialKey::Up
            | SpecialKey::Down
            | SpecialKey::Pagedown
            | SpecialKey::Kpagedown
            | SpecialKey::SDown
            | SpecialKey::Pageup
            | SpecialKey::Kpageup
            | SpecialKey::SUp,
        ) => false,
        KeyKind::Special(SpecialKey::Event | SpecialKey::Command | SpecialKey::Lua) => {
            let want = PUM_WANT.get();
            want.active && want.insert
        }
        _ => true,
    }
}

pub fn ins_compl_enable_autocomplete() {
    COMPL_AUTOCOMPLETE.set(true);
    COMPL_GET_LONGEST.set(false);
}

/// Turn autocompletion off: a typed key takes the completion over.
pub(crate) fn ins_compl_disable_autocomplete() {
    COMPL_AUTOCOMPLETE.set(false);
}

/// Arm the `'autocompletedelay'` timer when the delay is in effect.
/// Answers true when the popup is deferred, false to start it now.
pub(crate) fn ins_compl_arm_autocomplete_delay() -> bool {
    if p_acl() > 0 {
        COMPL_AUTOCOMPLETE_START_TV.set(os_hrtime());
        COMPL_AUTOCOMPLETE_PENDING.set(true);
        return true;
    }
    false
}

/// Forget a pending `'autocompletedelay'`.
pub(crate) fn ins_compl_clear_autocomplete_delay() {
    COMPL_AUTOCOMPLETE_PENDING.set(false);
}

/// Whether the editor waits for `'autocompletedelay'` to expire.
pub(crate) fn ins_compl_autocomplete_pending() -> bool {
    COMPL_AUTOCOMPLETE_PENDING.get()
}

/// Milliseconds since the `'autocompletedelay'` was armed.
pub(crate) fn ins_compl_autocomplete_elapsed() -> i64 {
    let ns = os_hrtime().wrapping_sub(COMPL_AUTOCOMPLETE_START_TV.get());
    i64::try_from(ns / 1_000_000).unwrap_or(i64::MAX)
}

/// Vim is about to start a completion by itself, rather than because a key
/// was typed to ask for one.
pub(crate) fn ins_compl_arm_autostart() {
    COMPL_AUTOSTART_PENDING.set(true);
}

/// Forget what the automatic trigger armed: another key was typed since.
pub(crate) fn ins_compl_disarm_autostart() {
    COMPL_AUTOSTART_PENDING.set(false);
}

/// `preinserted()`: is a previewed match currently in the buffer?
pub fn f_preinserted(_args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    if ins_compl_preinsert_effect() {
        result.write_number(1);
    }
}
