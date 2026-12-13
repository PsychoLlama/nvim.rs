//! Starting a completion: where it begins and what it is completing.
//!
//! [`ins_complete`] is the entry point every completion key reaches.
//! [`ins_compl_start`] decides `COMPL_COL`, `COMPL_LENGTH` and the pattern by
//! asking the per-mode `get_*_compl_info` function, then hands over to
//! [`super::getexp::ins_compl_get_exp`].

#![forbid(unsafe_code)]

use super::*;
use crate::charset::display::foldcase;
use crate::charset::is_word_at;
use crate::charset::skip;
use crate::cmdexpand::defs::ExpandContext;
use crate::cstr::{self, byte_at};
use crate::guard::Lock;
use crate::mbyte::Codepoint;
use crate::mbyte::{char_at, class_in, head_off};
use crate::memline::Lines;
use crate::memory::XString;
use crate::message::IOSIZE;
use crate::message::{IdMsgStyle, msg_progress};
use crate::narrow::{len_as_int, number_as_col};
use crate::option::defs::{OptionSetFlags, ShmFlag};
use crate::option::was_set_insecurely;
use crate::options::OPT_COMPLETE;
use crate::semsg;
use crate::types::Failed;
use crate::types::Key;
use crate::winlayer::{Buf, Win};

/// C's `COMPL_STARTPOS.lnum = curwin->w_cursor.lnum; COMPL_STARTPOS.col = col;`
/// — the completion's anchor moved to `col` on the cursor's line.
fn set_compl_startpos_here(col: ColNr) {
    let lnum = Win::current().cursor().lnum();
    COMPL_STARTPOS.set(COMPL_STARTPOS.get().with_lnum(lnum).with_col(col));
}

/// The pattern, column and length for normal (CTRL-N / CTRL-P) completion.
///
/// Sets `COMPL_COL`, `COMPL_LENGTH` and `compl_pattern`; reads
/// `COMPL_CONT_STATUS` and `CTRL_X_MODE`.
pub(crate) fn get_normal_compl_info(mut startcol: c_int, curs_col: ColNr) -> Result<(), Failed> {
    // A copy of the cursor line, taken here rather than handed in: the
    // `'complete'` functions called at the bottom run user code, and every
    // caller of the `get_*_compl_info` family used to re-fetch the line
    // afterwards for exactly that reason.
    let line: Vec<u8> = Lines::current()
        .line(Win::current().cursor().lnum())
        .to_vec();
    let line: &[u8] = &line;
    let buffer = Buf::current();
    // The text from column `col`, read as the C string it was: past the end
    // is NUL.
    // A column the scans below keep at or above zero, as an index.
    let at = |col: c_int| usize::try_from(col).unwrap_or(0);
    let from = |col: c_int| line.get(at(col)..).unwrap_or_default();
    // The start of the character before column `col`: C's `mb_prevptr`.
    let prev = |col: c_int| {
        let col = at(col);
        if col == 0 {
            0
        } else {
            col - 1 - head_off(line, col - 1)
        }
    };
    let is_word = |col: usize| is_word_at(line.get(col..).unwrap_or_default(), buffer);
    // The pattern under construction: `prefix`, then `quote_meta` of the
    // `len` bytes at `COMPL_COL`, measured at the first NUL as upstream's
    // `strlen` measured it.
    let build_pattern = |prefix: &[u8], len: c_int| {
        let mut pattern = prefix.to_vec();
        quote_meta(&mut pattern, from(COMPL_COL.get().get()), len);
        pattern.truncate(cstr::until_nul(&pattern).len());
        pattern
    };

    if COMPL_CONT_STATUS.get() & CONT_SOL != 0 || ctrl_x_mode_path_defines() {
        if !compl_status_adding() {
            while {
                startcol -= 1;
                startcol >= 0 && vim_is_ident_char(Codepoint::from(byte_at(line, at(startcol))))
            } {}
            startcol += 1;
            COMPL_COL.set(COMPL_COL.get() + startcol);
            COMPL_LENGTH.set((curs_col - startcol).get());
        }
        compl_pattern().set(compl_pattern_from_line());
    } else if compl_status_adding() {
        // We need up to 2 extra chars for the prefix.
        let word_start = COMPL_COL.get();
        let prefix: &[u8] = if !is_word(word_start.as_usize())
            || (word_start > ColNr::ZERO && is_word(prev(word_start.get())))
        {
            b""
        } else {
            b"\\<"
        };
        let pattern = build_pattern(prefix, COMPL_LENGTH.get());
        compl_pattern().set_string(XString::from_vec(pattern));
    } else {
        // Upstream decrements in the `else if` test itself, so only these
        // two branches see the smaller column.
        startcol -= 1;
        if startcol < 0 || !is_word(prev(startcol + 1)) {
            // Match any word of at least two chars.
            compl_pattern().set(ApiString::from_bytes(b"\\<\\k\\k"));
            COMPL_COL.set(COMPL_COL.get() + curs_col.get());
            COMPL_LENGTH.set(0);
            COMPL_FROM_NONKEYWORD.set(true);
        } else {
            // Search backwards for the point where the character class
            // changes, or for a single-byte character that is not a word
            // character.
            startcol -= len_as_int(head_off(line, at(startcol)));
            let base_class = class_in(from(startcol), buffer);
            loop {
                startcol -= 1;
                if startcol < 0 {
                    break;
                }
                let head_off = len_as_int(head_off(line, at(startcol)));
                if base_class != class_in(from(startcol - head_off), buffer) {
                    break;
                }
                startcol -= head_off;
            }
            startcol += 1;
            COMPL_COL.set(COMPL_COL.get() + startcol);
            COMPL_LENGTH.set((curs_col - startcol).get());
            let mut pattern = if COMPL_LENGTH.get() == 1 {
                // Only match a word with at least two chars -- webb.
                build_pattern(b"\\<", 1)
            } else {
                build_pattern(b"\\<", COMPL_LENGTH.get())
            };
            if COMPL_LENGTH.get() == 1 {
                pattern.extend_from_slice(b"\\k");
            }
            compl_pattern().set_string(XString::from_vec(pattern));
        }
    }

    // Call the functions in 'complete' with 'findstart=1'; ^N completion,
    // not complete() or ^X^N.
    if ctrl_x_mode_normal() && COMPL_CONT_STATUS.get() & CONT_LOCAL == 0 {
        setup_cpt_sources();
        prepare_cpt_compl_funcs();
    }
    Ok(())
}

/// The pattern, column and length for whole-line completion, and for the
/// `complete()` function.
pub(crate) fn get_wholeline_compl_info(curs_col: ColNr) -> Result<(), Failed> {
    let mut lines = Lines::current();
    let line = lines.line(Win::current().cursor().lnum());
    COMPL_COL.set(ColNr::try_from(skip::white(&line)).unwrap_or(ColNr::ZERO));
    COMPL_LENGTH.set(curs_col - COMPL_COL.get());
    if COMPL_LENGTH.get() < 0 {
        // Cursor in indent: empty pattern.
        COMPL_LENGTH.set(0);
    }
    compl_pattern().set(compl_pattern_from_line());
    Ok(())
}

/// The pattern, column and length for filename completion.
pub(crate) fn get_filename_compl_info(mut startcol: c_int, curs_col: ColNr) -> Result<(), Failed> {
    let mut lines = Lines::current();
    let line = lines.line(Win::current().cursor().lnum());
    // Go back to just before the first filename character.
    if startcol > 0 {
        // C's MB_PTR_BACK: step back over one whole character.
        let back = |p: usize| p - (head_off(&line, p - 1) + 1);
        let is_filec = |p: usize| vim_isfilec(char_at(line.get(p..).unwrap_or_default()));
        let mut p = back(usize::try_from(startcol).unwrap_or(0));
        while p > 0 && is_filec(p) {
            p = back(p);
        }
        // The MSWIN half of upstream's guard — a drive letter — is not
        // compiled here, so this is just the one test.
        startcol = if p == 0 && is_filec(p) {
            0
        } else {
            len_as_int(p) + 1
        };
    }

    COMPL_COL.set(COMPL_COL.get() + startcol);
    COMPL_LENGTH.set((curs_col - startcol).get());
    let start = COMPL_COL.get().as_usize().min(line.len());
    let end = (start + usize::try_from(COMPL_LENGTH.get()).unwrap_or(0)).min(line.len());
    let typed = &line[start..end];
    compl_pattern().set(ApiString::from_bytes(&addstar(typed, ExpandContext::Files)));
    drop(line);
    Ok(())
}

/// The pattern, column and length for command-line completion.
pub(crate) fn get_cmdline_compl_info(curs_col: ColNr) -> Result<(), Failed> {
    // The expansion context is kept for `get_next_cmdline_completion`, and
    // moved out for the length of this call: `nlua_expand_pat` runs Lua.
    let mut xp = COMPL_XP.take().unwrap_or_default();
    let pattern = {
        let mut lines = Lines::current();
        let line = lines.line(Win::current().cursor().lnum());
        let to = usize::try_from(curs_col).unwrap_or(0).min(line.len());
        ApiString::from_bytes(&line[..to])
    };
    compl_pattern().set(pattern);
    let line = compl_pattern().to_vec();
    set_cmd_context(&mut xp, &line, curs_col.get(), false);
    if xp.context == ExpandContext::Lua {
        nlua_expand_pat(&mut xp);
    }
    if xp.context == ExpandContext::Unsuccessful || xp.context == ExpandContext::Nothing {
        // No completion possible: use an empty pattern to get a
        // "pattern not found" message.
        COMPL_COL.set(curs_col);
    } else {
        // The pattern is an offset into the context's copy of
        // `compl_pattern`, which is the same offset into it.
        COMPL_COL.set(ColNr::from_index(xp.pattern));
    }
    COMPL_LENGTH.set(curs_col - COMPL_COL.get());
    COMPL_XP.set(Some(xp));
    Ok(())
}

/// Set `COMPL_COL`, `COMPL_LENGTH`, `compl_pattern` and `cpt_compl_pattern`.
pub(crate) fn set_compl_globals(mut startcol: ColNr, curs_col: ColNr, is_cpt_compl: bool) {
    if is_cpt_compl {
        cpt_compl_pattern().clear();
        if startcol < COMPL_COL.get() {
            prepend_startcol_text(cpt_compl_pattern(), compl_orig_text(), startcol);
        } else {
            cpt_compl_pattern().set(compl_orig_text().to_owned());
        }
    } else {
        if startcol < ColNr::ZERO || startcol > curs_col {
            startcol = curs_col;
        }
        COMPL_COL.set(startcol);
        COMPL_LENGTH.set(curs_col - startcol);
        // The line is read afresh inside: the user function that got here may
        // have changed it.
        compl_pattern().set(compl_text_from_line());
    }
}

/// The pattern, column and length for user-defined completion
/// (`'omnifunc'`, `'completefunc'` and `'thesaurusfunc'`).
///
/// `cb` is set when a function in `'complete'` triggered this (the caller
/// holds it for the call), `None` otherwise. Answers the column the function
/// answered, or why there is none to go on with.
pub(crate) fn get_userdefined_compl_info(
    curs_col: ColNr,
    cb: Option<&Callback>,
) -> Result<ColNr, Declined> {
    // Call the user-defined function with "a:findstart" set to 1 to obtain
    // the length of the text to complete.
    let save_state = STATE.get();

    let is_cpt_function = cb.is_some();
    // A 'complete' function a modeline or sandbox chose runs sandboxed.
    let use_sandbox =
        is_cpt_function && was_set_insecurely(Win::current(), OPT_COMPLETE, OptionSetFlags::LOCAL);
    let held;
    let cb = match cb {
        Some(cb) => cb,
        None => {
            // A second reference: the function may reset the option.
            held = get_insert_callback(CTRL_X_MODE.get());
            if !held.is_set() {
                let arg0 = if ctrl_x_mode_function() {
                    "completefunc"
                } else {
                    "omnifunc"
                };
                semsg!("E764: Option '{arg0}' is not set");
                return Err(Declined::Cancel);
            }
            &*held
        }
    };

    // The empty string is the argument's own, released with it.
    let args = [TypVal::Number(1), TypVal::string_from(b"")];

    let pos = Win::current().w_cursor();
    let locked = Lock::text();
    let sandboxed = use_sandbox.then(Lock::sandbox);
    let col = number_as_col(callback_call_retnr(cb, &args));
    drop(sandboxed);
    drop(locked);

    STATE.set(save_state);
    Win::current().set_w_cursor(pos); // restore the cursor position
    check_cursor(Win::current()); // make sure the position is valid, just in case
    validate_cursor(Win::current());
    if !equalpos(Win::current().w_cursor(), pos) {
        emsg(gettext(E_COMPLDEL));
        return Err(Declined::Cancel);
    }

    // -2 means the function wants to cancel the completion without an
    // error; do the same if it did not execute successfully -- which a -3
    // also reads as, then.
    if col == ColNr::new(-2) || aborting() {
        return Err(if col == ColNr::new(-3) {
            Declined::Leave
        } else {
            Declined::Cancel
        });
    }

    // -3 does the same as -2 and leaves CTRL-X mode.
    if col == ColNr::new(-3) {
        if is_cpt_function {
            return Err(Declined::Leave);
        }
        CTRL_X_MODE.set(CtrlXMode::Normal);
        EDIT_SUBMODE.set(None);
        if !shortmess(ShmFlag::COMPLETIONMENU) {
            msg_clr_cmdline();
        }
        return Err(Declined::Leave);
    }

    // Reset the extended parameters of completion when starting a new one.
    COMPL_OPT_REFRESH_ALWAYS.set(false);

    if !is_cpt_function {
        set_compl_globals(col, curs_col, false);
    }
    Ok(col)
}

/// Why [`get_userdefined_compl_info`] has no column: the completion stops.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum Declined {
    /// The function answered -2, failed, or could not be called (with a
    /// message, then): cancel this completion.
    Cancel,
    /// The function answered -3: cancel, and (unless a `'complete'`
    /// function asked) leave CTRL-X mode.
    Leave,
}

/// The pattern, column and length for spell completion; reads `SPELL_BAD_LEN`.
pub(crate) fn get_spell_compl_info(startcol: c_int, curs_col: ColNr) -> Result<(), Failed> {
    if SPELL_BAD_LEN.get() > 0 {
        COMPL_COL.set(curs_col - len_as_int(SPELL_BAD_LEN.get()));
    } else {
        COMPL_COL.set(ColNr::new(spell_word_start(startcol)));
    }
    if COMPL_COL.get() >= ColNr::new(startcol) {
        COMPL_LENGTH.set(0);
        COMPL_COL.set(curs_col);
    } else {
        spell_expand_check_cap(COMPL_COL.get());
        COMPL_LENGTH.set(curs_col - COMPL_COL.get());
    }
    // The line is read afresh inside: `spell_expand_check_cap` above may
    // have moved it.
    compl_pattern().set(compl_text_from_line());
    Ok(())
}

/// The completion pattern, column and length for whichever CTRL-X mode is
/// running.
///
/// Upstream handed the cursor line down here and reported back, through a
/// `line_invalid` out-parameter, which of the branches might have moved it.
/// Each of them reads the line for itself now, so there is nothing to
/// report and nothing to re-fetch.
pub(crate) fn compl_get_info(startcol: c_int, curs_col: ColNr) -> Result<(), Failed> {
    if ctrl_x_mode_normal()
        || ctrl_x_mode_register()
        || (CTRL_X_MODE.get().wants_ident() && !thesaurus_func_complete(CTRL_X_MODE.get()))
    {
        get_normal_compl_info(startcol, curs_col)
    } else if ctrl_x_mode_line_or_eval() {
        get_wholeline_compl_info(curs_col)
    } else if ctrl_x_mode_files() {
        get_filename_compl_info(startcol, curs_col)
    } else if CTRL_X_MODE.get() == CtrlXMode::Cmdline {
        get_cmdline_compl_info(curs_col)
    } else if ctrl_x_mode_function()
        || ctrl_x_mode_omni()
        || thesaurus_func_complete(CTRL_X_MODE.get())
    {
        // No 'complete' function asked for this, and the column is not
        // wanted.
        get_userdefined_compl_info(curs_col, None)
            .map(drop)
            .map_err(|_| Failed)
    } else if ctrl_x_mode_spell() {
        get_spell_compl_info(startcol, curs_col)
    } else {
        internal_error(c"ins_complete()");
        Err(Failed)
    }
}

/// Continue an interrupted completion-mode search in `line`.
///
/// When this same `CTRL_X_MODE` was interrupted, the text from `COMPL_STARTPOS`
/// to the cursor becomes the pattern for adding a new word rather than
/// expanding the one before the cursor. Word-wise, if `COMPL_STARTPOS` is not
/// on the cursor's line it is fixed up first (the line was split because it
/// was longer than 'tw'). With SOL set, the previous pattern is skipped: a
/// word at the start of the line was inserted and that is what we look for.
///
pub(crate) fn ins_compl_continue_search() {
    // It is a continued search.
    COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() & !CONT_INTRPT); // remove INTRPT
    if ctrl_x_mode_normal() || ctrl_x_mode_path_patterns() || ctrl_x_mode_path_defines() {
        if COMPL_STARTPOS.get().lnum != Win::current().cursor().lnum() {
            // The line (probably) wrapped: set compl_startpos to the first
            // non-blank in the line. If that is not a word character we
            // include it to get a better pattern, but then we don't want
            // the "\\<" prefix — checked below.
            let mut lines = Lines::current();
            let line = lines.line(Win::current().cursor().lnum());
            COMPL_COL.set(ColNr::try_from(skip::white(&line)).unwrap_or(ColNr::ZERO));
            set_compl_startpos_here(COMPL_COL.get());
            COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() & !CONT_SOL); // clear SOL if present
        } else {
            // S_IPOS was set when we inserted a word that was at the
            // beginning of the line, which means that we'll go to SOL
            // mode, but first we need to redefine compl_startpos.
            if COMPL_CONT_STATUS.get() & CONT_S_IPOS != 0 {
                COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() | CONT_SOL);
                let skip = usize::try_from((COMPL_STARTPOS.get().col + COMPL_LENGTH.get()).get())
                    .unwrap_or(0);
                let mut lines = Lines::current();
                let line = lines.line(Win::current().cursor().lnum());
                let from = skip.min(line.len());
                let col = ColNr::try_from(from + skip::white(&line[from..])).unwrap_or(ColNr::ZERO);
                drop(line);
                COMPL_STARTPOS.set(COMPL_STARTPOS.get().with_col(col));
            }
            COMPL_COL.set(COMPL_STARTPOS.get().col);
        }
        COMPL_LENGTH.set(Win::current().cursor().col() - COMPL_COL.get());
        // An `IOSIZE` buffer is used to add a "word from the next
        // line"; would we have enough space?  Just being paranoid.
        if COMPL_LENGTH.get() > IOSIZE - MIN_SPACE {
            COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() & !CONT_SOL);
            COMPL_LENGTH.set(IOSIZE - MIN_SPACE);
            COMPL_COL.set(Win::current().cursor().col() - COMPL_LENGTH.get());
        }
        COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() | CONT_ADDING | CONT_N_ADDS);
        if COMPL_LENGTH.get() < 1 {
            COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() & CONT_LOCAL);
        }
    } else if ctrl_x_mode_line_or_eval() || ctrl_x_mode_register() {
        COMPL_CONT_STATUS.set(CONT_ADDING | CONT_N_ADDS);
    } else {
        COMPL_CONT_STATUS.set(0);
    }
}

/// Start insert-mode completion.
pub(crate) fn ins_compl_start() -> Result<(), Failed> {
    // First time we hit ^N or ^P (in a row, I mean).
    let save_did_ai = DID_AI.get();
    DID_AI.set(false);
    DID_SI.set(false);
    CAN_SI.set(false);
    CAN_SI_BACK.set(false);
    if stop_arrow().is_err() {
        DID_AI.set(save_did_ai);
        return Err(Failed);
    }

    let curs_col = Win::current().cursor().col();
    COMPL_PENDING.set(0);
    COMPL_LNUM.set(Win::current().cursor().lnum());

    if COMPL_CONT_STATUS.get() & CONT_INTRPT == CONT_INTRPT
        && COMPL_CONT_MODE.get() == CTRL_X_MODE.get()
    {
        // This same ctrl-x mode was interrupted previously: continue the
        // completion.
        ins_compl_continue_search();
    } else {
        COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() & CONT_LOCAL);
    }

    let mut startcol = 0; // column where the searched text starts
    if !compl_status_adding() {
        // Normal expansion.
        COMPL_CONT_MODE.set(CTRL_X_MODE.get());
        if ctrl_x_mode_not_default() {
            // Remove LOCAL if ctrl_x_mode != CtrlXMode::Normal.
            COMPL_CONT_STATUS.set(0);
        }
        COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() | CONT_N_ADDS);
        COMPL_STARTPOS.set(Win::current().w_cursor());
        startcol = curs_col.get();
        COMPL_COL.set(ColNr::ZERO);
    }

    // Work out the completion pattern and original text -- webb.
    if compl_get_info(startcol, curs_col).is_err() {
        if ctrl_x_mode_function()
            || ctrl_x_mode_omni()
            || thesaurus_func_complete(CTRL_X_MODE.get())
        {
            // Restore did_ai, so that adding a comment leader works.
            DID_AI.set(save_did_ai);
        }
        return Err(Failed);
    }

    if compl_status_adding() {
        if !shortmess(ShmFlag::COMPLETIONMENU) {
            EDIT_SUBMODE_PRE.set(Some(gettext(c" Adding")));
        }
        if ctrl_x_mode_line_or_eval() {
            // Insert a new line, keep indentation but ignore 'comments'.
            let old = Buf::current().edit().b_p_com.replace(XString::new());
            set_compl_startpos_here(COMPL_COL.get());
            let _ = ins_eol(Key::CAR);
            Buf::current().edit().b_p_com = old;
            COMPL_LENGTH.set(0);
            COMPL_COL.set(Win::current().cursor().col());
            COMPL_LNUM.set(Win::current().cursor().lnum());
        }
    } else {
        EDIT_SUBMODE_PRE.set(None);
        COMPL_STARTPOS.set(COMPL_STARTPOS.get().with_col(COMPL_COL.get()));
    }

    if !shortmess(ShmFlag::COMPLETIONMENU) && !COMPL_AUTOCOMPLETE.get() {
        if COMPL_CONT_STATUS.get() & CONT_LOCAL != 0 {
            EDIT_SUBMODE.set(ctrl_x_local_msg());
        } else {
            EDIT_SUBMODE.set(ctrl_x_msg(CTRL_X_MODE.get()));
        }
    }

    // If any of the original typed text has been changed we need to fix
    // the redo buffer.
    ins_compl_fix_redo_buf_for_leader(None);

    // Always add a completion for the original text.
    compl_orig_text().clear();
    compl_orig_extmarks().clear();
    compl_orig_text().set(compl_text_from_line());
    compl_orig_extmarks().save();
    let mut flags = CP_ORIGINAL_TEXT;
    if p_ic() {
        flags |= CP_ICASE;
    }
    if ins_compl_add_orig_text(flags).is_err() {
        compl_pattern().clear();
        compl_orig_text().clear();
        compl_orig_extmarks().clear();
        DID_AI.set(save_did_ai);
        return Err(Failed);
    }

    // Upstream held the line here and warned that showmode() resets the
    // memline's pointers, so this had to come after the last use of it
    // (-- Acevedo). Nothing holds a line across it now.
    if !shortmess(ShmFlag::COMPLETIONMENU) && !COMPL_AUTOCOMPLETE.get() {
        EDIT_SUBMODE_EXTRA.set(Some(XString::from_cstr(gettext(c"-- Searching..."))));
        EDIT_SUBMODE_HIGHL.set(HLF_COUNT);
        showmode();
        EDIT_SUBMODE_EXTRA.set(None);
        ui_flush();
    }

    DID_AI.set(save_did_ai);
    Ok(())
}

/// Do Insert mode completion, called when the character `c` was typed and it
/// means something for completion; answers `Ok`, or `Err` if something failed.
pub fn ins_complete(c: Key, enable_pum: bool) -> Result<(), Failed> {
    // Milliseconds of `'autocompletelinger'` elapsed since collection began.
    let elapsed_ms = |start: uint64_t| os_hrtime().wrapping_sub(start) / 1_000_000;

    let disable_ac_delay = COMPL_STARTED.get()
        && ctrl_x_mode_normal()
        && (c == Key::CTRL_N || c == Key::CTRL_P || c == Key::CTRL_R || ins_compl_pum_key(c));

    COMPL_DIRECTION.set(ins_compl_key2dir(c));
    let insert_match = ins_compl_use_match(c);

    if !COMPL_STARTED.get() {
        // Only what the automatic trigger armed counts as started by Vim.
        COMPL_AUTOSTARTED.set(COMPL_AUTOSTART_PENDING.get());
        COMPL_AUTOSTART_PENDING.set(false);
        ins_compl_start()?;
    } else if insert_match && stop_arrow().is_err() {
        return Err(Failed);
    }

    // Time when match collection starts.
    let mut compl_start_tv: uint64_t = 0;
    if COMPL_AUTOCOMPLETE.get() && p_acl() > 0 && !disable_ac_delay {
        compl_start_tv = os_hrtime();
    }
    // The identities, taken while both are provably live: the completion
    // below runs user functions and Lua, and only the *identity* survives
    // that (see `COMPL_CURR_WIN`).
    COMPL_CURR_WIN.set(Some(Win::current().id()));
    COMPL_CURR_BUF.set(Win::current().buffer_or_none().map(Buf::id));
    COMPL_SHOWN_MATCH.set(COMPL_CURR_MATCH.get());
    COMPL_SHOWS_DIR.set(COMPL_DIRECTION.get());
    COMPL_NUM_BESTS.set(0);

    // Find the next match (and the following matches).
    let save_w_wrow = Win::current().w_wrow();
    let save_w_leftcol = Win::current().w_leftcol();
    let n = ins_compl_next(true, ins_compl_key2count(c), insert_match);

    // Reset the autocompletion timer expiry flag.
    if COMPL_AUTOCOMPLETE.get() {
        COMPL_TIME_SLICE_EXPIRED.set(false);
    }

    if let Some(n) = n.filter(|&n| n > 1) {
        // All matches have been found.
        COMPL_MATCHES.set(n);
    }
    COMPL_CURR_MATCH.set(COMPL_SHOWN_MATCH.get());
    COMPL_DIRECTION.set(COMPL_SHOWS_DIR.get());

    // An interrupted completion stays in Insert mode.
    if GLOBAL_BUSY.get() == 0 {
        GOT_INT.set(false);
    }

    // We found no match if the list has only the "compl_orig_text" entry.
    // Upstream dereferences `COMPL_FIRST_MATCH` here without checking.
    let head = first_match().expect("a completion has its original text");
    let no_matches_found = is_first_match(head.next());
    if no_matches_found {
        // Remove the N_ADDS flag, so the next ^X<> won't try to go to
        // ADDING mode, because we couldn't expand anything in the first
        // place; but if we used ^P, ^N, ^X^I or ^X^D we might want to
        // add-expand a single-char word (such as M in M'exico) if not
        // tried already. -- Acevedo
        if COMPL_LENGTH.get() > 1
            || compl_status_adding()
            || (ctrl_x_mode_not_default()
                && !ctrl_x_mode_path_patterns()
                && !ctrl_x_mode_path_defines())
        {
            COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() & !CONT_N_ADDS);
        }
    }

    let curr = curr_match().expect("a running completion has a current match");
    if curr.with(|m| m.flags) & CP_CONT_S_IPOS != 0 {
        COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() | CONT_S_IPOS);
    } else {
        COMPL_CONT_STATUS.set(COMPL_CONT_STATUS.get() & !CONT_S_IPOS);
    }

    if !shortmess(ShmFlag::COMPLETIONMENU) && !COMPL_AUTOCOMPLETE.get() {
        ins_compl_show_statusmsg();
    }

    if !shortmess(ShmFlag::COMPLETIONSCAN) && !COMPL_AUTOCOMPLETE.get() {
        // End the "Scanning..." progress message: ins_compl_show_statusmsg()
        // already reported the result.
        let style = IdMsgStyle::default();
        msg_progress(None, c"nvim.completion", c"success", -1, style);
    }

    // Wait for the autocompletion delay to expire.
    if COMPL_AUTOCOMPLETE.get()
        && p_acl() > 0
        && !disable_ac_delay
        && !no_matches_found
        && elapsed_ms(compl_start_tv) < p_acl().cast_unsigned()
    {
        setcursor();
        ui_flush();
        loop {
            if char_avail() {
                if ins_compl_preinsert_effect() && ins_compl_win_active(Win::current()) {
                    ins_compl_delete(false); // Remove pre-inserted text
                    COMPL_INS_END_COL.set(COMPL_COL.get());
                }
                ins_compl_restart();
                COMPL_INTERRUPTED.set(true);
                break;
            }
            os_delay(2, true);
            if elapsed_ms(compl_start_tv) >= p_acl().cast_unsigned() {
                break;
            }
        }
    }

    // Show the popup menu, unless we got interrupted.
    if enable_pum && !COMPL_INTERRUPTED.get() {
        show_pum(save_w_wrow, save_w_leftcol.get());
    }
    COMPL_WAS_INTERRUPTED.set(COMPL_INTERRUPTED.get());
    COMPL_INTERRUPTED.set(false);
    Ok(())
}

/// Move the cursor back to the start of the bad word, recording its length in
/// `SPELL_BAD_LEN`.
pub(crate) fn spell_back_to_badword() {
    let tpos = Win::current().w_cursor();
    let win = Win::current();
    SPELL_BAD_LEN.set(win.spell_move_to(BACKWARD, SMT_ALL, true, None));
    if Win::current().cursor().col() != tpos.col {
        start_arrow(Some(InsertEnd::At(tpos)), true, Key::NUL);
    }
}

/// The `COMPL_LENGTH` bytes of the cursor line at `COMPL_COL`, case-folded
/// when `'ignorecase'` is on: what every caller here wants for
/// `compl_pattern`.
pub(crate) fn compl_pattern_from_line() -> ApiString {
    let mut lines = Lines::current();
    let line = lines.line(Win::current().cursor().lnum());
    let text = compl_range(&line);
    let pattern = if p_ic() {
        ApiString::from_bytes(&foldcase(text, None))
    } else {
        ApiString::from_bytes(text)
    };
    drop(line);
    pattern
}

/// The same bytes, copied verbatim -- what `compl_orig_text` and the
/// command-line pattern want.
pub(crate) fn compl_text_from_line() -> ApiString {
    let mut lines = Lines::current();
    ApiString::from_bytes(compl_range(&lines.line(Win::current().cursor().lnum())))
}

/// `COMPL_COL .. COMPL_COL + COMPL_LENGTH` of `line`, clamped to it.
fn compl_range(line: &[u8]) -> &[u8] {
    let at = usize::try_from(COMPL_COL.get())
        .unwrap_or(0)
        .min(line.len());
    let len = usize::try_from(COMPL_LENGTH.get()).unwrap_or(0);
    &line[at..at.saturating_add(len).min(line.len())]
}
