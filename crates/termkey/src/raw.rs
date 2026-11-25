#![forbid(unsafe_code)]

//! A key as the drivers build it: owned, and filled in a field at a time
//! the way libtermkey's handlers fill theirs. [`Reader`](crate::Reader)
//! turns one into the public [`Key`](crate::Key) on the way out.
//!
//! Ported from libtermkey, Copyright (c) 2007-2011 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libtermkey-LICENSE.txt.

use crate::key::{EventKind, Sym, Utf8};
use crate::report::{Mode, Mouse, Position};

/// What a driver made of the head of the input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Peek {
    /// Nothing this driver recognises.
    None,
    /// A whole key, this many bytes long.
    Key(usize),
    /// The beginning of something more input could complete.
    Again,
}

/// What kind of key it is, and what that kind carries.
#[derive(PartialEq, Eq, Debug)]
pub(crate) enum Body {
    Char {
        codepoint: i32,
        utf8: Utf8,
    },
    Function(u8),
    Sym(Sym),
    Mouse(Mouse),
    Position(Position),
    Mode(Mode),
    /// The control strings: the payload is the reader's saved string.
    Dcs,
    Osc,
    Apc,
    /// The sequence's tail is the reader's held-back bytes.
    UnknownCsi,
}

/// A key under construction.
#[derive(PartialEq, Eq, Debug)]
pub(crate) struct RawKey {
    pub(crate) body: Body,
    /// The modifier bits, as the terminal sent them.
    pub(crate) modifiers: i32,
    pub(crate) event: EventKind,
}

impl RawKey {
    /// The key every read starts from; a driver that answers
    /// [`Peek::Key`] has overwritten its body.
    pub(crate) fn new() -> Self {
        Self {
            body: Body::UnknownCsi,
            modifiers: 0,
            event: EventKind::Press,
        }
    }

    /// Make this a character key with no modifiers.
    pub(crate) fn set_char(&mut self, codepoint: i32, utf8: Utf8) {
        self.body = Body::Char { codepoint, utf8 };
        self.modifiers = 0;
    }
}
