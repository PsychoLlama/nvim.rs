//! The help system: `:help`, the help window, and `:helptags`.
//!
//! Three things live here.
//!
//! - **Looking a subject up.** [`find_help_tags`] hands the subject to
//!   `vim._core.help.escape_subject()`, which turns what the user typed into
//!   a tag search pattern, then runs it through the ordinary tag machinery
//!   with `TagFlags::HELP`. `find_tags` appends a [`help_heuristic`] score after
//!   each match's NUL, which is what [`help_compare`] sorts on, so the first
//!   match is the best one.
//! - **The help window.** [`ex_help`] re-uses an existing one, or splits a
//!   new one and `do_ecmd`s into it; [`prepare_help_buffer`] then forces the
//!   options a help buffer needs, because an autocommand may have changed
//!   them.
//! - **Generating tags files**: [`ex_helptags`] hands the directory to
//!   `vim._core.help.gen_tags()`, which scans the help files (LPeg) and
//!   writes the tags file a lookup then searches.
//!
//! A subject, its matches and the tag jumped to are owned values: the
//! search pattern is built by Lua, cut to upstream's `IObuff` room, and
//! handed to `find_tags`, whose matches come back as `(tag, score)` pairs.
//!
//! Original: `src/nvim/help.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::lua::executor::nlua_call_typval;
use crate::tag::TagFlags;
use crate::tag::state::TagTarget;
use crate::types::{BoolVarValue, SPECIAL_VAR_NULL, TypVal};
use crate::window::SplitFlags;
// The constants here keep upstream's spelling.

use crate::api_error;
use crate::ascii::{ascii_isalpha, ascii_iswhite};
use crate::buffer::{buf_is_help, find_buf, set_buflisted, wipe_buffer};
use crate::charset::buf_init_isk_chartab;
use crate::ex_cmds::{EcmdFlags, do_ecmd, newlnum};
use crate::ex_docmd::state::CMDMOD;
use crate::ex_docmd::{cmdmod_has, do_cmdline_cmd};
use crate::highlight_group::HLF_E;
use crate::input::state::KEY_TYPED;
use crate::lua::executor::{LuaRetMode, nlua_exec_cstr};
use crate::memory::XString;
use crate::message::{E_NOIDENT, IOSIZE};
use crate::message::{emsg, emsg_multiline};
use crate::message_fmt::{msg_bytes, msg_cstr};
use crate::narrow::{len_as_int, number_as_int};
use crate::option::defs::{OptVal, OptionSetFlags};
use crate::option::set_option_direct;
use crate::option::vars::{p_hf, p_hh, p_hlg, p_sb};
use crate::options::{OPT_BUFTYPE, OPT_FOLDMETHOD, OPT_ISKEYWORD};
use crate::optionstr::{OptStringRef, check_buf_options};
use crate::semsg;
use crate::smsg;
use crate::state::mode::RESTART_EDIT;
use crate::tag::{HelpTagMatch, TagCmd, do_tag, find_help_tag_matches};
use crate::types::{ApiString, ERROR_TYPE_EXCEPTION, Handle, Key};
use crate::types::{Array, ArrayBuf, CmdModFlags, ExArg, Failed, Object, OptInt};
use crate::ui::state::COLUMNS;
use crate::window::{win_close, win_enter, win_setheight, win_split};
use crate::winlayer::{Buf, Win, windows};
use core::cmp::Ordering;
use core::ffi::{CStr, c_int};
use i18n::gettext;
use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;

/// Constants the transpiler copied in from the headers this module includes.
use crate::tag::TAG_MANY;

/// Whether the `:keepalt` modifier is off, so that the alternate file may
/// be changed.
fn keepalt_is_off() -> bool {
    !cmdmod_has(CmdModFlags::KEEPALT)
}

// -- `:help` ---------------------------------------------------------------

/// `:help`, and `:help!` — which resolves the best tag under the cursor
/// instead of taking a subject.
///
pub(crate) fn ex_help(excmd: &mut ExArg) {
    open_help(Some(excmd));
}

/// `:help` with the subject the command gave, or `F1`'s "no subject at all".
///
/// The command's `arg` is truncated at the first `\n`, `\r`, or `|` that
/// starts a following command.
pub(crate) fn open_help(excmd: Option<&mut ExArg>) {
    let old_key_typed = KEY_TYPED.get();

    let forceit = excmd.as_deref().is_some_and(|command| command.forceit);
    // The subject, owned: a `@xx` is split off it below.
    let mut subject = match excmd {
        None => Vec::new(),
        Some(command) => {
            split_off_next_cmd(command);
            if command.skip {
                return;
            }
            trimmed_subject(command.line.arg())
        }
    };
    let lang = split_help_lang(&mut subject);

    let helpbang = forceit && subject.is_empty();
    if subject.is_empty() && !helpbang {
        subject = b"help.txt".to_vec();
    }

    // `:help!` asks Lua for the best tag at the cursor.
    if helpbang {
        let Some(tag) = resolve_tag_at_cursor() else {
            emsg(gettext(E_NOIDENT));
            return;
        };
        subject = tag;
    }

    let found = find_help_tags(&subject, forceit);
    // The first match in the requested language is the best match.
    let best = found.as_ref().and_then(|matches| match lang {
        None => matches.first(),
        Some(lang) => matches.iter().find(|tag| {
            let len = tag.len();
            len > 3 && tag[len - 3] == b'@' && tag[len - 2..].eq_ignore_ascii_case(&lang)
        }),
    });
    let Some(tag) = best.map(|tag| XString::from_bytes(tag)) else {
        let arg = msg_bytes(&subject);
        match lang {
            None => semsg!("E149: No help for {arg}"),
            Some(lang) => {
                let lang = msg_bytes(&lang);
                semsg!("E661: No '{lang}' help for {arg}")
            }
        };
        return;
    };
    drop(found);

    // CTRL-W ] in a help window asks for one of its own.
    let target = TagTarget::requested();
    if let Ok(opened) = enter_help_window() {
        RESTART_EDIT.set(Key::NUL);
        // Restore KeyTyped: setting 'filetype=help' may have reset it,
        // and `do_tag` needs it to open folds under the cursor.
        KEY_TYPED.set(old_key_typed);

        do_tag(None, tag.as_cstr(), TagCmd::Help, 1, 0, true, target);

        // Delete the empty buffer if we are not using it. Careful:
        // autocommands may have jumped to another window, so check that
        // the buffer is not in one.
        if opened.empty_fnum.is_some()
            && Some(Buf::current().handle()) != opened.empty_fnum
            && let Some(buf) = find_buf(opened.empty_fnum).filter(|b| b.b_nwindows() == 0)
        {
            wipe_buffer(buf, true);
        }
        // Keep the previous alternate file.
        if opened.alt_fnum.is_some()
            && Win::current().w_alt_fnum() == opened.empty_fnum
            && keepalt_is_off()
        {
            Win::current().set_w_alt_fnum(opened.alt_fnum);
        }
    }
}

/// A `:help` command ends at the first LF, or at a `|` followed by some
/// text. Terminate the argument there and point `nextcmd` at the rest.
fn split_off_next_cmd(excmd: &mut ExArg) {
    let mut at = excmd.line.arg;
    while excmd.line.byte_at(at) != 0 {
        let (c, next) = (excmd.line.byte_at(at), excmd.line.byte_at(at + 1));
        if c == b'\n' || c == b'\r' || (c == b'|' && next != 0 && next != b'|') {
            excmd.line.terminate_at(at);
            excmd.line.next = Some(at + 1);
            return;
        }
        at += 1;
    }
}

/// `arg` without its trailing whitespace, except where a backslash escapes
/// it.
fn trimmed_subject(arg: &[u8]) -> Vec<u8> {
    let mut end = arg.len();
    // The first byte is never dropped, as upstream's walk stops at it.
    while end > 1 && ascii_iswhite(c_int::from(arg[end - 1])) && arg[end - 2] != b'\\' {
        end -= 1;
    }
    arg[..end].to_vec()
}

/// The tag `vim._core.help.resolve_tag()` picks for the cursor position, as
/// owned bytes, or `None` when it declines to pick one.
fn resolve_tag_at_cursor() -> Option<Vec<u8>> {
    let chunk = c"return require'vim._core.help'.resolve_tag()";
    let res = nlua_exec_cstr(chunk, Array::new(), LuaRetMode::Object).ok()?;
    let tag = res.as_string().filter(|tag| !tag.is_empty())?;
    // Upstream copied the answer as a C string: up to a NUL.
    Some(
        tag.as_bytes()
            .split(|&b| b == 0)
            .next()
            .unwrap_or_default()
            .to_vec(),
    )
}

/// The buffer numbers [`ex_help`] must undo if the jump lands elsewhere.
#[derive(Debug)]
struct HelpWindow {
    /// The empty buffer a freshly split help window holds, to be wiped if
    /// the tag jump does not land in it.
    empty_fnum: Option<Handle>,
    /// The buffer that was current before the split, to be kept as the
    /// alternate file.
    alt_fnum: Option<Handle>,
}

/// Make a help window current, splitting one off if there is none. `Err`
/// means the split failed or the 'helpfile' could not be opened, in which
/// case a message has already been shown.
fn enter_help_window() -> Result<HelpWindow, Failed> {
    let mut opened = HelpWindow {
        empty_fnum: None,
        alt_fnum: None,
    };
    // Re-use an existing help window; always open a new one for
    // `:tab help`.
    let same_tab = CMDMOD.with(|m| m.cmod_tab) == 0;
    if buf_is_help(Win::current().buffer_or_none()) && same_tab {
        return Ok(opened);
    }
    let existing = same_tab
        .then(|| {
            windows().find(|wp| {
                buf_is_help(wp.buffer_or_none())
                    && !wp.config_hide()
                    && wp.read().w_config.focusable
            })
        })
        .flatten();
    if let Some(wp) = existing.filter(|wp| wp.buffer().b_nwindows() > 0) {
        win_enter(wp, true);
        return Ok(opened);
    }

    // No help window yet: check that 'helpfile' can be read at all.
    let readable = p_hf(|value| File::open(OsStr::from_bytes(value.to_bytes())).is_ok());
    if !readable {
        let helpfile = p_hf(CStr::to_owned);
        let arg0 = msg_cstr(&helpfile);
        smsg!(0, "Help file \"{arg0}\" not found");
        return Err(Failed);
    }

    // Split off a help window; put it at the far top when no position
    // was given and the current window is vertically split and narrow.
    let mut split = SplitFlags::HELP;
    if CMDMOD.with(|m| m.cmod_split).is_empty()
        && Win::current().w_width() != COLUMNS.get()
        && Win::current().w_width() < 80
    {
        split |= if p_sb() {
            SplitFlags::BOT
        } else {
            SplitFlags::TOP
        };
    }
    win_split(0, split)?;
    if OptInt::from(Win::current().w_height()) < p_hh() {
        win_setheight(number_as_int(p_hh()));
    }

    // Open the help file. `do_ecmd` sets `b_help` and `readfile` sets
    // 'readonly'. The buffer is still open, so don't store info.
    opened.alt_fnum = Some(Buf::current().handle());
    let (lnum, flags) = (newlnum::LASTL, EcmdFlags::HIDE | EcmdFlags::SET_HELP);
    let _ = do_ecmd(None, None, None, None, lnum, flags, None);
    if keepalt_is_off() {
        Win::current().set_w_alt_fnum(opened.alt_fnum);
    }
    opened.empty_fnum = Some(Buf::current().handle());
    Ok(opened)
}

/// `:helpclose`: close the first help window in the current tab page.
pub(crate) fn ex_helpclose(excmd: &mut ExArg) {
    let Some(win) = windows().find(|wp| buf_is_help(wp.buffer_or_none())) else {
        return;
    };
    let _ = win_close(win, false, excmd.forceit);
}

/// `:exusage`.
pub(crate) fn ex_exusage(_excmd: &mut ExArg) {
    let _ = do_cmdline_cmd(c"help ex-cmd-index");
}

/// `:viusage`.
pub(crate) fn ex_viusage(_excmd: &mut ExArg) {
    let _ = do_cmdline_cmd(c"help normal-index");
}

/// `:helptags [++t] {dir}`, or `:helptags ALL` for every `doc` directory in
/// 'runtimepath'. The work is `vim._core.help.gen_tags()`'s; `++t` adds the
/// `help-tags` entry.
pub(crate) fn ex_helptags(excmd: &mut ExArg) {
    let mut add_help_tags = false;
    if excmd.line.arg().starts_with(b"++t")
        && ascii_iswhite(c_int::from(excmd.line.byte_at(excmd.line.arg + 3)))
    {
        add_help_tags = true;
        excmd.line.arg = excmd.line.skip_white(excmd.line.arg + 3);
    }

    let dir = if excmd.line.arg() == b"ALL" {
        TypVal::Special(SPECIAL_VAR_NULL)
    } else {
        TypVal::string_from(excmd.line.arg())
    };
    let args = [dir, TypVal::Bool(BoolVarValue::from(add_help_tags))];
    nlua_call_typval("vim._core.help", "gen_tags", &args, None);
}

// -- Finding a subject -----------------------------------------------------

/// Look for a `@xx` language specifier at the end of `subject`. When there
/// is one, cut it off and answer the two language letters.
fn split_help_lang(subject: &mut Vec<u8>) -> Option<[u8; 2]> {
    let len = subject.len();
    if len >= 3
        && subject[len - 3] == b'@'
        && ascii_isalpha(c_int::from(subject[len - 2]))
        && ascii_isalpha(c_int::from(subject[len - 1]))
    {
        let lang = [subject[len - 2], subject[len - 1]];
        subject.truncate(len - 3);
        return Some(lang);
    }
    None
}

/// How well `tag` matches, smaller being better. In order of priority:
/// fewer alphanumeric characters, then fewer characters overall, then a
/// match nearer the start; a match starting with `+` is worse, since that is
/// a feature name rather than a command.
///
/// The tag is assumed to already match the requested subject, at `offset`.
pub(crate) fn help_heuristic(tag: &[u8], offset: c_int, wrong_case: bool) -> c_int {
    let num_letters = len_as_int(tag.iter().filter(|c| c.is_ascii_alphanumeric()).count());

    // Weight the letter count far above the character count. A match
    // starting in the middle of a word goes in the last half; a match more
    // than two characters in goes after the ones at the start.
    let at = |i: c_int| {
        usize::try_from(i)
            .ok()
            .and_then(|i| tag.get(i))
            .is_some_and(u8::is_ascii_alphanumeric)
    };
    let mut offset = if offset > 0 && at(offset) && at(offset - 1) {
        offset + 10000
    } else if offset > 2 {
        offset * 200
    } else {
        offset
    };
    if wrong_case {
        offset += 5000;
    }
    // "+" alone is not a feature.
    if tag.len() > 1 && tag[0] == b'+' {
        offset += 100;
    }
    100 * num_letters + len_as_int(tag.len()) + offset
}

/// The order of the match list: by the heuristic score `find_tags` stored
/// with each tag, then by the tag itself so that equal scores order the same
/// way every run.
fn help_compare(a: &HelpTagMatch, b: &HelpTagMatch) -> Ordering {
    a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0))
}

/// Every help tag matching `subject`, best match first, at most
/// `TAG_MANY` of them. With `keep_lang` set, prefer the language of the
/// current buffer.
///
/// `None`, no list, when the subject could not be escaped (the Lua error
/// said) or the search could not run (silent: see [`find_tags`]).
fn find_help_tags(subject: &[u8], keep_lang: bool) -> Option<Vec<Vec<u8>>> {
    let mut args = ArrayBuf::<1>::new();
    args.push(Object::string(ApiString::from_bytes(subject)));
    let chunk = c"return require'vim._core.help'.escape_subject(...)";
    // The module is a user's to replace, so its answer is checked rather
    // than trusted: anything but a string is refused like a Lua error.
    let res = nlua_exec_cstr(chunk, args.array(), LuaRetMode::Object).and_then(|value| {
        value.into_string().ok_or_else(|| {
            api_error!(
                ERROR_TYPE_EXCEPTION,
                "vim._core.help.escape_subject() must return a string"
            )
        })
    });
    let escaped = match res {
        Ok(value) => value,
        Err(mut err) => {
            emsg_multiline(err.message_or_empty(), Some(c"lua_error"), HLF_E, true);
            err.clear();
            return None;
        }
    };
    // The search pattern, cut to the size upstream's copy in the shared
    // `IObuff` had, and read as the C string it was there.
    let bytes = escaped.as_bytes();
    let bytes = &bytes[..bytes.len().min(IOSIZE as usize - 1)];
    let pattern = XString::from_bytes(bytes.split(|&b| b == 0).next().unwrap_or_default());
    drop(escaped);

    let mut flags = TagFlags::HELP
        | TagFlags::REGEXP
        | TagFlags::NAMES
        | TagFlags::VERBOSE
        | TagFlags::NO_TAGFUNC;
    if keep_lang {
        flags |= TagFlags::KEEP_LANG;
    }
    let mut matches = find_help_tag_matches(pattern.as_cstr(), flags, c_int::MAX)?;
    // Sort on the heuristic number `find_tags` put after the tag.
    matches.sort_unstable_by(help_compare);
    // Drop everything past TAG_MANY to keep the listing short.
    matches.truncate(TAG_MANY as usize);
    Some(matches.into_iter().map(|(tag, _)| tag).collect())
}

/// Tidy the match list for display: strip `@ab` where `ab` is the head of
/// 'helplang', and strip `@en` from any tag that exists in English only.
fn cleanup_help_tags(tags: &mut [Vec<u8>]) {
    // The preferred language as a `@ab` suffix, or none for English.
    let suffix = p_hlg(|hlg| {
        let hlg = hlg.to_bytes();
        // A non-empty 'helplang' is a comma-separated list of two-letter
        // codes, so it always has two bytes.
        (!hlg.is_empty() && hlg[..2.min(hlg.len())] != *b"en")
            .then(|| [b'@', hlg[0], hlg.get(1).copied().unwrap_or(0)])
    });

    for i in 0..tags.len() {
        let Some(len) = tags[i].len().checked_sub(3).filter(|&len| len > 0) else {
            continue;
        };
        if tags[i][len..] != *b"@en" {
            continue;
        }
        // Sorting on priority means the same item in another language
        // may be anywhere; search all of them for a match up to the
        // "@en".
        let tag = &tags[i];
        let elsewhere = tags
            .iter()
            .enumerate()
            .any(|(j, other)| j != i && other.len() == len + 3 && other[..=len] == tag[..=len]);
        if !elsewhere {
            // The item exists only with "@en": drop the suffix.
            tags[i].truncate(len);
        }
    }

    if let Some(suffix) = suffix {
        for tag in tags.iter_mut() {
            if tag.len() > 3 && tag.ends_with(&suffix) {
                tag.truncate(tag.len() - 3);
            }
        }
    }
}

/// The help tags `arg` matches, cleaned up the way the command line offers
/// them -- [`find_help_tags`] then [`cleanup_help_tags`], owned. `Err` is
/// the completion's "no list", which skips E480.
pub(crate) fn help_tag_matches(arg: &CStr) -> Option<Vec<XString>> {
    let mut tags = find_help_tags(arg.to_bytes(), false)?;
    cleanup_help_tags(&mut tags);
    Some(tags.into_iter().map(XString::from_vec).collect())
}

// -- The help buffer -------------------------------------------------------

/// Force the options a help buffer needs. Called whenever one starts being
/// edited, because a user autocommand may have changed them since the last
/// time.
pub(crate) fn prepare_help_buffer() {
    Buf::current().set_b_help(true);
    set_option_direct(
        OPT_BUFTYPE,
        OptVal::static_string(c"help"),
        OptionSetFlags::LOCAL,
        0,
    );

    // Accept every ASCII character as a keyword character except ' ',
    // '*', '"' and '|', plus the latin1 word characters translated help
    // files use. Only set it when needed: `buf_init_isk_chartab` is work.
    let isk = c"!-~,^*,^|,^\",192-255";
    if Buf::current().read().b_p_isk.bytes() != isk.to_bytes() {
        set_option_direct(
            OPT_ISKEYWORD,
            OptVal::static_string(isk),
            OptionSetFlags::LOCAL,
            0,
        );
        check_buf_options(Buf::current());
        let _ = buf_init_isk_chartab(Buf::current());
    }

    // Don't use the global foldmethod.
    set_option_direct(
        OPT_FOLDMETHOD,
        OptVal::static_string(c"manual"),
        OptionSetFlags::LOCAL,
        0,
    );

    Buf::current().set_b_p_ts(8);
    Buf::current().edit().b_p_ma = false; // not modifiable
    Buf::current().edit().b_p_bin = false; // reset 'bin' before reading the file
    let win = Win::current();
    let mut edit = win.edit();
    let wo = &mut edit.w_onebuf_opt;
    wo.wo_list = false;
    wo.wo_nu = false;
    wo.wo_rnu = false;
    wo.wo_scb = false; // no scroll binding
    wo.wo_crb = false; // no cursor binding
    wo.wo_arab = false;
    wo.wo_rl = false; // help windows are left-to-right
    wo.wo_fen = false; // no folding
    wo.wo_diff = false;
    wo.wo_spell = false;

    drop(edit);
    set_buflisted(false);
}

/// Populate `*local-additions*` in `help.txt`.
pub(crate) fn get_local_additions() {
    let chunk = c"return require'vim._core.help'.local_additions()";
    if let Err(mut err) = nlua_exec_cstr(chunk, Array::new(), LuaRetMode::NilBool) {
        emsg_multiline(err.message_or_empty(), Some(c"lua_error"), HLF_E, true);
        err.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tag names chosen for every scoring rule: alphanumerics against
    /// punctuation, `+feature` and a bare `+`, a match mid-word, multibyte
    /// letters (not alphanumeric to the ASCII test), and the empty name.
    const NAMES: &[&[u8]] = &[
        b"",
        b"+",
        b"+a",
        b"+demofeature",
        b"a",
        b"ab",
        b":demo",
        b":democmd",
        b"'dm'",
        b"'demoopt'",
        b"CTRL-X",
        b"i_CTRL-X_demo",
        b"i_<Esc>",
        b"v_demo",
        b"demo()",
        b"demo.txt",
        b"demo-intro@en",
        b"g:demo_var",
        b"E9999",
        b"Demo-Upper",
        b"xdemo",
        b"quote\"",
        b"|",
        b"*",
        b"multi-\xc3\xa9",
        b"\xe6\x97\xa5\xe6\x9c\xac\xe8\xaa\x9e",
        b"a b\tc",
        b"0123456789",
    ];

    /// FNV-1a, as `tests/unit/support/corpus.rs`'s `Digest`.
    fn fold(digest: &mut u64, value: i64) {
        for byte in value.to_le_bytes() {
            *digest ^= u64::from(byte);
            *digest = digest.wrapping_mul(0x0100_0000_01b3);
        }
    }

    fn score(name: &[u8], offset: c_int, wrong_case: bool) -> c_int {
        help_heuristic(name, offset, wrong_case)
    }

    #[test]
    fn heuristic_scores_are_the_recorded_ones() {
        let mut digest = 0xcbf2_9ce4_8422_2325_u64;
        for name in NAMES {
            let len = c_int::try_from(name.len()).expect("short");
            for offset in 0..=len + 2 {
                for wrong_case in [false, true] {
                    fold(&mut digest, i64::from(score(name, offset, wrong_case)));
                }
            }
        }
        assert_eq!(digest, HEURISTIC, "help_heuristic scores moved");
        // A few by hand, so a moved digest has something to read.
        assert_eq!(score(b"+demofeature", 0, false), 100 * 11 + 12 + 100);
        assert_eq!(score(b"demo-intro", 5, false), 100 * 9 + 10 + 5 * 200);
        assert_eq!(score(b"xdemo", 1, true), 100 * 5 + 5 + 1 + 10000 + 5000);
    }

    /// The sort `find_help_tags` gives its matches: score first, then name.
    #[test]
    fn matches_sort_by_score_then_name() {
        let rows: &[(&[u8], &[u8])] = &[
            (b"b@en", b"000300"),
            (b"a@en", b"000300"),
            (b"c@cn", b"000100"),
            (b"a@cn", b"001000"),
            (b"\xc3\xa9@en", b"000300"),
            (b"z@en", b"000099"),
            (b"a@en", b"000300"),
        ];
        let mut owned: Vec<HelpTagMatch> = rows
            .iter()
            .map(|(tag, score)| (tag.to_vec(), score.to_vec()))
            .collect();
        owned.sort_unstable_by(help_compare);
        let sorted: Vec<&[u8]> = owned.iter().map(|(tag, _)| tag.as_slice()).collect();
        let want: &[&[u8]] = &[
            b"z@en",
            b"c@cn",
            b"a@en",
            b"a@en",
            b"b@en",
            b"\xc3\xa9@en",
            b"a@cn",
        ];
        assert_eq!(sorted, want);
    }

    /// `@xx` at the end of a subject is cut off and answered.
    #[test]
    fn a_language_suffix_is_split_off() {
        for (subject, rest, lang) in [
            (&b"demo@cn"[..], &b"demo"[..], Some(*b"cn")),
            (b"@en", b"", Some(*b"en")),
            (b"demo@c1", b"demo@c1", None),
            (b"demo@", b"demo@", None),
            (b"x@EN", b"x", Some(*b"EN")),
            (b"ab", b"ab", None),
            (b"demo@@cn", b"demo@", Some(*b"cn")),
        ] {
            let mut owned = subject.to_vec();
            let found = split_help_lang(&mut owned);
            assert_eq!((owned.as_slice(), found), (rest, lang), "{subject:?}");
        }
    }

    /// Recorded on the pointer form.
    const HEURISTIC: u64 = 18_163_768_497_455_475_670;
}
