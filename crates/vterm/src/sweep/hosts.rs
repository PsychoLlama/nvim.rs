//! The sweep's hosts: one implementation of each trait in [`crate::host`],
//! all writing what they are told to one recorder.
//!
//! What each callback *answers* is part of the differential, because the
//! emulator branches on it: the state host declines a whole scroll and a
//! move (so every scroll is replayed as moves and erases, and those are what
//! the row shows), the screen host takes a move only when the case asked it
//! to, and popping the scrollback answers from the recorder's own stack.
//! Every slot answers `Some`: the first implementation installed a full
//! callback table, and an empty slot takes a different path.

#![forbid(unsafe_code)]

use core::cell::RefCell;
use std::rc::Rc;

use crate::host::{
    Csi, Fallbacks, Fragment, GlyphTable, ParserHandler, ScreenHost, SelectionHost, StateCx,
    StateHost,
};
use crate::types::{Attr, Cell, GlyphInfo, LineInfo, Pos, Prop, Rect, SelectionMask};

use super::sig::{
    attr_sig, csi_sig, double_height_number, esc, fragment_sig, glyph_text, pos_sig, prop_sig,
    rect_sig,
};

/// How many events a case keeps before the rest are dropped.
const EVENT_LIMIT: usize = 400;

/// Everything a case observed.
#[derive(Debug)]
pub(super) struct Recorder {
    /// One line per callback, in order; `<truncated>` after the limit.
    pub(super) events: Vec<String>,
    /// The bytes the terminal replied with.
    pub(super) output: Vec<u8>,
    /// The scrollback: each pushed line's text, newest last.
    pub(super) scrollback: Vec<Vec<u8>>,
    /// Whether the screen host performs a move itself.
    want_moverect: bool,
    glyphs: Rc<GlyphTable>,
}

impl Recorder {
    fn event(&mut self, line: String) {
        match self.events.len() {
            len if len < EVENT_LIMIT => self.events.push(line),
            EVENT_LIMIT => self.events.push("<truncated>".to_owned()),
            _ => {}
        }
    }
}

/// The recorder every host of one terminal shares.
#[derive(Clone, Debug)]
pub(super) struct Recording(Rc<RefCell<Recorder>>);

impl Recording {
    pub(super) fn new(glyphs: Rc<GlyphTable>, want_moverect: bool) -> Self {
        Recording(Rc::new(RefCell::new(Recorder {
            events: Vec::new(),
            output: Vec::new(),
            scrollback: Vec::new(),
            want_moverect,
            glyphs,
        })))
    }

    fn event(&self, line: String) {
        self.0.borrow_mut().event(line);
    }

    /// Reads the recorder.
    pub(super) fn with<T>(&self, read: impl FnOnce(&Recorder) -> T) -> T {
        read(&self.0.borrow())
    }

    /// Forgets the events and the replies so far, not the scrollback.
    pub(super) fn clear(&self) {
        let mut recorder = self.0.borrow_mut();
        recorder.events.clear();
        recorder.output.clear();
    }

    /// Takes a reply from the terminal.
    pub(super) fn reply(&self, bytes: &[u8]) {
        self.0.borrow_mut().output.extend_from_slice(bytes);
    }

    fn glyph_text(&self, glyph: u32) -> Vec<u8> {
        glyph_text(&self.0.borrow().glyphs, glyph)
    }
}

/// The parser's consumer, for a case that drives the parser alone.
pub(super) struct ParserRecorder(pub(super) Recording);

impl ParserHandler for ParserRecorder {
    fn text(&mut self, bytes: &[u8]) -> Option<usize> {
        self.0.event(format!("text {}", esc(bytes)));
        Some(bytes.len())
    }
    fn control(&mut self, control: u8) -> Option<bool> {
        self.0.event(format!("control {control:02x}"));
        Some(true)
    }
    fn escape(&mut self, sequence: &[u8]) -> Option<bool> {
        self.0.event(format!("escape {}", esc(sequence)));
        Some(true)
    }
    fn csi(&mut self, csi: &Csi<'_>) -> Option<bool> {
        self.0.event(format!("csi {}", csi_sig(csi)));
        Some(true)
    }
    fn osc(&mut self, command: i32, frag: Fragment<'_>) -> Option<bool> {
        self.0
            .event(format!("osc {command} {}", fragment_sig(frag)));
        Some(true)
    }
    fn dcs(&mut self, command: &[u8], frag: Fragment<'_>) -> Option<bool> {
        self.0
            .event(format!("dcs {} {}", esc(command), fragment_sig(frag)));
        Some(true)
    }
    fn apc(&mut self, frag: Fragment<'_>) -> Option<bool> {
        self.0.event(format!("apc {}", fragment_sig(frag)));
        Some(true)
    }
    fn pm(&mut self, frag: Fragment<'_>) -> Option<bool> {
        self.0.event(format!("pm {}", fragment_sig(frag)));
        Some(true)
    }
    fn sos(&mut self, frag: Fragment<'_>) -> Option<bool> {
        self.0.event(format!("sos {}", fragment_sig(frag)));
        Some(true)
    }
    fn resize(&mut self, rows: i32, cols: i32) -> Option<bool> {
        self.0.event(format!("presize {rows} {cols}"));
        Some(true)
    }
}

/// The state machine's consumer, for a case with no screen. It declines a
/// scroll and a move, so each scroll arrives again as `moverect` and `erase`.
#[derive(Debug)]
pub(super) struct StateRecorder(pub(super) Recording);

impl StateHost for StateRecorder {
    fn put_glyph(&mut self, info: &GlyphInfo, pos: Pos) -> Option<bool> {
        self.0.event(format!(
            "putglyph {} w{} p{} dwl{} dhl{} @{}",
            esc(&self.0.glyph_text(info.glyph)),
            info.width,
            u8::from(info.protected),
            u8::from(info.double_width),
            double_height_number(info.double_height),
            pos_sig(pos)
        ));
        Some(true)
    }
    fn move_cursor(&mut self, pos: Pos, oldpos: Pos, visible: bool) -> Option<bool> {
        self.0.event(format!(
            "movecursor {} <- {} vis={}",
            pos_sig(pos),
            pos_sig(oldpos),
            u8::from(visible)
        ));
        Some(true)
    }
    fn scroll_rect(&mut self, rect: Rect, downward: i32, rightward: i32) -> Option<bool> {
        self.0.event(format!(
            "scrollrect {} d={downward} r={rightward}",
            rect_sig(rect)
        ));
        Some(false)
    }
    fn move_rect(&mut self, dest: Rect, src: Rect) -> Option<bool> {
        self.0
            .event(format!("moverect {} <- {}", rect_sig(dest), rect_sig(src)));
        Some(false)
    }
    fn erase(&mut self, rect: Rect, selective: bool) -> Option<bool> {
        self.0.event(format!(
            "erase {} sel={}",
            rect_sig(rect),
            u8::from(selective)
        ));
        Some(true)
    }
    fn init_pen(&mut self) -> Option<bool> {
        self.0.event("initpen".to_owned());
        Some(true)
    }
    fn set_pen_attr(&mut self, attr: Attr) -> Option<bool> {
        self.0.event(format!("setpenattr {}", attr_sig(attr)));
        Some(true)
    }
    fn set_termprop(&mut self, prop: Prop<'_>) -> Option<bool> {
        self.0.event(format!("settermprop {}", prop_sig(prop)));
        Some(true)
    }
    fn bell(&mut self) -> Option<bool> {
        self.0.event("bell".to_owned());
        Some(true)
    }
    fn resize(
        &mut self,
        rows: i32,
        cols: i32,
        pos: &mut Pos,
        _lineinfos: &mut [Vec<LineInfo>; 2],
    ) -> Option<bool> {
        self.0
            .event(format!("sresize {rows} {cols} pos={}", pos_sig(*pos)));
        Some(true)
    }
    fn theme(&mut self) -> Option<Option<bool>> {
        self.0.event("theme".to_owned());
        Some(Some(true))
    }
    fn set_line_info(&mut self, row: i32, new: &LineInfo, old: &LineInfo) -> Option<bool> {
        self.0.event(format!(
            "setlineinfo {row} dw{} dh{} co{} <- dw{} dh{} co{}",
            u8::from(new.double_width),
            double_height_number(new.double_height),
            u8::from(new.continuation),
            u8::from(old.double_width),
            double_height_number(old.double_height),
            u8::from(old.continuation)
        ));
        Some(true)
    }
    fn sb_clear(&mut self) -> Option<bool> {
        self.0.event("state_sb_clear".to_owned());
        Some(true)
    }
}

/// Where the sequences the state machine does not recognise go.
#[derive(Debug)]
pub(super) struct FallbackRecorder(pub(super) Recording);

impl Fallbacks for FallbackRecorder {
    fn control(&mut self, control: u8) -> Option<bool> {
        self.0.event(format!("fb_control {control:02x}"));
        Some(true)
    }
    fn csi(&mut self, csi: &Csi<'_>) -> Option<bool> {
        self.0.event(format!("fb_csi {}", csi_sig(csi)));
        Some(true)
    }
    fn osc(&mut self, command: i32, frag: Fragment<'_>, _: &mut StateCx<'_>) -> Option<bool> {
        self.0
            .event(format!("fb_osc {command} {}", fragment_sig(frag)));
        Some(true)
    }
    fn dcs(&mut self, command: &[u8], frag: Fragment<'_>) -> Option<bool> {
        self.0
            .event(format!("fb_dcs {} {}", esc(command), fragment_sig(frag)));
        Some(true)
    }
    fn apc(&mut self, frag: Fragment<'_>) -> Option<bool> {
        self.0.event(format!("fb_apc {}", fragment_sig(frag)));
        Some(true)
    }
    fn pm(&mut self, frag: Fragment<'_>) -> Option<bool> {
        self.0.event(format!("fb_pm {}", fragment_sig(frag)));
        Some(true)
    }
    fn sos(&mut self, frag: Fragment<'_>) -> Option<bool> {
        self.0.event(format!("fb_sos {}", fragment_sig(frag)));
        Some(true)
    }
}

/// OSC 52's consumer.
#[derive(Debug)]
pub(super) struct SelectionRecorder(pub(super) Recording);

impl SelectionHost for SelectionRecorder {
    fn takes_set(&self) -> bool {
        true
    }
    fn set(&mut self, mask: SelectionMask, frag: Fragment<'_>) -> Option<bool> {
        self.0
            .event(format!("sel_set {} {}", mask.bits(), fragment_sig(frag)));
        Some(true)
    }
    fn query(&mut self, mask: SelectionMask) -> Option<bool> {
        self.0.event(format!("sel_query {}", mask.bits()));
        Some(true)
    }
}

/// The screen's consumer. It keeps the scrollback: a pushed line's text goes
/// on the recorder's stack, and a pop hands the newest back one byte to a
/// cell.
#[derive(Debug)]
pub(super) struct ScreenRecorder(pub(super) Recording);

impl ScreenHost for ScreenRecorder {
    fn takes_moves(&self) -> bool {
        true
    }
    fn takes_scrollback(&self) -> bool {
        true
    }
    fn damage(&mut self, rect: Rect) -> Option<bool> {
        self.0.event(format!("damage {}", rect_sig(rect)));
        Some(true)
    }
    fn move_rect(&mut self, dest: Rect, src: Rect) -> Option<bool> {
        self.0.event(format!(
            "c_moverect {} <- {}",
            rect_sig(dest),
            rect_sig(src)
        ));
        Some(self.0.with(|recorder| recorder.want_moverect))
    }
    fn move_cursor(&mut self, pos: Pos, oldpos: Pos, visible: bool) -> Option<bool> {
        self.0.event(format!(
            "c_movecursor {} <- {} vis={}",
            pos_sig(pos),
            pos_sig(oldpos),
            u8::from(visible)
        ));
        Some(true)
    }
    fn set_termprop(&mut self, prop: Prop<'_>) -> Option<bool> {
        self.0.event(format!("c_settermprop {}", prop_sig(prop)));
        Some(true)
    }
    fn bell(&mut self) -> Option<bool> {
        self.0.event("c_bell".to_owned());
        Some(true)
    }
    fn resize(&mut self, rows: i32, cols: i32) -> Option<bool> {
        self.0.event(format!("c_resize {rows} {cols}"));
        Some(true)
    }
    fn theme(&mut self) -> Option<Option<bool>> {
        self.0.event("c_theme".to_owned());
        Some(Some(true))
    }
    fn sb_push_line(&mut self, cells: &[Cell]) -> Option<bool> {
        let mut line = Vec::new();
        for cell in cells {
            line.extend_from_slice(&self.0.glyph_text(cell.glyph));
        }
        let event = format!("sb_pushline {} {}", cells.len(), esc(&line));
        let mut recorder = self.0.0.borrow_mut();
        recorder.scrollback.push(line);
        recorder.event(event);
        Some(true)
    }
    fn sb_pop_line(&mut self, cells: &mut [Cell]) -> Option<bool> {
        let mut recorder = self.0.0.borrow_mut();
        let Some(line) = recorder.scrollback.pop() else {
            recorder.event(format!("sb_popline {} EMPTY", cells.len()));
            return Some(false);
        };
        // Only the glyph and the width are written: the rest of each cell is
        // whatever the screen's staging row held.
        for (index, cell) in cells.iter_mut().enumerate() {
            cell.glyph = line.get(index).map_or(0, |&byte| u32::from(byte));
            cell.width = 1;
        }
        recorder.event(format!("sb_popline {} {}", cells.len(), esc(&line)));
        Some(true)
    }
    fn sb_clear(&mut self) -> Option<bool> {
        let mut recorder = self.0.0.borrow_mut();
        recorder.scrollback.clear();
        recorder.event("sb_clear".to_owned());
        Some(true)
    }
}
