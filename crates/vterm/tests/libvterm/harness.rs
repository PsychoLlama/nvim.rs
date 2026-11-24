//! The harness libvterm's own suite runs on: a terminal whose every host
//! writes what it is told to one log, and the readers the cases check the
//! terminal's state with.
//!
//! The log's lines are libvterm's `t/harness.c` formats (by way of neovim's
//! `test/unit/fixtures/vterm_test.c`), so the expectations are the upstream
//! suite's own text.

use std::cell::{Cell, RefCell};
use std::ffi::{c_int, c_long};
use std::fmt::Write as _;
use std::rc::Rc;

use unicode::{char_at, char_len};
use vterm::host::{
    CSI_ARG_FLAG_MORE, CSI_ARG_MASK, CSI_ARG_MISSING, Csi, Fallbacks, Fragment, GlyphTable,
    ParserHandler, ScreenHost, SelectionHost, StateHost, Value,
};
use vterm::{
    StateCx, VTERM_BASELINE_RAISE, VTERM_COLOR_DEFAULT_BG, VTERM_COLOR_DEFAULT_FG,
    VTERM_COLOR_INDEXED, VTERM_COLOR_TYPE_MASK, VTERM_KEY_BACKSPACE, VTERM_KEY_DEL,
    VTERM_KEY_ENTER, VTERM_KEY_ESCAPE, VTERM_KEY_FUNCTION_0, VTERM_KEY_KP_0, VTERM_KEY_NONE,
    VTERM_KEY_TAB, VTERM_KEY_UP, VTERM_MOD_ALT, VTERM_MOD_CTRL, VTERM_MOD_SHIFT, VTerm, VTermAttr,
    VTermColor, VTermGlyphInfo, VTermLineInfo, VTermModifier, VTermPos, VTermProp, VTermRect,
    VTermScreenCell, VTermSelectionMask, ZERO_SCREEN_CELL,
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
    putglyph: Cell<bool>,
    movecursor: Cell<bool>,
    scrollrect: Cell<bool>,
    moverect: Cell<bool>,
    settermprop: Cell<bool>,
    erase: Cell<bool>,
    state_scrollback: Cell<bool>,
    screen_scrollback: Cell<bool>,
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

    fn moverect(&self, dest: VTermRect, src: VTermRect) -> Option<c_int> {
        if !self.wants.moverect.get() {
            return Some(0);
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
        Some(1)
    }

    fn movecursor(&self, pos: VTermPos) -> Option<c_int> {
        if self.wants.movecursor.get() {
            self.log.line(format!("movecursor {},{}", pos.row, pos.col));
        }
        Some(1)
    }

    fn settermprop(&self, prop: VTermProp, val: &Value<'_>) -> Option<c_int> {
        if !self.wants.settermprop.get() {
            return Some(1);
        }
        match val {
            Value::Bool(flag) => self.log.line(format!("settermprop {prop} {flag}")),
            Value::Int(number) => self.log.line(format!("settermprop {prop} {number}")),
            Value::Str(frag) => {
                let mut line = format!("settermprop {prop} ").into_bytes();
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
                // The fixture declines a string, and the terminal goes on.
                return Some(0);
            }
            Value::Color(color) => self
                .log
                .line(format!("settermprop {prop} {}", color_text(color))),
        }
        Some(1)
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

fn color_text(color: &VTermColor) -> String {
    let kind = color.type_byte();
    let mut out = if kind & VTERM_COLOR_TYPE_MASK == VTERM_COLOR_INDEXED {
        format!("idx({}", color.index())
    } else {
        let (red, green, blue) = color.channels();
        format!("rgb({red},{green},{blue}")
    };
    if kind & VTERM_COLOR_DEFAULT_FG != 0 {
        out.push_str(",is_default_fg");
    }
    if kind & VTERM_COLOR_DEFAULT_BG != 0 {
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
    if let Some(leader) = csi.leader.filter(|leader| !leader.is_empty()) {
        line.push_str(" L=");
        for byte in leader.to_bytes() {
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
            write!(line, "{}{more}", arg & c_long::from(CSI_ARG_MASK))
                .expect("a string takes any write");
        }
    }
    if let Some(intermed) = csi.intermed.filter(|intermed| !intermed.is_empty()) {
        line.push_str(" I=");
        for byte in intermed.to_bytes() {
            write!(line, "{byte:02x}").expect("a string takes any write");
        }
    }
    line
}

fn osc_line(command: c_int, frag: &Fragment<'_>) -> Vec<u8> {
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
    fn text(&mut self, bytes: &[u8]) -> Option<c_int> {
        let taken = bytes
            .iter()
            .position(|&b| b < 0x20 || b == 0x7f || (0x80..0xa0).contains(&b))
            .unwrap_or(bytes.len());
        let hex: Vec<String> = bytes[..taken].iter().map(|b| format!("{b:x}")).collect();
        self.0.line(format!("text {}", hex.join(",")));
        Some(c_int::try_from(taken).expect("a write is short"))
    }
    fn control(&mut self, control: u8) -> Option<c_int> {
        self.0.line(format!("control {control:02x}"));
        Some(1)
    }
    fn escape(&mut self, sequence: &[u8]) -> Option<c_int> {
        let mut line = b"escape ".to_vec();
        line.extend_from_slice(sequence);
        self.0.line(line);
        Some(1)
    }
    fn csi(&mut self, csi: &Csi<'_>) -> Option<c_int> {
        self.0.line(csi_line(csi));
        Some(1)
    }
    fn osc(&mut self, command: c_int, frag: Fragment<'_>) -> Option<c_int> {
        self.0.line(osc_line(command, &frag));
        Some(1)
    }
    fn dcs(&mut self, command: &[u8], frag: Fragment<'_>) -> Option<c_int> {
        self.0.line(dcs_line(command, &frag));
        Some(1)
    }
    fn apc(&mut self, frag: Fragment<'_>) -> Option<c_int> {
        self.0.line(string_line("apc", "[", &frag));
        Some(1)
    }
    fn pm(&mut self, frag: Fragment<'_>) -> Option<c_int> {
        self.0.line(string_line("pm", "[", &frag));
        Some(1)
    }
    fn sos(&mut self, frag: Fragment<'_>) -> Option<c_int> {
        self.0.line(string_line("sos", "[", &frag));
        Some(1)
    }
    fn resize(&mut self, _: c_int, _: c_int) -> Option<c_int> {
        None
    }
}

/// The sequences the state machine does not recognise, logged as the
/// parser's would be.
#[derive(Debug)]
struct FallbackLog(Log);

impl Fallbacks for FallbackLog {
    fn control(&mut self, control: u8) -> Option<c_int> {
        self.0.line(format!("control {control:02x}"));
        Some(1)
    }
    fn csi(&mut self, csi: &Csi<'_>) -> Option<c_int> {
        self.0.line(csi_line(csi));
        Some(1)
    }
    fn osc(&mut self, command: c_int, frag: Fragment<'_>, _: &mut StateCx<'_>) -> Option<c_int> {
        self.0.line(osc_line(command, &frag));
        Some(1)
    }
    fn dcs(&mut self, command: &[u8], frag: Fragment<'_>) -> Option<c_int> {
        self.0.line(dcs_line(command, &frag));
        Some(1)
    }
    fn apc(&mut self, frag: Fragment<'_>) -> Option<c_int> {
        self.0.line(string_line("apc", "[", &frag));
        Some(1)
    }
    fn pm(&mut self, frag: Fragment<'_>) -> Option<c_int> {
        self.0.line(string_line("pm", "[", &frag));
        Some(1)
    }
    fn sos(&mut self, frag: Fragment<'_>) -> Option<c_int> {
        self.0.line(string_line("sos", "[", &frag));
        Some(1)
    }
}

#[derive(Debug)]
struct SelectionLog(Log);

impl SelectionHost for SelectionLog {
    fn takes_set(&self) -> bool {
        true
    }
    fn set(&mut self, mask: VTermSelectionMask, frag: Fragment<'_>) -> Option<c_int> {
        let name = format!("selection-set mask={mask:04X}");
        self.0.line(string_line(&name, "[", &frag));
        Some(1)
    }
    fn query(&mut self, mask: VTermSelectionMask) -> Option<c_int> {
        self.0.line(format!("selection-query mask={mask:04X}"));
        Some(1)
    }
}

/// A host that keeps no screen and logs what it is asked to draw.
#[derive(Debug)]
struct StateLog(Shared);

impl StateHost for StateLog {
    fn putglyph(&mut self, info: &VTermGlyphInfo, pos: VTermPos) -> Option<c_int> {
        if !self.0.wants.putglyph.get() {
            return Some(1);
        }
        let mut line = format!(
            "putglyph {} {} {},{}",
            self.0.glyph(info.schar),
            info.width,
            pos.row,
            pos.col
        );
        if info.protected_cell() != 0 {
            line.push_str(" prot");
        }
        if info.dwl() != 0 {
            line.push_str(" dwl");
        }
        match info.dhl() {
            0 => {}
            1 => line.push_str(" dhl-top"),
            2 => line.push_str(" dhl-bottom"),
            _ => line.push_str(" dhl-?"),
        }
        self.0.log.line(line);
        Some(1)
    }
    fn movecursor(&mut self, pos: VTermPos, _: VTermPos, _: c_int) -> Option<c_int> {
        self.0.movecursor(pos)
    }
    fn scrollrect(&mut self, rect: VTermRect, downward: c_int, rightward: c_int) -> Option<c_int> {
        if !self.0.wants.scrollrect.get() {
            return Some(0);
        }
        self.0.log.line(format!(
            "scrollrect {}..{},{}..{} => {downward:+},{rightward:+}",
            rect.start_row, rect.end_row, rect.start_col, rect.end_col
        ));
        Some(1)
    }
    fn moverect(&mut self, dest: VTermRect, src: VTermRect) -> Option<c_int> {
        self.0.moverect(dest, src)
    }
    fn erase(&mut self, rect: VTermRect, selective: bool) -> Option<c_int> {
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
        Some(1)
    }
    fn setpenattr(&mut self, _: VTermAttr, _: &Value<'_>) -> Option<c_int> {
        Some(1)
    }
    fn settermprop(&mut self, prop: VTermProp, val: &Value<'_>) -> Option<c_int> {
        self.0.settermprop(prop, val)
    }
    fn setlineinfo(&mut self, _: c_int, _: &VTermLineInfo, _: &VTermLineInfo) -> Option<c_int> {
        Some(1)
    }
    fn sb_clear(&mut self) -> Option<c_int> {
        if !self.0.wants.state_scrollback.get() {
            return Some(1);
        }
        self.0.log.line("sb_clear");
        Some(0)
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
    fn moverect(&mut self, dest: VTermRect, src: VTermRect) -> Option<c_int> {
        self.0.moverect(dest, src)
    }
    fn movecursor(&mut self, pos: VTermPos, _: VTermPos, _: c_int) -> Option<c_int> {
        self.0.movecursor(pos)
    }
    fn settermprop(&mut self, prop: VTermProp, val: &Value<'_>) -> Option<c_int> {
        self.0.settermprop(prop, val)
    }
    fn sb_pushline(&mut self, cells: &[VTermScreenCell]) -> Option<c_int> {
        if !self.0.wants.screen_scrollback.get() {
            return Some(1);
        }
        let eol = cells
            .iter()
            .rposition(|cell| cell.schar != 0)
            .map_or(0, |last| last + 1);
        let mut line = format!("sb_pushline {} =", cells.len());
        for cell in &cells[..eol] {
            line.push(' ');
            line.push_str(&self.0.glyph(cell.schar));
        }
        self.0.log.line(line);
        Some(1)
    }
    fn sb_popline(&mut self, cells: &mut [VTermScreenCell]) -> Option<c_int> {
        if !self.0.wants.screen_scrollback.get() {
            return Some(0);
        }
        // Every line of scrollback reads "ABCDE".
        for (cell, letter) in cells.iter_mut().zip(b'A'..) {
            cell.schar = if letter < b'F' { u32::from(letter) } else { 0 };
            cell.width = 1;
        }
        self.0.log.line(format!("sb_popline {}", cells.len()));
        Some(1)
    }
    fn sb_clear(&mut self) -> Option<c_int> {
        if !self.0.wants.screen_scrollback.get() {
            return Some(1);
        }
        self.0.log.line("sb_clear");
        Some(0)
    }
}

/// The modifiers a case names by letter: `C`, `S`, `A`.
fn modifiers(letters: &str) -> VTermModifier {
    letters.bytes().fold(0, |mods, letter| {
        mods | match letter {
            b'C' => VTERM_MOD_CTRL,
            b'S' => VTERM_MOD_SHIFT,
            b'A' => VTERM_MOD_ALT,
            other => panic!("no modifier {}", char::from(other)),
        }
    })
}

fn show(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// A 25x80 UTF-8 terminal and the log its hosts write.
pub(crate) struct Term {
    vt: Box<VTerm>,
    shared: Shared,
}

impl Term {
    pub(crate) fn new() -> Term {
        let shared = Shared {
            log: Log::default(),
            wants: Rc::default(),
            glyphs: GlyphTable::shared(),
        };
        let mut vt = VTerm::new(25, 80, Box::new(shared.glyphs.clone()));
        let log = shared.log.clone();
        vt.set_output(move |bytes| {
            let hex: Vec<String> = bytes.iter().map(|b| format!("{b:x}")).collect();
            log.line(format!("output {}", hex.join(",")));
        });
        vt.set_utf8(true);
        Term { vt, shared }
    }

    pub(crate) fn cols(&self) -> c_int {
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
            self.vt.obtain_screen().enable_reflow(true);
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
        self.vt.input_write(input);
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
    pub(crate) fn cursor(&self, row: c_int, col: c_int) {
        let pos = self.vt.cursor_pos();
        assert_eq!((row, col), (pos.row, pos.col));
    }

    /// Row `row`'s marks are exactly the ones named: `dwl`, `dhl`, `cont`.
    #[track_caller]
    pub(crate) fn lineinfo(&self, row: c_int, expected: &str) {
        let info = self.vt.line_info(row).expect("a row of the terminal");
        let has = |name| expected.split(',').any(|mark| mark == name);
        assert_eq!(
            (has("dwl"), has("dhl"), has("cont")),
            (
                info.doublewidth() == 1,
                info.doubleheight() == 1,
                info.continuation() == 1
            )
        );
    }

    /// The pen's `attribute` is `expected`, a flag being 0 or 1.
    #[track_caller]
    pub(crate) fn pen(&self, attribute: &str, expected: u32) {
        let pen = self.vt.pen().expect("a state machine");
        let actual = match attribute {
            "bold" => pen.bold(),
            "underline" => pen.underline(),
            "italic" => pen.italic(),
            "blink" => pen.blink(),
            "reverse" => pen.reverse(),
            "font" => pen.font(),
            "dim" => pen.dim(),
            "overline" => pen.overline(),
            other => panic!("no pen attribute {other}"),
        };
        assert_eq!(expected, actual, "{attribute}");
    }

    pub(crate) fn resize(&mut self, rows: c_int, cols: c_int) {
        self.vt.set_size(rows, cols);
    }

    /// The screen's text in a rectangle: blanks as spaces where text
    /// follows them on the row, rows joined by newlines.
    fn text(&self, rect: VTermRect) -> Vec<u8> {
        let mut out = Vec::new();
        for row in rect.start_row..rect.end_row {
            let mut padding = 0;
            for col in rect.start_col..rect.end_col {
                let glyph = self
                    .vt
                    .stored_cell(VTermPos { row, col })
                    .map_or(0, |cell| cell.schar);
                match glyph {
                    0 => padding += 1,
                    // The gap behind a double-width glyph.
                    u32::MAX => {}
                    glyph => {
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
        start_row: c_int,
        start_col: c_int,
        end_row: c_int,
        end_col: c_int,
        expected: &[u8],
    ) {
        let rect = VTermRect {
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
        start_row: c_int,
        start_col: c_int,
        end_row: c_int,
        end_col: c_int,
        expected: &[u8],
    ) {
        let rect = VTermRect {
            start_row,
            end_row,
            start_col,
            end_col,
        };
        let hex: Vec<String> = self.text(rect).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(show(expected), hex.join(","));
    }

    #[track_caller]
    pub(crate) fn screen_row(&self, row: c_int, expected: &[u8]) {
        self.screen_row_to(row, expected, 80);
    }

    #[track_caller]
    pub(crate) fn screen_row_to(&self, row: c_int, expected: &[u8], end_col: c_int) {
        self.screen_chars(row, 0, row + 1, end_col, expected);
    }

    /// The cell at `row`/`col` as text: its codepoints, width, attributes
    /// and colours.
    #[track_caller]
    pub(crate) fn screen_cell(&mut self, row: c_int, col: c_int, expected: &[u8]) {
        let mut cell = ZERO_SCREEN_CELL;
        self.vt.get_cell(VTermPos { row, col }, &mut cell);
        let text = self.shared.glyphs.text(cell.schar);
        let mut actual = format!(
            "{{{}}} width={} attrs={{",
            codepoints(&text, "?", true),
            cell.width
        );
        let attrs = &cell.attrs;
        if attrs.bold() != 0 {
            actual.push('B');
        }
        if attrs.dim() != 0 {
            actual.push('D');
        }
        if attrs.underline() != 0 {
            write!(actual, "U{}", attrs.underline()).expect("a string takes any write");
        }
        if attrs.italic() != 0 {
            actual.push('I');
        }
        if attrs.blink() != 0 {
            actual.push('K');
        }
        if attrs.reverse() != 0 {
            actual.push('R');
        }
        if attrs.overline() != 0 {
            actual.push('O');
        }
        if attrs.font() != 0 {
            write!(actual, "F{}", attrs.font()).expect("a string takes any write");
        }
        if attrs.small() != 0 {
            actual.push('S');
        }
        if attrs.baseline() != 0 {
            actual.push(if attrs.baseline() == VTERM_BASELINE_RAISE {
                '^'
            } else {
                '_'
            });
        }
        actual.push_str("} ");
        if attrs.dwl() != 0 {
            actual.push_str("dwl ");
        }
        if attrs.dhl() != 0 {
            actual.push_str(if attrs.dhl() == 2 {
                "dhl-bottom "
            } else {
                "dhl-top "
            });
        }
        let fg = self.vt.rgb_of(cell.fg);
        let bg = self.vt.rgb_of(cell.bg);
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
    pub(crate) fn screen_eol(&self, row: c_int, col: c_int, expected: bool) {
        let (_, cols) = self.vt.size();
        let blank = (col..cols).all(|col| {
            self.vt
                .stored_cell(VTermPos { row, col })
                .is_none_or(|cell| cell.schar == 0)
        });
        assert_eq!(expected, blank);
    }

    /// The run of cells around `row`/`col` drawn as bold as it is, as
    /// `row,col-row,col`; the end column is the last of the run.
    #[track_caller]
    pub(crate) fn screen_attrs_extent(&self, row: c_int, col: c_int, expected: &[u8]) {
        let (_, cols) = self.vt.size();
        let bold = |col| {
            self.vt
                .stored_cell(VTermPos { row, col })
                .map(|cell| cell.pen.bold())
        };
        let target = bold(col);
        let start = (0..col)
            .rev()
            .find(|&c| bold(c) != target)
            .map_or(0, |c| c + 1);
        let end = (col + 1..cols).find(|&c| bold(c) != target).unwrap_or(cols) - 1;
        let actual = format!("{row},{start}-{},{end}", row + 1);
        assert_eq!(show(expected), actual);
    }

    pub(crate) fn mousemove(&mut self, row: c_int, col: c_int, mods: &str) {
        self.vt.mouse_move(row, col, modifiers(mods));
    }

    pub(crate) fn mousebtn(&mut self, press: char, button: c_int, mods: &str) {
        self.vt
            .mouse_button(button, matches!(press, 'd' | 'D'), modifiers(mods));
    }

    pub(crate) fn inchar(&mut self, c: u32, mods: &str) {
        self.vt.keyboard_unichar(c, modifiers(mods));
    }

    pub(crate) fn inkey(&mut self, key: &str, mods: &str) {
        let key = match key {
            "up" => VTERM_KEY_UP,
            "tab" => VTERM_KEY_TAB,
            "enter" => VTERM_KEY_ENTER,
            "bs" => VTERM_KEY_BACKSPACE,
            "del" => VTERM_KEY_DEL,
            "esc" => VTERM_KEY_ESCAPE,
            "f1" => VTERM_KEY_FUNCTION_0 + 1,
            "kp0" => VTERM_KEY_KP_0,
            _ => VTERM_KEY_NONE,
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
