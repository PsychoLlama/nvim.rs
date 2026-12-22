//! `:syntax sync`: how the parser finds a place to start.

#![forbid(unsafe_code)]

use crate::charset::getdigits_int_at;
use crate::drawscreen::UPD_SOME_VALID;
use crate::drawscreen::redraw_curbuf_later;
use crate::ex_docmd::ends_excmd;
use crate::highlight_group::syn_check_group;
use crate::highlight_group::syn_name2id;
use crate::message_fmt::msg_bytes;
use crate::option::SavedCpo;
use crate::pos::MAXLNUM;
use crate::regexp::RE_MAGIC;
use crate::regexp::vim_regcomp;
use crate::regexp::{char_delim, skip_regexp_at};
use crate::semsg;
use crate::syntax::SF_CCOMMENT;
use crate::syntax::SyntaxError;
use crate::syntax::cur_syn_block;
use crate::syntax::id16;
use crate::syntax::name_in;
use crate::syntax::syn_clear_time;
use crate::syntax::syn_cmd_clear;
use crate::syntax::syn_cmd_list;
use crate::syntax::syn_cmd_match;
use crate::syntax::syn_cmd_region;
use crate::syntax::syn_stack_free_all;
use crate::types::ExArg;
use crate::types::Failed;
use core::ffi::{CStr, c_int};

/// Which counted `:syntax sync` setting a keyword names, and where its digits
/// begin inside the upper-cased copy of it.
///
/// Upstream parses the number out of that copy rather than out of the command
/// line, at a fixed offset per keyword — hence the offsets here, which are the
/// keyword's length plus one for the `=`.
#[derive(Debug)]
struct SyncCount {
    digits_at: usize,
    field: SyncField,
}

/// The three counters `:syntax sync` keeps.
#[derive(Copy, Clone, Debug)]
enum SyncField {
    MinLines,
    MaxLines,
    LineBreaks,
}

/// The counted settings, matched on their **prefix**: a longer keyword with
/// the same start fails on the `=` test rather than on the name.
const SYNC_COUNTS: [(&CStr, SyncCount); 4] = [
    (
        c"LINES",
        SyncCount {
            digits_at: 6,
            field: SyncField::MinLines,
        },
    ),
    (
        c"MINLINES",
        SyncCount {
            digits_at: 9,
            field: SyncField::MinLines,
        },
    ),
    (
        c"MAXLINES",
        SyncCount {
            digits_at: 9,
            field: SyncField::MaxLines,
        },
    ),
    (
        c"LINEBREAKS",
        SyncCount {
            digits_at: 11,
            field: SyncField::LineBreaks,
        },
    ),
];

/// `:syntax sync {settings}`, `:syntax sync match|region|clear ..`, and with no
/// argument the sync listing.
pub(crate) fn syn_cmd_sync(args: &mut ExArg, _syncing: c_int) {
    let mut arg_start = args.line.arg;
    if ends_excmd(args.line.byte_at(arg_start)) {
        syn_cmd_list(args, 1);
        return;
    }

    // The setting word, upper-cased and NUL-terminated: `sync_count_key`
    // reads the digits of `minlines=10` straight out of it.
    let mut key: Vec<u8> = Vec::new();
    let mut illegal = false;
    let mut finished = false;

    while !ends_excmd(args.line.byte_at(arg_start)) {
        let mut arg_end = args.line.skip_to_white(arg_start);
        let mut next_arg = args.line.skip_white(arg_end);
        key.clear();
        key.extend_from_slice(args.line.slice_at(arg_start, arg_end - arg_start));
        key.make_ascii_uppercase();
        key.push(0);
        let word = &key[..key.len() - 1];

        if word == b"CCOMMENT" {
            if !args.skip {
                cur_syn_block().edit().syntax.b_syn_sync_flags |= SF_CCOMMENT;
            }
            if !ends_excmd(args.line.byte_at(next_arg)) {
                arg_end = args.line.skip_to_white(next_arg);
                if !args.skip {
                    let name = args.line.slice_at(next_arg, arg_end - next_arg);
                    cur_syn_block().edit().syntax.b_syn_sync_id = id16(syn_check_group(name));
                }
                next_arg = args.line.skip_white(arg_end);
            } else if !args.skip {
                cur_syn_block().edit().syntax.b_syn_sync_id = id16(syn_name2id(c"Comment"));
            }
        } else if let Some(count) = sync_count_key(word) {
            if word.get(count.digits_at - 1) != Some(&b'=')
                || !word.get(count.digits_at).is_some_and(u8::is_ascii_digit)
            {
                illegal = true;
                break;
            }
            let (n, _) = getdigits_int_at(&key, count.digits_at, false, 0);
            if !args.skip {
                let block = cur_syn_block();
                match count.field {
                    SyncField::MinLines => block.edit().syntax.b_syn_sync_minlines = n,
                    SyncField::MaxLines => block.edit().syntax.b_syn_sync_maxlines = n,
                    SyncField::LineBreaks => block.edit().syntax.b_syn_sync_linebreaks = n,
                }
            }
        } else if word == b"FROMSTART" {
            if !args.skip {
                cur_syn_block().edit().syntax.b_syn_sync_minlines = MAXLNUM.get();
                cur_syn_block().edit().syntax.b_syn_sync_maxlines = 0;
            }
        } else if word == b"LINECONT" {
            match sync_linecont(args, next_arg) {
                Ok(after) => next_arg = after,
                // Nothing said: E404 below, against the whole argument.
                Err(SyntaxError::Unexplained) => {
                    illegal = true;
                    break;
                }
                Err(why) => {
                    why.report();
                    finished = true;
                    break;
                }
            }
        } else {
            // Everything else is a subcommand of its own, run in syncing
            // mode; it consumes the rest of the line either way.
            args.line.arg = next_arg;
            if word == b"MATCH" {
                syn_cmd_match(args, 1);
            } else if word == b"REGION" {
                syn_cmd_region(args, 1);
            } else if word == b"CLEAR" {
                syn_cmd_clear(args, 1);
            } else {
                illegal = true;
            }
            finished = true;
            break;
        }
        arg_start = next_arg;
    }

    if illegal {
        let arg_start = msg_bytes(args.line.rest_of(arg_start));
        semsg!("E404: Illegal arguments: {arg_start}");
    } else if !finished {
        args.line.next = args.line.check_next(arg_start);
        redraw_curbuf_later(UPD_SOME_VALID);
        syn_stack_free_all(cur_syn_block()); // Need to recompute all syntax.
    }
}

/// Which counted setting `key` names.
fn sync_count_key(key: &[u8]) -> Option<&'static SyncCount> {
    SYNC_COUNTS
        .iter()
        .find(|(name, _)| key.starts_with(name.to_bytes()))
        .map(|(_, count)| count)
}

/// `:syntax sync linecont /{pattern}/` — the pattern whose match on a line
/// means the next one continues it.
///
/// Answers where the pattern ends. A missing pattern or delimiter is
/// [`SyntaxError::Unexplained`]: the caller reports E404 against the whole
/// argument.
fn sync_linecont(args: &ExArg, next_arg: usize) -> Result<usize, SyntaxError> {
    let delim = args.line.byte_at(next_arg);
    if delim == 0 {
        return Err(SyntaxError::Unexplained); // missing pattern
    }
    if cur_syn_block().read().syntax.b_syn_linecont_pat.is_some() {
        return Err(SyntaxError::LineContTwice);
    }
    let arg_end = next_arg + 1 + skip_regexp_at(args.line.tail(next_arg + 1), char_delim(delim), 1);
    if args.line.byte_at(arg_end) != delim {
        return Err(SyntaxError::Unexplained); // end delimiter not found
    }

    if !args.skip {
        let block = cur_syn_block();
        // Store the pattern and its compiled program. 'cpoptions' is
        // emptied first, to avoid the 'l' flag.
        let pat = name_in(args.line.slice_at(next_arg + 1, arg_end - next_arg - 1));
        let value = block.read().syntax.b_syn_ic;
        block.edit().syntax.b_syn_linecont_ic = value;
        let _cpo = SavedCpo::empty();
        block
            .edit()
            .syntax
            .b_syn_linecont_prog
            .put(vim_regcomp(&pat, RE_MAGIC));
        syn_clear_time(block.edit().syntax.b_syn_linecont_time.get_mut());

        if block.read().syntax.b_syn_linecont_prog.is_none() {
            // The compiler has said why.
            return Err(SyntaxError::Reported(Failed));
        }
        block.edit().syntax.b_syn_linecont_pat = Some(pat);
    }
    Ok(args.line.skip_white(arg_end + 1))
}
