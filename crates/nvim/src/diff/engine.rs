//! Running one diff, internal or external.
//!
//! [`diff_file`] picks between the three: `'diffexpr'`, the external
//! `diff(1)` and the built-in xdiff engine.  [`check_external_diff`] is the
//! probe that decides whether the host's `diff` is usable at all (and caches
//! the answer in `DIFF_A_WORKS`); [`diff_file_internal`] runs the engine
//! over two memory images and collects its hunks.

#![forbid(unsafe_code)]

use super::*;
use crate::cstr;
use crate::fileio::Fgets;
use crate::option::vars::P_DEX;
use crate::os::cshim::{IS_SPACE, ctype_bits};
use crate::os::env::{env_exists, env_unset};
use crate::shell::call_shell_text;
use crate::types::Failed;
use ::diffblocks::{Engine, Hunk, Rules, read_hunks};
use core::ffi::CStr;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Diff two one-line files and see whether the answer is recognisable.
///
/// Answers `Ok` if the host has a usable `diff`, and leaves `DIFF_A_WORKS`
/// saying whether it accepts `-a`.  The probe runs at most twice: the first
/// attempt passes `-a`, and if that produces nothing recognisable the flag is
/// remembered as unsupported and the whole thing is tried again without it.
pub(crate) fn check_external_diff(names: TempNames<'_>) -> Result<(), Failed> {
    let [orig, new, out] = names;
    // `fopen(name, "w")` and one `fwrite`: whether the write failed.
    let write = |name: &CStr, text: &[u8]| {
        File::create(path(name)).map(|mut file| file.write_all(text).is_err())
    };
    let mut io_error = false;
    let mut ok;
    loop {
        ok = false;
        match write(orig, b"line1\n") {
            Err(_) => io_error = true,
            Ok(failed) => {
                io_error |= failed;
                match write(new, b"line2\n") {
                    Err(_) => io_error = true,
                    Ok(failed) => {
                        io_error |= failed;
                        let answer = diff_file_external(names)
                            .ok()
                            .and_then(|()| File::open(path(out)).ok());
                        match answer {
                            None => io_error = true,
                            Some(file) => {
                                // The two spellings a working `diff` can
                                // answer with: ed-style and unified.
                                let mut lines = Fgets::new(file);
                                let mut buf = Vec::new();
                                while lines.line_capped(&mut buf, LBUFLEN as usize) {
                                    let line = cstr::until_nul(&buf);
                                    if line.starts_with(b"1c1") || line.starts_with(b"@@ -1 +1 @@")
                                    {
                                        ok = true;
                                    }
                                }
                            }
                        }
                        os_remove(out);
                        os_remove(new);
                    }
                }
                os_remove(orig);
            }
        }
        // With `'diffexpr'` set there is no `-a` to retry without.
        if P_DEX.is_set() || DIFF_A_WORKS.get().is_some() {
            break;
        }
        DIFF_A_WORKS.set(Some(ok));
        if ok {
            break;
        }
    }
    if ok {
        return Ok(());
    }
    if io_error {
        emsg(gettext(c"E810: Cannot read or write temp files"));
    }
    emsg(gettext(c"E97: Cannot create diffs"));
    DIFF_A_WORKS.set(None);
    Err(Failed)
}

/// Diff the two memory images with the built-in engine, appending the hunks
/// to `hunks`.
pub(crate) fn diff_file_internal(
    orig: &[u8],
    new: &[u8],
    hunks: &mut Vec<Hunk>,
) -> Result<(), Failed> {
    let Ok(found) = diff_engine().hunks(diff_rules(), orig, new) else {
        emsg(gettext(E_PROBLEM_CREATING_INTERNAL_DIFF));
        return Err(Failed);
    };
    hunks.extend(found);
    Ok(())
}

/// The differences that `'diffopt'` says do not matter.
pub(crate) fn diff_rules() -> Rules {
    let flags = DIFF_FLAGS.get();
    Rules {
        ignore_case: flags.has(DiffFlags::ICASE),
        ignore_blank_lines: flags.has(DiffFlags::IBLANK),
        ignore_white_amount: flags.has(DiffFlags::IWHITE),
        ignore_white: flags.has(DiffFlags::IWHITEALL),
        ignore_white_at_end: flags.has(DiffFlags::IWHITEEOL),
    }
}

/// The built-in engine, as `'diffopt'` wants it.
pub(crate) fn diff_engine() -> Engine {
    let DiffAlgorithm {
        algorithm,
        indent_heuristic,
    } = DIFF_ALGORITHM.get();
    Engine {
        algorithm,
        indent_heuristic,
        spaces: locale_spaces(),
    }
}

/// The hunks of `dio`'s run, or E98, said, when the external diff's output
/// cannot be opened.
pub(crate) fn found_hunks(dio: &mut DiffIo) -> Result<Vec<Hunk>, Failed> {
    if dio.internal {
        return Ok(core::mem::take(&mut dio.diff.hunks));
    }
    let name = dio.diff.fname.as_ref();
    let Some(file) = name.and_then(|name| File::open(path(name.as_cstr())).ok()) else {
        emsg(gettext(c"E98: Cannot read diff output"));
        return Err(Failed);
    };
    Ok(read_hunks(BufReader::new(file)).collect())
}

/// A temp file's name, for `std`.
fn path(name: &CStr) -> &Path {
    OsStr::from_bytes(name.to_bytes()).as_ref()
}

/// Which bytes are whitespace to the diff engine: `isspace(3)`'s answer in
/// the user's locale, which is what libxdiff asks. `setlocale(LC_ALL, "")`
/// at startup leaves `LC_CTYPE` under the user's control, so the set is
/// observable through `'diffopt'`'s `iwhite` family, and `:language ctype`
/// can change it between two diffs: it is read per diff.
pub(crate) fn locale_spaces() -> xdiff::Spaces {
    xdiff::Spaces::from_fn(|byte| ctype_bits(byte) & IS_SPACE != 0)
}

/// Diff whichever way `'diffopt'` and `'diffexpr'` say.
///
/// A run that has no temp files is diffed internally whatever `'diffexpr'`
/// says by now: upstream would hand `'diffexpr'` three null names.
pub(crate) fn diff_file(dio: &mut DiffIo) -> Result<(), Failed> {
    match dio.temp_names() {
        Some(names) if !dio.internal || P_DEX.is_set() => diff_file_external(names),
        _ => diff_file_internal(&dio.orig.text, &dio.new.text, &mut dio.diff.hunks),
    }
}

/// Diff the first two temp files into the third, through `'diffexpr'` or
/// the host's `diff`.
fn diff_file_external(names: TempNames<'_>) -> Result<(), Failed> {
    let [tmp_orig, tmp_new, tmp_diff] = names;
    if P_DEX.is_set() {
        eval_diff(tmp_orig, tmp_new, tmp_diff);
        return Ok(());
    }

    // The user's own `diff` options would corrupt the output format.
    if env_exists(c"DIFF_OPTIONS", true) {
        env_unset(c"DIFF_OPTIONS");
    }

    // `diff`, its flags, the two input files and the output redirection.
    // Upstream spells this as one `vim_snprintf` of nine `%s`, seven of them
    // a flag or the empty string.
    let mut cmd: Vec<u8> = b"diff ".to_vec();
    let flags = DIFF_FLAGS.get();
    for (on, text) in [
        (DIFF_A_WORKS.get() != Some(false), &b"-a "[..]),
        (flags.has(DiffFlags::IWHITE), b"-b "),
        (flags.has(DiffFlags::IWHITEALL), b"-w "),
        (flags.has(DiffFlags::IWHITEEOL), b"-Z "),
        (flags.has(DiffFlags::IBLANK), b"-B "),
        (flags.has(DiffFlags::ICASE), b"-i "),
    ] {
        if on {
            cmd.extend_from_slice(text);
        }
    }
    cmd.extend_from_slice(tmp_orig.to_bytes());
    cmd.push(b' ');
    cmd.extend_from_slice(tmp_new.to_bytes());
    p_srr(|srr| append_redir(&mut cmd, srr, tmp_diff));
    let cmd = cstr::owned(&cmd);

    block_autocmds();
    call_shell_text(
        &cmd,
        ShellOpts::FILTER | ShellOpts::SILENT | ShellOpts::DO_OUT,
    );
    unblock_autocmds();
    Ok(())
}
