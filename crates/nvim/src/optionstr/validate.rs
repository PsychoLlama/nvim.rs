//! The validators the option table names for string options: each vets a
//! candidate value before it is stored, reading the frame and nothing
//! else, so it may run for a value that is never set (`dry_run`).
//!
//! What a value means once it is stored — masks, parsed tables, redraws —
//! is the matching `did_set_*` callback's business. Upstream hands what a
//! validator worked out to the callback (`os_prep`); the callbacks here
//! derive it again from the stored value, which a validator has just
//! accepted, so the two cannot disagree.

#![forbid(unsafe_code)]

use core::ffi::CStr;

use crate::api::private::helpers::{TryState, try_enter, try_leave};
use crate::autocmd::check_ei;
use crate::charset::{atoi, check_isopt, ptr2cells_at, transchar_byte};
use crate::cstr;
use crate::ex_eval::state::SUPPRESS_ERRTHROW;
use crate::ex_getln::check_opt_wim;
use crate::indent::tabstop_parse;
use crate::mbyte::{Codepoint, c_cluster_len, canonize};
use crate::message::state::EMSG_SILENT;
use crate::message::{E_INVALID_FORMAT_STRING_SINGLE_PERCENT_S, E_MODIFIABLE, E_UNSUPPORTEDOPTION};
use crate::message_fmt::msg_cstr;
use crate::option::culopt_flags;
use crate::option::defs::{OptError, OptSet, OptionSetFlags};
use crate::option::vars::{p_bex, p_pm};
use crate::option::{
    FILLCHARS, HIGHLIGHT_INIT, LISTCHARS, skip_option_separator, split_option_part,
};
use crate::options::{
    OPT_BACKUPEXT, OPT_BKC_FLAG_AUTO, OPT_BKC_FLAG_NO, OPT_BKC_FLAG_YES, OPT_BKC_VALUES,
    OPT_ENCODING, OPT_EVENTIGNOREWIN, OPT_FILEENCODING, OPT_LISTCHARS, OPT_PATCHMODE,
    OPT_SSOP_FLAG_CURDIR, OPT_SSOP_FLAG_SESDIR, OPT_SSOP_VALUES,
};
use crate::spell::{compile_cap_prog_value, valid_spellfile, valid_spelllang};
use crate::spellfile::spell_check_msm;
use crate::spellsuggest::spell_check_sps;
use crate::tag::LSIZE;
use crate::tr;

use super::frame::{invalid, new_bytes, new_value};
use super::schema::OptKeys;
use super::{
    COCU_ALL, COM_ALL, CPO_VI, E_BACKUPEXT_AND_PATCHMODE_ARE_EQUAL, E_COMMA_REQUIRED,
    E_SHOWBREAK_CONTAINS_UNPRINTABLE_OR_WIDE_CHARACTER, FO_ALL, MOUSE_ALL, SHM_ALL, WW_ALL,
    check_option_listflag, check_signcolumn, check_stl_option, illegal_char,
    illegal_char_after_chr, opt_strings_flags, parse_border_opt, valid_filetype,
    validate_str_generic,
};

/// 'backspace': its words, or the number 2, the legacy spelling of
/// everything but "nostop".
pub fn validate_backspace(args: &OptSet) -> Result<(), OptError> {
    match new_bytes(args).first() {
        Some(b'2') => Ok(()),
        Some(first) if first.is_ascii_digit() => invalid(),
        _ => validate_str_generic(args),
    }
}

/// 'backupcopy' has to name exactly one of "yes", "no" and "auto"; the
/// other words only qualify that choice.
pub fn validate_backupcopy(args: &OptSet) -> Result<(), OptError> {
    let mask = opt_strings_flags(new_bytes(args), &OPT_BKC_VALUES, true)?;
    let named = [OPT_BKC_FLAG_AUTO, OPT_BKC_FLAG_YES, OPT_BKC_FLAG_NO]
        .into_iter()
        .filter(|word| mask & *word as core::ffi::c_uint != 0)
        .count();
    if named == 1 { Ok(()) } else { invalid() }
}

/// 'backupext' and 'patchmode' both rename a file out of the way, so they
/// cannot be the same — a leading dot is not part of the comparison.
pub fn validate_backupext_or_patchmode(args: &OptSet) -> Result<(), OptError> {
    let undotted = |value: &[u8]| value.strip_prefix(b".").unwrap_or(value).to_vec();
    let new = undotted(new_bytes(args));
    let bex = if args.os_idx == OPT_BACKUPEXT {
        new.clone()
    } else {
        p_bex(|v| undotted(v.to_bytes()))
    };
    let pm = if args.os_idx == OPT_PATCHMODE {
        new
    } else {
        p_pm(|v| undotted(v.to_bytes()))
    };
    if bex == pm {
        return Err(E_BACKUPEXT_AND_PATCHMODE_ARE_EQUAL.into());
    }
    Ok(())
}

/// 'winborder' and 'pumborder': a border a floating window would accept.
pub fn validate_border(args: &OptSet) -> Result<(), OptError> {
    if parse_border_opt(new_value(args).as_cstr()) {
        Ok(())
    } else {
        invalid()
    }
}

/// 'buftype': one of its words, and "terminal" exactly when the buffer has
/// a terminal. The global value types no buffer.
pub fn validate_buftype(args: &OptSet) -> Result<(), OptError> {
    validate_str_generic(args)?;
    let terminal = new_bytes(args).first() == Some(&b't');
    if !args.os_flags.has(OptionSetFlags::GLOBAL) && args.os_buf.terminal().is_some() != terminal {
        return invalid();
    }
    Ok(())
}

/// 'listchars' and 'fillchars': the value parses, checked on its own.
pub fn validate_chars_option(args: &OptSet) -> Result<(), OptError> {
    let what = if args.os_idx == OPT_LISTCHARS {
        LISTCHARS
    } else {
        FILLCHARS
    };
    args.os_win
        .set_chars_option(Some(new_bytes(args)), what, false)
}

/// 'colorcolumn': the columns parse.
pub fn validate_colorcolumn(args: &OptSet) -> Result<(), OptError> {
    crate::window::check_colorcolumn(Some(new_value(args).as_cstr()), None)
}

/// 'comments' is a comma-separated list of `{flags}:{leader}` parts.
///
/// The order the two messages come out in is upstream's and is load
/// bearing: an illegal flag letter still falls through to the colon and
/// length checks, so a bad one-letter value is reported as E525 rather than
/// as the illegal character.
pub fn validate_comments(args: &OptSet) -> Result<(), OptError> {
    let value = new_bytes(args);
    // Reading past the end answers the terminator, as walking the C string
    // does.
    let at = |i: usize| value.get(i).copied().unwrap_or(0);
    let mut errmsg: Result<(), OptError> = Ok(());
    let mut s = 0;
    while at(s) != 0 {
        // The flag letters, up to the colon.
        while at(s) != 0 && at(s) != b':' {
            let flag = at(s);
            if !COM_ALL.to_bytes().contains(&flag) && !flag.is_ascii_digit() && flag != b'-' {
                errmsg = Err(illegal_char(Codepoint::from(flag)));
                break;
            }
            s += 1;
        }
        let at_colon = at(s);
        s += 1;
        if at_colon == 0 {
            errmsg = Err((c"E524: Missing colon").into());
        } else if at(s) == b',' || at(s) == 0 {
            errmsg = Err((c"E525: Zero length string").into());
        }
        if errmsg.is_err() {
            break;
        }
        // The leader, in which a backslash escapes the next byte.
        while at(s) != 0 && at(s) != b',' {
            if at(s) == b'\\' && at(s + 1) != 0 {
                s += 1;
            }
            s += 1;
        }
        s = value.len() - skip_option_separator(value.get(s..).unwrap_or_default()).len();
    }
    errmsg
}

/// 'commentstring' is empty or holds the `%s` the comment goes in.
pub fn validate_commentstring(args: &OptSet) -> Result<(), OptError> {
    let value = new_bytes(args);
    if !value.is_empty() && !value.windows(2).any(|w| w == b"%s") {
        return Err((c"E537: 'commentstring' must be empty or contain %s").into());
    }
    Ok(())
}

/// The sources 'complete' accepts, one letter each.
const CPT_SOURCES: &CStr = c".wbuksid]tUfFo";

/// The three sources that take an argument after their letter, so that a
/// second character is part of the value rather than a mistake.
const CPT_WITH_ARGUMENT: &CStr = c"ksF";

/// Check 'complete', a comma-separated list of one-letter sources, some of
/// them followed by an argument and any of them by `^<count>`.
///
/// The parts are copied out one at a time because a comma may be escaped
/// with a backslash — and because a part longer than the scratch buffer is
/// simply cut there and the remainder checked as if it were the next part,
/// which is upstream's behaviour and is preserved.
pub fn validate_complete(args: &OptSet) -> Result<(), OptError> {
    let value = new_bytes(args);
    // Reading past the end answers the terminator, as walking the C string
    // does.
    let at = |i: usize| value.get(i).copied().unwrap_or(0);
    let mut p = 0;
    while at(p) != 0 {
        let mut part = Vec::with_capacity(LSIZE);
        let mut escaped = false;
        while at(p) != 0 && (at(p) != b',' || escaped) && part.len() < LSIZE - 1 {
            if at(p) == b'\\' && at(p + 1) == b',' {
                escaped = true;
                p += 1;
            } else {
                escaped = false;
                part.push(at(p));
            }
            p += 1;
        }

        let source = part.first().copied().unwrap_or(0);
        if source == 0 || !CPT_SOURCES.to_bytes().contains(&source) {
            return Err(illegal_char(Codepoint::from(source)));
        }

        // Anything after the source letter is either that source's
        // argument or a `^<count>`; anything else names a character the
        // source does not take.
        let takes_argument = CPT_WITH_ARGUMENT.to_bytes().contains(&source);
        let char_before = if !takes_argument && part.len() > 1 && part[1] != b'^' {
            Some(source)
        } else {
            match part.iter().position(|&b| b == b'^') {
                // A `^` has to be followed by a count, and by nothing
                // else.
                Some(at) => {
                    let count = &part[at + 1..];
                    (count.is_empty() || !count.iter().all(u8::is_ascii_digit)).then_some(b'^')
                }
                None => None,
            }
        };
        if let Some(char_before) = char_before {
            return Err(illegal_char_after_chr(core::ffi::c_int::from(char_before)));
        }

        while at(p) == b',' || at(p) == b' ' {
            p += 1;
        }
    }
    Ok(())
}

/// The three completion-menu columns, each the digit its position in the
/// order is kept as.
pub(crate) fn completeitemalign_order(value: &[u8]) -> Option<core::ffi::c_uint> {
    use crate::insexpand::{CPT_ABBR, CPT_KIND, CPT_MENU};
    const COLUMNS: [(&CStr, usize); 3] = [
        (c"abbr", CPT_ABBR),
        (c"kind", CPT_KIND),
        (c"menu", CPT_MENU),
    ];
    // Upstream copies each part into a ten-byte buffer, so a longer one is
    // cut to nine bytes before it is compared.
    const PART_ROOM: usize = 10;
    let mut order: core::ffi::c_uint = 0;
    let mut seen = [false; 3];
    let mut count = 0;
    let mut rest = value;
    while !rest.is_empty() {
        let (column, after) = split_option_part(rest, PART_ROOM, b",");
        rest = after;
        let which = COLUMNS
            .iter()
            .position(|(name, _)| name.to_bytes() == column.as_slice())?;
        if seen[which] {
            return None;
        }
        seen[which] = true;
        let digit =
            core::ffi::c_uint::try_from(COLUMNS[which].1).expect("a column index is one digit");
        order = order * 10 + digit;
        count += 1;
    }
    (count == COLUMNS.len()).then_some(order)
}

/// 'completeitemalign' is the three completion-menu columns in the order
/// they are drawn: each exactly once, none of them missing.
pub fn validate_completeitemalign(args: &OptSet) -> Result<(), OptError> {
    match completeitemalign_order(new_bytes(args)) {
        Some(_) => Ok(()),
        None => invalid(),
    }
}

pub fn validate_concealcursor(args: &OptSet) -> Result<(), OptError> {
    check_option_listflag(new_bytes(args), COCU_ALL)
}

pub fn validate_cpoptions(args: &OptSet) -> Result<(), OptError> {
    check_option_listflag(new_bytes(args), CPO_VI)
}

/// 'cursorlineopt': its words, at least one of them.
pub fn validate_cursorlineopt(args: &OptSet) -> Result<(), OptError> {
    let value = new_bytes(args);
    if value.is_empty() || culopt_flags(value).is_err() {
        return invalid();
    }
    Ok(())
}

/// 'encoding', 'fileencoding' and 'makeencoding'. Only UTF-8 is supported
/// for the internal 'encoding' (any alias of it); 'fileencoding' is one
/// encoding, not a list, and changes a buffer's text.
pub fn validate_encoding(args: &OptSet) -> Result<(), OptError> {
    if args.os_idx == OPT_FILEENCODING {
        if args.os_buf.b_p_ma() == 0 && args.os_flags != OptionSetFlags::GLOBAL {
            return Err(E_MODIFIABLE.into());
        }
        // Catches confusing it with 'fileencodings'.
        if new_bytes(args).contains(&b',') {
            return invalid();
        }
    }
    if args.os_idx == OPT_ENCODING && &canonize(new_bytes(args))[..] != b"utf-8" {
        return Err(E_UNSUPPORTEDOPTION.into());
    }
    Ok(())
}

pub fn validate_eventignore(args: &OptSet) -> Result<(), OptError> {
    let window_local = args.os_idx == OPT_EVENTIGNOREWIN;
    if check_ei(new_value(args).as_cstr(), window_local).is_err() {
        return invalid();
    }
    Ok(())
}

/// 'fileformat': one of its words, and changing a buffer's line endings
/// changes its text.
pub fn validate_fileformat(args: &OptSet) -> Result<(), OptError> {
    if !args.os_flags.has(OptionSetFlags::GLOBAL) && args.os_buf.b_p_ma() == 0 {
        return Err(E_MODIFIABLE.into());
    }
    validate_str_generic(args)
}

/// 'filetype', 'syntax' and 'keymap' name files: no path separators or
/// other characters a file name may not hold.
pub fn validate_filetype(args: &OptSet) -> Result<(), OptError> {
    if valid_filetype(new_value(args).as_cstr()) {
        Ok(())
    } else {
        invalid()
    }
}

/// 'foldmarker': two markers separated by a comma, neither of them empty.
pub fn validate_foldmarker(args: &OptSet) -> Result<(), OptError> {
    let value = new_bytes(args);
    let Some(comma) = value.iter().position(|&b| b == b',') else {
        return Err((E_COMMA_REQUIRED).into());
    };
    if comma == 0 || comma + 1 == value.len() {
        return invalid();
    }
    Ok(())
}

pub fn validate_formatoptions(args: &OptSet) -> Result<(), OptError> {
    check_option_listflag(new_bytes(args), FO_ALL)
}

/// 'helplang' is a comma-separated list of two-letter language codes, which
/// is checked by position rather than by parsing.
pub fn validate_helplang(args: &OptSet) -> Result<(), OptError> {
    let hlg = new_bytes(args);
    // Reading past the end answers the terminator; each test below is
    // reached only once the byte before it is known not to be it, as
    // walking the C string does.
    let at = |i: usize| hlg.get(i).copied().unwrap_or(0);
    let mut s = 0;
    while at(s) != 0 {
        if at(s + 1) == 0 || ((at(s + 2) != b',' || at(s + 3) == 0) && at(s + 2) != 0) {
            return invalid();
        }
        if at(s + 2) == 0 {
            break;
        }
        s += 3;
    }
    Ok(())
}

/// 'highlight' is Vim's highlight-group mapping, which nvim does not
/// implement: only its default value is accepted.
pub fn validate_highlight(args: &OptSet) -> Result<(), OptError> {
    if new_bytes(args) != HIGHLIGHT_INIT.to_bytes() {
        return Err((E_UNSUPPORTEDOPTION).into());
    }
    Ok(())
}

/// 'iskeyword', 'isfname' and 'isident': the ranges parse.
pub fn validate_isopt(args: &OptSet) -> Result<(), OptError> {
    if check_isopt(new_bytes(args)).is_err() {
        return invalid();
    }
    Ok(())
}

pub fn validate_lispoptions(args: &OptSet) -> Result<(), OptError> {
    let value = new_bytes(args);
    if !value.is_empty() && value != b"expr:0" && value != b"expr:1" {
        return invalid();
    }
    Ok(())
}

/// 'matchpairs' is a comma-separated list of `{open}:{close}` pairs. The
/// separator has to be a single-byte colon, but either character of a pair
/// may be multibyte.
pub fn validate_matchpairs(args: &OptSet) -> Result<(), OptError> {
    let value = new_bytes(args);
    // Reading past the end answers the terminator, as walking the C string
    // does; every slice below starts before it.
    let at = |i: usize| value.get(i).copied().unwrap_or(0);
    let mut p = 0;
    while at(p) != 0 {
        let mut separator = None;
        let mut has_close = false;
        p += c_cluster_len(&value[p..]);
        if at(p) != 0 {
            separator = Some(at(p));
            p += 1;
        }
        if at(p) != 0 {
            has_close = true;
            p += c_cluster_len(&value[p..]);
        }
        if separator != Some(b':') || !has_close || (at(p) != 0 && at(p) != b',') {
            return invalid();
        }
        if at(p) == 0 {
            break;
        }
        p += 1;
    }
    Ok(())
}

/// 'messagesopt': "hit-enter" or "wait", and "history", always; the counts
/// at most 10000 and "maxheight" a percentage. The grammar itself was
/// checked against the option's schema already.
pub fn validate_messagesopt(args: &OptSet) -> Result<(), OptError> {
    let keys = OptKeys::parse(new_bytes(args));
    if (!keys.has(b"hit-enter") && !keys.has(b"wait")) || !keys.has(b"history") {
        return invalid();
    }
    let over = |key: &[u8], limit| keys.int(key).unwrap_or(0) > limit;
    if over(b"history", 10000) || over(b"wait", 10000) || over(b"maxheight", 100) {
        return invalid();
    }
    Ok(())
}

pub fn validate_mkspellmem(args: &OptSet) -> Result<(), OptError> {
    if spell_check_msm(new_bytes(args), false).is_err() {
        return invalid();
    }
    Ok(())
}

pub fn validate_mouse(args: &OptSet) -> Result<(), OptError> {
    check_option_listflag(new_bytes(args), MOUSE_ALL)
}

/// 'mousescroll': at least one direction, even if its count is zero.
pub fn validate_mousescroll(args: &OptSet) -> Result<(), OptError> {
    let keys = OptKeys::parse(new_bytes(args));
    if keys.has(b"hor") || keys.has(b"ver") {
        Ok(())
    } else {
        invalid()
    }
}

/// 'previewpopup': a size of at least one cell where one is given, and a
/// border a floating window would accept ('winborder' standing in when the
/// value names none).
pub fn validate_previewpopup(args: &OptSet) -> Result<(), OptError> {
    if previewpopup_config_ok(new_bytes(args)) {
        Ok(())
    } else {
        invalid()
    }
}

/// What `win_previewpopup_config` answers for `value`: whether it gives a
/// usable popup configuration.
pub(crate) fn previewpopup_config_ok(value: &[u8]) -> bool {
    let keys = OptKeys::parse(value);
    let too_small = |key: &[u8]| keys.int(key).is_some_and(|n| n < 1);
    if too_small(b"height") || too_small(b"width") {
        return false;
    }
    let border = match keys.str(b"border") {
        Some(border) => Some(border.to_vec()),
        None => {
            crate::option::vars::p_winborder(|v| (!v.is_empty()).then(|| v.to_bytes().to_vec()))
        }
    };
    border.is_none_or(|border| parse_border_opt(cstr::owned(&border).as_c_str()))
}

/// 'sessionoptions' and 'viewoptions': their words, and not both "curdir"
/// and "sesdir".
pub fn validate_sessionoptions(args: &OptSet) -> Result<(), OptError> {
    let mask = opt_strings_flags(new_bytes(args), &OPT_SSOP_VALUES, true)?;
    if mask & OPT_SSOP_FLAG_CURDIR != 0 && mask & OPT_SSOP_FLAG_SESDIR != 0 {
        return invalid();
    }
    Ok(())
}

/// The items 'shada' accepts, one letter each.
const SHADA_ITEMS: &[u8] = b"!\"%'/:<@cfhnrs";

/// 'shada': a comma-separated list of one-letter items, most of them taking
/// a number, with the `'` one required.
pub fn validate_shada(args: &OptSet) -> Result<(), OptError> {
    let value = new_bytes(args);
    // Reading past the end answers the terminator, as walking the C string
    // does.
    let at = |i: usize| value.get(i).copied().unwrap_or(0);
    let mut marks: Option<usize> = None;
    let mut i = 0;
    while at(i) != 0 {
        let item = at(i);
        // The first ' item counts, as `get_shada_parameter` reads it.
        if item == b'\'' && marks.is_none() {
            marks = Some(i + 1);
        }
        if !SHADA_ITEMS.contains(&item) {
            return Err(illegal_char(Codepoint::from(item)));
        }
        if item == b'n' {
            break; // The file name is always last, and takes the rest.
        } else if item == b'r' {
            // A removable-media path runs to the next comma.
            i += 1;
            while at(i) != 0 && at(i) != b',' {
                i += 1;
            }
        } else if item == b'%' {
            // The buffer-list count is optional.
            i += 1;
            while at(i).is_ascii_digit() {
                i += 1;
            }
        } else if matches!(item, b'!' | b'h' | b'c') {
            i += 1; // Takes nothing.
        } else {
            // Everything else must have a number.
            i += 1;
            while at(i).is_ascii_digit() {
                i += 1;
            }
            if !at(i - 1).is_ascii_digit() {
                let shown = transchar_byte(at(i - 1));
                let shown = msg_cstr(cstr::in_bytes(&shown));
                return Err(OptError::formatted(tr!(
                    "E526: Missing number after <{shown}>"
                )));
            }
        }
        if at(i) == b',' {
            i += 1;
        } else if at(i) != 0 {
            return Err(c"E527: Missing comma".into());
        }
    }
    if !value.is_empty() && marks.is_none_or(|m| atoi(&value[m..]) < 0) {
        return Err((c"E528: Must specify a ' value").into());
    }
    Ok(())
}

/// 'shellpipe' and 'shellredir' are printf-style: at most one `%s`, and a
/// `%` has to be followed by something.
pub fn validate_shellpipe_redir(args: &OptSet) -> Result<(), OptError> {
    let value = new_bytes(args);
    let bad = || Err(E_INVALID_FORMAT_STRING_SINGLE_PERCENT_S.into());
    let mut seen = false;
    let mut at = 0;
    while at < value.len() {
        if value[at] == b'%' {
            match value.get(at + 1) {
                None => return bad(),
                Some(&b'%') => at += 1,
                Some(&b's') if !seen => {
                    seen = true;
                    at += 1;
                }
                _ => return bad(),
            }
        }
        at += 1;
    }
    Ok(())
}

pub fn validate_shortmess(args: &OptSet) -> Result<(), OptError> {
    check_option_listflag(new_bytes(args), SHM_ALL)
}

/// Every character of 'showbreak' has to fit in one cell, because the
/// leader is drawn in a fixed-width margin.
pub fn validate_showbreak(args: &OptSet) -> Result<(), OptError> {
    // The walk steps by the length of the character it just measured.
    let mut rest = new_bytes(args);
    while !rest.is_empty() {
        if ptr2cells_at(rest) != 1 {
            return Err((E_SHOWBREAK_CONTAINS_UNPRINTABLE_OR_WIDE_CHARACTER).into());
        }
        rest = &rest[c_cluster_len(rest)..];
    }
    Ok(())
}

pub fn validate_signcolumn(args: &OptSet) -> Result<(), OptError> {
    if check_signcolumn(Some(new_bytes(args)), None).is_err() {
        return invalid();
    }
    Ok(())
}

/// 'spellcapcheck': the pattern compiles. What the regexp engine says about
/// one that does not is the answer, rather than a bare E474 — caught even
/// under `:silent!`, and without an exception's "Vim:" prefix, since the
/// setter adds its own context.
pub fn validate_spellcapcheck(args: &OptSet) -> Result<(), OptError> {
    let save_emsg_silent = EMSG_SILENT.get();
    let save_suppress_errthrow = SUPPRESS_ERRTHROW.get();
    EMSG_SILENT.set(0);
    SUPPRESS_ERRTHROW.set(false);
    let mut tstate = TryState::INIT;
    try_enter(&mut tstate);
    let compiled = compile_cap_prog_value(new_bytes(args));
    let caught = try_leave(&tstate);
    EMSG_SILENT.set(save_emsg_silent);
    SUPPRESS_ERRTHROW.set(save_suppress_errthrow);
    if let Err(err) = caught {
        let msg = err.message_or_empty().to_bytes();
        let msg = msg.strip_prefix(b"Vim:").unwrap_or(msg);
        let msg = crate::message_fmt::msg_bytes(msg);
        return Err(OptError::formatted(tr!("{msg}")));
    }
    compiled.map(drop)
}

pub fn validate_spellfile(args: &OptSet) -> Result<(), OptError> {
    if valid_spellfile(new_bytes(args)) {
        Ok(())
    } else {
        invalid()
    }
}

pub fn validate_spelllang(args: &OptSet) -> Result<(), OptError> {
    if valid_spelllang(new_value(args).as_cstr()) {
        Ok(())
    } else {
        invalid()
    }
}

pub fn validate_spellsuggest(args: &OptSet) -> Result<(), OptError> {
    if spell_check_sps(new_bytes(args)).is_err() {
        return invalid();
    }
    Ok(())
}

/// The options holding a 'statusline' format: checked unless the format is
/// a `%!` expression, which is evaluated only when it is drawn.
pub fn validate_statustabline_rulerformat(args: &OptSet) -> Result<(), OptError> {
    let value = new_bytes(args);
    if value.starts_with(b"%!") {
        return Ok(());
    }
    check_stl_option(value)
}

/// 'vartabstop' and 'varsofttabstop': digits and separating commas, which
/// parse to stops.
pub fn validate_vartabstop(args: &OptSet) -> Result<(), OptError> {
    let value = new_bytes(args);
    let mut previous = b',';
    for (i, &byte) in value.iter().enumerate() {
        if !byte.is_ascii_digit() && !(byte == b',' && i > 0 && previous != b',') {
            return invalid();
        }
        previous = byte;
    }
    tabstop_parse(value).map(drop)
}

/// 'whichwrap' is spelled as a comma-separated list but checked as a set
/// of letters, so the comma is one of the accepted letters.
pub fn validate_whichwrap(args: &OptSet) -> Result<(), OptError> {
    const WW_AND_COMMA: &CStr = c"bshl<>[]~,";
    debug_assert!(WW_AND_COMMA.to_bytes().starts_with(WW_ALL.to_bytes()));
    check_option_listflag(new_bytes(args), WW_AND_COMMA)
}

pub fn validate_wildmode(args: &OptSet) -> Result<(), OptError> {
    if check_opt_wim(new_bytes(args)).is_err() {
        return invalid();
    }
    Ok(())
}
