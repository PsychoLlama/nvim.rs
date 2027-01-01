//! Command-line completion of `:syntax` and `:echohl`.

#![forbid(unsafe_code)]

use crate::charset::skip;
use crate::cmdexpand::defs::{Candidate, Detail, Expand, ExpandContext, fixed};
use crate::highlight_group::HighlightWords;
use crate::syntax::SUBCOMMANDS;
use crate::syntax::cur_syn_block;
use core::ffi::CStr;
use std::ffi::CString;

/// What a `:syntax` completion offers, by the part of the command already
/// typed.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum SyntaxWhat {
    /// `:syntax` subcommand names.
    SubCmd,
    /// `:syntax case` arguments.
    Case,
    /// `:syntax spell` arguments.
    Spell,
    /// `:syntax sync` arguments.
    Sync,
    /// `:syntax list @cluster` arguments.
    Cluster,
}

/// Command-line completion for `:match` and `:echohl`: highlight group names,
/// plus `None`. The argument starts at `arg` in the completion's line.
pub(crate) fn set_context_in_echohl_cmd(expand: &mut Expand, arg: usize) {
    expand.context = ExpandContext::Highlight;
    expand.pattern = arg;
    expand.detail = Detail::Highlight(HighlightWords {
        none: true,
        ..HighlightWords::default()
    });
}

/// Command-line completion for `:syntax`, whose argument starts at `arg` in
/// the completion's line.
pub(crate) fn set_context_in_syntax_cmd(expand: &mut Expand, arg: usize) {
    // Default: expand subcommands.
    expand.context = ExpandContext::Syntax;
    expand.detail = Detail::Syntax(SyntaxWhat::SubCmd);
    expand.pattern = arg;

    let line = expand.line_cstr().to_bytes().to_vec();
    let at = |i: usize| line.get(i).copied().unwrap_or(0);
    let skipwhite = |i: usize| i + skip::white(line.get(i..).unwrap_or_default());
    let skiptowhite = |i: usize| i + skip::to_white(line.get(i..).unwrap_or_default());
    if at(arg) == 0 {
        return;
    }

    // (Part of) the subcommand has been typed.
    let mut p = skiptowhite(arg);
    if at(p) == 0 {
        return;
    }

    // Past the first word.
    expand.pattern = skipwhite(p);
    let word = &line[arg..p];
    let first_word_is = |name: &CStr| word.eq_ignore_ascii_case(name.to_bytes());

    if at(skiptowhite(expand.pattern)) != 0 {
        expand.context = ExpandContext::Nothing;
    } else if first_word_is(c"case") {
        expand.detail = Detail::Syntax(SyntaxWhat::Case);
    } else if first_word_is(c"spell") {
        expand.detail = Detail::Syntax(SyntaxWhat::Spell);
    } else if first_word_is(c"sync") {
        expand.detail = Detail::Syntax(SyntaxWhat::Sync);
    } else if first_word_is(c"list") {
        p = skipwhite(p);
        if at(p) == b'@' {
            expand.detail = Detail::Syntax(SyntaxWhat::Cluster);
        } else {
            expand.context = ExpandContext::Highlight;
        }
    } else if first_word_is(c"keyword") || first_word_is(c"region") || first_word_is(c"match") {
        expand.context = ExpandContext::Highlight;
    } else {
        expand.context = ExpandContext::Nothing;
    }
}

/// The arguments `:syntax case` takes.
const CASE_ARGS: [&CStr; 2] = [c"match", c"ignore"];
/// The arguments `:syntax spell` takes.
const SPELL_ARGS: [&CStr; 3] = [c"toplevel", c"notoplevel", c"default"];
/// The arguments `:syntax sync` takes.
const SYNC_ARGS: [&CStr; 10] = [
    c"ccomment",
    c"clear",
    c"fromstart",
    c"linebreaks=",
    c"linecont",
    c"lines=",
    c"match",
    c"maxlines=",
    c"minlines=",
    c"region",
];

/// The candidates of a `:syntax` completion.
pub(crate) fn get_syntax_name(expand: &Expand) -> Vec<Candidate> {
    let what = match expand.detail {
        Detail::Syntax(what) => what,
        _ => SyntaxWhat::SubCmd,
    };
    match what {
        SyntaxWhat::SubCmd => SUBCOMMANDS
            .iter()
            .map(|sub| Candidate::Borrowed(sub.name))
            .collect(),
        SyntaxWhat::Case => fixed(&CASE_ARGS),
        SyntaxWhat::Spell => fixed(&SPELL_ARGS),
        SyntaxWhat::Sync => fixed(&SYNC_ARGS),
        SyntaxWhat::Cluster => cur_syn_block()
            .read()
            .syntax
            .clusters()
            .iter()
            .map(|cluster| {
                let text = [b"@", cluster.scl_name.to_bytes()].concat();
                Candidate::Owned(CString::new(text).expect("a cluster name holds no NUL"))
            })
            .collect(),
    }
}
