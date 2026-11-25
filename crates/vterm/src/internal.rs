#![forbid(unsafe_code)]

//! What the terminal keeps to itself: the cells as the screen stores them,
//! the mode flags, the saved cursor, the parser's block and the scratch a
//! control string is gathered in.

// These are libvterm's types, Copyright (c) 2008 Paul Evans, under the MIT
// license; the notice is reproduced in licenses/libvterm-LICENSE.txt.
use crate::encoding::Charset;
use crate::host::Glyph;
use crate::parser::ParserState;
use crate::types::{CellAttrs, Color, CursorShape, Pen, Pos, SelectionMask};

/// One cell as the screen stores it: its glyph (0 for a blank,
/// [`SCHAR_CONTINUATION`](crate::cell::SCHAR_CONTINUATION) behind a
/// double-width one) and the pen it was drawn with.
#[derive(Copy, Clone, Debug)]
pub(crate) struct ScreenCell {
    pub(crate) schar: Glyph,
    pub(crate) pen: ScreenPen,
}

/// The pen a stored cell was drawn with. Its attributes also carry the
/// cell's protected mark, which a reported cell does not.
#[derive(Copy, Clone, Debug)]
pub(crate) struct ScreenPen {
    pub(crate) fg: Color,
    pub(crate) bg: Color,
    pub(crate) uri: i32,
    pub(crate) attrs: CellAttrs,
}

/// One character-set slot: which set, and the scratch its decoder keeps
/// between calls.
#[derive(Copy, Clone, Debug)]
pub(crate) struct EncodingInstance {
    pub(crate) enc: Option<Charset>,
    pub(crate) data: [u8; 16],
}

/// The kitty keyboard protocol's progressive-enhancement flags.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct KeyEncodingFlags {
    pub(crate) disambiguate: bool,
    pub(crate) report_events: bool,
    pub(crate) report_alternate: bool,
    pub(crate) report_all_keys: bool,
    pub(crate) report_associated: bool,
}

/// The stack those flags are pushed on and popped off; each screen buffer
/// has its own.
#[derive(Debug)]
pub(crate) struct KeyEncodingStack {
    pub(crate) items: [KeyEncodingFlags; 16],
    pub(crate) size: u8,
}

/// The state machine's modes.
#[derive(Clone, Debug, Default)]
pub(crate) struct StateMode {
    /// DECKPAM: the keypad sends application sequences.
    pub(crate) keypad: bool,
    /// DECCKM: the cursor keys send application sequences.
    pub(crate) cursor: bool,
    /// DECAWM.
    pub(crate) autowrap: bool,
    /// IRM.
    pub(crate) insert: bool,
    /// LNM.
    pub(crate) newline: bool,
    pub(crate) cursor_visible: bool,
    pub(crate) cursor_blink: bool,
    pub(crate) cursor_shape: CursorShape,
    pub(crate) alt_screen: bool,
    /// DECOM.
    pub(crate) origin: bool,
    /// DECSCNM: the whole screen in reverse video.
    pub(crate) screen: bool,
    /// DECLRMM.
    pub(crate) leftrightmargin: bool,
    pub(crate) bracketpaste: bool,
    pub(crate) report_focus: bool,
    pub(crate) theme_updates: bool,
    pub(crate) synchronized_output: bool,
}

/// How pointer events are encoded on the wire.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub(crate) enum MouseProtocol {
    #[default]
    X10,
    /// X10 with the three bytes UTF-8 encoded, lifting the 223-column
    /// ceiling.
    Utf8,
    /// Decimal fields plus a final `M`/`m` distinguishing press from
    /// release.
    Sgr,
    /// rxvt's decimal variant, which cannot distinguish which button was
    /// released.
    Rxvt,
}

/// What DECSC saved for DECRC to put back.
#[derive(Debug)]
pub(crate) struct SavedCursor {
    pub(crate) pos: Pos,
    pub(crate) pen: Pen,
    pub(crate) cursor_visible: bool,
    pub(crate) cursor_blink: bool,
    pub(crate) cursor_shape: CursorShape,
}

/// How far an OSC 52 has been read.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum SelectionState {
    /// Reading the selection names.
    Initial = 0,
    /// Past the `;` that ends them.
    Selected = 1,
    /// It was a query.
    Query = 2,
    /// It is a write, and none of it has been handed on yet.
    SetInitial = 3,
    /// It is a write, part-way through.
    Set = 4,
    /// It was malformed; the rest is dropped.
    Invalid = 5,
}

/// What a control string being read in pieces has got to: an OSC 52's
/// progress, or -- in the same first four bytes, as libvterm's union had it
/// -- a DECRQSS request's name. Only one of the two is ever part-way
/// through, and each sets its bytes on its string's first fragment before it
/// reads them back.
#[derive(Copy, Clone, Debug)]
pub(crate) struct StringScratch {
    /// The selections named so far: [`SelectionMask::bits`].
    mask: u16,
    /// A [`SelectionState`], or the third byte of a DECRQSS request.
    state: u8,
    /// The fourth byte of a DECRQSS request; the selection decoder has no
    /// use for it.
    request_tail: u8,
    /// The base64 digits of an unfinished group: their count in the top
    /// byte, their bits below.
    pub(crate) recvpartial: u32,
}

impl StringScratch {
    pub(crate) const fn new() -> Self {
        StringScratch {
            mask: 0,
            state: 0,
            request_tail: 0,
            recvpartial: 0,
        }
    }

    /// The selections an OSC 52 has named so far.
    pub(crate) const fn mask(&self) -> SelectionMask {
        SelectionMask::from_bits(self.mask)
    }

    pub(crate) const fn set_mask(&mut self, mask: SelectionMask) {
        self.mask = mask.bits();
    }

    /// How far the OSC 52 decoder has got. Read only after
    /// [`StringScratch::set_selection_state`] in the same string, so the
    /// fallback arm is never the answer.
    pub(crate) const fn selection_state(&self) -> SelectionState {
        match self.state {
            0 => SelectionState::Initial,
            1 => SelectionState::Selected,
            2 => SelectionState::Query,
            3 => SelectionState::SetInitial,
            4 => SelectionState::Set,
            _ => SelectionState::Invalid,
        }
    }

    pub(crate) const fn set_selection_state(&mut self, state: SelectionState) {
        self.state = state as u8;
    }

    /// The bytes of a DECRQSS request gathered so far, NUL-terminated.
    pub(crate) const fn decrqss(&self) -> [u8; 4] {
        let [low, high] = self.mask.to_ne_bytes();
        [low, high, self.state, self.request_tail]
    }

    pub(crate) const fn set_decrqss(&mut self, request: [u8; 4]) {
        self.mask = u16::from_ne_bytes([request[0], request[1]]);
        self.state = request[2];
        self.request_tail = request[3];
    }

    /// The shared bytes as the selection decoder numbers them, whoever
    /// wrote them last: the mask's bits and the state's number.
    #[cfg(test)]
    pub(crate) const fn raw_selection(&self) -> (u16, u8) {
        (self.mask, self.state)
    }
}

/// The terminal's own modes, which the parser and the state machine share.
#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct TerminalMode {
    /// Input is decoded as UTF-8.
    pub(crate) utf8: bool,
    /// C1 controls are sent as single bytes (S8C1T).
    pub(crate) ctrl8bit: bool,
}

/// What the parser remembers between writes.
#[derive(Clone, Debug)]
pub(crate) struct ParserBlock {
    pub(crate) state: ParserState,
    /// An ESC has been read and what follows it has not.
    pub(crate) in_esc: bool,
    pub(crate) intermedlen: i32,
    pub(crate) intermed: [u8; 16],
    pub(crate) v: ParserScratch,
    pub(crate) string_initial: bool,
    pub(crate) emit_nul: bool,
}

impl ParserBlock {
    pub(crate) const fn new() -> Self {
        ParserBlock {
            state: ParserState::Normal,
            in_esc: false,
            intermedlen: 0,
            intermed: [0; 16],
            v: ParserScratch {
                leaderlen: 0,
                leader: [0; 16],
                argi: 0,
                args: [0; 32],
            },
            string_initial: false,
            emit_nul: false,
        }
    }
}

/// What the parser has gathered of the sequence in progress.
///
/// libvterm kept this as a union of three views; they overlap the same way
/// here, as one struct. A control sequence uses all of it: the private
/// marker bytes (`leader`, `leaderlen` of them), then the parameters. An OSC
/// keeps its command number in `leaderlen`; a DCS keeps its command bytes in
/// `leader` and their count in `leaderlen`.
#[derive(Clone, Debug)]
pub(crate) struct ParserScratch {
    pub(crate) leaderlen: i32,
    pub(crate) leader: [u8; 16],
    pub(crate) argi: i32,
    pub(crate) args: [i64; 32],
}
