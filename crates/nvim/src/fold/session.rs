//! What `:mkview` writes out to rebuild a window's manual folds.
//!
//! Only `foldmethod=manual` folds are written as `:fold` commands — every
//! other method recomputes them — but the *open/closed* state is written for
//! any window the user has touched by hand.

#![forbid(unsafe_code)]

use crate::types::OptInt;
use std::io::{self, Write};

use super::*;
use ::folds::{Fold, State};

/// Write one line of the view: `args` and a newline.
fn put_line(out: &mut dyn Write, args: core::fmt::Arguments<'_>) -> io::Result<()> {
    out.write_fmt(args)?;
    out.write_all(b"\n")
}

/// Write commands to `out` to restore the manual folds in window `window`.
///
/// Answers `Err` if writing fails.
pub fn put_folds(out: &mut dyn Write, window: Win) -> io::Result<()> {
    if foldmethod_is_manual(window) {
        put_line(out, format_args!("silent! normal! zE"))?;
        put_folds_recurse(out, &window.read().w_folds, 0)?;
        put_line(out, format_args!("let &fdl = &fdl"))?;
    }
    if window.w_fold_manual() {
        return put_foldopen_recurse(out, window, &window.read().w_folds, 0);
    }
    Ok(())
}

/// Write commands to `out` to recreate manually created folds.
///
/// Answers `Err` when writing failed.
pub(super) fn put_folds_recurse(out: &mut dyn Write, folds: &Folds, off: i32) -> io::Result<()> {
    for fold in folds.iter() {
        // The nested folds are written first, because `:fold` over a range
        // that already holds folds swallows them.
        let Span { first, last } = fold.span(off);
        put_folds_recurse(out, fold.nested(), first.get())?;
        put_line(out, format_args!("sil! {first},{last}fold"))?;
    }
    Ok(())
}

/// Write commands to `out` to open and close manually opened/closed folds.
///
/// Answers `Err` when writing failed.
pub(super) fn put_foldopen_recurse(
    out: &mut dyn Write,
    window: Win,
    folds: &Folds,
    off: i32,
) -> io::Result<()> {
    for fold in folds.iter() {
        let lnum = fold.span(off).first;
        if fold.state() == State::Level {
            // It follows 'foldlevel', so there is nothing to remember.
            continue;
        }
        if !fold.nested().is_empty() {
            // Open it first, so the nested commands can reach inside.
            put_line(out, format_args!("{lnum}"))?;
            put_line(out, format_args!("sil! normal! zo"))?;
            put_foldopen_recurse(out, window, fold.nested(), lnum.get())?;
            if fold.state() == State::Closed {
                put_fold_open_close(out, fold, lnum)?;
            }
            continue;
        }
        // A leaf: only write the command when its state differs from what
        // 'foldlevel' would give it anyway.
        let level = fold_level_win(window, lnum);
        let foldlevel = window.wo_fdl();
        let differs = if fold.state() == State::Closed {
            foldlevel >= OptInt::from(level)
        } else {
            foldlevel < OptInt::from(level)
        };
        if differs {
            put_fold_open_close(out, fold, lnum)?;
        }
    }
    Ok(())
}

/// Write the open or close command to `out`.
///
/// Answers `Err` when writing failed.
pub(super) fn put_fold_open_close(
    out: &mut dyn Write,
    fold: &Fold,
    lnum: LineNr,
) -> io::Result<()> {
    put_line(out, format_args!("{lnum}"))?;
    let action = if fold.state() == State::Closed {
        'c'
    } else {
        'o'
    };
    put_line(out, format_args!("sil! normal! z{action}"))
}
