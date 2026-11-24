#![forbid(unsafe_code)]
// the terminal's C callback typedefs, read against upstream's `terminal.c`.
#![allow(non_camel_case_types)]

//! One terminal's state: the emulator and its pending output, the scrollback
//! ring, the cursor, and the options a channel opens it with.

use crate::grid::schar_from_buf;
use crate::mbyte::{Codepoint, c_partial_cells_in, iscomposing};
use crate::os::libc::uint16_t;
use crate::types::{Handle, RefcountSize};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use vterm::host::{Glyph, Glyphs};
use vterm::types::{VTerm, VTermScreenCell, VTermTerminator};

/// How much of a selection sequence vterm decodes before it hands a chunk
/// over.
pub(crate) const SELECTIONBUF_SIZE: usize = 0x400;

/// One `:terminal` buffer's emulator state.
///
/// Owned by the buffer it draws into: `terminal_alloc` makes it and
/// `terminal_destroy` frees it. Not `Copy` — there is exactly one of
/// these per terminal buffer, reached through `Buffer::terminal`, and
/// duplicating it would duplicate the allocations it owns. Reached
/// through `winlayer::Term`, which lends only `&terminal`: every field that
/// changes is a `Cell` (a value read and stored whole) or a `RefCell` (a
/// value borrowed across a call), so a write through one copy of the handle
/// while another copy is mid-call is a `set`, or a borrow the `RefCell`
/// refuses with a panic -- never a second `&mut`. The emulator is the one
/// that matters: `vt.borrow_mut().input_write(..)` runs vterm's callbacks,
/// which reach this terminal again through their own copy.
#[derive(Debug)]
pub(crate) struct terminal {
    pub opts: TerminalOptions,
    /// The emulator the child's output is written into.
    pub vt: RefCell<Box<VTerm>>,
    /// Where a screen row is rendered to text before being written into
    /// the buffer's lines. Grown to fit the widest row seen and then
    /// reused, so the refresh does not allocate per line.
    pub textbuf: RefCell<Vec<u8>>,
    pub sb: RefCell<Scrollback>,
    pub old_sb_deleted: Cell<usize>,
    pub old_height: Cell<::core::ffi::c_int>,
    /// The window title being reassembled from the fragments vterm hands
    /// over. Empty between titles.
    pub title: RefCell<Vec<u8>>,
    pub buf_handle: Cell<Handle>,
    pub in_altscreen: Cell<bool>,
    pub suspended: Cell<bool>,
    pub closed: Cell<bool>,
    pub destroy: Cell<bool>,
    pub forward_mouse: Cell<bool>,
    pub invalid_start: Cell<::core::ffi::c_int>,
    pub invalid_end: Cell<::core::ffi::c_int>,
    pub cursor: TerminalCursor,
    pub pending: TerminalPending,
    pub streamed_paste: Cell<bool>,
    pub theme_updates: Cell<bool>,
    pub synchronized_output: Cell<bool>,
    pub sync_flush_pending: Cell<bool>,
    pub color_set: Cell<[bool; 16]>,
    /// The clipboard write being reassembled. Empty between writes.
    pub selection: RefCell<Vec<u8>>,
    /// The escape sequence currently being reassembled from the fragments
    /// vterm hands over, terminator excluded.
    pub termrequest_buffer: RefCell<Vec<u8>>,
    pub termrequest_terminator: Cell<VTermTerminator>,
    pub refcount: Cell<RefcountSize>,
    /// What vterm wrote for the child during the emulator call in progress
    /// (key and mouse encodings, query replies). Sent once the call has
    /// returned and let go of `vt` (`terminal::with_vt`): sending runs the
    /// driver's write callback, which may be Lua that feeds this terminal.
    pub output: RefCell<Vec<u8>>,
}
impl terminal {
    /// A terminal with everything at rest, for `terminal_alloc` to fill in.
    ///
    /// This stands in for the `xcalloc` the transpiled code used: every
    /// field starts as the all-zeroes value C would have produced, so the
    /// initialisation that follows is the same one the C did.
    pub(crate) fn new(opts: TerminalOptions, buf_handle: Handle) -> Self {
        let vt = VTerm::new(
            ::core::ffi::c_int::from(opts.height),
            ::core::ffi::c_int::from(opts.width),
            Box::new(EditorGlyphs),
        );
        Self {
            opts,
            buf_handle: Cell::new(buf_handle),
            vt: RefCell::new(vt),
            textbuf: RefCell::default(),
            sb: RefCell::default(),
            old_sb_deleted: Cell::new(0),
            old_height: Cell::new(0),
            title: RefCell::default(),
            in_altscreen: Cell::new(false),
            suspended: Cell::new(false),
            closed: Cell::new(false),
            destroy: Cell::new(false),
            forward_mouse: Cell::new(false),
            invalid_start: Cell::new(0),
            invalid_end: Cell::new(0),
            cursor: TerminalCursor::default(),
            pending: TerminalPending::default(),
            streamed_paste: Cell::new(false),
            theme_updates: Cell::new(false),
            synchronized_output: Cell::new(false),
            sync_flush_pending: Cell::new(false),
            color_set: Cell::new([false; 16]),
            selection: RefCell::default(),
            termrequest_buffer: RefCell::default(),
            termrequest_terminator: Cell::new(0),
            refcount: Cell::new(RefcountSize::ZERO),
            output: RefCell::default(),
        }
    }

    /// One more owner: a request or a terminal-mode loop standing on it.
    pub(crate) fn retain(&self) {
        let mut count = self.refcount.get();
        count.retain();
        self.refcount.set(count);
    }

    /// One fewer owner.
    pub(crate) fn release(&self) {
        let mut count = self.refcount.get();
        count.release();
        self.refcount.set(count);
    }
}

/// The rows that have scrolled off the top of a terminal's screen.
///
/// Newest first: index 0 scrolled away most recently, index `len() - 1` is
/// the oldest still kept. vterm pushes at the new end and pops from it, and
/// eviction happens at the old end, so both are ends of a deque rather than
/// a shift of the whole array — which is what the C did, once per pushed
/// row.
///
/// A capacity of zero means the scrollback has not been sized yet: that
/// waits until there is a buffer to read `'scrollback'` from.
#[derive(Default, Debug)]
pub(crate) struct Scrollback {
    rows: VecDeque<Box<[VTermScreenCell]>>,
    capacity: usize,
    /// Rows pushed but not yet mirrored into the buffer by the refresh.
    pending: ::core::ffi::c_int,
    /// Rows evicted since the terminal opened. Buffer line numbers are
    /// relative to this, so it only ever grows.
    deleted: usize,
}

impl Scrollback {
    pub(crate) fn is_sized(&self) -> bool {
        self.capacity > 0
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub(crate) fn pending(&self) -> ::core::ffi::c_int {
        self.pending
    }

    pub(crate) fn deleted(&self) -> usize {
        self.deleted
    }

    pub(crate) fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity;
    }

    /// The row `index` places above the top of the screen, newest first.
    pub(crate) fn row(&self, index: usize) -> Option<&[VTermScreenCell]> {
        self.rows.get(index).map(|row| &**row)
    }

    /// Take `cells` as the row that just scrolled off the top.
    ///
    /// When the scrollback is full the oldest row makes way, and its
    /// allocation is reused if it is the right width — the common case,
    /// since a terminal that is not being resized pushes one width forever.
    pub(crate) fn push(&mut self, cells: &[VTermScreenCell]) {
        let mut reused = None;
        if self.rows.len() >= self.capacity
            && let Some(oldest) = self.rows.pop_back()
        {
            self.deleted += 1;
            if oldest.len() == cells.len() {
                reused = Some(oldest);
            }
        }
        let row = match reused {
            Some(mut row) => {
                row.copy_from_slice(cells);
                row
            }
            None => cells.to_vec().into_boxed_slice(),
        };
        self.rows.push_front(row);
        // Capped rather than counted: the refresh can only ever owe the
        // buffer as many rows as are actually kept. The comparison is the row
        // count's, so it happens in `usize`; `pending` is never negative.
        if usize::try_from(self.pending).unwrap_or(0) < self.capacity {
            self.pending += 1;
        }
    }

    /// Give the most recently scrolled-off row back to the screen.
    ///
    /// `cells` is vterm's row buffer. A stored row narrower than that leaves
    /// the tail blank; a wider one is truncated.
    pub(crate) fn pop(
        &mut self,
        cells: &mut [VTermScreenCell],
        old_height: &mut ::core::ffi::c_int,
    ) -> bool {
        let Some(row) = self.rows.pop_front() else {
            return false;
        };
        // A row the refresh had not yet mirrored simply cancels out.
        // Anything else means the screen grew by a line.
        if self.pending > 0 {
            self.pending -= 1;
        } else {
            *old_height += 1;
        }
        let copied = row.len().min(cells.len());
        cells[..copied].copy_from_slice(&row[..copied]);
        for cell in &mut cells[copied..] {
            cell.schar = 0;
            cell.width = 1;
        }
        true
    }

    /// Forget every row kept, without giving up the sizing.
    pub(crate) fn clear(&mut self) {
        self.deleted += self.rows.len();
        self.rows.clear();
        self.pending = 0;
    }

    /// Drop the oldest row, for trimming down to a lowered `'scrollback'`.
    ///
    /// Unlike eviction by [`Self::push`] this does not bump `deleted`: the
    /// caller is deleting the buffer's line itself and moving the marks, so
    /// the line numbering does not shift.
    pub(crate) fn drop_oldest(&mut self) {
        self.rows.pop_back();
    }

    /// Record that the refresh has appended one owed row to the buffer.
    pub(crate) fn mark_mirrored(&mut self) {
        self.pending -= 1;
    }
}
#[derive(Debug, Default)]
pub(crate) struct TerminalPending {
    pub resize: Cell<bool>,
    pub cursor: Cell<bool>,
    /// Where writes to the child go while a `TermRequest` autocommand is
    /// running, so that a handler's reply lands after the request has been
    /// fully reported. `None` the rest of the time, meaning "write through".
    /// Shared with the in-flight request, which flushes it.
    pub send: RefCell<Option<std::rc::Rc<RefCell<Vec<u8>>>>>,
    pub(crate) events: RefCell<Option<crate::event_queue::ParkingQueue>>,
}
#[derive(Debug, Default)]
pub(crate) struct TerminalCursor {
    pub row: Cell<::core::ffi::c_int>,
    pub col: Cell<::core::ffi::c_int>,
    pub shape: Cell<::core::ffi::c_int>,
    pub visible: Cell<bool>,
    pub blink: Cell<bool>,
}

/// What a terminal is built with: its size and its driver's callbacks, each
/// told the driver's id. Rust-only: no C code reads it.
#[derive(Clone, Debug)]
pub(crate) struct TerminalOptions {
    /// Who drives the terminal (a channel's id), handed to each callback.
    pub owner: u64,
    pub width: uint16_t,
    pub height: uint16_t,
    pub read_pause_cb: terminal_read_pause_cb,
    pub write_cb: terminal_write_cb,
    pub resize_cb: terminal_resize_cb,
    pub resume_cb: terminal_resume_cb,
    pub close_cb: terminal_close_cb,
    pub force_crlf: bool,
}
pub(crate) type terminal_close_cb = Option<fn(u64)>;
pub(crate) type terminal_read_pause_cb = Option<fn(bool, u64)>;
pub(crate) type terminal_resize_cb = Option<fn(uint16_t, uint16_t, u64)>;
pub(crate) type terminal_resume_cb = Option<fn(u64)>;
pub(crate) type terminal_write_cb = Option<fn(&[u8], u64)>;

pub(crate) type Terminal = terminal;

/// The editor's answers to the emulator's questions about text: clusters
/// gather as they do in a buffer, a cluster is as wide as the grid would draw
/// it ('ambiwidth', 'emoji', `setcellwidths()`), and a cell stores the
/// `schar` the grid itself would, so a terminal's row copies straight into
/// one.
#[derive(Clone, Copy, Debug)]
pub(crate) struct EditorGlyphs;

impl Glyphs for EditorGlyphs {
    fn joins(&self, prev: u32, next: u32, state: &mut i32) -> bool {
        iscomposing(
            Codepoint::new(prev.cast_signed()),
            Codepoint::new(next.cast_signed()),
            Some(state),
        )
    }
    fn width(&self, bytes: &[u8]) -> usize {
        usize::try_from(c_partial_cells_in(bytes, 0, bytes.len())).unwrap_or(0)
    }
    fn intern(&self, bytes: &[u8]) -> Glyph {
        schar_from_buf(bytes)
    }
}
