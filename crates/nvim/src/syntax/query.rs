//! The public query API.
//!
//! `synID()`, `synstack()`, `synIDattr()` and `foldlevel()` for
//! `'foldmethod'=syntax` answer from here; the completions are
//! [`complete`](super::complete)'s. Everything in this module reads state the rest of the family produced;
//! nothing here parses.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use crate::narrow::number_as_int;
use crate::syntax::EditorSyntax;
use crate::syntax::SynFlags;
use crate::syntax::with_parser;
use crate::types::ColNr;
use crate::types::LineNr;
use crate::types::OptInt;
use crate::winlayer::Win;

/// Does this window's block define any syntax at all?
pub(crate) fn syntax_present(win: Win) -> bool {
    let block = win.syntax();
    !block.read().syntax.b_syn_patterns.is_empty()
        || !block.read().syntax.b_syn_clusters.is_empty()
        || !block.read().syntax.b_keywtab.is_empty()
        || !block.read().syntax.b_keywtab_ic.is_empty()
}

impl Win {
    /// The syntax id at a buffer position, for expression evaluation.
    ///
    /// `trans` removes transparency; `spellp` answers whether spell checking
    /// applies there; `keep_state` keeps the state of the character at `col`
    /// so that [`syn_get_stack_item`] can be asked about it afterwards.
    pub(crate) fn syntax_id(
        self,
        lnum: LineNr,
        col: ColNr,
        trans: bool,
        spellp: Option<&mut bool>,
        keep_state: bool,
    ) -> c_int {
        with_parser(|parser| {
            // Parsing has to restart unless this position is at or after the
            // current one, in the same line of the same window and buffer.
            let here = EditorSyntax::of_window(self);
            match parser.host.as_mut() {
                Some(host)
                    if host.win == here.win
                        && host.buf == here.buf
                        && lnum == parser.lnum
                        && col >= parser.col =>
                {
                    host.buffer = here.buffer;
                    if col > parser.col {
                        // `next_match` may be wrong when moving around, e.g.
                        // with the "skip" expression of `searchpair()`.
                        parser.next_match.idx = -1;
                    }
                }
                _ => parser.start(here, lnum),
            }

            parser.attr_at(col, spellp, keep_state);
            if trans {
                parser.current.trans_id
            } else {
                parser.current.id
            }
        })
    }
}

/// Extra information about the current syntax item: answers its flags and
/// its sequence number. Must be called right after [`Buf::syntax_attr`].
pub(crate) fn get_syntax_info() -> (SynFlags, c_int) {
    with_parser(|parser| (parser.current.flags, parser.current.seqnr))
}

/// The conceal substitution character of the current item.
pub(crate) fn syn_get_sub_char() -> c_int {
    with_parser(|parser| parser.current.sub_char)
}

/// The syntax id at position `i` of the state stack, or `None` past its top.
///
/// The caller must have called [`Win::syntax_id`] first, to fill the stack.
pub(crate) fn syn_get_stack_item(i: c_int) -> Option<c_int> {
    with_parser(|parser| {
        if i >= parser.state_len() {
            // The state was not properly finished for the last character
            // (`keep_state` was true), so it has to be invalidated.
            parser.invalidate_current_state();
            parser.col = ColNr::MAX;
            return None;
        }
        Some(parser.item(i).si_id)
    })
}

/// The fold level of line `lnum`, for `'foldmethod'=syntax`.
pub(crate) fn syn_get_foldlevel(window: Win, lnum: LineNr) -> c_int {
    let mut level = 0;

    // Answer quickly when there are no fold items at all.
    let block = window.syntax();
    if block.read().syntax.b_syn_folditems != 0
        && !block.read().syntax.b_syn_error
        && !block.read().syntax.b_syn_slow
    {
        level = with_parser(|parser| parser.fold_level(EditorSyntax::of_window(window), lnum));
    }

    if OptInt::from(level) > window.wo_fdn() {
        level = number_as_int(window.wo_fdn());
        if level < 0 {
            level = 0;
        }
    }
    level
}
