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
use core::ffi::{CStr, c_int};
use std::ffi::OsStr;
use std::fs::File;
use std::io::Write;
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
    fn path(name: &CStr) -> &Path {
        OsStr::from_bytes(name.to_bytes()).as_ref()
    }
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
        if P_DEX.first_byte() != 0 || DIFF_A_WORKS.get().is_some() {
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
    hunks: &mut Vec<DiffHunk>,
) -> Result<(), Failed> {
    let flags = DIFF_FLAGS.get();
    let DiffAlgorithm {
        algorithm,
        indent_heuristic,
    } = DIFF_ALGORITHM.get();
    // `'diffopt'`'s ignore flags map onto the engine's own; `icase` does not,
    // and is applied while writing the buffers out instead. `'diffanchors'`
    // is implemented by splitting the buffers, not by the engine's anchors.
    let options = xdiff::Options {
        algorithm,
        indent_heuristic,
        ignore: xdiff::Ignore {
            whitespace: flags & DIFF_IWHITEALL != 0,
            whitespace_change: flags & DIFF_IWHITE != 0,
            whitespace_at_eol: flags & DIFF_IWHITEEOL != 0,
            cr_at_eol: false,
            blank_lines: flags & DIFF_IBLANK != 0,
        },
        spaces: locale_spaces(),
        anchors: Vec::new(),
    };
    let too_big = |text: &[u8]| i64::try_from(text.len()).map_or(true, |n| n > MAX_XDIFF_SIZE);
    // Each hunk comes back as zero-based line ranges; the list wants line
    // numbers and counts.
    let as_hunk = |hunk: xdiff::Hunk| {
        let int = |n: usize| c_int::try_from(n).ok();
        Some(DiffHunk {
            lnum_orig: LineNr::new(int(hunk.before.start + 1)?),
            count_orig: int(hunk.before.len())?,
            lnum_new: LineNr::new(int(hunk.after.start + 1)?),
            count_new: int(hunk.after.len())?,
        })
    };
    let found = (!too_big(orig) && !too_big(new))
        .then(|| xdiff::diff(orig, new, &options).ok())
        .flatten()
        .and_then(|diff| {
            diff.hunks(xdiff::Context::NONE)
                .map(as_hunk)
                .collect::<Option<Vec<_>>>()
        });
    let Some(found) = found else {
        emsg(gettext(E_PROBLEM_CREATING_INTERNAL_DIFF));
        return Err(Failed);
    };
    hunks.extend(found);
    Ok(())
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
        Some(names) if !dio.internal || P_DEX.first_byte() != 0 => diff_file_external(names),
        _ => diff_file_internal(&dio.orig.text, &dio.new.text, &mut dio.diff.hunks),
    }
}

/// Diff the first two temp files into the third, through `'diffexpr'` or
/// the host's `diff`.
fn diff_file_external(names: TempNames<'_>) -> Result<(), Failed> {
    let [tmp_orig, tmp_new, tmp_diff] = names;
    if P_DEX.first_byte() != 0 {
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
        (flags & DIFF_IWHITE != 0, b"-b "),
        (flags & DIFF_IWHITEALL != 0, b"-w "),
        (flags & DIFF_IWHITEEOL != 0, b"-Z "),
        (flags & DIFF_IBLANK != 0, b"-B "),
        (flags & DIFF_ICASE != 0, b"-i "),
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
