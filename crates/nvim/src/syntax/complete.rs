//! Command-line completion of `:syntax` and `:echohl`.

#![forbid(unsafe_code)]

use crate::charset::skip;
use crate::cmdexpand::defs::Expand;
use crate::cmdexpand::defs::{Candidate, ExpandContext};
use crate::global_cell::GlobalCell;
use crate::highlight::state::INCLUDE_DEFAULT;
use crate::highlight::state::INCLUDE_LINK;
use crate::highlight::state::INCLUDE_NONE;
use crate::syntax::SUBCOMMANDS;
use crate::syntax::cur_cluster_count;
use crate::syntax::cur_syn_block;
use core::ffi::{CStr, c_int};
use std::ffi::CString;

/// What the next `get_syntax_name` call should offer, which
/// `set_context_in_syntax_cmd` decides from the part of the command already
/// typed.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum ExpandWhat {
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

static EXPAND_WHAT: GlobalCell<ExpandWhat> = GlobalCell::new(ExpandWhat::SubCmd);

/// Done expanding: forget what `:highlight` completion was asked to include.
pub(crate) fn reset_expand_highlight() {
    INCLUDE_NONE.set(0);
    INCLUDE_DEFAULT.set(0);
    INCLUDE_LINK.set(0);
}

/// Command-line completion for `:match` and `:echohl`: highlight group names,
/// plus `None`. The argument starts at `arg` in the completion's line.
pub(crate) fn set_context_in_echohl_cmd(expand: &mut Expand, arg: usize) {
    expand.context = ExpandContext::Highlight;
    expand.pattern = arg;
    INCLUDE_NONE.set(1);
}

/// Command-line completion for `:syntax`, whose argument starts at `arg` in
/// the completion's line.
pub(crate) fn set_context_in_syntax_cmd(expand: &mut Expand, arg: usize) {
    // Default: expand subcommands.
    expand.context = ExpandContext::Syntax;
    EXPAND_WHAT.set(ExpandWhat::SubCmd);
    expand.pattern = arg;
    INCLUDE_LINK.set(0);
    INCLUDE_DEFAULT.set(0);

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
        EXPAND_WHAT.set(ExpandWhat::Case);
    } else if first_word_is(c"spell") {
        EXPAND_WHAT.set(ExpandWhat::Spell);
    } else if first_word_is(c"sync") {
        EXPAND_WHAT.set(ExpandWhat::Sync);
    } else if first_word_is(c"list") {
        p = skipwhite(p);
        if at(p) == b'@' {
            EXPAND_WHAT.set(ExpandWhat::Cluster);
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

/// `expand_generic`'s callback: the `idx`th completion candidate, or `None`
/// past the end.
pub(crate) fn get_syntax_name(_expand: &Expand, idx: usize) -> Option<Candidate> {
    let nth = |names: &[&'static CStr]| names.get(idx).map(|&name| Candidate::Borrowed(name));
    match EXPAND_WHAT.get() {
        ExpandWhat::SubCmd => SUBCOMMANDS
            .get(idx)
            .map(|sub| Candidate::Borrowed(sub.name)),
        ExpandWhat::Case => nth(&CASE_ARGS),
        ExpandWhat::Spell => nth(&SPELL_ARGS),
        ExpandWhat::Sync => nth(&SYNC_ARGS),
        ExpandWhat::Cluster => {
            if c_int::try_from(idx).ok()? >= cur_cluster_count() {
                return None;
            }
            let block = cur_syn_block();
            let held = block.read();
            let name = &held.syntax.clusters()[idx].scl_name;
            let mut text = Vec::with_capacity(name.count_bytes() + 1);
            text.push(b'@');
            text.extend_from_slice(name.to_bytes());
            drop(held);
            Some(Candidate::Owned(
                CString::new(text).expect("a cluster name holds no NUL"),
            ))
        }
    }
}
