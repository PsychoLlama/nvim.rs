//! The `redraw` notification, decoded.
//!
//! A server's `redraw` batch is an array of events, `[name, args, args,
//! ...]` each. One of them, `grid_line`, carries the screen: building an
//! array per cell would be most of what a redraw costs, so a [`Decoder`]
//! takes its cells a token at a time straight into a shared buffer. Every
//! other event it reads the name of, and leaves the arguments to whoever
//! decodes the rest of the channel's messages:
//!
//! ```
//! use tui::redraw::{Decoder, Progress};
//!
//! let mut decoder = Decoder::new();
//! decoder.begin();
//! // [["flush", []]]
//! let mut input: &[u8] = b"\x91\x92\xa5flush\x90";
//! assert!(matches!(decoder.advance(&mut input), Ok(Progress::Args)));
//! // The arguments are the caller's to read.
//! let event = decoder.event(apivalue::unpack(input).unwrap());
//! assert!(decoder.finish_call(), "the batch had one call");
//! # let _ = event;
//! ```
//!
//! The decoder is fed whatever has arrived. It commits the caller's input
//! only at a stage it can resume from, so a batch may come in any pieces.

#![forbid(unsafe_code)]

use crate::client::{self, Handler};
use crate::glyphs;
use crate::num::low_int;
use apivalue::Object;
use apivalue::unpack::unpack_integer_token;
use cells::{Glyph, MAX_GLYPH_SIZE};
use core::ffi::c_int;
use globalcell::GlobalCell;
use msgpack::{DecodeError, Kind, Token};

/// The longest event name read, the same limit as method names'.
const MAX_NAME: usize = 100;

/// The cells of the `grid_line` event being decoded.
static CELLS: GlobalCell<Cells> = GlobalCell::new(Cells::empty());

/// The cells of one `grid_line` event, as wide as the widest grid the
/// server has announced.
#[derive(Debug)]
struct Cells {
    glyphs: Vec<Glyph>,
    attrs: Vec<c_int>,
}

impl Cells {
    /// No room at all, until the first `grid_resize`.
    const fn empty() -> Self {
        Self {
            glyphs: Vec::new(),
            attrs: Vec::new(),
        }
    }

    /// Write one decoded cell; false when there is no such column.
    fn put(&mut self, col: usize, glyph: Glyph, attr: c_int) -> bool {
        let fits = col < self.glyphs.len();
        if fits {
            self.glyphs[col] = glyph;
            self.attrs[col] = attr;
        }
        fits
    }
}

/// Make room for `grid_line` events `width` cells wide. The server may not
/// send more cells than the grid it announced: a column past it is
/// malformed.
pub(crate) fn widen(width: usize) {
    CELLS.with_mut(|cells| {
        if cells.glyphs.len() < width {
            cells.glyphs.resize(width, Glyph::EMPTY);
            cells.attrs.resize(width, 0);
        }
    });
}

/// Lend the decoded cells to `paint`, which must not reach them again.
pub(crate) fn with_cells<R>(paint: impl FnOnce(&[Glyph], &[c_int]) -> R) -> R {
    CELLS.with(|cells| paint(&cells.glyphs, &cells.attrs))
}

/// One `redraw` event, for [`client::apply`].
#[derive(Debug)]
pub struct Event(pub(crate) Call);

#[derive(Debug)]
pub(crate) enum Call {
    /// A `grid_line`, whose cells are in the shared buffer.
    Line(Line),
    /// Any other event the client knows, with its arguments.
    Other(fn(apivalue::Array), Object),
    /// One it does not.
    Unknown,
}

/// A `grid_line` event, mid-flight or whole, apart from its cells.
#[derive(Clone, Default, Debug)]
pub(crate) struct Line {
    /// The grid, the row and the first column.
    pub(crate) args: [c_int; 3],
    icell: c_int,
    ncells: c_int,
    /// How many columns the cells read so far fill.
    pub(crate) coloff: c_int,
    /// The attributes of the cell read last, which the next one inherits.
    pub(crate) cur_attr: c_int,
    /// How many columns to blank past the cells.
    pub(crate) clear_width: c_int,
    /// Whether the line goes on in the next row.
    pub(crate) wrap: bool,
}

/// What the decoder expects next.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    /// The array of events.
    Batch,
    /// One event: its name, then its calls' arguments.
    Event,
    /// The arguments of an event that is not a `grid_line`.
    Args,
    /// A `grid_line`'s fixed leading arguments.
    LineHead,
    /// Its cells.
    LineCells,
    /// Its trailing `wrap` flag.
    LineWrap,
}

/// How far [`Decoder::advance`] got.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Progress {
    /// Not all of an event has arrived.
    Pending,
    /// The next thing in the input is the array of an event's arguments,
    /// which is the caller's to read and to hand to [`Decoder::event`].
    Args,
    /// A `grid_line` is whole: [`Decoder::line`] takes it.
    Line,
}

/// The stream is not a well-formed `redraw` batch.
#[derive(Debug)]
pub struct Malformed;

/// Why a stage stopped short.
#[derive(Debug)]
enum Halt {
    /// Not all of it has arrived. The input stays where it was last
    /// committed, so the stage restarts when more bytes turn up.
    Incomplete,
    /// It is [`Malformed`].
    Invalid,
}

/// A `redraw` batch's decoder.
#[derive(Debug)]
pub struct Decoder {
    stage: Stage,
    events_left: c_int,
    calls_left: c_int,
    handler: Option<Handler>,
    line: Line,
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            stage: Stage::Batch,
            events_left: 0,
            calls_left: 0,
            handler: None,
            line: Line::default(),
        }
    }

    /// A batch starts here.
    pub fn begin(&mut self) {
        self.stage = Stage::Batch;
    }

    /// Decode as far as `input` holds, to the next call at the furthest,
    /// committing it past every stage that finished.
    pub fn advance(&mut self, input: &mut &[u8]) -> Result<Progress, Malformed> {
        self.parse(input).or_else(|halt| match halt {
            Halt::Incomplete => Ok(Progress::Pending),
            Halt::Invalid => Err(Malformed),
        })
    }

    /// The event whose arguments the caller has read.
    pub fn event(&self, args: Object) -> Event {
        Event(match self.handler {
            Some(Handler::Call(apply)) => Call::Other(apply, args),
            Some(Handler::Line) | None => Call::Unknown,
        })
    }

    /// The `grid_line` just decoded.
    pub fn line(&mut self) -> Event {
        Event(Call::Line(core::mem::take(&mut self.line)))
    }

    /// The call [`advance`](Self::advance) stopped at is dealt with.
    /// Answers whether that was the batch's last.
    pub fn finish_call(&mut self) -> bool {
        self.calls_left -= 1;
        self.stage = if self.calls_left > 0 {
            self.args_stage()
        } else if self.events_left > 0 {
            Stage::Event
        } else {
            return true;
        };
        false
    }

    /// Where the arguments of a call to the current event are read.
    fn args_stage(&self) -> Stage {
        match self.handler {
            Some(Handler::Line) => Stage::LineHead,
            _ => Stage::Args,
        }
    }

    /// Each stage falls through into the next, and the input is committed
    /// wherever a stage boundary is crossed, so an event that arrives in
    /// pieces resumes at the last boundary rather than at the start of the
    /// batch.
    fn parse(&mut self, input: &mut &[u8]) -> Result<Progress, Halt> {
        let mut cursor = Cursor::new(input);
        let mut stage = self.stage;

        if stage == Stage::Batch {
            self.events_left = array_len(cursor.array()?)?;
            stage = Stage::Event;
        }

        if stage == Stage::Event {
            let parts = array_len(cursor.array()?)?;
            if parts == 0 {
                return Err(Halt::Invalid);
            }
            let name = cursor.string(MAX_NAME)?;
            self.calls_left = parts - 1;
            self.handler = client::handler(name);
            self.events_left -= 1;
            *input = cursor.data;
            stage = self.args_stage();
            self.stage = stage;
        }

        if stage == Stage::Args {
            return Ok(Progress::Args);
        }

        let line = &mut self.line;
        if stage == Stage::LineHead {
            // [grid, row, startcol, [cells], wrap]
            if cursor.array()? != 5 {
                return Err(Halt::Invalid);
            }
            for slot in &mut line.args {
                *slot = cursor.int(Kind::Uint)?;
            }
            line.ncells = array_len(cursor.array()?)?;
            line.icell = 0;
            line.coloff = 0;
            line.cur_attr = -1;
            // Set by a trailing clear run only, so an event with no cells
            // must not inherit the previous event's.
            line.clear_width = 0;
            *input = cursor.data;
            stage = Stage::LineCells;
            self.stage = stage;
        }

        if stage == Stage::LineCells {
            while line.icell != line.ncells {
                parse_cell(line, &mut cursor)?;
                *input = cursor.data;
                line.icell += 1;
            }
            self.stage = Stage::LineWrap;
        }

        line.wrap = cursor.next(Kind::Bool)? == Token::Bool(true);
        *input = cursor.data;
        Ok(Progress::Line)
    }
}

/// An array header's length as the `int` count the decoder steps down.
/// A server is input: a length past `INT_MAX` is no redraw batch (it
/// would count down through `INT_MIN`).
fn array_len(len: u32) -> Result<c_int, Halt> {
    c_int::try_from(len).map_err(|_| Halt::Invalid)
}

/// Whether a token of kind `actual` does where `expected` is called for. A
/// binary blob does for a string (clients differ on which they send), and
/// a non-negative number is encoded unsigned whatever it stands for.
fn token_matches(expected: Kind, actual: Kind) -> bool {
    actual == expected
        || (expected == Kind::Str && actual == Kind::Bin)
        || (expected == Kind::Int && actual == Kind::Uint)
}

/// Whether a run of cells is the trailing "clear the rest of the line"
/// marker rather than something to draw.
fn is_clear_run(is_last_cell: bool, cell: &[u8], repeat: c_int) -> bool {
    is_last_cell && cell == b" " && repeat > 1
}

/// The bytes still to be read, a token at a time.
#[derive(Debug)]
struct Cursor<'a> {
    data: &'a [u8],
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Cursor { data }
    }

    /// Reads one token and checks it is the kind this position calls for.
    fn next(&mut self, expected: Kind) -> Result<Token, Halt> {
        match Token::take(&mut self.data) {
            Err(DecodeError::Incomplete { .. }) => Err(Halt::Incomplete),
            Ok(token) if token_matches(expected, token.kind()) => Ok(token),
            Ok(_) | Err(DecodeError::Invalid) => Err(Halt::Invalid),
        }
    }

    /// An array header: how many items it announces.
    fn array(&mut self) -> Result<u32, Halt> {
        Ok(self.next(Kind::Array)?.count().unwrap_or(0))
    }

    /// A string (or blob) of at most `max` bytes: its bytes. A longer one
    /// is refused before its bytes are waited for: one larger than the read
    /// buffer would never arrive whole.
    fn string(&mut self, max: usize) -> Result<&'a [u8], Halt> {
        let len = self.next(Kind::Str)?.body_len() as usize;
        if len > max {
            return Err(Halt::Invalid);
        }
        self.take(len)
    }

    /// An integer of the sign `expected` says, as the `int` every redraw
    /// argument is -- by wrapping, for a server that sends one too wide.
    fn int(&mut self, expected: Kind) -> Result<c_int, Halt> {
        let token = self.next(expected)?;
        Ok(low_int(
            unpack_integer_token(token).expect("an integer token"),
        ))
    }

    /// Consumes `len` bytes of payload and hands them back, or answers that
    /// they have not all arrived.
    fn take(&mut self, len: usize) -> Result<&'a [u8], Halt> {
        if len > self.data.len() {
            return Err(Halt::Incomplete);
        }
        let (taken, rest) = self.data.split_at(len);
        self.data = rest;
        Ok(taken)
    }
}

/// Decodes `[text, attr?, repeat?]` into the shared line buffers.
///
/// `attr` persists across cells that omit it, which is what makes the wire
/// form compact. A run of spaces at the end of the line is not written at
/// all: it becomes the event's `clear_width`.
fn parse_cell(g: &mut Line, cursor: &mut Cursor<'_>) -> Result<(), Halt> {
    let arity = array_len(cursor.array()?)?;
    if !(1..=3).contains(&arity) {
        return Err(Halt::Invalid);
    }

    // What [`Glyphs::intern`](cells::Glyphs::intern) takes: shorter than `MAX_GLYPH_SIZE`, without
    // a NUL, and not starting with 0xFF (its glyph-cache index marker). A
    // server of this build never sends anything else.
    let cell_bytes = cursor.string(MAX_GLYPH_SIZE - 1)?;
    if cell_bytes.first() == Some(&0xFF) || cell_bytes.contains(&0) {
        return Err(Halt::Invalid);
    }

    if arity >= 2 {
        g.cur_attr = cursor.int(Kind::Int)?;
    }
    let repeat = if arity >= 3 {
        cursor.int(Kind::Uint)?
    } else {
        1
    };

    g.clear_width = 0;
    let glyph = glyphs::intern(cell_bytes);
    if is_clear_run(g.icell == g.ncells - 1, cell_bytes, repeat) {
        g.clear_width = repeat;
        return Ok(());
    }

    for _ in 0..repeat {
        // A negative `coloff` cannot happen — it starts at zero and only
        // grows — and `usize::try_from` turning one into "out of bounds" is
        // the safe reading of upstream's bare `(size_t)` cast either way.
        let Ok(coloff) = usize::try_from(g.coloff) else {
            return Err(Halt::Invalid);
        };
        if !CELLS.with_mut(|cells| cells.put(coloff, glyph, g.cur_attr)) {
            return Err(Halt::Invalid);
        }
        g.coloff += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use apivalue::Integer;
    use apivalue::unpack::scalar_object;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    fn cursor(bytes: &[u8]) -> Cursor<'_> {
        Cursor::new(bytes)
    }

    /// The integer a scalar token decoded to, or `None` if it did not decode
    /// to an integer at all.
    fn integer_of(object: Object) -> Option<Integer> {
        object.as_integer()
    }

    #[test]
    fn an_array_longer_than_int_is_no_redraw_batch() {
        assert!(matches!(array_len(0x7fff_ffff), Ok(c_int::MAX)));
        assert!(matches!(array_len(0x8000_0000), Err(Halt::Invalid)));
        // An `array 32` header of 2^31 items, as a hostile server sends it.
        let bytes = [0xddu8, 0x80, 0x00, 0x00, 0x00];
        let len = cursor(&bytes).array().ok();
        assert!(matches!(array_len(len.unwrap()), Err(Halt::Invalid)));
    }

    #[test]
    fn a_cursor_walks_a_sequence_of_tokens() {
        // [1, 2] then a bare 3, as three separate reads.
        let bytes = [0x92u8, 0x01, 0x02, 0x03];
        let mut c = cursor(&bytes);
        assert_eq!(c.array().ok(), Some(2));
        assert_eq!(c.data.len(), 3);
        assert_eq!(
            integer_of(scalar_object(c.next(Kind::Uint).unwrap()).unwrap()),
            Some(1)
        );
        assert_eq!(
            integer_of(scalar_object(c.next(Kind::Uint).unwrap()).unwrap()),
            Some(2)
        );
        assert_eq!(
            integer_of(scalar_object(c.next(Kind::Uint).unwrap()).unwrap()),
            Some(3)
        );
        assert_eq!(c.data.len(), 0);
        assert!(matches!(c.next(Kind::Uint), Err(Halt::Incomplete)));
    }

    #[test]
    fn a_truncated_token_is_incomplete_and_a_bad_one_is_invalid() {
        // A uint64 tag with only one of its eight payload bytes.
        let truncated = [0xcfu8, 0x00];
        assert!(matches!(
            cursor(&truncated).next(Kind::Uint),
            Err(Halt::Incomplete)
        ));
        // An empty buffer is the same answer: wait for more.
        assert!(matches!(
            cursor(&[]).next(Kind::Array),
            Err(Halt::Incomplete)
        ));
        // 0xc1 is msgpack's one reserved byte.
        assert!(matches!(
            cursor(&[0xc1u8]).next(Kind::Uint),
            Err(Halt::Invalid)
        ));
        // A well-formed token of the wrong kind is invalid, not incomplete —
        // the stream is not a redraw batch and no amount of waiting helps.
        assert!(matches!(
            cursor(&[0x80u8]).next(Kind::Array),
            Err(Halt::Invalid)
        ));
    }

    #[test]
    fn the_two_interchangeable_kinds_are_accepted_through_the_cursor() {
        // A blob header where a string is wanted: clients differ on which
        // they send for a method name or a cell's text.
        assert!(cursor(&[0xc4u8, 0x01, b'x']).next(Kind::Str).is_ok());
        assert!(matches!(
            cursor(&[0xa1u8, b'x']).next(Kind::Bin),
            Err(Halt::Invalid)
        ));
        // An unsigned integer where a signed one is wanted: a non-negative
        // highlight id encodes as unsigned.
        assert!(cursor(&[0x07u8]).next(Kind::Int).is_ok());
        assert!(matches!(
            cursor(&[0xffu8]).next(Kind::Uint),
            Err(Halt::Invalid)
        ));
    }

    #[test]
    fn take_hands_back_the_payload_and_advances() {
        let bytes = [0xa3u8, b'a', b'b', b'c'];
        let mut c = cursor(&bytes);
        let len = c.next(Kind::Str).unwrap().body_len() as usize;
        assert_eq!(len, 3);
        assert!(matches!(
            Cursor::new(c.data).take(len + 1),
            Err(Halt::Incomplete)
        ));
        let payload = c.take(len).unwrap();
        assert_eq!(c.data.len(), 0);
        assert_eq!(payload, b"abc");
    }

    #[test]
    fn scalars_decode_to_the_object_they_stand_for() {
        let mut c = cursor(&[0xc0u8]);
        assert!(scalar_object(c.next(Kind::Nil).unwrap()).unwrap().is_nil());

        let mut c = cursor(&[0xc3u8]);
        let boolean = scalar_object(c.next(Kind::Bool).unwrap()).unwrap();
        assert_eq!(boolean.as_boolean(), Some(true));

        // Both signs reach the same `Integer`, which is what `msgpackparse()`
        // and the RPC decoder agree on.
        let mut c = cursor(&[0xffu8]);
        assert_eq!(
            integer_of(scalar_object(c.next(Kind::Int).unwrap()).unwrap()),
            Some(-1)
        );
        let mut c = cursor(&[0xcfu8, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
        assert_eq!(
            integer_of(scalar_object(c.next(Kind::Uint).unwrap()).unwrap()),
            Some(-1)
        );

        let mut c = cursor(&[0xcbu8, 0x3f, 0xf0, 0, 0, 0, 0, 0, 0]);
        let float = scalar_object(c.next(Kind::Float).unwrap()).unwrap();
        assert!((float.as_float().unwrap() - 1.0).abs() < f64::EPSILON);

        // A container header is not a scalar: the tree parser allocates for
        // it instead.
        let mut c = cursor(&[0x92u8, 0x01, 0x02]);
        assert!(scalar_object(c.next(Kind::Array).unwrap()).is_none());
    }

    #[test]
    fn an_integer_token_reads_the_same_either_way_it_was_encoded() {
        let mut c = cursor(&[0x7fu8]);
        assert_eq!(unpack_integer_token(c.next(Kind::Uint).unwrap()), Some(127));
        let mut c = cursor(&[0xd0u8, 0x80]);
        assert_eq!(unpack_integer_token(c.next(Kind::Int).unwrap()), Some(-128));
        // A string token carries no integer at all.
        let mut c = cursor(&[0xa0u8]);
        assert_eq!(unpack_integer_token(c.next(Kind::Str).unwrap()), None);
    }

    /// A decoder mid-batch, about to read a `grid_line`'s arguments.
    fn at_line() -> Decoder {
        Decoder {
            stage: Stage::LineHead,
            handler: Some(Handler::Line),
            calls_left: 1,
            ..Decoder::new()
        }
    }

    /// A `grid_line` with no cells clears nothing, whatever the event before
    /// it cleared (it used to inherit that event's `clear_width`, painted in
    /// the attribute -1 no cell had set).
    #[test]
    fn a_line_with_no_cells_clears_nothing() {
        let mut decoder = at_line();
        // [1, 0, 0, [[" ", 0, 5]], false]: a trailing clear run of five.
        let mut input: &[u8] = &[
            0x95, 0x01, 0x00, 0x00, 0x91, 0x93, 0xa1, b' ', 0x00, 0x05, 0xc2,
        ];
        assert!(matches!(decoder.advance(&mut input), Ok(Progress::Line)));
        assert_eq!(decoder.line.clear_width, 5);
        // [1, 0, 0, [], false]
        let mut input: &[u8] = &[0x95, 0x01, 0x00, 0x00, 0x90, 0xc2];
        decoder.stage = Stage::LineHead;
        assert!(matches!(decoder.advance(&mut input), Ok(Progress::Line)));
        assert_eq!(decoder.line.clear_width, 0);
        assert_eq!(decoder.line.cur_attr, -1);
    }

    #[test]
    fn a_call_is_followed_by_the_next_of_its_event_then_the_next_event() {
        let mut decoder = at_line();
        (decoder.calls_left, decoder.events_left) = (2, 1);
        assert!(!decoder.finish_call());
        assert_eq!(decoder.stage, Stage::LineHead);
        assert!(!decoder.finish_call());
        assert_eq!(decoder.stage, Stage::Event);

        let mut decoder = Decoder::new();
        (decoder.calls_left, decoder.events_left) = (2, 0);
        assert!(!decoder.finish_call());
        assert_eq!(decoder.stage, Stage::Args);
        assert!(decoder.finish_call(), "the batch is over");
    }

    #[test]
    fn only_a_run_of_spaces_at_the_end_clears() {
        assert!(is_clear_run(true, b" ", 40));
        // A single space is a space, not a clear.
        assert!(!is_clear_run(true, b" ", 1));
        assert!(!is_clear_run(false, b" ", 40));
        assert!(!is_clear_run(true, b"x", 40));
        assert!(!is_clear_run(true, "\u{a0}".as_bytes(), 40));
    }

    /// `[["grid_line", [2, 0, 0, cells, false]]]`, with `cells` spelled out
    /// by the caller.
    fn batch(cells: &[u8]) -> Vec<u8> {
        let mut out = vec![0x91, 0x92];
        out.extend(b"\xa9grid_line");
        out.extend([0x95, 0x02, 0x00, 0x00]);
        out.extend_from_slice(cells);
        out.push(0xc2);
        out
    }

    /// Room for 16 cells, and the shared cells to oneself: libtest runs the
    /// cases side by side.
    fn wide_cells() -> MutexGuard<'static, ()> {
        static CELLS_IN_USE: Mutex<()> = Mutex::new(());
        let held = CELLS_IN_USE.lock().unwrap_or_else(PoisonError::into_inner);
        widen(16);
        held
    }

    /// Feed `batch` as it arrives, `step` bytes at a time.
    fn decode(batch: &[u8], step: usize) -> Line {
        let mut decoder = Decoder::new();
        decoder.begin();
        let (mut read, mut arrived) = (0, 0);
        loop {
            assert!(arrived < batch.len(), "every byte came and no event did");
            arrived = (arrived + step).min(batch.len());
            let mut input = &batch[read..arrived];
            let progress = decoder.advance(&mut input).expect("a well-formed batch");
            read = arrived - input.len();
            if progress == Progress::Line {
                assert_eq!(arrived, batch.len(), "an event before its last byte");
                let Event(Call::Line(line)) = decoder.line() else {
                    panic!("a grid_line is a line");
                };
                return line;
            }
            assert_eq!(progress, Progress::Pending);
        }
    }

    /// A line decodes the same in whatever pieces it arrives. Pausing
    /// between the cells and the `wrap` flag used to walk off the end of the
    /// half-filled event (#25184).
    #[test]
    fn a_line_decodes_in_any_pieces() {
        let _cells = wide_cells();
        // Two cells, repeated twice and three times.
        let batch = batch(&[
            0x92, 0x93, 0xa1, b'a', 0x00, 0x02, 0x93, 0xa1, b'b', 0x01, 0x03,
        ]);
        for step in 1..=batch.len() {
            let line = decode(&batch, step);
            assert_eq!(line.args, [2, 0, 0]);
            assert_eq!((line.ncells, line.coloff), (2, 5));
            assert!(!line.wrap);
            with_cells(|glyphs, attrs| {
                assert_eq!(glyphs[1..3], [Glyph::ascii(b'a'), Glyph::ascii(b'b')]);
                assert_eq!(attrs[1..3], [0, 1]);
            });
        }
    }

    /// The decoder used to read the first cell before checking whether there
    /// was one (#25184).
    #[test]
    fn a_line_with_no_cells_decodes() {
        let batch = batch(&[0x90]);
        assert_eq!(decode(&batch, batch.len()).ncells, 0);
    }

    #[test]
    fn more_cells_than_the_grid_is_wide_are_malformed() {
        let _cells = wide_cells();
        // One cell repeated 10,000 times.
        let batch = batch(&[0x91, 0x93, 0xa1, b'a', 0x00, 0xcd, 0x27, 0x10]);
        let mut decoder = Decoder::new();
        assert!(decoder.advance(&mut &batch[..]).is_err());
    }
}
