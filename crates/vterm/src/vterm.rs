//! The terminal object: its size, the buffer replies are collected in, and
//! the storage its state machine and screen are built out of.
//!
//! Ported from libvterm, Copyright (c) 2008 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libvterm-LICENSE.txt.

#![forbid(unsafe_code)]

use crate::host::{
    Fallbacks, Glyphs, NoParserHandler, ParserHandler, ScreenHost, SelectionHost, StateHost,
};
use crate::internal::{ParserBlock, TerminalMode};
use crate::output::EscapeSeq;
use crate::pen::{resolve_color, set_palette_color};
use crate::screen::{Screen, ScreenRow};
use crate::state::{State, StateCx};
use crate::types::{Cell, Color, Damage, LineInfo, Pen, Pos, Prop, Rect};
use crate::{mode, parser};

/// The libvterm version this emulator was ported from, which is what it
/// answers a version query (XTVERSION) with.
pub(crate) const VERSION_MAJOR: i32 = 0;
pub(crate) const VERSION_MINOR: i32 = 3;

/// A terminal: the parser, and -- once asked for -- the state machine it
/// drives and the screen that paints.
///
/// Bytes a program wrote go in through [`Terminal::write`]; what the
/// terminal answers comes out of the sink given to
/// [`Terminal::set_output`]; and what there is to draw is reported to the
/// host installed at the layer of its choosing
/// ([`Terminal::set_screen_host`], [`Terminal::set_state_host`],
/// [`Terminal::set_parser_handler`]).
#[derive(Debug)]
pub struct Terminal {
    rows: i32,
    cols: i32,
    pub(crate) mode: TerminalMode,
    pub(crate) parser: ParserBlock,
    pub(crate) inner: Box<TerminalInner>,
}

/// How much room the reply buffer and the text decoder's scratch get.
const BUFFER_SIZE: usize = 4096;

/// A host's reply sink.
pub(crate) type ReplySink = Box<dyn FnMut(&[u8])>;

/// Where replies to the host go.
pub(crate) enum OutputSink {
    /// Nowhere yet: they collect in the terminal's own buffer until it is
    /// full, and a reply that does not fit is dropped whole.
    Buffer,
    /// The host's.
    Host(ReplySink),
}
// By hand: a host's sink is a closure, which has no `Debug`.
impl ::core::fmt::Debug for OutputSink {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        match self {
            Self::Buffer => f.write_str("Buffer"),
            Self::Host(_) => f
                .debug_tuple("Host")
                .field(&format_args!("<closure>"))
                .finish(),
        }
    }
}

/// The terminal's reply channel: what keys, mouse reports and the state
/// machine's answers are written to.
#[derive(Debug)]
pub(crate) struct Output {
    sink: OutputSink,
    buffer: Vec<u8>,
}

impl Output {
    /// Writes a reply back to the host.
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        match &mut self.sink {
            OutputSink::Host(sink) => sink(bytes),
            OutputSink::Buffer => {
                if bytes.len() <= BUFFER_SIZE - self.buffer.len() {
                    self.buffer.extend_from_slice(bytes);
                }
            }
        }
    }
}

/// Who the parser reports to.
pub(crate) enum ParserTarget {
    None,
    /// The terminal's own state machine, once it has one.
    State,
    /// The host's own handler, in place of the state machine.
    Host(Box<dyn ParserHandler>),
}

/// By hand: a handler is not required to be `Debug`.
impl core::fmt::Debug for ParserTarget {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::None => "None",
            Self::State => "State",
            Self::Host(_) => "Host(..)",
        })
    }
}

/// What a terminal owns on the heap.
#[derive(Debug)]
pub(crate) struct TerminalInner {
    pub(crate) output: Output,
    /// Where the text decoder writes codepoints, sized as libvterm's scratch.
    scratch: Box<[u32]>,
    pub(crate) state: Option<Box<State>>,
    pub(crate) screen: Option<Box<Screen>>,
    pub(crate) parser_target: ParserTarget,
    /// The host's answers about text: see [`Glyphs`].
    glyphs: Box<dyn Glyphs>,
}

/// The state machine's view of `inner`, borrowing the mode bits beside it:
/// what every entry point that drives the state machine builds first.
pub(crate) fn state_cx<'a>(
    mode: &'a mut TerminalMode,
    inner: &'a mut TerminalInner,
) -> Option<StateCx<'a>> {
    let TerminalInner {
        output,
        scratch,
        state,
        screen,
        glyphs,
        ..
    } = inner;
    let state = state.as_deref_mut()?;
    Some(StateCx::new(
        state,
        mode,
        output,
        scratch,
        screen.as_deref_mut(),
        &**glyphs,
    ))
}

impl Terminal {
    /// A terminal `rows` by `cols`, with no state machine or screen yet --
    /// those are built on first ask by [`Terminal::obtain_state`] and
    /// [`Terminal::obtain_screen`]. `glyphs` is what it asks about the text it
    /// prints.
    pub fn new(rows: i32, cols: i32, glyphs: Box<dyn Glyphs>) -> Box<Terminal> {
        Box::new(Terminal {
            rows,
            cols,
            mode: TerminalMode::default(),
            parser: ParserBlock::new(),
            inner: Box::new(TerminalInner {
                output: Output {
                    sink: OutputSink::Buffer,
                    buffer: Vec::with_capacity(BUFFER_SIZE),
                },
                scratch: vec![0; BUFFER_SIZE / size_of::<u32>()].into_boxed_slice(),
                state: None,
                screen: None,
                parser_target: ParserTarget::None,
                glyphs,
            }),
        })
    }

    /// The terminal's size, rows first.
    pub fn size(&self) -> (i32, i32) {
        (self.rows, self.cols)
    }

    /// Resizes the terminal, telling the parser's consumer so that it can
    /// move the cursor and the screen contents. A degenerate size is refused.
    pub fn set_size(&mut self, rows: i32, cols: i32) {
        if rows < 1 || cols < 1 {
            return;
        }
        self.rows = rows;
        self.cols = cols;
        match &mut self.inner.parser_target {
            ParserTarget::None => {}
            ParserTarget::Host(handler) => {
                let _ = handler.resize(rows, cols);
            }
            ParserTarget::State => {
                if let Some(mut state) = state_cx(&mut self.mode, &mut self.inner) {
                    let _ = state.resize(rows, cols);
                }
            }
        }
    }

    /// Selects whether input bytes are decoded as UTF-8.
    pub fn set_utf8(&mut self, utf8: bool) {
        self.mode.utf8 = utf8;
    }

    /// Installs where the terminal's replies go: the bytes a real terminal
    /// would send back to the program driving it (key presses, mouse
    /// reports, answers to queries).
    pub fn set_output(&mut self, sink: impl FnMut(&[u8]) + 'static) {
        self.set_output_sink(OutputSink::Host(Box::new(sink)));
    }

    /// [`Terminal::set_output`], for any kind of sink.
    pub(crate) fn set_output_sink(&mut self, sink: OutputSink) {
        self.inner.output.sink = sink;
    }

    /// Has the parser report to `handler` in place of the state machine:
    /// the terminal then only recognises sequences, and what they mean is
    /// the handler's. `None` leaves the parser reporting to nobody.
    pub fn set_parser_handler(&mut self, handler: Option<Box<dyn ParserHandler>>) {
        self.inner.parser_target = handler.map_or(ParserTarget::None, ParserTarget::Host);
    }

    /// Has the state machine paint through `host` in place of the
    /// terminal's own screen: see [`StateHost`].
    pub fn set_state_host(&mut self, host: Option<Box<dyn StateHost>>) {
        self.ensure_state().set_host(host);
    }

    /// Returns the state machine to its power-on settings (`hard`) or to
    /// what a soft reset (DECSTR) leaves, creating it if need be.
    pub fn state_reset(&mut self, hard: bool) {
        self.ensure_state();
        if let Some(mut state) = self.state_cx() {
            mode::reset(&mut state, hard);
        }
    }

    /// Where the cursor is; the origin before there is a state machine.
    pub fn cursor_pos(&self) -> Pos {
        self.inner
            .state
            .as_deref()
            .map_or(Pos { row: 0, col: 0 }, |state| state.pos)
    }

    /// The double-width, double-height and continuation marks of `row`.
    pub fn line_info(&self, row: i32) -> Option<LineInfo> {
        let state = self.inner.state.as_deref()?;
        state.lineinfo().get(usize::try_from(row).ok()?).copied()
    }

    /// The pen text is being drawn with.
    pub fn pen(&self) -> Option<&Pen> {
        self.inner.state.as_deref().map(|state| &state.pen)
    }

    /// Whether a bold colour from the low eight is drawn as its bright
    /// counterpart.
    pub fn set_bold_highbright(&mut self, on: bool) {
        self.ensure_state().bold_is_highbright = on;
    }

    /// Feeds the terminal bytes a program wrote for it. The parser reports
    /// what it recognises to its consumer -- the state machine, once there
    /// is one -- before this returns.
    pub fn write(&mut self, bytes: &[u8]) {
        let Terminal {
            mode,
            parser,
            inner,
            ..
        } = self;
        let utf8 = mode.utf8;
        match &mut inner.parser_target {
            ParserTarget::None => parser::write(parser, utf8, bytes, &mut NoParserHandler),
            ParserTarget::Host(handler) => parser::write(parser, utf8, bytes, &mut **handler),
            ParserTarget::State => match state_cx(mode, inner) {
                Some(mut state) => parser::write(parser, utf8, bytes, &mut state),
                None => parser::write(parser, utf8, bytes, &mut NoParserHandler),
            },
        }
    }

    /// Builds the terminal's state machine and wires it to the parser, if
    /// that has not happened yet. A terminal that never asks stays a bare
    /// parser.
    pub fn obtain_state(&mut self) {
        self.ensure_state();
    }

    /// Builds the terminal's screen and installs it as the state machine's
    /// consumer (building that too), if that has not happened yet.
    pub fn obtain_screen(&mut self) {
        self.ensure_screen();
    }

    /// Whether the screen reflows its lines when the terminal is resized.
    pub fn set_reflow(&mut self, reflow: bool) {
        self.ensure_screen().enable_reflow(reflow);
    }

    /// The state machine, created and wired to the parser on first ask.
    pub(crate) fn ensure_state(&mut self) -> &mut State {
        if self.inner.state.is_none() {
            let state = State::new(self.rows, self.cols);
            self.inner.state = Some(Box::new(state));
            self.inner.parser_target = ParserTarget::State;
        }
        self.inner
            .state
            .as_deref_mut()
            .expect("the state machine was just made")
    }

    /// The screen, created on first ask and installed as the state machine's
    /// consumer.
    pub(crate) fn ensure_screen(&mut self) -> &mut Screen {
        if self.inner.screen.is_none() {
            let screen = Screen::new(self.rows, self.cols);
            self.inner.screen = Some(Box::new(screen));
            self.ensure_state().attach_screen();
        }
        self.inner
            .screen
            .as_deref_mut()
            .expect("the screen was just made")
    }

    /// The state machine's view of this terminal, once it has a state
    /// machine.
    pub(crate) fn state_cx(&mut self) -> Option<StateCx<'_>> {
        state_cx(&mut self.mode, &mut self.inner)
    }

    /// The terminal's screen, if it has one.
    pub(crate) fn screen_mut(&mut self) -> Option<&mut Screen> {
        self.inner.screen.as_deref_mut()
    }

    /// Writes a reply back to the host.
    pub(crate) fn push_output(&mut self, bytes: &[u8]) {
        self.inner.output.push(bytes);
    }

    /// Writes a reply built by an encoder, if it built one.
    pub(crate) fn send(&mut self, report: Option<EscapeSeq>) {
        if let Some(bytes) = report.as_ref().and_then(EscapeSeq::finish) {
            self.push_output(bytes);
        }
    }

    /// Returns the screen and the state machine to their power-on settings,
    /// repainting through the screen.
    pub fn screen_reset(&mut self, hard: bool) {
        if let Some(screen) = self.screen_mut() {
            screen.discard_damage();
        }
        if let Some(mut state) = self.state_cx() {
            mode::reset(&mut state, hard);
        }
        if let Some(screen) = self.screen_mut() {
            screen.flush_damage();
        }
    }
}

// ------------------------------------------------- the front for the editor

impl Terminal {
    /// Allocates the screen's alternate buffer, at the terminal's size.
    pub fn screen_enable_altscreen(&mut self) {
        let (rows, cols) = self.size();
        if let Some(screen) = self.screen_mut() {
            screen.enable_altscreen(rows, cols);
        }
    }

    /// Installs what the screen reports to.
    pub fn set_screen_host(&mut self, host: Box<dyn ScreenHost>) {
        self.ensure_screen().set_host(Some(host));
    }

    /// Installs what the state machine offers the sequences it does not
    /// recognise to; `None` has it drop them.
    pub fn set_fallbacks(&mut self, fallbacks: Option<Box<dyn Fallbacks>>) {
        self.ensure_state().set_fallbacks(fallbacks);
    }

    /// Installs OSC 52 handling, decoding through a staging buffer of
    /// `buflen` bytes.
    pub fn set_selection_host(&mut self, host: Box<dyn SelectionHost>, buflen: usize) {
        self.ensure_state().set_selection(Some(host), buflen);
    }

    /// Hands the screen's host everything held back by the merge level.
    pub fn flush_damage(&mut self) {
        if let Some(screen) = self.screen_mut() {
            screen.flush_damage();
        }
    }

    /// Changes how the screen batches damage.
    pub fn set_damage_merge(&mut self, size: Damage) {
        if let Some(screen) = self.screen_mut() {
            screen.set_damage_merge(size);
        }
    }

    /// The screen's cell at `pos` as a host draws it; `None` outside the
    /// screen, or before there is one.
    pub fn cell(&self, pos: Pos) -> Option<Cell> {
        self.inner.screen.as_deref()?.export_cell(pos)
    }

    /// Row `row` of the screen, to read cells out of; `None` outside it or
    /// before there is a screen.
    pub fn screen_row(&self, row: i32) -> Option<ScreenRow<'_>> {
        self.inner.screen.as_deref()?.row(row)
    }

    /// Repaints one of the sixteen ANSI palette slots.
    pub fn set_palette_color(&mut self, index: i32, color: Color) {
        set_palette_color(self.ensure_state(), index, color);
    }

    /// `color` as the palette resolves it, with neither default mark: the
    /// literal colour a palette slot holds, or `color` itself if it was
    /// literal already. Resolves one step, so a slot the host repainted
    /// with another slot's number answers that number.
    pub fn resolve_color(&mut self, color: Color) -> Color {
        resolve_color(self.ensure_state(), color)
    }

    /// Applies a terminal property; false if the screen refused it.
    pub fn set_termprop(&mut self, prop: Prop<'_>) -> bool {
        self.ensure_state();
        self.state_cx()
            .is_some_and(|mut state| state.set_termprop(prop))
    }

    /// Sets what a primary device attributes query (DA1, `CSI c`) is answered
    /// with: `attr` is the parameters between `CSI ?` and `c`, `61;22;52`
    /// until a host says otherwise. An answer too long for a reply is not
    /// sent at all.
    pub fn set_primary_device_attr(&mut self, attr: &[u8]) {
        self.ensure_state().owned.primary_device_attr = attr.to_vec();
    }

    /// Tells the child whether its window has focus, if it asked to hear.
    pub fn focus(&mut self, focused: bool) {
        if let Some(mut state) = self.state_cx() {
            state.report_focus(if focused { b'I' } else { b'O' });
        }
    }
}

/// The two primitives a scroll can be driven out of, for a consumer that
/// does not take the whole scroll itself.
pub(crate) trait ScrollTarget {
    /// Moves the cells of `src` to `dest`.
    fn move_rect(&mut self, dest: Rect, src: Rect);
    /// Blanks `rect`.
    fn erase(&mut self, rect: Rect);
}

/// The two rectangles a scroll moves between, or `None` when the shift is at
/// least as large as the rectangle and nothing survives it.
fn scroll_split(rect: Rect, downward: i32, rightward: i32) -> Option<(Rect, Rect)> {
    if downward.abs() >= rect.end_row - rect.start_row
        || rightward.abs() >= rect.end_col - rect.start_col
    {
        return None;
    }
    let (dest_cols, src_cols) = if rightward >= 0 {
        (
            rect.start_col..rect.end_col - rightward,
            rect.start_col + rightward..rect.end_col,
        )
    } else {
        (
            rect.start_col - rightward..rect.end_col,
            rect.start_col..rect.end_col + rightward,
        )
    };
    let (dest_rows, src_rows) = if downward >= 0 {
        (
            rect.start_row..rect.end_row - downward,
            rect.start_row + downward..rect.end_row,
        )
    } else {
        (
            rect.start_row - downward..rect.end_row,
            rect.start_row..rect.end_row + downward,
        )
    };
    let dest = Rect {
        start_row: dest_rows.start,
        end_row: dest_rows.end,
        start_col: dest_cols.start,
        end_col: dest_cols.end,
    };
    let src = Rect {
        start_row: src_rows.start,
        end_row: src_rows.end,
        start_col: src_cols.start,
        end_col: src_cols.end,
    };
    Some((dest, src))
}

/// The part of `rect` the scroll leaves behind, which has to be erased.
fn scroll_vacated(mut rect: Rect, downward: i32, rightward: i32) -> Rect {
    if downward > 0 {
        rect.start_row = rect.end_row - downward;
    } else if downward < 0 {
        rect.end_row = rect.start_row - downward;
    }
    if rightward > 0 {
        rect.start_col = rect.end_col - rightward;
    } else if rightward < 0 {
        rect.end_col = rect.start_col - rightward;
    }
    rect
}

/// Drives a scroll out of a consumer's move and erase primitives.
pub(crate) fn scroll_rect(
    rect: Rect,
    downward: i32,
    rightward: i32,
    target: &mut impl ScrollTarget,
) {
    let Some((dest, src)) = scroll_split(rect, downward, rightward) else {
        target.erase(rect);
        return;
    };
    target.move_rect(dest, src);
    target.erase(scroll_vacated(rect, downward, rightward));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(start_row: i32, end_row: i32, start_col: i32, end_col: i32) -> Rect {
        Rect {
            start_row,
            end_row,
            start_col,
            end_col,
        }
    }

    #[test]
    fn a_shift_as_large_as_the_rectangle_leaves_nothing_to_move() {
        let whole = rect(0, 4, 0, 8);
        assert_eq!(scroll_split(whole, 4, 0), None);
        assert_eq!(scroll_split(whole, -9, 0), None);
        assert_eq!(scroll_split(whole, 0, 8), None);
        assert!(scroll_split(whole, 3, 0).is_some());
    }

    #[test]
    fn scrolling_up_moves_the_lower_rows_over_the_upper_ones() {
        let (dest, src) = scroll_split(rect(0, 4, 0, 8), 1, 0).unwrap();
        assert_eq!(dest, rect(0, 3, 0, 8));
        assert_eq!(src, rect(1, 4, 0, 8));
        assert_eq!(scroll_vacated(rect(0, 4, 0, 8), 1, 0), rect(3, 4, 0, 8));
    }

    #[test]
    fn scrolling_down_and_right_moves_the_other_way() {
        let (dest, src) = scroll_split(rect(0, 4, 0, 8), -1, -2).unwrap();
        assert_eq!(dest, rect(1, 4, 2, 8));
        assert_eq!(src, rect(0, 3, 0, 6));
        assert_eq!(scroll_vacated(rect(0, 4, 0, 8), -1, -2), rect(0, 1, 0, 2));
    }

    /// A terminal with a screen, `rows` by `cols`, set up as `:terminal`
    /// sets up its own.
    fn screen_term(rows: i32, cols: i32) -> Box<Terminal> {
        let mut vt = Terminal::new(rows, cols, Box::new(crate::host::PlainGlyphs));
        vt.set_utf8(true);
        vt.ensure_screen();
        vt.screen_enable_altscreen();
        vt.ensure_screen().enable_reflow(true);
        vt.screen_reset(true);
        vt
    }

    #[test]
    fn a_cursor_saved_below_a_shrunk_screen_is_restored_onto_it() {
        let mut vt = screen_term(12, 20);
        vt.write(b"\x1b[12;20H\x1b7");
        vt.set_size(5, 10);
        vt.write(b"\x1b8x");
        let pos = vt.ensure_state().pos;
        assert_eq!((pos.row, pos.col), (4, 9));
    }

    #[test]
    fn a_margin_left_past_a_shrunk_screen_drops_the_region() {
        let mut vt = screen_term(12, 66);
        vt.write(b"\x1b[7r");
        vt.set_size(4, 81);
        vt.write(&[b'x'; 400]);
        let state = vt.ensure_state();
        assert_eq!((state.scrollregion_top, state.scrollregion_bottom), (0, -1));

        let mut vt = screen_term(4, 20);
        vt.write(b"\x1b[?69h\x1b[15s");
        vt.set_size(4, 10);
        vt.write(&[b'x'; 100]);
        let state = vt.ensure_state();
        assert_eq!((state.scrollregion_left, state.scrollregion_right), (0, -1));
    }
}
