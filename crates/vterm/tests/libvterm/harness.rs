//! The harness libvterm's own suite runs on: a terminal whose every host
//! writes what it is told to one log, and the readers the cases check the
//! terminal's state with.
//!
//! The log's lines are libvterm's `t/harness.c` formats (by way of neovim's
//! `test/unit/fixtures/vterm_test.c`), so the expectations are the upstream
//! suite's own text.

use std::cell::{Cell as Flag, RefCell};
use std::fmt::Write as _;
use std::rc::Rc;

use unicode::{char_at, char_len};
use vterm::host::{
    CSI_ARG_FLAG_MORE, CSI_ARG_MASK, CSI_ARG_MISSING, Csi, Fallbacks, Fragment, GlyphTable,
    ParserHandler, ScreenHost, SelectionHost, StateCx, StateHost,
};
use vterm::{
    Attr, Baseline, Cell, Color, ColorKind, CursorShape, DoubleHeight, GlyphInfo, Key, Keypad,
    LineInfo, Modifiers, MouseMode, Pos, Prop, Rect, SelectionMask, Terminal, Underline,
};

/// What the hosts wrote since the last check. Bytes, not text: an OSC's
/// payload is logged as it arrived.
#[derive(Clone, Debug, Default)]
struct Log(Rc<RefCell<Vec<u8>>>);

impl Log {
    fn line(&self, line: impl AsRef<[u8]>) {
        let mut log = self.0.borrow_mut();
        log.extend_from_slice(line.as_ref());
        log.push(b'\n');
    }

    fn take(&self) -> Vec<u8> {
        core::mem::take(&mut *self.0.borrow_mut())
    }
}

/// Which reports a case asked to see. One set for the state's host and the
/// screen's alike, as the fixture's globals were.
#[derive(Debug, Default)]
struct Wants {
    putglyph: Flag<bool>,
    movecursor: Flag<bool>,
    scrollrect: Flag<bool>,
    moverect: Flag<bool>,
    settermprop: Flag<bool>,
    erase: Flag<bool>,
    state_scrollback: Flag<bool>,
    screen_scrollback: Flag<bool>,
}

/// Everything the hosts share.
#[derive(Clone, Debug)]
struct Shared {
    log: Log,
    wants: Rc<Wants>,
    glyphs: Rc<GlyphTable>,
}

impl Shared {
    /// A glyph's codepoints in hex, an invalid byte as `??xx`.
    fn glyph(&self, glyph: u32) -> String {
        codepoints(&self.glyphs.text(glyph), "??", false)
    }

    fn move_rect(&self, dest: Rect, src: Rect) -> Option<bool> {
        if !self.wants.moverect.get() {
            return Some(false);
        }
        self.log.line(format!(
            "moverect {}..{},{}..{} -> {}..{},{}..{}",
            src.start_row,
            src.end_row,
            src.start_col,
            src.end_col,
            dest.start_row,
            dest.end_row,
            dest.start_col,
            dest.end_col
        ));
        Some(true)
    }

    fn move_cursor(&self, pos: Pos) -> Option<bool> {
        if self.wants.movecursor.get() {
            self.log.line(format!("movecursor {},{}", pos.row, pos.col));
        }
        Some(true)
    }

    /// A property under libvterm's number for it, then its value: a flag as
    /// `true`/`false`, a shape or mouse level as libvterm's number, a string
    /// in quotes.
    fn set_termprop(&self, prop: Prop<'_>) -> Option<bool> {
        if !self.wants.settermprop.get() {
            return Some(true);
        }
        let flag = |number: u32, on: bool| self.log.line(format!("settermprop {number} {on}"));
        let string = |number: u32, frag: Fragment<'_>| {
            let mut line = format!("settermprop {number} ").into_bytes();
            if frag.initial {
                line.push(b'[');
            }
            line.push(b'"');
            line.extend_from_slice(frag.bytes());
            line.push(b'"');
            if frag.last {
                line.push(b']');
            }
            self.log.line(line);
        };
        match prop {
            Prop::CursorVisible(on) => flag(1, on),
            Prop::CursorBlink(on) => flag(2, on),
            Prop::AltScreen(on) => flag(3, on),
            // The fixture declines a string, and the terminal goes on.
            Prop::Title(frag) => {
                string(4, frag);
                return Some(false);
            }
            Prop::IconName(frag) => {
                string(5, frag);
                return Some(false);
            }
            Prop::Reverse(on) => flag(6, on),
            Prop::CursorShape(shape) => {
                let number = match shape {
                    CursorShape::Unset => 0,
                    CursorShape::Block => 1,
                    CursorShape::Underline => 2,
                    CursorShape::BarLeft => 3,
                };
                self.log.line(format!("settermprop 7 {number}"));
            }
            Prop::Mouse(mode) => {
                let number = match mode {
                    MouseMode::None => 0,
                    MouseMode::Click => 1,
                    MouseMode::Drag => 2,
                    MouseMode::Move => 3,
                };
                self.log.line(format!("settermprop 8 {number}"));
            }
            Prop::FocusReport(on) => flag(9, on),
            Prop::ThemeUpdates(on) => flag(10, on),
            Prop::SyncOutput(on) => flag(11, on),
        }
        Some(true)
    }
}

/// The codepoints of `bytes` in hex, comma-separated; a byte that is not
/// the start of a character carries `invalid` in front.
fn codepoints(bytes: &[u8], invalid: &str, two_digits: bool) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at < bytes.len() && bytes[at] != 0 {
        let rest = &bytes[at..];
        let (c, len) = (char_at(rest).get(), char_len(rest).max(1));
        if at > 0 {
            out.push(',');
        }
        if len == 1 && c >= 0x80 {
            out.push_str(invalid);
        }
        if two_digits {
            write!(out, "{c:02x}").expect("a string takes any write");
        } else {
            write!(out, "{c:x}").expect("a string takes any write");
        }
        at += len;
    }
    out
}

fn color_text(color: &Color) -> String {
    let mut out = match color.kind() {
        ColorKind::Indexed(index) => format!("idx({index}"),
        ColorKind::Rgb(red, green, blue) => format!("rgb({red},{green},{blue}"),
    };
    if color.is_default_fg() {
        out.push_str(",is_default_fg");
    }
    if color.is_default_bg() {
        out.push_str(",is_default_bg");
    }
    out.push(')');
    out
}

/// `name [payload]`, the brackets marking the first and last fragments.
fn string_line(name: &str, opening: &str, frag: &Fragment<'_>) -> Vec<u8> {
    let mut line = format!("{name} ").into_bytes();
    if frag.initial {
        line.extend_from_slice(opening.as_bytes());
    }
    line.extend_from_slice(frag.bytes());
    if frag.last {
        line.push(b']');
    }
    line
}

fn csi_line(csi: &Csi<'_>) -> String {
    let mut line = format!("csi {:02x}", csi.command);
    if !csi.leader.is_empty() {
        line.push_str(" L=");
        for byte in csi.leader {
            write!(line, "{byte:02x}").expect("a string takes any write");
        }
    }
    for (i, &arg) in csi.args.iter().enumerate() {
        line.push(if i == 0 { ' ' } else { ',' });
        if arg == CSI_ARG_MISSING {
            line.push('*');
        } else {
            let more = if arg & CSI_ARG_FLAG_MORE != 0 {
                "+"
            } else {
                ""
            };
            write!(line, "{}{more}", arg & i64::from(CSI_ARG_MASK))
                .expect("a string takes any write");
        }
    }
    if !csi.intermed.is_empty() {
        line.push_str(" I=");
        for byte in csi.intermed {
            write!(line, "{byte:02x}").expect("a string takes any write");
        }
    }
    line
}

fn osc_line(command: i32, frag: &Fragment<'_>) -> Vec<u8> {
    let opening = if command == -1 {
        "[".to_owned()
    } else {
        format!("[{command};")
    };
    string_line("osc", &opening, frag)
}

fn dcs_line(command: &[u8], frag: &Fragment<'_>) -> Vec<u8> {
    let opening = format!("[{}", String::from_utf8_lossy(command));
    string_line("dcs", &opening, frag)
}

/// The parser's consumer: every event, logged.
struct ParserLog(Log);

impl ParserHandler for ParserLog {
    fn text(&mut self, bytes: &[u8]) -> Option<usize> {
        let taken = bytes
            .iter()
            .position(|&b| b < 0x20 || b == 0x7f || (0x80..0xa0).contains(&b))
            .unwrap_or(bytes.len());
        let hex: Vec<String> = bytes[..taken].iter().map(|b| format!("{b:x}")).collect();
        self.0.line(format!("text {}", hex.join(",")));
        Some(taken)
    }
    fn control(&mut self, control: u8) -> Option<bool> {
        self.0.line(format!("control {control:02x}"));
        Some(true)
    }
    fn escape(&mut self, sequence: &[u8]) -> Option<bool> {
        let mut line = b"escape ".to_vec();
        line.extend_from_slice(sequence);
        self.0.line(line);
        Some(true)
    }
    fn csi(&mut self, csi: &Csi<'_>) -> Option<bool> {
        self.0.line(csi_line(csi));
        Some(true)
    }
    fn osc(&mut self, command: i32, frag: Fragment<'_>) -> Option<bool> {
        self.0.line(osc_line(command, &frag));
        Some(true)
    }
    fn dcs(&mut self, command: &[u8], frag: Fragment<'_>) -> Option<bool> {
        self.0.line(dcs_line(command, &frag));
        Some(true)
    }
    fn apc(&mut self, frag: Fragment<'_>) -> Option<bool> {
        self.0.line(string_line("apc", "[", &frag));
        Some(true)
    }
    fn pm(&mut self, frag: Fragment<'_>) -> Option<bool> {
        self.0.line(string_line("pm", "[", &frag));
        Some(true)
    }
    fn sos(&mut self, frag: Fragment<'_>) -> Option<bool> {
        self.0.line(string_line("sos", "[", &frag));
        Some(true)
    }
    fn resize(&mut self, _: i32, _: i32) -> Option<bool> {
        None
    }
}

/// The sequences the state machine does not recognise, logged as the
/// parser's would be.
#[derive(Debug)]
struct FallbackLog(Log);

impl Fallbacks for FallbackLog {
    fn control(&mut self, control: u8) -> Option<bool> {
        self.0.line(format!("control {control:02x}"));
        Some(true)
    }
    fn csi(&mut self, csi: &Csi<'_>) -> Option<bool> {
        self.0.line(csi_line(csi));
        Some(true)
    }
    fn osc(&mut self, command: i32, frag: Fragment<'_>, _: &mut StateCx<'_>) -> Option<bool> {
        self.0.line(osc_line(command, &frag));
        Some(true)
    }
    fn dcs(&mut self, command: &[u8], frag: Fragment<'_>) -> Option<bool> {
        self.0.line(dcs_line(command, &frag));
        Some(true)
    }
    fn apc(&mut self, frag: Fragment<'_>) -> Option<bool> {
        self.0.line(string_line("apc", "[", &frag));
        Some(true)
    }
    fn pm(&mut self, frag: Fragment<'_>) -> Option<bool> {
        self.0.line(string_line("pm", "[", &frag));
        Some(true)
    }
    fn sos(&mut self, frag: Fragment<'_>) -> Option<bool> {
        self.0.line(string_line("sos", "[", &frag));
        Some(true)
    }
}

#[derive(Debug)]
struct SelectionLog(Log);

impl SelectionHost for SelectionLog {
    fn takes_set(&self) -> bool {
        true
    }
    fn set(&mut self, mask: SelectionMask, frag: Fragment<'_>) -> Option<bool> {
        let name = format!("selection-set mask={:04X}", mask.bits());
        self.0.line(string_line(&name, "[", &frag));
        Some(true)
    }
    fn query(&mut self, mask: SelectionMask) -> Option<bool> {
        self.0
            .line(format!("selection-query mask={:04X}", mask.bits()));
        Some(true)
    }
}

/// A host that keeps no screen and logs what it is asked to draw.
#[derive(Debug)]
struct StateLog(Shared);

impl StateHost for StateLog {
    fn put_glyph(&mut self, info: &GlyphInfo, pos: Pos) -> Option<bool> {
        if !self.0.wants.putglyph.get() {
            return Some(true);
        }
        let mut line = format!(
            "putglyph {} {} {},{}",
            self.0.glyph(info.glyph),
            info.width,
            pos.row,
            pos.col
        );
        if info.protected {
            line.push_str(" prot");
        }
        if info.double_width {
            line.push_str(" dwl");
        }
        match info.double_height {
            DoubleHeight::Off => {}
            DoubleHeight::Top => line.push_str(" dhl-top"),
            DoubleHeight::Bottom => line.push_str(" dhl-bottom"),
        }
        self.0.log.line(line);
        Some(true)
    }
    fn move_cursor(&mut self, pos: Pos, _: Pos, _: bool) -> Option<bool> {
        self.0.move_cursor(pos)
    }
    fn scroll_rect(&mut self, rect: Rect, downward: i32, rightward: i32) -> Option<bool> {
        if !self.0.wants.scrollrect.get() {
            return Some(false);
        }
        self.0.log.line(format!(
            "scrollrect {}..{},{}..{} => {downward:+},{rightward:+}",
            rect.start_row, rect.end_row, rect.start_col, rect.end_col
        ));
        Some(true)
    }
    fn move_rect(&mut self, dest: Rect, src: Rect) -> Option<bool> {
        self.0.move_rect(dest, src)
    }
    fn erase(&mut self, rect: Rect, selective: bool) -> Option<bool> {
        if self.0.wants.erase.get() {
            self.0.log.line(format!(
                "erase {}..{},{}..{}{}",
                rect.start_row,
                rect.end_row,
                rect.start_col,
                rect.end_col,
                if selective { " selective" } else { "" }
            ));
        }
        Some(true)
    }
    fn set_pen_attr(&mut self, _: Attr) -> Option<bool> {
        Some(true)
    }
    fn set_termprop(&mut self, prop: Prop<'_>) -> Option<bool> {
        self.0.set_termprop(prop)
    }
    fn set_line_info(&mut self, _: i32, _: &LineInfo, _: &LineInfo) -> Option<bool> {
        Some(true)
    }
    fn sb_clear(&mut self) -> Option<bool> {
        if !self.0.wants.state_scrollback.get() {
            return Some(true);
        }
        self.0.log.line("sb_clear");
        Some(false)
    }
}

/// What the terminal's own screen reports, logged.
#[derive(Debug)]
struct ScreenLog(Shared);

impl ScreenHost for ScreenLog {
    fn takes_moves(&self) -> bool {
        true
    }
    fn takes_scrollback(&self) -> bool {
        true
    }
    fn move_rect(&mut self, dest: Rect, src: Rect) -> Option<bool> {
        self.0.move_rect(dest, src)
    }
    fn move_cursor(&mut self, pos: Pos, _: Pos, _: bool) -> Option<bool> {
        self.0.move_cursor(pos)
    }
    fn set_termprop(&mut self, prop: Prop<'_>) -> Option<bool> {
        self.0.set_termprop(prop)
    }
    fn sb_push_line(&mut self, cells: &[Cell]) -> Option<bool> {
        if !self.0.wants.screen_scrollback.get() {
            return Some(true);
        }
        let eol = cells
            .iter()
            .rposition(|cell| cell.glyph != 0)
            .map_or(0, |last| last + 1);
        let mut line = format!("sb_pushline {} =", cells.len());
        for cell in &cells[..eol] {
            line.push(' ');
            line.push_str(&self.0.glyph(cell.glyph));
        }
        self.0.log.line(line);
        Some(true)
    }
    fn sb_pop_line(&mut self, cells: &mut [Cell]) -> Option<bool> {
        if !self.0.wants.screen_scrollback.get() {
            return Some(false);
        }
        // Every line of scrollback reads "ABCDE".
        for (cell, letter) in cells.iter_mut().zip(b'A'..) {
            cell.glyph = if letter < b'F' { u32::from(letter) } else { 0 };
            cell.width = 1;
        }
        self.0.log.line(format!("sb_popline {}", cells.len()));
        Some(true)
    }
    fn sb_clear(&mut self) -> Option<bool> {
        if !self.0.wants.screen_scrollback.get() {
            return Some(true);
        }
        self.0.log.line("sb_clear");
        Some(false)
    }
}

/// The modifiers a case names by letter: `C`, `S`, `A`.
fn modifiers(letters: &str) -> Modifiers {
    letters.bytes().fold(Modifiers::NONE, |mods, letter| {
        mods | match letter {
            b'C' => Modifiers::CTRL,
            b'S' => Modifiers::SHIFT,
            b'A' => Modifiers::ALT,
            other => panic!("no modifier {}", char::from(other)),
        }
    })
}

/// libvterm's number for an underline style.
fn underline_number(underline: Underline) -> u32 {
    match underline {
        Underline::Off => 0,
        Underline::Single => 1,
        Underline::Double => 2,
        Underline::Curly => 3,
    }
}

/// What one cell of the grid holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slot {
    Blank,
    /// The gap behind a double-width glyph.
    Gap,
    Glyph(u32),
}

fn show(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A 25x80 UTF-8 terminal and the log its hosts write.
pub(crate) struct Term {
    vt: Box<Terminal>,
    shared: Shared,
}

impl Term {
    pub(crate) fn new() -> Term {
        let shared = Shared {
            log: Log::default(),
            wants: Rc::default(),
            glyphs: GlyphTable::shared(),
        };
        let mut vt = Terminal::new(25, 80, Box::new(shared.glyphs.clone()));
        let log = shared.log.clone();
        vt.set_output(move |bytes| {
            let hex: Vec<String> = bytes.iter().map(|b| format!("{b:x}")).collect();
            log.line(format!("output {}", hex.join(",")));
        });
        vt.set_utf8(true);
        Term { vt, shared }
    }

    pub(crate) fn cols(&self) -> i32 {
        self.vt.size().1
    }

    pub(crate) fn set_utf8(&mut self, utf8: bool) {
        self.vt.set_utf8(utf8);
    }

    /// Has the parser report to the log instead of to a state machine.
    pub(crate) fn want_parser(&mut self) {
        self.vt
            .set_parser_handler(Some(Box::new(ParserLog(self.shared.log.clone()))));
    }

    /// Has the state machine paint through the log. `opts` is the letters
    /// of the reports wanted: `g` glyphs, `m` moves, `e` erases, `s` whole
    /// scrolls, `p` properties, `b` scrollback clears, `f` fallbacks.
    pub(crate) fn want_state(&mut self, opts: &str) {
        let has = |letter| opts.contains(letter);
        self.vt
            .set_state_host(Some(Box::new(StateLog(self.shared.clone()))));
        // Small, for the cases that overflow it.
        self.vt
            .set_selection_host(Box::new(SelectionLog(self.shared.log.clone())), 16);
        self.vt.set_bold_highbright(true);
        self.vt.state_reset(true);
        self.vt.set_fallbacks(
            has('f').then(|| Box::new(FallbackLog(self.shared.log.clone())) as Box<dyn Fallbacks>),
        );
        let wants = &self.shared.wants;
        wants.state_scrollback.set(has('b'));
        wants.erase.set(has('e'));
        wants.putglyph.set(has('g'));
        wants.moverect.set(has('m'));
        wants.settermprop.set(has('p'));
        wants.scrollrect.set(has('s'));
    }

    /// Gives the terminal its own screen, reporting to the log. `opts`:
    /// `a` alternate screen, `b` scrollback, `c` cursor moves, `m` moves,
    /// `p` properties, `r` reflow.
    pub(crate) fn want_screen(&mut self, opts: &str) {
        let has = |letter| opts.contains(letter);
        self.vt.obtain_screen();
        self.vt
            .set_screen_host(Box::new(ScreenLog(self.shared.clone())));
        if has('a') {
            self.vt.screen_enable_altscreen();
        }
        let wants = &self.shared.wants;
        wants.screen_scrollback.set(has('b'));
        wants.movecursor.set(has('c'));
        wants.moverect.set(has('m'));
        wants.settermprop.set(has('p'));
        if has('r') {
            self.vt.set_reflow(true);
        }
    }

    pub(crate) fn reset(&mut self, state: bool, screen: bool) {
        if state {
            self.vt.state_reset(true);
        }
        if screen {
            self.vt.screen_reset(true);
        }
    }

    pub(crate) fn push(&mut self, input: &[u8]) {
        self.vt.write(input);
    }

    /// The log holds exactly `expected`, and is emptied.
    #[track_caller]
    pub(crate) fn expect(&mut self, expected: &[u8]) {
        let actual = self.shared.log.take();
        let mut want = expected.to_vec();
        want.push(b'\n');
        assert_eq!(show(&want), show(&actual));
    }

    /// The terminal wrote exactly `expected` back, and nothing else was
    /// logged.
    #[track_caller]
    pub(crate) fn expect_output(&mut self, expected: &[u8]) {
        let hex: Vec<String> = expected.iter().map(|b| format!("{b:x}")).collect();
        let want = format!("output {}\n", hex.join(","));
        assert_eq!(want, show(&self.shared.log.take()));
    }

    #[track_caller]
    pub(crate) fn cursor(&self, row: i32, col: i32) {
        let pos = self.vt.cursor_pos();
        assert_eq!((row, col), (pos.row, pos.col));
    }

    /// Row `row`'s marks are exactly the ones named: `dwl`, `dhl`, `cont`.
    #[track_caller]
    pub(crate) fn lineinfo(&self, row: i32, expected: &str) {
        let info = self.vt.line_info(row).expect("a row of the terminal");
        let has = |name| expected.split(',').any(|mark| mark == name);
        assert_eq!(
            (has("dwl"), has("dhl"), has("cont")),
            (
                info.double_width,
                info.double_height == DoubleHeight::Top,
                info.continuation
            )
        );
    }

    /// The pen's `attribute` is `expected`, a flag being 0 or 1.
    #[track_caller]
    pub(crate) fn pen(&self, attribute: &str, expected: u32) {
        let pen = self.vt.pen().expect("a state machine");
        let attrs = pen.attrs;
        let actual = match attribute {
            "bold" => u32::from(attrs.bold()),
            "underline" => underline_number(attrs.underline()),
            "italic" => u32::from(attrs.italic()),
            "blink" => u32::from(attrs.blink()),
            "reverse" => u32::from(attrs.reverse()),
            "font" => u32::from(attrs.font()),
            "dim" => u32::from(attrs.dim()),
            "overline" => u32::from(attrs.overline()),
            other => panic!("no pen attribute {other}"),
        };
        assert_eq!(expected, actual, "{attribute}");
    }

    pub(crate) fn resize(&mut self, rows: i32, cols: i32) {
        self.vt.set_size(rows, cols);
    }

    /// What the grid holds at `row`/`col`; `None` outside it.
    fn slot(&self, row: i32, col: i32) -> Option<Slot> {
        let cell = self.vt.cell(Pos { row, col })?;
        let left = (col > 0).then(|| self.vt.cell(Pos { row, col: col - 1 }));
        Some(if left.flatten().is_some_and(|left| left.width == 2) {
            Slot::Gap
        } else if cell.glyph == 0 {
            Slot::Blank
        } else {
            Slot::Glyph(cell.glyph)
        })
    }

    /// The screen's text in a rectangle: blanks as spaces where text
    /// follows them on the row, rows joined by newlines.
    fn text(&self, rect: Rect) -> Vec<u8> {
        let mut out = Vec::new();
        for row in rect.start_row..rect.end_row {
            let mut padding = 0;
            for col in rect.start_col..rect.end_col {
                match self.slot(row, col).unwrap_or(Slot::Blank) {
                    Slot::Blank => padding += 1,
                    Slot::Gap => {}
                    Slot::Glyph(glyph) => {
                        out.resize(out.len() + padding, b' ');
                        padding = 0;
                        out.extend_from_slice(&self.shared.glyphs.text(glyph));
                    }
                }
            }
            if row < rect.end_row - 1 {
                out.push(b'\n');
            }
        }
        out
    }

    #[track_caller]
    pub(crate) fn screen_chars(
        &self,
        start_row: i32,
        start_col: i32,
        end_row: i32,
        end_col: i32,
        expected: &[u8],
    ) {
        let rect = Rect {
            start_row,
            end_row,
            start_col,
            end_col,
        };
        assert_eq!(show(expected), show(&self.text(rect)));
    }

    /// As [`Term::screen_chars`], the text given in hex bytes.
    #[track_caller]
    pub(crate) fn screen_text(
        &self,
        start_row: i32,
        start_col: i32,
        end_row: i32,
        end_col: i32,
        expected: &[u8],
    ) {
        let rect = Rect {
            start_row,
            end_row,
            start_col,
            end_col,
        };
        let hex: Vec<String> = self.text(rect).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(show(expected), hex.join(","));
    }

    #[track_caller]
    pub(crate) fn screen_row(&self, row: i32, expected: &[u8]) {
        self.screen_row_to(row, expected, 80);
    }

    #[track_caller]
    pub(crate) fn screen_row_to(&self, row: i32, expected: &[u8], end_col: i32) {
        self.screen_chars(row, 0, row + 1, end_col, expected);
    }

    /// The cell at `row`/`col` as text: its codepoints, width, attributes
    /// and colours.
    #[track_caller]
    pub(crate) fn screen_cell(&mut self, row: i32, col: i32, expected: &[u8]) {
        let cell = self.vt.cell(Pos { row, col }).unwrap_or_default();
        let text = self.shared.glyphs.text(cell.glyph);
        let mut actual = format!(
            "{{{}}} width={} attrs={{",
            codepoints(&text, "?", true),
            cell.width
        );
        let attrs = &cell.attrs;
        if attrs.bold() {
            actual.push('B');
        }
        if attrs.dim() {
            actual.push('D');
        }
        if attrs.underline() != Underline::Off {
            write!(actual, "U{}", underline_number(attrs.underline()))
                .expect("a string takes any write");
        }
        if attrs.italic() {
            actual.push('I');
        }
        if attrs.blink() {
            actual.push('K');
        }
        if attrs.reverse() {
            actual.push('R');
        }
        if attrs.overline() {
            actual.push('O');
        }
        if attrs.font() != 0 {
            write!(actual, "F{}", attrs.font()).expect("a string takes any write");
        }
        if attrs.small() {
            actual.push('S');
        }
        match attrs.baseline() {
            Baseline::Normal => {}
            Baseline::Raise => actual.push('^'),
            Baseline::Lower => actual.push('_'),
        }
        actual.push_str("} ");
        if attrs.double_width() {
            actual.push_str("dwl ");
        }
        match attrs.double_height() {
            DoubleHeight::Off => {}
            DoubleHeight::Top => actual.push_str("dhl-top "),
            DoubleHeight::Bottom => actual.push_str("dhl-bottom "),
        }
        let fg = self.vt.resolve_color(cell.fg);
        let bg = self.vt.resolve_color(cell.bg);
        // Whatever was logged and not yet checked reads as part of the
        // cell, as it did when the colours went through the log.
        let pending = show(&self.shared.log.take());
        write!(
            actual,
            "fg={pending}{} bg={}",
            color_text(&fg),
            color_text(&bg)
        )
        .expect("a string takes any write");
        assert_eq!(show(expected), actual);
    }

    /// Whether every cell from `col` to the end of `row` is blank.
    #[track_caller]
    pub(crate) fn screen_eol(&self, row: i32, col: i32, expected: bool) {
        let (_, cols) = self.vt.size();
        let blank =
            (col..cols).all(|col| self.slot(row, col).is_none_or(|slot| slot == Slot::Blank));
        assert_eq!(expected, blank);
    }

    /// The run of cells around `row`/`col` drawn as bold as it is, as
    /// `row,col-row,col`; the end column is the last of the run.
    #[track_caller]
    pub(crate) fn screen_attrs_extent(&self, row: i32, col: i32, expected: &[u8]) {
        let (_, cols) = self.vt.size();
        let bold = |col| self.vt.cell(Pos { row, col }).map(|cell| cell.attrs.bold());
        let target = bold(col);
        let start = (0..col)
            .rev()
            .find(|&c| bold(c) != target)
            .map_or(0, |c| c + 1);
        let end = (col + 1..cols).find(|&c| bold(c) != target).unwrap_or(cols) - 1;
        let actual = format!("{row},{start}-{},{end}", row + 1);
        assert_eq!(show(expected), actual);
    }

    pub(crate) fn mousemove(&mut self, row: i32, col: i32, mods: &str) {
        self.vt.mouse_move(row, col, modifiers(mods));
    }

    pub(crate) fn mousebtn(&mut self, press: char, button: i32, mods: &str) {
        self.vt
            .mouse_button(button, matches!(press, 'd' | 'D'), modifiers(mods));
    }

    pub(crate) fn inchar(&mut self, c: u32, mods: &str) {
        self.vt.keyboard_unichar(c, modifiers(mods));
    }

    pub(crate) fn inkey(&mut self, key: &str, mods: &str) {
        let key = match key {
            "up" => Key::Up,
            "tab" => Key::Tab,
            "enter" => Key::Enter,
            "bs" => Key::Backspace,
            "del" => Key::Del,
            "esc" => Key::Escape,
            "f1" => Key::Function(1),
            "kp0" => Key::Keypad(Keypad::Zero),
            other => panic!("no key {other}"),
        };
        self.vt.keyboard_key(key, modifiers(mods));
    }

    pub(crate) fn start_paste(&mut self) {
        self.vt.keyboard_start_paste();
    }

    pub(crate) fn end_paste(&mut self) {
        self.vt.keyboard_end_paste();
    }

    pub(crate) fn focus(&mut self, focused: bool) {
        self.vt.focus(focused);
    }
}
