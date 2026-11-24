//! A terminal under the sweep: how a case builds one, feeds it, and reads
//! everything it can answer back out.

#![forbid(unsafe_code)]

use core::ffi::c_int;
use std::rc::Rc;

use crate::host::GlyphTable;
use crate::screen::ZERO_SCREEN_CELL;
use crate::types::{VTerm, VTermDamageSize, VTermPos, VTermState};

use super::hosts::{
    FallbackRecorder, ParserRecorder, Recording, ScreenRecorder, SelectionRecorder, StateRecorder,
};
use super::sig::{cell_sig, esc, line_info_sig, parser_sig, pending_sig, state_sig};

pub(super) const ESC: &str = "\x1b";
pub(super) const CSI: &str = "\x1b[";
pub(super) const ST: &str = "\x1b\\";
pub(super) const BEL: &str = "\x07";

/// Joins byte strings of any spelling (`&str`, `b"…"`, `Vec<u8>`) into one
/// `Vec<u8>`: an input is bytes, and most of its pieces are easier to read
/// as text.
macro_rules! cat {
    ($($part:expr),* $(,)?) => {{
        let mut joined: Vec<u8> = Vec::new();
        $( joined.extend_from_slice(AsRef::<[u8]>::as_ref(&$part)); )*
        joined
    }};
}
pub(super) use cat;

/// Which layer of the terminal a case installs its hosts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Layer {
    /// The parser alone: sequences are recognised, not acted on.
    Parser,
    /// The state machine, painting through the sweep's own host.
    State,
    /// The state machine and the terminal's own screen.
    Screen,
}

/// How a case wants its terminal set up.
#[derive(Clone, Debug)]
pub(super) struct Setup {
    layer: Layer,
    rows: c_int,
    cols: c_int,
    utf8: bool,
    fallbacks: bool,
    selection: Option<usize>,
    altscreen: bool,
    reflow: Option<bool>,
    damage: Option<VTermDamageSize>,
    want_moverect: bool,
}

impl Setup {
    const fn on(layer: Layer) -> Self {
        Setup {
            layer,
            rows: 6,
            cols: 20,
            utf8: true,
            fallbacks: false,
            selection: None,
            altscreen: false,
            reflow: None,
            damage: None,
            want_moverect: false,
        }
    }
    pub(super) const fn parser() -> Self {
        Self::on(Layer::Parser)
    }
    pub(super) const fn state() -> Self {
        Self::on(Layer::State)
    }
    pub(super) const fn screen() -> Self {
        Self::on(Layer::Screen)
    }
    pub(super) const fn size(mut self, rows: c_int, cols: c_int) -> Self {
        self.rows = rows;
        self.cols = cols;
        self
    }
    pub(super) const fn utf8(mut self, utf8: bool) -> Self {
        self.utf8 = utf8;
        self
    }
    /// Offers unrecognised sequences to the sweep's fallbacks.
    pub(super) const fn fallbacks(mut self) -> Self {
        self.fallbacks = true;
        self
    }
    /// Installs OSC 52 handling with a staging buffer of `buflen` bytes.
    pub(super) const fn selection(mut self, buflen: usize) -> Self {
        self.selection = Some(buflen);
        self
    }
    pub(super) const fn altscreen(mut self, enabled: bool) -> Self {
        self.altscreen = enabled;
        self
    }
    pub(super) const fn reflow(mut self, reflow: bool) -> Self {
        self.reflow = Some(reflow);
        self
    }
    pub(super) const fn damage(mut self, merge: VTermDamageSize) -> Self {
        self.damage = Some(merge);
        self
    }
    pub(super) const fn want_moverect(mut self, want: bool) -> Self {
        self.want_moverect = want;
        self
    }
}

/// The staging buffer OSC 52 gets unless a case says otherwise.
pub(super) const SELECTION_BUFFER: usize = 128;

/// How an input is cut across `input_write` calls. A parser that keeps no
/// state it should not answers the same for every cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Split {
    Whole,
    Bytes,
    Half,
    Edges,
}

impl Split {
    pub(super) const ALL: [Split; 4] = [Split::Whole, Split::Bytes, Split::Half, Split::Edges];

    pub(super) const fn name(self) -> &'static str {
        match self {
            Split::Whole => "whole",
            Split::Bytes => "bytes",
            Split::Half => "half",
            Split::Edges => "edges",
        }
    }
}

/// A terminal and the recorder its hosts write to.
#[derive(Debug)]
pub(super) struct Term {
    pub(super) vt: Box<VTerm>,
    /// The size the grid is read at: the terminal's, kept by the case.
    pub(super) rows: c_int,
    pub(super) cols: c_int,
    pub(super) rec: Recording,
    glyphs: Rc<GlyphTable>,
}

impl Term {
    /// A fresh terminal. What setting it up reported (the pen reset on
    /// installing a state host, the repaint of a reset) is forgotten, so a
    /// row holds only what its case did.
    pub(super) fn new(setup: Setup) -> Term {
        let glyphs = GlyphTable::shared();
        let rec = Recording::new(Rc::clone(&glyphs), setup.want_moverect);
        let mut vt = VTerm::new(setup.rows, setup.cols, Box::new(Rc::clone(&glyphs)));
        vt.set_utf8(setup.utf8);
        let replies = rec.clone();
        vt.set_output(move |bytes| replies.reply(bytes));
        match setup.layer {
            Layer::Parser => {
                vt.set_parser_handler(Some(Box::new(ParserRecorder(rec.clone()))));
            }
            Layer::State => {
                vt.set_state_host(Some(Box::new(StateRecorder(rec.clone()))));
                if setup.fallbacks {
                    vt.set_fallbacks(Some(Box::new(FallbackRecorder(rec.clone()))));
                }
                if let Some(buflen) = setup.selection {
                    vt.set_selection_host(Box::new(SelectionRecorder(rec.clone())), buflen);
                }
                vt.state_reset(true);
            }
            Layer::Screen => {
                vt.obtain_screen();
                if setup.altscreen {
                    vt.screen_enable_altscreen();
                }
                if let Some(reflow) = setup.reflow {
                    vt.obtain_screen().enable_reflow(reflow);
                }
                vt.set_screen_host(Box::new(ScreenRecorder(rec.clone())));
                if let Some(buflen) = setup.selection {
                    vt.set_selection_host(Box::new(SelectionRecorder(rec.clone())), buflen);
                }
                vt.screen_reset(true);
                if let Some(merge) = setup.damage {
                    // The field, not `set_damage_merge`: that flushes first,
                    // and the first implementation could only assign.
                    vt.obtain_screen().damage_merge = merge;
                }
            }
        }
        rec.clear();
        Term {
            vt,
            rows: setup.rows,
            cols: setup.cols,
            rec,
            glyphs,
        }
    }

    /// Feeds `bytes` in one call; answers how many it took, which is all of
    /// them.
    pub(super) fn write(&mut self, bytes: impl AsRef<[u8]>) -> usize {
        let bytes = bytes.as_ref();
        self.vt.input_write(bytes);
        bytes.len()
    }

    /// Feeds `bytes` cut as `split` says. An empty piece is still a call.
    pub(super) fn write_split(&mut self, bytes: impl AsRef<[u8]>, split: Split) -> usize {
        let bytes = bytes.as_ref();
        if bytes.len() < 2 {
            return self.write(bytes);
        }
        match split {
            Split::Whole => {
                self.write(bytes);
            }
            Split::Bytes => {
                for byte in bytes {
                    self.write([*byte]);
                }
            }
            Split::Half => {
                let (head, tail) = bytes.split_at(bytes.len() / 2);
                self.write(head);
                self.write(tail);
            }
            Split::Edges => {
                let last = bytes.len() - 1;
                self.write(&bytes[..1]);
                self.write(&bytes[1..last]);
                self.write(&bytes[last..]);
            }
        }
        bytes.len()
    }

    /// Forgets the events and replies so far: what a case does once it has
    /// brought the terminal to where its question starts.
    pub(super) fn forget(&mut self) {
        self.rec.clear();
    }

    /// Resizes the terminal, and reads the grid at the new size from here on.
    pub(super) fn set_size(&mut self, rows: c_int, cols: c_int) {
        self.vt.set_size(rows, cols);
        self.rows = rows;
        self.cols = cols;
    }

    /// How many lines the host's scrollback holds.
    pub(super) fn scrollback_len(&self) -> usize {
        self.rec.with(|recorder| recorder.scrollback.len())
    }

    pub(super) fn state(&self) -> &VTermState {
        self.vt
            .inner
            .state
            .as_deref()
            .expect("the case set up a state machine")
    }

    pub(super) fn events(&self) -> Vec<String> {
        self.rec.with(|recorder| recorder.events.clone())
    }

    pub(super) fn output(&self) -> Vec<u8> {
        self.rec.with(|recorder| recorder.output.clone())
    }

    pub(super) fn state_sig(&self) -> String {
        state_sig(self.state())
    }

    pub(super) fn parser_sig(&self) -> String {
        parser_sig(&self.vt.parser)
    }

    pub(super) fn pending_sig(&self) -> String {
        let screen = self.vt.inner.screen.as_deref();
        pending_sig(screen.expect("the case set up a screen"))
    }

    /// The whole grid, run-length encoded per row behind the row's line
    /// marks. Complete: nothing is summarised away, and a mostly blank row
    /// is two runs.
    pub(super) fn grid_sig(&self) -> String {
        let mut rows = Vec::new();
        let mut cell = ZERO_SCREEN_CELL;
        for row in 0..self.rows {
            let mut runs: Vec<String> = Vec::new();
            let mut run: Option<(String, usize)> = None;
            for col in 0..self.cols {
                let sig = if self.vt.get_cell(VTermPos { row, col }, &mut cell) {
                    cell_sig(&cell, &self.glyphs)
                } else {
                    "OOB".to_owned()
                };
                match &mut run {
                    Some((prev, count)) if *prev == sig => *count += 1,
                    _ => {
                        runs.extend(run.take().map(run_sig));
                        run = Some((sig, 1));
                    }
                }
            }
            runs.extend(run.take().map(run_sig));
            rows.push(format!(
                "r{row}[{}{}]",
                line_info_sig(self.vt.line_info(row)),
                runs.join(",")
            ));
        }
        rows.join(" ")
    }

    /// The replies, escaped for a report row.
    pub(super) fn output_sig(&self) -> String {
        esc(&self.output())
    }
}

fn run_sig((sig, count): (String, usize)) -> String {
    if count > 1 {
        format!("{count}*{sig}")
    } else {
        sig
    }
}
