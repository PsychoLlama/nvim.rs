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
use core::ffi::c_int;
use std::rc::Rc;

use crate::host::{
    Csi, Fallbacks, Fragment, GlyphTable, ParserHandler, ScreenHost, SelectionHost, StateHost,
    Value,
};
use crate::state::StateCx;
use crate::types::{
    VTermAttr, VTermGlyphInfo, VTermLineInfo, VTermPos, VTermProp, VTermRect, VTermScreenCell,
    VTermSelectionMask,
};

use super::sig::{ValueKind, csi_sig, esc, fragment_sig, glyph_text, pos_sig, rect_sig, value_sig};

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

const PROP_NAMES: [&str; 11] = [
    "CURSORVISIBLE",
    "CURSORBLINK",
    "ALTSCREEN",
    "TITLE",
    "ICONNAME",
    "REVERSE",
    "CURSORSHAPE",
    "MOUSE",
    "FOCUSREPORT",
    "THEMEUPDATES",
    "SYNCOUTPUT",
];

const ATTR_NAMES: [&str; 15] = [
    "BOLD",
    "UNDERLINE",
    "ITALIC",
    "BLINK",
    "REVERSE",
    "CONCEAL",
    "STRIKE",
    "FONT",
    "FOREGROUND",
    "BACKGROUND",
    "SMALL",
    "BASELINE",
    "URI",
    "DIM",
    "OVERLINE",
];

/// A numbered name from a table that starts at 1, or `?N` past it.
fn numbered_name(names: &[&str], number: u32) -> String {
    usize::try_from(number)
        .ok()
        .and_then(|number| number.checked_sub(1))
        .and_then(|index| names.get(index))
        .map_or_else(|| format!("?{number}"), |name| (*name).to_owned())
}

/// A property and its value, read as the kind the property's number names.
fn prop_sig(prop: VTermProp, val: &Value<'_>) -> String {
    let kind = match prop {
        4 | 5 => ValueKind::Text,
        1..=3 | 6 | 9..=11 => ValueKind::Bool,
        _ => ValueKind::Int,
    };
    format!(
        "{} {}",
        numbered_name(&PROP_NAMES, prop),
        value_sig(kind, val)
    )
}

fn attr_sig(attr: VTermAttr, val: &Value<'_>) -> String {
    let kind = match attr {
        9 | 10 => ValueKind::Color,
        1 | 3..=7 | 11 | 14 | 15 => ValueKind::Bool,
        _ => ValueKind::Int,
    };
    format!(
        "{} {}",
        numbered_name(&ATTR_NAMES, attr),
        value_sig(kind, val)
    )
}

/// The parser's consumer, for a case that drives the parser alone.
pub(super) struct ParserRecorder(pub(super) Recording);

impl ParserHandler for ParserRecorder {
    fn text(&mut self, bytes: &[u8]) -> Option<c_int> {
        self.0.event(format!("text {}", esc(bytes)));
        Some(c_int::try_from(bytes.len()).expect("a write fits an int"))
    }
    fn control(&mut self, control: u8) -> Option<c_int> {
        self.0.event(format!("control {control:02x}"));
        Some(1)
    }
    fn escape(&mut self, sequence: &[u8]) -> Option<c_int> {
        self.0.event(format!("escape {}", esc(sequence)));
        Some(1)
    }
    fn csi(&mut self, csi: &Csi<'_>) -> Option<c_int> {
        self.0.event(format!("csi {}", csi_sig(csi)));
        Some(1)
    }
    fn osc(&mut self, command: c_int, frag: Fragment<'_>) -> Option<c_int> {
        self.0
            .event(format!("osc {command} {}", fragment_sig(frag)));
        Some(1)
    }
    fn dcs(&mut self, command: &[u8], frag: Fragment<'_>) -> Option<c_int> {
        self.0
            .event(format!("dcs {} {}", esc(command), fragment_sig(frag)));
        Some(1)
    }
    fn apc(&mut self, frag: Fragment<'_>) -> Option<c_int> {
        self.0.event(format!("apc {}", fragment_sig(frag)));
        Some(1)
    }
    fn pm(&mut self, frag: Fragment<'_>) -> Option<c_int> {
        self.0.event(format!("pm {}", fragment_sig(frag)));
        Some(1)
    }
    fn sos(&mut self, frag: Fragment<'_>) -> Option<c_int> {
        self.0.event(format!("sos {}", fragment_sig(frag)));
        Some(1)
    }
    fn resize(&mut self, rows: c_int, cols: c_int) -> Option<c_int> {
        self.0.event(format!("presize {rows} {cols}"));
        Some(1)
    }
}

/// The state machine's consumer, for a case with no screen. It declines a
/// scroll and a move, so each scroll arrives again as `moverect` and `erase`.
#[derive(Debug)]
pub(super) struct StateRecorder(pub(super) Recording);

impl StateHost for StateRecorder {
    fn putglyph(&mut self, info: &VTermGlyphInfo, pos: VTermPos) -> Option<c_int> {
        self.0.event(format!(
            "putglyph {} w{} p{} dwl{} dhl{} @{}",
            esc(&self.0.glyph_text(info.schar)),
            info.width,
            info.protected_cell(),
            info.dwl(),
            info.dhl(),
            pos_sig(pos)
        ));
        Some(1)
    }
    fn movecursor(&mut self, pos: VTermPos, oldpos: VTermPos, visible: c_int) -> Option<c_int> {
        self.0.event(format!(
            "movecursor {} <- {} vis={visible}",
            pos_sig(pos),
            pos_sig(oldpos)
        ));
        Some(1)
    }
    fn scrollrect(&mut self, rect: VTermRect, downward: c_int, rightward: c_int) -> Option<c_int> {
        self.0.event(format!(
            "scrollrect {} d={downward} r={rightward}",
            rect_sig(rect)
        ));
        Some(0)
    }
    fn moverect(&mut self, dest: VTermRect, src: VTermRect) -> Option<c_int> {
        self.0
            .event(format!("moverect {} <- {}", rect_sig(dest), rect_sig(src)));
        Some(0)
    }
    fn erase(&mut self, rect: VTermRect, selective: bool) -> Option<c_int> {
        self.0.event(format!(
            "erase {} sel={}",
            rect_sig(rect),
            u8::from(selective)
        ));
        Some(1)
    }
    fn initpen(&mut self) -> Option<c_int> {
        self.0.event("initpen".to_owned());
        Some(1)
    }
    fn setpenattr(&mut self, attr: VTermAttr, val: &Value<'_>) -> Option<c_int> {
        self.0.event(format!("setpenattr {}", attr_sig(attr, val)));
        Some(1)
    }
    fn settermprop(&mut self, prop: VTermProp, val: &Value<'_>) -> Option<c_int> {
        self.0.event(format!("settermprop {}", prop_sig(prop, val)));
        Some(1)
    }
    fn bell(&mut self) -> Option<c_int> {
        self.0.event("bell".to_owned());
        Some(1)
    }
    fn resize(
        &mut self,
        rows: c_int,
        cols: c_int,
        pos: &mut VTermPos,
        _lineinfos: &mut [Vec<VTermLineInfo>; 2],
    ) -> Option<c_int> {
        self.0
            .event(format!("sresize {rows} {cols} pos={}", pos_sig(*pos)));
        Some(1)
    }
    fn theme(&mut self, dark: &mut bool) -> Option<c_int> {
        *dark = true;
        self.0.event("theme".to_owned());
        Some(1)
    }
    fn setlineinfo(
        &mut self,
        row: c_int,
        new: &VTermLineInfo,
        old: &VTermLineInfo,
    ) -> Option<c_int> {
        self.0.event(format!(
            "setlineinfo {row} dw{} dh{} co{} <- dw{} dh{} co{}",
            new.doublewidth(),
            new.doubleheight(),
            new.continuation(),
            old.doublewidth(),
            old.doubleheight(),
            old.continuation()
        ));
        Some(1)
    }
    fn sb_clear(&mut self) -> Option<c_int> {
        self.0.event("state_sb_clear".to_owned());
        Some(1)
    }
}

/// Where the sequences the state machine does not recognise go.
#[derive(Debug)]
pub(super) struct FallbackRecorder(pub(super) Recording);

impl Fallbacks for FallbackRecorder {
    fn control(&mut self, control: u8) -> Option<c_int> {
        self.0.event(format!("fb_control {control:02x}"));
        Some(1)
    }
    fn csi(&mut self, csi: &Csi<'_>) -> Option<c_int> {
        self.0.event(format!("fb_csi {}", csi_sig(csi)));
        Some(1)
    }
    fn osc(&mut self, command: c_int, frag: Fragment<'_>, _: &mut StateCx<'_>) -> Option<c_int> {
        self.0
            .event(format!("fb_osc {command} {}", fragment_sig(frag)));
        Some(1)
    }
    fn dcs(&mut self, command: &[u8], frag: Fragment<'_>) -> Option<c_int> {
        self.0
            .event(format!("fb_dcs {} {}", esc(command), fragment_sig(frag)));
        Some(1)
    }
    fn apc(&mut self, frag: Fragment<'_>) -> Option<c_int> {
        self.0.event(format!("fb_apc {}", fragment_sig(frag)));
        Some(1)
    }
    fn pm(&mut self, frag: Fragment<'_>) -> Option<c_int> {
        self.0.event(format!("fb_pm {}", fragment_sig(frag)));
        Some(1)
    }
    fn sos(&mut self, frag: Fragment<'_>) -> Option<c_int> {
        self.0.event(format!("fb_sos {}", fragment_sig(frag)));
        Some(1)
    }
}

/// OSC 52's consumer.
#[derive(Debug)]
pub(super) struct SelectionRecorder(pub(super) Recording);

impl SelectionHost for SelectionRecorder {
    fn takes_set(&self) -> bool {
        true
    }
    fn set(&mut self, mask: VTermSelectionMask, frag: Fragment<'_>) -> Option<c_int> {
        self.0
            .event(format!("sel_set {mask} {}", fragment_sig(frag)));
        Some(1)
    }
    fn query(&mut self, mask: VTermSelectionMask) -> Option<c_int> {
        self.0.event(format!("sel_query {mask}"));
        Some(1)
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
    fn damage(&mut self, rect: VTermRect) -> Option<c_int> {
        self.0.event(format!("damage {}", rect_sig(rect)));
        Some(1)
    }
    fn moverect(&mut self, dest: VTermRect, src: VTermRect) -> Option<c_int> {
        self.0.event(format!(
            "c_moverect {} <- {}",
            rect_sig(dest),
            rect_sig(src)
        ));
        Some(c_int::from(self.0.with(|recorder| recorder.want_moverect)))
    }
    fn movecursor(&mut self, pos: VTermPos, oldpos: VTermPos, visible: c_int) -> Option<c_int> {
        self.0.event(format!(
            "c_movecursor {} <- {} vis={visible}",
            pos_sig(pos),
            pos_sig(oldpos)
        ));
        Some(1)
    }
    fn settermprop(&mut self, prop: VTermProp, val: &Value<'_>) -> Option<c_int> {
        self.0
            .event(format!("c_settermprop {}", prop_sig(prop, val)));
        Some(1)
    }
    fn bell(&mut self) -> Option<c_int> {
        self.0.event("c_bell".to_owned());
        Some(1)
    }
    fn resize(&mut self, rows: c_int, cols: c_int) -> Option<c_int> {
        self.0.event(format!("c_resize {rows} {cols}"));
        Some(1)
    }
    fn theme(&mut self, dark: &mut bool) -> Option<c_int> {
        *dark = true;
        self.0.event("c_theme".to_owned());
        Some(1)
    }
    fn sb_pushline(&mut self, cells: &[VTermScreenCell]) -> Option<c_int> {
        let mut line = Vec::new();
        for cell in cells {
            line.extend_from_slice(&self.0.glyph_text(cell.schar));
        }
        let event = format!("sb_pushline {} {}", cells.len(), esc(&line));
        let mut recorder = self.0.0.borrow_mut();
        recorder.scrollback.push(line);
        recorder.event(event);
        Some(1)
    }
    fn sb_popline(&mut self, cells: &mut [VTermScreenCell]) -> Option<c_int> {
        let mut recorder = self.0.0.borrow_mut();
        let Some(line) = recorder.scrollback.pop() else {
            recorder.event(format!("sb_popline {} EMPTY", cells.len()));
            return Some(0);
        };
        // Only the glyph and the width are written: the rest of each cell is
        // whatever the screen's staging row held.
        for (index, cell) in cells.iter_mut().enumerate() {
            cell.schar = line.get(index).map_or(0, |&byte| u32::from(byte));
            cell.width = 1;
        }
        recorder.event(format!("sb_popline {} {}", cells.len(), esc(&line)));
        Some(1)
    }
    fn sb_clear(&mut self) -> Option<c_int> {
        let mut recorder = self.0.0.borrow_mut();
        recorder.scrollback.clear();
        recorder.event("sb_clear".to_owned());
        Some(1)
    }
}
