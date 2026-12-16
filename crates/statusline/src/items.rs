//! What was read from a format, item by item.

#![forbid(unsafe_code)]

use crate::format::Widths;
use crate::{Click, Highlight, Layer, Run};

/// An item, and where in the text it starts.
#[derive(Debug)]
pub(crate) struct Entry {
    pub(crate) start: usize,
    pub(crate) kind: Kind,
}

#[derive(Debug)]
pub(crate) enum Kind {
    /// Switched off: a highlight in a group that was erased, or a separator or
    /// mark that the group around it has used.
    Off,
    /// Text.
    Text,
    /// An item that had nothing to say.
    Empty,
    /// `%(`.
    Group(Widths),
    /// `%=`: where to put what width is left.
    Separator,
    /// `%<`: where to cut a line that is too long.
    CutHere,
    /// The start of what a `%{%` `%}` gave.
    Expanded,
    /// A highlight.
    Highlight(Layer, Highlight),
    /// `%#(`, with the highlight to go back to.
    Scope(Option<Current>),
    /// The start of a click region.
    Click(Click),
}

/// The highlight that the last `%#Name#` or `%N*` asked for.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Current {
    /// Which item that was.
    pub(crate) at: usize,
    pub(crate) highlight: Highlight,
}

impl Entry {
    /// The highlight this is, unless it is a column's.
    pub(crate) fn named_highlight(&self) -> Option<Highlight> {
        match self.kind {
            Kind::Highlight(Layer::Line | Layer::Combined, highlight) => Some(highlight),
            _ => None,
        }
    }

    pub(crate) fn run(&self) -> Option<Run> {
        match self.kind {
            Kind::Highlight(layer, highlight) => Some(Run {
                start: self.start,
                highlight,
                layer,
            }),
            _ => None,
        }
    }
}
