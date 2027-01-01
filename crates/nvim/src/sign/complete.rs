//! Command-line completion for `:sign`.
//!
//! [`set_context_in_sign_cmd`] decides, from how much of the line has been
//! typed, which of seven things the word under the cursor is: a subcommand,
//! an argument name for one of the four subcommands that take them, a
//! defined sign name, a placed sign group, or something with a completion of
//! its own (a highlight group, a file, a buffer). [`get_sign_name`] is the
//! `expand_generic` callback that then enumerates whichever list that answer
//! named.

#![forbid(unsafe_code)]

use super::*;
use crate::charset::skip;
use crate::cmdexpand::defs::{Candidate, ExpandContext};
use crate::cmdexpand::defs::{Detail, fixed};
use crate::narrow::number_as_int;
use crate::types::Handle;

/// What [`get_sign_name`] should enumerate.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum SignWhat {
    /// `:sign {subcmd}`.
    Subcmd,
    /// `:sign define {name} {args}...`.
    Define,
    /// `:sign place {id} {args}...`.
    Place,
    /// `:sign place {args}...` — the listing form, which takes fewer.
    List,
    /// `:sign unplace {args}...` and `:sign jump {args}...`.
    Unplace,
    /// The name of a defined sign.
    SignNames,
    /// The name of a sign group that has had a sign placed in it.
    SignGroups,
    /// Nothing — `xp_context` carries the real answer.
    Nothing,
}

/// The candidates of whatever [`set_context_in_sign_cmd`] decided this
/// `:sign` line wants.
pub(crate) fn get_sign_name(expand: &Expand) -> Vec<Candidate> {
    let what = match expand.detail {
        Detail::Sign(what) => what,
        _ => SignWhat::Subcmd,
    };
    match what {
        SignWhat::Subcmd => fixed(&CMDS),
        SignWhat::Define => fixed(&[
            c"culhl=",
            c"icon=",
            c"linehl=",
            c"numhl=",
            c"text=",
            c"texthl=",
            c"priority=",
        ]),
        SignWhat::Place => fixed(&[
            c"line=",
            c"name=",
            c"group=",
            c"priority=",
            c"file=",
            c"buffer=",
        ]),
        // `:sign place` with no id lists rather than places, so it takes
        // neither `line=` nor `name=`; `:sign unplace` and `:sign jump` take
        // the same three.
        SignWhat::List | SignWhat::Unplace => fixed(&[c"group=", c"file=", c"buffer="]),
        SignWhat::SignNames => sign_names().into_iter().map(Candidate::Owned).collect(),
        SignWhat::SignGroups => sign_groups()
            .into_iter()
            .map(|ns| {
                let name = describe_ns(Handle::new(number_as_int(ns)), b"");
                Candidate::Owned(
                    CString::new(name).expect("a namespace name is a C string's bytes"),
                )
            })
            .collect(),
        SignWhat::Nothing => Vec::new(),
    }
}

/// Works out what the word at the end of a `:sign` command line is, and
/// points `expand` at it.
///
/// The line is scanned from `arg` to its last whitespace-separated word;
/// whether that word contains an `=` decides between completing an argument
/// *name* and completing its *value*, and the subcommand decides which list
/// either one comes from. Values with a completion of their own — highlight
/// groups, files, buffers — are handed off through `expand.context` instead.
pub(crate) fn set_context_in_sign_cmd(expand: &mut Expand, arg: usize) {
    // Default: expand subcommand names.
    expand.context = ExpandContext::Sign;
    expand.detail = Detail::Sign(SignWhat::Subcmd);
    expand.pattern = arg;

    let line = expand.line_cstr().to_bytes().to_vec();
    let at = |i: usize| line.get(i).copied().unwrap_or(0);
    let skipwhite = |i: usize| i + skip::white(line.get(i..).unwrap_or_default());
    let skiptowhite = |i: usize| i + skip::to_white(line.get(i..).unwrap_or_default());

    let end_subcmd = skiptowhite(arg);
    if at(end_subcmd) == 0 {
        // `:sign {subcmd}<CTRL-D>`, still on the subcommand itself.
        return;
    }

    let subcmd = &line[arg..end_subcmd];
    let cmd_idx = CMDS
        .iter()
        .position(|cmd| cmd.to_bytes() == subcmd)
        .map_or(SIGNCMD_LAST, |i| {
            c_int::try_from(i).expect("six subcommands")
        });
    let begin_subcmd_args = skipwhite(end_subcmd);

    // Walk to the last word of the line.
    let mut last;
    let mut p = begin_subcmd_args;
    loop {
        p = skipwhite(p);
        last = p;
        p = skiptowhite(p);
        if at(p) == 0 {
            break;
        }
    }

    let Some(eq) = line[last..].iter().position(|&c| c == b'=') else {
        // Before the `=`: an argument name, or whatever the subcommand
        // takes instead of one.
        expand.pattern = last;
        let what = match cmd_idx {
            SIGNCMD_DEFINE => SignWhat::Define,
            // `:sign place {id} ...` places and takes the full argument
            // list; `:sign place ...` lists and takes the short one.
            SIGNCMD_PLACE if ascii_isdigit(c_int::from(at(begin_subcmd_args))) => SignWhat::Place,
            SIGNCMD_PLACE => SignWhat::List,
            SIGNCMD_LIST | SIGNCMD_UNDEFINE => SignWhat::SignNames,
            SIGNCMD_JUMP | SIGNCMD_UNPLACE => SignWhat::Unplace,
            _ => {
                expand.context = ExpandContext::Nothing;
                SignWhat::Nothing
            }
        };
        expand.detail = Detail::Sign(what);
        return;
    };

    // After the `=`: the argument's value.
    expand.pattern = last + eq + 1;
    let starts = |lit: &CStr| line[last..].starts_with(lit.to_bytes());
    match cmd_idx {
        SIGNCMD_DEFINE => {
            if starts(c"texthl") || starts(c"linehl") || starts(c"culhl") || starts(c"numhl") {
                expand.context = ExpandContext::Highlight;
            } else if starts(c"icon") {
                expand.context = ExpandContext::Files;
            } else {
                expand.context = ExpandContext::Nothing;
            }
        }
        SIGNCMD_PLACE => {
            if starts(c"name") {
                expand.detail = Detail::Sign(SignWhat::SignNames);
            } else if starts(c"group") {
                expand.detail = Detail::Sign(SignWhat::SignGroups);
            } else if starts(c"file") {
                expand.context = ExpandContext::Buffers;
            } else {
                expand.context = ExpandContext::Nothing;
            }
        }
        SIGNCMD_UNPLACE | SIGNCMD_JUMP => {
            if starts(c"group") {
                expand.detail = Detail::Sign(SignWhat::SignGroups);
            } else if starts(c"file") {
                expand.context = ExpandContext::Buffers;
            } else {
                expand.context = ExpandContext::Nothing;
            }
        }
        _ => expand.context = ExpandContext::Nothing,
    }
}
