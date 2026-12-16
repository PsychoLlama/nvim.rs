//! `:spellrepall`: the last `z=` replacement, made again wherever the bad
//! word is.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use crate::change::inserted_bytes;
use crate::cstr::tail;
use crate::ex_cmds::{SUB_NLINES, SUB_NSUBS, do_sub_msg};
use crate::global_cell::GlobalCell;
use crate::input::state::GOT_INT;
use crate::memline::{Lines, ml_replace_owned};
use crate::memory::XString;
use crate::message::emsg;
use crate::message_fmt::msg_bytes;
use crate::narrow::len_as_int;
use crate::option::vars::{P_WS, p_magic, p_ws};
use crate::search::{SEARCH_KEEP, do_search};
use crate::semsg;
use crate::types::{ExArg, LineNr, Pos};
use crate::undo::u_save_cursor;
use crate::winlayer::Win;
use i18n::gettext;

/// What `z=` last replaced, and with what, for [`ex_spellrepall`].
#[derive(Clone, Debug)]
pub(crate) struct SpellReplacement {
    pub(crate) from: XString,
    pub(crate) to: XString,
}

/// The replacement [`ex_spellrepall`] repeats; `None` until `z=` makes one.
pub(crate) static LAST_REPLACEMENT: GlobalCell<Option<SpellReplacement>> = GlobalCell::new(None);

/// `:spellrepall` — repeat the last `z=` replacement everywhere else in
/// the buffer.
pub fn ex_spellrepall(_excmd: &mut ExArg) {
    let pos: Pos = Win::current().w_cursor();
    // Round-tripped through a bool, as in C: any non-zero 'wrapscan'
    // comes back as 1.
    let save_ws = p_ws();
    let mut prev_lnum: LineNr = LineNr::ZERO;

    // A copy: the searches and line changes below can run autocommands.
    let Some(SpellReplacement {
        from: repl_from,
        to: repl_to,
    }) = LAST_REPLACEMENT.with(Clone::clone)
    else {
        emsg(gettext(c"E752: No previous spell replacement"));
        return;
    };
    let repl_from_len = repl_from.len();
    let repl_to_len = repl_to.len();
    let grows = repl_to_len > repl_from_len;

    // The word to replace, anchored as a very-nomagic whole word.
    let mut frompat = XString::from_bytes(b"\\V\\<");
    frompat.push_bytes(&repl_from);
    frompat.push_bytes(b"\\>");
    P_WS.set(false);

    SUB_NSUBS.set(0);
    SUB_NLINES.set(0);
    Win::current().cursor().set_lnum(LineNr::ZERO);
    while !GOT_INT.get() {
        let slash = c_int::from(b'/');
        let found = do_search(
            None,
            slash,
            slash,
            &frompat,
            1,
            SEARCH_KEEP,
            p_magic(),
            None,
        );
        if found.is_none() || u_save_cursor().is_err() {
            break;
        }

        // Only replace where the replacement is not already there. That
        // happens when changing "etc" to "etc.".
        let col = Win::current().cursor().col();
        let replaced = {
            let mut lines = Lines::current();
            let line = lines.line(Win::current().cursor().lnum());
            let at = col.as_usize();
            let present = tail(&line, at).starts_with(&repl_to);
            let out = (!grows || !present).then(|| {
                let mut rebuilt = XString::from_bytes(&line[..at.min(line.len())]);
                rebuilt.push_bytes(&repl_to);
                rebuilt.push_bytes(tail(&line, at + repl_from_len));
                rebuilt
            });
            drop(line);
            out
        };
        if let Some(replaced) = replaced {
            let _ = ml_replace_owned(Win::current().cursor().lnum(), replaced);
            let lnum = Win::current().cursor().lnum();
            let (was, now) = (len_as_int(repl_from_len), len_as_int(repl_to_len));
            inserted_bytes(lnum, col, was, now);

            if Win::current().cursor().lnum() != prev_lnum {
                SUB_NLINES.set(SUB_NLINES.get() + 1);
                prev_lnum = Win::current().cursor().lnum();
            }
            SUB_NSUBS.set(SUB_NSUBS.get() + 1);
        }
        Win::current()
            .cursor()
            .set_col(Win::current().cursor().col() + len_as_int(repl_to_len));
    }

    P_WS.set(save_ws);
    Win::current().set_w_cursor(pos);

    if SUB_NSUBS.get() == 0 {
        let arg0 = msg_bytes(&repl_from);
        semsg!("E753: Not found: {arg0}");
    } else {
        do_sub_msg(false);
    }
}
