//! Where an option's default comes from, and the three startup passes that
//! install it.
//!
//! The generated table's `def_val` is a compile-time constant, which is not
//! enough for a default that depends on the machine — `$SHELL`, `$CDPATH`,
//! the state directory, the locale. [`set_init_1`] replaces those in the
//! table itself (through [`change_option_default`], so that a later `:set
//! opt&` sees them too) before installing every default, and the two later
//! passes fix up what could not be known that early: [`set_init_2`] needs
//! the screen size, [`set_init_3`] needs to have looked at 'shell'.
//!
//! A default the table declares is a literal, and stays one until something
//! computes another: nothing is copied for an option whose default is left
//! alone, and a computed one is owned by the option's state.
//!
//! This all runs before much of the editor exists, so a mistake here breaks
//! everything identically.

#![forbid(unsafe_code)]

use crate::env::{getenv_resolved, state_subpath, user_config_path};
use crate::memory::XString;
use crate::optionstr::{OptString, check_buf_options};
use crate::runtime::{SID_NONE, runtimepath_default};
use crate::undo::NO_LOCAL_UNDOLEVEL;
use crate::winlayer::Win;
use core::ffi::CStr;

use crate::ascii::PATHSEPSTR;
use crate::buffer::buf_is_empty;
use crate::change::save_file_ff;
use crate::cursor_shape::{SHAPE_CURSOR, parse_shape_opt};
use crate::drawscreen::comp_col;
use crate::indent_c::parse_cino;
use crate::log::{LOGLVL_INF, logmsg};
use crate::mapping::langmap_init;
use crate::mbyte::enc_locale;
use crate::message_fmt::msg_cstr;
use crate::option::defs::{OptIndex, OptVal, OptionSetFlags};
use crate::option::vars::{FENC_DEFAULT, P_CH, P_HLG, P_ICON, P_TITLE, P_WINDOW};
use crate::option::vars::{mark_option_defaults_set, p_enc, p_rtp, p_sh};
use crate::options::{
    OPT_ALEPH, OPT_BACKUPDIR, OPT_BACKUPSKIP, OPT_CDPATH, OPT_CMDHEIGHT, OPT_COUNT, OPT_DIRECTORY,
    OPT_FILEFORMATS, OPT_HELPLANG, OPT_ICON, OPT_MODELINE, OPT_PACKLOCKFILE, OPT_PACKPATH,
    OPT_RUNTIMEPATH, OPT_SCROLL, OPT_SHELL, OPT_SHELLPIPE, OPT_SHELLREDIR, OPT_TERMBIDI, OPT_TITLE,
    OPT_TTYFAST, OPT_UNDODIR, OPT_VIEWDIR, OPT_WINDOW,
};
use crate::os::cshim::{bind_textdomain_codeset_of, gettext_owned};
use crate::os::env::{env_exists, getenv_owned};
use crate::os::lang::{lang_init, mess_lang_of};
use crate::os::libc::uint32_t;
use crate::os::users::os_getuid;
use crate::path::{invocation_program_name, vim_ispathlistsep};
use crate::runtime::state::CURRENT_SCTX;
use crate::spell::init_spell_chartab;
use crate::types::OptInt;
use crate::ui::state::ROWS;
use crate::window::{last_status, win_comp_scroll};
use crate::winlayer::{self, Buf};

use super::{
    OPT_FLAG_GETTEXT, OPT_FLAG_NO_DEF_EXP, OPT_FLAG_NO_DEFAULT, PROJECT_NAME, ROOT_UID,
    default_fileformat, didset_options, didset_options2, find_dup_item, get_option,
    get_option_unset_value, insecure_flag, option_default, option_expand, option_is_global_local,
    option_var, option_was_set, replace_option_default, set_fileformat, set_option_direct,
    set_option_value_give_err, write_slot,
};

/// Every option, in table order.
fn all_options() -> impl Iterator<Item = OptIndex> {
    OPT_ALEPH..OPT_COUNT as OptIndex
}

/// The two boolean option values this module installs.
const OFF: OptVal = OptVal::Boolean(Some(false));
const ON: OptVal = OptVal::Boolean(Some(true));

/// A new tab page starts with the global 'cmdheight', not with whatever the
/// tab page it was opened from had.
pub(crate) fn set_init_tablocal() {
    P_CH.set(
        option_default(OPT_CMDHEIGHT)
            .as_number()
            .expect("'cmdheight' is a number option"),
    );
}

/// 'shell' defaults to `$SHELL`. A path with a space in it is quoted, since
/// the value is a command line rather than a file name.
fn set_init_default_shell() {
    let Some(shell) = getenv_owned(c"SHELL") else {
        return;
    };
    let value = if shell.contains(&b' ') {
        XString::from_vec([b"\"", &shell[..], b"\""].concat())
    } else {
        shell
    };
    change_option_default(OPT_SHELL, OptVal::from_xstring(value));
}

/// 'backupskip' defaults to a `*` pattern under each temporary directory the
/// environment names, `/tmp` included, with the duplicates dropped.
fn set_init_default_backupskip() {
    // An empty name stands for `/tmp`, which has no environment variable.
    const SOURCES: [&CStr; 4] = [c"", c"TMPDIR", c"TEMP", c"TMP"];

    // The value built so far; nothing until the first directory is found.
    let mut value: Option<Vec<u8>> = None;
    let flags = get_option(OPT_BACKUPSKIP).flags;

    for name in SOURCES {
        let dir = if name.is_empty() {
            Some(XString::from_cstr(c"/tmp"))
        } else {
            getenv_resolved(name)
        };
        let Some(dir) = dir.filter(|dir| !dir.is_empty()) else {
            continue;
        };
        // A separator is only added where the directory does not end in
        // one; `/tmp` is known not to.
        let trailing_sep = !name.is_empty() && dir.last() == Some(&b'/');
        let sep: &[u8] = if trailing_sep {
            b""
        } else {
            PATHSEPSTR.to_bytes()
        };
        let item = [&dir[..], sep, b"*"].concat();
        let so_far = value.as_deref().unwrap_or_default();
        if value.is_none() || find_dup_item(so_far, &item, flags).is_none() {
            let value = value.get_or_insert_with(Vec::new);
            if !value.is_empty() {
                value.push(b',');
            }
            value.extend_from_slice(&item);
        }
    }

    if let Some(value) = value {
        change_option_default(
            OPT_BACKUPSKIP,
            OptVal::from_xstring(XString::from_vec(value)),
        );
    }
}

/// 'cdpath' defaults to `$CDPATH` with its separators turned into commas,
/// and a leading comma so that `:cd` still tries the current directory
/// first. A space or comma in a component is escaped.
fn set_init_default_cdpath() {
    let Some(cdpath) = getenv_resolved(c"CDPATH") else {
        return;
    };
    let mut value = Vec::with_capacity(2 * cdpath.len() + 1);
    value.push(b',');
    for &byte in cdpath.iter() {
        if vim_ispathlistsep(byte.into()) {
            value.push(b',');
        } else {
            if byte == b' ' || byte == b',' {
                value.push(b'\\');
            }
            value.push(byte);
        }
    }
    change_option_default(OPT_CDPATH, OptVal::from_xstring(XString::from_vec(value)));
}

/// Expand the environment variables in every string default, in the option
/// itself as well as in the default it can be reset to.
fn set_init_expand_env() {
    for opt_idx in all_options() {
        let opt = get_option(opt_idx);
        if opt.flags & OPT_FLAG_NO_DEF_EXP as uint32_t != 0 {
            continue;
        }
        // A `OPT_FLAG_GETTEXT` default is a translatable message rather
        // than a path; there is nothing in it to expand.
        let translated = opt.flags & OPT_FLAG_GETTEXT as uint32_t != 0 && opt.var.has_global();
        let value = if translated {
            let own = option_var(opt_idx).string_var().get();
            XString::from_cstr(&gettext_owned(own.as_cstr()))
        } else {
            // The default, not the value: `set_options_default` already
            // expanded the value, so expanding that would find nothing to
            // change and leave the default unexpanded -- and `:set` would
            // list the option as changed.
            let default = option_default(opt_idx);
            let Some(default) = default.as_string() else {
                continue;
            };
            match option_expand(opt_idx, Some(default.as_cstr())) {
                Some(expanded) => expanded,
                None => continue,
            }
        };
        // The variable takes one copy and the default the other.
        write_slot(
            opt_idx,
            option_var(opt_idx),
            OptVal::from_xstring(value.clone()),
        );
        change_option_default(opt_idx, OptVal::from_xstring(value));
    }
}

/// The encoding a file with no 'fileencodings' match is read as, taken from
/// the locale.
fn set_init_fenc_default() {
    let enc = enc_locale().unwrap_or_else(|| XString::from("utf-8"));
    FENC_DEFAULT.set(Some(enc));
}

/// The first startup pass: compute every default that depends on the
/// machine, install them all, and run the checks that turn them into the
/// derived state the editor reads.
///
/// `clean_arg` is `--clean`, which keeps the user's directories out of
/// 'runtimepath'.
pub(crate) fn set_init_1(clean_arg: bool) {
    langmap_init();

    set_init_default_shell();
    set_init_default_backupskip();
    set_init_default_cdpath();

    // 'backupdir' is the state directory's backup subdirectory, with
    // "." in front of it so a backup lands next to the file when it can.
    let subpath = state_subpath(c"backup", 2, true);
    let backupdir = XString::from_vec([&b".,"[..], &subpath[..]].concat());
    change_option_default(OPT_BACKUPDIR, OptVal::from_xstring(backupdir));

    // 'viewdir' is a single directory, so its commas stay as they are;
    // 'directory' and 'undodir' are lists and escape them.
    for (opt_idx, name, escape_commas) in [
        (OPT_VIEWDIR, c"view", false),
        (OPT_DIRECTORY, c"swap", true),
        (OPT_UNDODIR, c"undo", true),
    ] {
        let dir = state_subpath(name, 2, escape_commas);
        change_option_default(opt_idx, OptVal::from_xstring(dir));
    }
    let lockfile = user_config_path(b"nvim-pack-lock.json");
    change_option_default(OPT_PACKLOCKFILE, OptVal::from_xstring(lockfile));

    if let Some(rtp) = runtimepath_default(clean_arg) {
        // 'packpath' gets its own copy.
        change_option_default(OPT_PACKPATH, OptVal::from_xstring(rtp.clone()));
        change_option_default(OPT_RUNTIMEPATH, OptVal::from_xstring(rtp));
    }

    set_options_default(OptionSetFlags::NONE);
    // From here no string option is upstream's NULL.
    mark_option_defaults_set();

    Buf::current().set_b_p_initialized(true);
    // The four global-local options the first buffer starts unset.
    Buf::current().set_b_p_ac(-1);
    Buf::current().set_b_p_ar(-1);
    Buf::current().set_b_p_fs(-1);
    Buf::current().set_b_p_ul(OptInt::from(NO_LOCAL_UNDOLEVEL));

    check_buf_options(Buf::current());
    last_status(false);
    didset_options();
    init_spell_chartab();

    set_init_expand_env();

    if env_exists(c"NVIM_NOTTYFAST", false) {
        set_option_value_give_err(OPT_TTYFAST, OFF, OptionSetFlags::NONE);
    }
    save_file_ff(Buf::current());
    if env_exists(c"MLTERM", false) {
        set_option_value_give_err(OPT_TERMBIDI, ON, OptionSetFlags::NONE);
    }

    didset_options2();
    lang_init();
    set_init_fenc_default();
    p_enc(|value| bind_textdomain_codeset_of(PROJECT_NAME, value));
    if let Some(lang) = mess_lang_of() {
        set_helplang_default(&lang);
    }
}

/// The default `:set opt&` would install: the table's, with the environment
/// expanded, or the unset value for a `:setlocal` on a global-local option.
pub(crate) fn get_option_default(opt_idx: OptIndex, opt_flags: OptionSetFlags) -> OptVal {
    // Running as root, 'modeline' defaults off: a modeline is arbitrary
    // code from whoever wrote the file.
    if opt_idx == OPT_MODELINE && os_getuid() == ROOT_UID {
        return OFF;
    }
    if opt_flags.has(OptionSetFlags::LOCAL) && option_is_global_local(opt_idx) {
        return get_option_unset_value(opt_idx);
    }
    let default = option_default(opt_idx);
    let Some(string) = default.as_string() else {
        return default;
    };
    if get_option(opt_idx).flags & OPT_FLAG_NO_DEF_EXP as uint32_t != 0 {
        return default;
    }
    match option_expand(opt_idx, Some(string.as_cstr())) {
        None => default,
        Some(expanded) => OptVal::from_xstring(expanded),
    }
}

/// Replace an option's default, releasing the one it had. Takes ownership.
pub(crate) fn change_option_default(opt_idx: OptIndex, value: OptVal) {
    drop(replace_option_default(opt_idx, value));
}

/// Put an option back to its default, and clear the insecure mark with it —
/// a default cannot have come from a modeline.
fn set_option_default(opt_idx: OptIndex, opt_flags: OptionSetFlags) {
    let both = !opt_flags.has(OptionSetFlags::LOCAL | OptionSetFlags::GLOBAL);
    let def_val = get_option_default(opt_idx, opt_flags);
    set_option_direct(opt_idx, def_val, opt_flags, CURRENT_SCTX.get().sc_sid);
    // 'scroll' is half the window height, which the option table cannot
    // know.
    if opt_idx == OPT_SCROLL {
        win_comp_scroll(Win::current());
    }
    insecure_flag(Win::current_or_none(), opt_idx, opt_flags).set(false);
    if both {
        insecure_flag(Win::current_or_none(), opt_idx, OptionSetFlags::LOCAL).set(false);
    }
}

/// Put every option back to its default. `OPT_FLAG_NO_DEFAULT` names the ones
/// that have already been given a computed value and must keep it.
pub(crate) fn set_options_default(opt_flags: OptionSetFlags) {
    for opt_idx in all_options() {
        if get_option(opt_idx).flags & OPT_FLAG_NO_DEFAULT as uint32_t == 0 {
            set_option_default(opt_idx, opt_flags);
        }
    }
    // 'scroll' again, this time for every window there is.
    for wp in winlayer::tab_windows() {
        win_comp_scroll(wp);
    }
    parse_cino(Buf::current());
}

/// The second startup pass, once the screen size is known.
pub(crate) fn set_init_2(_headless: bool) {
    logmsg!(
        LOGLVL_INF,
        c"set_init_2",
        613,
        "startup runtimepath/packpath value: {}",
        msg_cstr(&p_rtp(CStr::to_owned))
    );
    // 'scroll' is half the window height, so it could not be defaulted
    // before there was a window.
    if !option_was_set(OPT_SCROLL) {
        set_option_default(OPT_SCROLL, OptionSetFlags::LOCAL);
    }
    comp_col();
    // Same for 'window', which is one screen's worth of lines.
    if !option_was_set(OPT_WINDOW) {
        P_WINDOW.set(OptInt::from(ROWS.get() - 1));
    }
    change_option_default(OPT_WINDOW, OptVal::Number(OptInt::from(ROWS.get() - 1)));
}

/// The third startup pass: the defaults that depend on which shell 'shell'
/// turned out to name.
pub(crate) fn set_init_3() {
    let _ = parse_shape_opt(SHAPE_CURSOR);

    // The program's name, without its path and arguments, matched by
    // substring with the first rule winning: "csh" covers "tcsh", "sh" any
    // other shell whose name holds it ("bash", "zsh", "fish", "xonsh",
    // "pwsh", ...). Upstream's Windows-only rows ("cmd", "powershell") and
    // its 'shellcmdflag'/'shellxquote' columns, all unset off Windows, are
    // left out.
    const SHELL_RULES: [(&[u8], &CStr, &CStr); 2] = [
        (b"csh", c"|& tee", c">&"),
        (b"sh", c"2>&1| tee", c">%s 2>&1"),
    ];
    let name = p_sh(|value| invocation_program_name(value).to_vec());
    let rule = SHELL_RULES
        .iter()
        .find(|(pat, _, _)| name.windows(pat.len()).any(|w| w == *pat));
    if let Some(&(_, sp, srr)) = rule {
        for (opt_idx, value) in [(OPT_SHELLPIPE, sp), (OPT_SHELLREDIR, srr)] {
            if option_was_set(opt_idx) {
                continue;
            }
            set_option_direct(
                opt_idx,
                OptVal::static_string(value),
                OptionSetFlags::NONE,
                SID_NONE,
            );
            change_option_default(opt_idx, OptVal::static_string(value));
        }
    }

    // An empty buffer has no line endings to have detected a format
    // from, so it takes the first of 'fileformats' — but only if the
    // user gave that option a value; otherwise its own default stands.
    if buf_is_empty(Buf::current()) && option_was_set(OPT_FILEFORMATS) {
        set_fileformat(default_fileformat(), OptionSetFlags::LOCAL);
    }
    set_title_defaults();
}

/// 'helplang' defaults to the message language's two-letter code.
pub(crate) fn set_helplang_default(lang: &[u8]) {
    // Two letters is what the option holds; anything shorter cannot be
    // a language code.
    if lang.len() < 2 || option_was_set(OPT_HELPLANG) {
        return;
    }
    let lower = |c: u8| c.to_ascii_lowercase();
    let code = if lang[..3.min(lang.len())].eq_ignore_ascii_case(b"zh_") && lang.len() >= 5 {
        // zh_CN becomes "cn", zh_TW becomes "tw".
        [lower(lang[3]), lower(lang[4])]
    } else if lang[0] == b'C' {
        // Any C-like setting, C.UTF-8 included, becomes "en".
        *b"en"
    } else {
        [lang[0], lang[1]]
    };
    P_HLG.set(XString::from_bytes(&code));
}

/// 'title' and 'icon' default off unless the user asked for them, so that
/// nvim does not have to ask the terminal what its title was.
pub(crate) fn set_title_defaults() {
    for (opt_idx, field) in [(OPT_TITLE, P_TITLE), (OPT_ICON, P_ICON)] {
        if !option_was_set(opt_idx) {
            change_option_default(opt_idx, OFF);
            field.set(false);
        }
    }
}
