//! The state machine's construction, its parser events and its terminal
//! properties.
//!
//! The parser reports to a [`StateCx`] as its [`ParserHandler`]: printable
//! text through the character-set decoders, controls, escapes, control
//! sequences and control strings to the sibling modules that act on them. An
//! unrecognised sequence goes out to the consumer's fallbacks, which may want
//! the state machine back -- see [`StateCx::with_fallbacks`].
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]

use crate::narrow::as_index;

use crate::encoding::Charset;
use crate::host::{Csi, Fragment, ParserHandler};
use crate::internal::{
    EncodingInstance, KeyEncodingFlags, KeyEncodingStack, MouseProtocol, SavedCursor, StateMode,
    StringScratch,
};
use crate::pen::init_pen;
use crate::types::{CellAttrs, CursorShape, MouseMode, Pen, Pos, Prop, Rect};
use crate::{csi, dcs, selection, text};

use super::{State, StateCx, StateOwned};

/// A leader or intermediate run, of which only a single byte means anything
/// here, so two bytes decide it.
fn two_bytes(bytes: &[u8]) -> [u8; 2] {
    match bytes {
        [] => [0, 0],
        [only] => [*only, 0],
        [first, second, ..] => [*first, *second],
    }
}

/// A pen with every attribute off and both colours unset.
const fn blank_pen() -> Pen {
    Pen {
        fg: crate::color::UNSET,
        bg: crate::color::UNSET,
        uri: 0,
        attrs: CellAttrs::NONE,
    }
}

// ------------------------------------------------------------------ lifetime

impl State {
    /// A state machine for a terminal `rows` by `cols`, with its power-on
    /// settings.
    pub(crate) fn new(rows: i32, cols: i32) -> Self {
        let no_charset = EncodingInstance {
            enc: None,
            data: [0; 16],
        };
        let mut state = State {
            rows,
            cols,
            pos: Pos { row: 0, col: 0 },
            at_phantom: false,
            scrollregion_top: 0,
            scrollregion_bottom: 0,
            scrollregion_left: 0,
            scrollregion_right: 0,
            owned: Box::new(StateOwned::new(rows, cols)),
            mouse_col: 0,
            mouse_row: 0,
            mouse_buttons: 0,
            mouse_mode: MouseMode::None,
            mouse_protocol: MouseProtocol::X10,
            grapheme_buf: [0; 32],
            grapheme_len: 0,
            grapheme_last: 0,
            grapheme_state: 0,
            combine_width: 0,
            combine_pos: Pos { row: -1, col: 0 },
            mode: StateMode::default(),
            encoding: [no_charset; 4],
            encoding_utf8: EncodingInstance {
                enc: Some(Charset::Utf8),
                data: [0; 16],
            },
            gl_set: 0,
            gr_set: 0,
            gsingle_set: 0,
            pen: blank_pen(),
            default_fg: crate::color::UNSET,
            default_bg: crate::color::UNSET,
            colors: [crate::color::UNSET; 16],
            bold_is_highbright: false,
            protected_cell: false,
            saved: SavedCursor {
                pos: Pos { row: 0, col: 0 },
                pen: blank_pen(),
                cursor_visible: false,
                cursor_blink: false,
                cursor_shape: CursorShape::Unset,
            },
            tmp: StringScratch::new(),
            selection_buflen: 0,
            key_encoding_stacks: [(); 2].map(|()| KeyEncodingStack {
                items: [KeyEncodingFlags::default(); 16],
                size: 1,
            }),
        };
        init_pen(&mut state);
        let utf8 = &mut state.encoding_utf8;
        if let Some(charset) = utf8.enc {
            charset.init(&mut utf8.data);
        }
        state
    }
}

// ------------------------------------------------------- the parser's events

impl ParserHandler for StateCx<'_> {
    /// Decodes a run of input bytes through the live character set and prints
    /// the graphemes it yields. Answers how many input bytes were consumed,
    /// which is short of the run when it ends part-way through a sequence.
    fn text(&mut self, bytes: &[u8]) -> Option<usize> {
        // A high bit selects the right-hand set, a single shift overrides
        // both, and any slot designated UTF-8 collapses onto the one shared
        // decoder so that a multi-byte sequence can span calls.
        let lead = bytes.first().copied().unwrap_or(0);
        let slot = if self.gsingle_set != 0 {
            as_index(self.gsingle_set)
        } else if lead & 0x80 == 0 {
            as_index(self.gl_set)
        } else if self.utf8() {
            usize::MAX
        } else {
            as_index(self.gr_set)
        };
        let utf8 = self.encoding_utf8.enc;
        let shared = match self.encoding.get(slot) {
            Some(instance) => instance.enc == utf8,
            None => true,
        };
        let room = if self.gsingle_set != 0 {
            1
        } else {
            self.scratch.len()
        };

        // The decoder writes into the terminal's scratch, which is out of
        // the state machine while the glyphs it decoded are printed.
        let scratch = core::mem::take(&mut self.scratch);
        let instance = if shared {
            &mut self.encoding_utf8
        } else {
            &mut self.encoding[slot]
        };
        let charset = instance.enc.expect("character set without a decoder");
        let (got, eaten) = charset.decode(&mut instance.data, bytes, &mut scratch[..room]);

        // A stateful set may not have seen enough bytes for even one
        // codepoint.
        if got > 0 {
            self.gsingle_set = 0;
            text::print(self, &scratch[..got]);
        }
        self.scratch = scratch;
        Some(eaten)
    }

    fn control(&mut self, control: u8) -> Option<bool> {
        if text::control(self, control) {
            return Some(true);
        }
        let taken = self.with_fallbacks(|fallbacks, _| fallbacks.control(control));
        Some(taken == Some(true))
    }

    fn escape(&mut self, sequence: &[u8]) -> Option<bool> {
        Some(text::escape(self, sequence) != 0)
    }

    fn csi(&mut self, csi: &Csi<'_>) -> Option<bool> {
        let outcome = csi::dispatch(
            self,
            two_bytes(csi.leader),
            csi.args,
            two_bytes(csi.intermed),
            csi.command,
        );
        match outcome {
            csi::Outcome::Handled => Some(true),
            csi::Outcome::Ignored => Some(false),
            csi::Outcome::Unrecognised => {
                let taken = self.with_fallbacks(|fallbacks, _| fallbacks.csi(csi));
                Some(taken == Some(true))
            }
        }
    }

    /// Upstream offers every OSC to the fallback, even the ones it handled
    /// itself, and reports only what the fallback made of it.
    fn osc(&mut self, command: i32, frag: Fragment<'_>) -> Option<bool> {
        selection::osc(self, command, frag);
        let taken = self.with_fallbacks(|fallbacks, state| fallbacks.osc(command, frag, state));
        Some(taken == Some(true))
    }

    fn dcs(&mut self, command: &[u8], frag: Fragment<'_>) -> Option<bool> {
        if dcs::device_control(self, command, frag) {
            return Some(true);
        }
        let taken = self.with_fallbacks(|fallbacks, _| fallbacks.dcs(command, frag));
        Some(taken == Some(true))
    }

    // APC, PM and SOS carry nothing this terminal understands, so each only
    // reaches for its own fallback.
    fn apc(&mut self, frag: Fragment<'_>) -> Option<bool> {
        let taken = self.with_fallbacks(|fallbacks, _| fallbacks.apc(frag));
        Some(taken == Some(true))
    }

    fn pm(&mut self, frag: Fragment<'_>) -> Option<bool> {
        let taken = self.with_fallbacks(|fallbacks, _| fallbacks.pm(frag));
        Some(taken == Some(true))
    }

    fn sos(&mut self, frag: Fragment<'_>) -> Option<bool> {
        let taken = self.with_fallbacks(|fallbacks, _| fallbacks.sos(frag));
        Some(taken == Some(true))
    }

    fn resize(&mut self, rows: i32, cols: i32) -> Option<bool> {
        StateCx::resize(self, rows, cols)
    }
}

// ------------------------------------------------------ terminal properties

impl StateCx<'_> {
    /// Applies a terminal property, offering it to the consumer first, which
    /// may refuse it. Refusal matters most for the alternate screen: the
    /// state must not believe it switched if the screen did not.
    pub(crate) fn set_termprop(&mut self, prop: Prop<'_>) -> bool {
        if !self.offer_termprop(prop) {
            return false;
        }
        match prop {
            Prop::Title(_) | Prop::IconName(_) => {}
            Prop::CursorVisible(on) => self.mode.cursor_visible = on,
            Prop::CursorBlink(on) => self.mode.cursor_blink = on,
            Prop::CursorShape(shape) => self.mode.cursor_shape = shape,
            Prop::Reverse(on) => self.mode.screen = on,
            Prop::AltScreen(on) => {
                self.mode.alt_screen = on;
                self.follow_active_buffer();
                if on {
                    let rect = Rect {
                        start_row: 0,
                        end_row: self.rows,
                        start_col: 0,
                        end_col: self.cols,
                    };
                    self.erase(rect, false);
                }
            }
            Prop::Mouse(mode) => self.mouse_mode = mode,
            Prop::FocusReport(on) => self.mode.report_focus = on,
            Prop::ThemeUpdates(on) => self.mode.theme_updates = on,
            Prop::SyncOutput(on) => self.mode.synchronized_output = on,
        }
        true
    }
}
