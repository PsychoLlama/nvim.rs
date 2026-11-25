//! The Vim script expression parser, as the editor uses it.
//!
//! The parser is the `vimlexpr` crate (`crates/vimlexpr`), which knows no
//! editor: it reads an expression into a tree and a highlight log and
//! evaluates nothing. (The interpreter does not use it; `eval/` parses and
//! evaluates in one pass.) Its two users are `nvim_parse_expression()` and
//! the colouring of an expression typed at `<C-r>=`, and both name it
//! through here.
//!
//! What the crate leaves to an editor is its messages. A parse error is a
//! msgid, which [`error_message`] translates, and the one thing the parser
//! says out loud -- `E474` for a `"\<Char->"` escape with no number -- is
//! a list of positions on the tree, which [`parse`] says.
//!
//! The highlight groups the parser names are defined by
//! `highlight_group/defaults.rs`, whose tests check that it has every one.

#![forbid(unsafe_code)]

pub use ::vimlexpr::{
    AssignOp, Ast, Group, Highlight, Input, Node, NodeId, NodeKind, ParseError, ParseFlags,
};

use crate::message::{E_INVARG, emsg};
use crate::os::cshim::{gettext, gettext_template};

/// Parse one expression out of `input`: [`Input::parse`], with the `E474`
/// upstream's parser says for each `<Char->` escape it cannot read.
///
/// Upstream says it from inside the string decoder; the parse emits nothing
/// else, so saying them once it is over is the same sequence of messages.
pub(crate) fn parse<'a>(input: &mut Input<'a>, flags: ParseFlags) -> Ast<'a> {
    let ast = input.parse(flags);
    for _ in ast.bad_key_escapes() {
        emsg(gettext(E_INVARG));
    }
    ast
}

/// A parse error's message in the current language, its `%.*s` (where the
/// rest of the line goes) left in place.
pub(crate) fn error_message(error: &ParseError<'_>) -> &'static str {
    gettext_template(error.message).unwrap_or(error.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With no catalogue loaded a message is its own msgid, placeholder and
    /// all: `nvim_parse_expression()` reports it unfilled, beside the text
    /// it stands for.
    #[test]
    fn an_untranslated_error_is_its_msgid() {
        let mut input = Input::new("1 +");
        let ast = input.parse(ParseFlags::NONE);
        let error = ast.error().expect("an operand is missing");
        assert_eq!(error_message(error), "E15: Expected value, got EOC: %.*s");
        // The error is past the end of the only line.
        assert_eq!(error.arg, None);
    }
}
