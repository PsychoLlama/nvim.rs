//! C indenting in the current buffer, by its options: what the editor asks of
//! the [`cindent`] crate.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use ::cindent::{Amounts, Rules, Scan};
use unicode::WordSet;

use crate::charset::{ident_chars, strsize};
use crate::eval::funcs::builtin::EvalFuncData;
use crate::eval::typval::tv_get_lnum;
use crate::indent::{Indenter, fixthisline, get_indent_buf, get_sw_value, line_vcol};
use crate::option::vars::p_paste;
use crate::optionstr::OptString;
use crate::search::bracket_rules;
use crate::state::MODE_INSERT;
use crate::state::mode::STATE;
use crate::types::{ColNr, Key, LineNr, Pos, TypVal, VarNumber};
use crate::winlayer::{Buf, Win};

pub use ::cindent::When;

/// The current buffer is what is indented, as the current window shows it.
impl ::cindent::Text for Buf {
    fn column(&self, lnum: LineNr, col: ColNr) -> i32 {
        line_vcol(lnum, col)
    }

    fn indent(&self, lnum: LineNr) -> i32 {
        get_indent_buf(*self, lnum)
    }

    fn width(&self, text: &[u8]) -> i32 {
        strsize(text)
    }
}

/// Ask about `cursor` in the current buffer.
fn with_scan<R>(cursor: Pos, ask: impl FnOnce(Scan<'_, Buf>) -> R) -> R {
    let buffer = Buf::current();
    // Copies: looking for CTRL-C on the way may change the buffer.
    let held = buffer.read();
    let amounts = held.b_cinoptions.clone();
    let (keywords, scopes) = (held.b_p_cinw.get(), held.b_p_cinsd.get());
    let (comments, pairs) = (held.b_p_com.get(), held.b_p_mps.get());
    let keys = if held.b_p_inde.is_set() {
        held.b_p_indk.get()
    } else {
        held.b_p_cink.get()
    };
    drop(held);
    let rules = Rules {
        amounts: &amounts,
        keywords: &keywords,
        scope_declarations: &scopes,
        comments: &comments,
        keys: &keys,
        identifier: ident_chars(),
        word: WordSet(buffer.b_chartab()),
        brackets: bracket_rules(&pairs),
    };
    ask(Scan::new(&buffer, &rules, cursor))
}

/// Parse 'cinoptions' of `buffer`.
///
/// Must be called when 'cinoptions', 'shiftwidth' or 'tabstop' changes: the
/// `s` suffix and most of the defaults are multiples of 'shiftwidth'.
pub fn parse_cino(buffer: Buf) {
    let amounts = Amounts::parse(&buffer.read().b_p_cino.get(), get_sw_value(buffer));
    buffer.edit().b_cinoptions = amounts;
}

/// Whether C indenting is on: `'cindent'` or a non-empty `'indentexpr'`, and
/// not `'paste'`.
pub(crate) fn cindent_on() -> bool {
    !p_paste() && (Buf::current().b_p_cin() != 0 || Buf::current().read().b_p_inde.is_set())
}

/// The indent for the cursor's line, or -1 to leave it alone (inside a raw
/// string).
pub fn get_c_indent() -> c_int {
    let typing = STATE.get() & MODE_INSERT != 0;
    let cursor = Win::current().w_cursor();
    with_scan(cursor, |mut scan| scan.indent(typing)).unwrap_or(-1)
}

/// Whether 'cinkeys' (or 'indentkeys', with 'indentexpr' set) asks for a
/// reindent on `key`; see [`Scan::reindents`].
pub fn in_cinkeys(key: Key, when: When, line_is_empty: bool) -> bool {
    let cursor = Win::current().w_cursor();
    with_scan(cursor, |mut scan| scan.reindents(key, when, line_is_empty))
}

/// Whether `line` starts with a word from 'cinwords'.
pub fn starts_with_cinword(line: &[u8]) -> bool {
    with_scan(Win::current().w_cursor(), |scan| {
        scan.starts_with_keyword(line)
    })
}

/// Find the start of the comment around the cursor, at most `max_lines`
/// above it. A comment in a string does not count.
pub fn find_start_comment(max_lines: c_int) -> Option<Pos> {
    with_scan(Win::current().w_cursor(), |scan| {
        scan.find_start_comment(max_lines)
    })
}

/// Reindent the current line with 'indentexpr' or the C indent.
pub fn do_c_expr_indent() {
    if Buf::current().read().b_p_inde.is_set() {
        fixthisline(Indenter::Expr);
    } else {
        fixthisline(Indenter::C);
    }
}

/// `cindent(lnum)`: what [`get_c_indent`] would answer for line `lnum`, or -1
/// when the line is out of range.
pub fn f_cindent(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let win = Win::current();
    let pos = win.w_cursor();
    let lnum = tv_get_lnum(&args[0]);
    let amount = if lnum >= LineNr::ONE && lnum <= Buf::current().line_count() {
        win.cursor().set_lnum(lnum);
        let amount = VarNumber::from(get_c_indent());
        win.set_w_cursor(pos);
        amount
    } else {
        -1
    };
    result.write_number(amount);
}
