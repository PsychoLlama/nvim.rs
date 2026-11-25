//! Saying what a pattern compile refused.
//!
//! The compilers answer a [`CompileError`]; [`super::vim_regcomp_ext`] is
//! the one place that says it, once, and then tells its caller what kind of
//! refusal went out ([`Refused`]). The texts are the engines' crate's, each
//! written once there, and translated here: the literals are the message
//! ids.

#![forbid(unsafe_code)]

use ::regexp::{CompileError, Engine};

use crate::message_fmt::emsg_text;
use crate::tr;

/// What a pattern a compile refused was told; whatever there was to say has
/// been said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// The message blamed the pattern.
    Invalid,
    /// The message did not blame the pattern (`\%#=` misplaced, one of the
    /// NFA engine's operator complaints), or the NFA engine declined without
    /// one. A search says "E383: Invalid search string" after it.
    Unexplained,
}

/// The refusal's message, translated; empty for one that has none.
fn text(err: CompileError) -> String {
    ::regexp::render_error!(err, tr)
}

/// Put the message out, if the refusal has one.
pub(super) fn report(err: &CompileError) {
    match *err {
        CompileError::Declined => {}
        CompileError::RepetitionLimits(spelled) => {
            report(&CompileError::BraceSyntax(spelled));
            emsg_text(tr!("E870: (NFA regexp) Error reading repetition limits"));
        }
        err => {
            emsg_text(text(err));
        }
    }
}

/// What `engine`'s caller is told once the refusal has been said.
pub(super) fn refused(err: &CompileError, engine: Engine) -> Refused {
    if err.blames_pattern(engine) {
        Refused::Invalid
    } else {
        Refused::Unexplained
    }
}
