#![forbid(unsafe_code)]

//! The terminal user interface's state.
//!
//! One [`TUIData`] exists per UI process, holding everything the TUI knows
//! about the terminal it drives, with the input layer's [`TermInput`] inside
//! it. The lifecycle that fills these in lives in
//! [`tui`](crate::tui); what is here is the shape, and the
//! few invariants that can be kept by construction rather than by
//! convention -- see [`Staging`].

use crate::cursor::{self, Cursor};
use crate::lifecycle::Handles;
use crate::ugrid::UGrid;
use apivalue::Integer;
use cells::HlAttrs;
use core::ffi::{CStr, c_char, c_int};
use std::borrow::Cow;
use std::pin::Pin;
use terminfo::Entry;

pub(crate) type TermMode = core::ffi::c_uint;
pub(crate) type TermModeState = core::ffi::c_uint;

/// The staging buffer's size. A flush is one `uv_write`, so this also caps
/// how much can be written without a syscall.
pub(crate) const BUF_SIZE: usize = 65535;

/// How many named keys can wait for the next `nvim_input`, and the size of
/// the buffer they wait in.
pub(crate) const KEY_BUFFER_SIZE: usize = 0x1000;

/// Everything the TUI knows about the terminal it is driving.
///
/// One of these exists per UI process. It is built by
/// [`start`](crate::lifecycle::start) into a boxed cell and lives
/// as long as the process does. The handles libuv keeps by address are not
/// in the part this lends: they sit pinned behind [`Handles`], whose fields
/// only the TUI's libuv files reach, and only as raw pointers -- so nothing
/// handed a `&mut TUIData` can overwrite, swap or move one.
///
/// Holding a `&mut TUIData` means holding a TUI that `lifecycle::start` finished
/// setting up: the write handles are open and `ti` describes the terminal
/// on the other end. The modules that only paint (see
/// [`output`](crate::output),
/// [`paint`](crate::paint)) are safe on the
/// strength of that, rather than re-asserting it at every call. The half of
/// that which can be enforced rather than promised -- that what is staged
/// really is within the buffer -- is [`Staging`]'s doing.
#[derive(Debug)]
pub(crate) struct TUIData {
    /// Bytes on their way to the terminal.
    pub(crate) staging: Staging,
    pub(crate) input: TermInput,
    /// The handles libuv keeps by address: the write loop, the output
    /// handle, the resize watcher, the timers and the read stream. There is
    /// one, built with this state; nothing else can make another to swap
    /// in, and a pinned `!Unpin` value lends no `&mut`.
    pub(crate) handles: Pin<Box<Handles>>,
    /// This terminal's capabilities.
    pub(crate) ti: Entry,
    /// `$TERM`, or the name of the built-in entry standing in for it; `None`
    /// until the terminal is started and after it is stopped.
    pub(crate) term: Option<Cow<'static, CStr>>,
    /// Is the output a terminal? Painting's question; which output handle
    /// is open is [`Handles`]' own record, not this.
    pub(crate) out_isatty: bool,
    /// What the TUI believes is on the screen.
    pub(crate) grid: UGrid,
    /// Rectangles waiting to be repainted at the next flush.
    pub(crate) invalid_regions: Vec<Rect>,
    /// Where the editor last asked for the cursor, as opposed to where the
    /// terminal's cursor actually is (`grid.row`/`grid.col`).
    pub(crate) row: c_int,
    pub(crate) col: c_int,
    pub(crate) out_fd: c_int,
    /// Resizes the terminal made itself, whose echo is not to be acted on.
    pub(crate) pending_resize_events: c_int,
    /// Did `$TERM` resolve against the terminfo database, or fall back?
    pub(crate) terminfo_found_in_db: bool,
    pub(crate) can_change_scroll_region: bool,
    pub(crate) has_left_and_right_margin_mode: bool,
    pub(crate) has_sync_mode: bool,
    pub(crate) can_set_lr_margin: bool,
    pub(crate) can_scroll: bool,
    pub(crate) can_erase_chars: bool,
    /// Does the terminal leave the final column immediately, rather than on
    /// the next character?
    pub(crate) immediate_wrap_after_last_column: bool,
    /// "Background colour erase": erasing paints the current background.
    pub(crate) bce: bool,
    pub(crate) mouse_enabled: bool,
    pub(crate) mouse_move_enabled: bool,
    /// Mouse state to restore after a suspend.
    pub(crate) mouse_enabled_save: bool,
    pub(crate) title_enabled: bool,
    pub(crate) sync_output: bool,
    /// Has a flush opened a synchronised update that no final flush has
    /// closed yet?
    pub(crate) sync_output_active: bool,
    pub(crate) busy: bool,
    /// Is the terminal's cursor hidden right now?
    pub(crate) is_invisible: bool,
    /// Does the editor want it hidden?
    pub(crate) want_invisible: bool,
    pub(crate) set_cursor_color_as_str: bool,
    pub(crate) cursor_has_color: bool,
    /// Between the TUI starting and the first mode change.
    pub(crate) is_starting: bool,
    pub(crate) resize_events_enabled: bool,
    /// Terminal modes this TUI turned on and owes the terminal a reset for.
    pub(crate) modes: TermModes,
    /// Where a screenshot is being written instead of to the terminal.
    pub(crate) screenshot: Option<std::fs::File>,
    pub(crate) cursor_shapes: [Cursor; cursor::MODES],
    /// The colours unset colours fall back to.
    pub(crate) clear_attrs: HlAttrs,
    /// Every highlight the editor has defined, indexed by id. Ids the
    /// editor has not defined read as the default highlight.
    pub(crate) attrs: Vec<HlAttrs>,
    /// The attribute id the terminal is currently dressed for, or -1.
    pub(crate) print_attr_id: c_int,
    /// Is the terminal back at its own default attributes?
    pub(crate) default_attr: bool,
    pub(crate) set_default_colors: bool,
    /// Would erasing paint the right thing in the current attributes?
    pub(crate) can_clear_attr: bool,
    pub(crate) showing_mode: usize,
    pub(crate) verbose: Integer,
    pub(crate) terminfo_ext: TerminfoExt,
    pub(crate) can_set_title: bool,
    pub(crate) can_set_underline_color: bool,
    pub(crate) can_resize_screen: bool,
    pub(crate) stopped: bool,
    /// The size the editor has been told about.
    pub(crate) width: c_int,
    pub(crate) height: c_int,
    /// How many colours the terminal has, by its description.
    pub(crate) colors: c_int,
    /// `'termguicolors'`.
    pub(crate) rgb: bool,
    pub(crate) screen_or_tmux: bool,
    /// The hyperlink the cells being painted are inside, or -1.
    pub(crate) url: c_int,
}

/// The bytes on their way to the terminal.
///
/// The fields are private, and that is the point: everything outside knows
/// only that what is staged is staged and that there is room for what it is
/// about to add. [`output`](crate::output) writes what is
/// here straight to
/// the terminal without bounds-checking it first, which is sound because
/// nothing can put more in than fits.
#[derive(Debug)]
pub(crate) struct Staging {
    /// Boxed: 64 KiB has no business on the stack of whoever builds a TUI.
    buf: Box<[u8; BUF_SIZE]>,
    len: usize,
}

impl Default for Staging {
    fn default() -> Self {
        Self::new()
    }
}

impl Staging {
    pub(crate) fn new() -> Self {
        // A `[0; BUF_SIZE]` literal would be built on the stack and then
        // copied into the box, which is 64 KiB of pointless memcpy.
        let buf: Box<[u8; BUF_SIZE]> = vec![0; BUF_SIZE]
            .into_boxed_slice()
            .try_into()
            .expect("a boxed slice of exactly BUF_SIZE bytes");
        Self { buf, len: 0 }
    }

    /// How much more will fit before a flush is needed.
    pub(crate) fn room(&self) -> usize {
        BUF_SIZE - self.len
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Stage `bytes`. The caller flushes first if they do not fit --
    /// dropping them silently would put half a sequence on the wire.
    pub(crate) fn push(&mut self, bytes: &[u8]) {
        let end = self.len + bytes.len();
        assert!(end <= BUF_SIZE, "staged past the end of the buffer");
        self.buf[self.len..end].copy_from_slice(bytes);
        self.len = end;
    }

    /// Stage up to `count` copies of `byte`, returning how many fit.
    pub(crate) fn fill(&mut self, byte: u8, count: usize) -> usize {
        let taken = count.min(self.room());
        let end = self.len + taken;
        self.buf[self.len..end].fill(byte);
        self.len = end;
        taken
    }

    /// The room left, for the one writer that fills it in place: terminfo
    /// expands a capability straight into the buffer. What it wrote is
    /// staged by [`Self::commit`].
    pub(crate) fn spare(&mut self) -> &mut [u8] {
        &mut self.buf[self.len..]
    }

    /// Stage the `used` bytes [`Self::spare`] was just filled with.
    pub(crate) fn commit(&mut self, used: usize) {
        assert!(
            used <= self.room(),
            "committed more than there was room for"
        );
        self.len += used;
    }

    /// What is staged.
    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// What a flush writes, as libuv wants it. The pointer is this buffer's
    /// own and stays good until the next call that stages anything.
    pub(crate) fn staged(&mut self) -> (*mut c_char, usize) {
        (self.buf.as_mut_ptr().cast::<c_char>(), self.len)
    }

    /// Everything staged has been written.
    pub(crate) fn clear(&mut self) {
        self.len = 0;
    }
}

/// A rectangle of the screen, in half-open rows and columns.
#[derive(Debug)]
pub(crate) struct Rect {
    pub(crate) top: c_int,
    pub(crate) bot: c_int,
    pub(crate) left: c_int,
    pub(crate) right: c_int,
}

/// Terminal modes the TUI turned on.
#[derive(Default, Debug)]
pub(crate) struct TermModes {
    pub(crate) grapheme_clusters: bool,
    pub(crate) theme_updates: bool,
    pub(crate) resize_events: bool,
}

/// Everything needed to read one terminal.
///
/// It lives inside the [`TUIData`] it belongs to: what the terminal says
/// about its modes and its size is the TUI's business rather than the
/// editor's. Its timers and read stream are in the TUI's [`Handles`].
#[derive(Debug)]
pub(crate) struct TermInput {
    /// The terminal's file descriptor: this process's own stdin.
    pub(crate) in_fd: c_int,
    /// Which phase of a bracketed paste this is; see
    /// [`input`](crate::input)'s `PASTE_*`.
    pub(crate) paste: i8,
    /// `'ttimeout'`: should an incomplete sequence time out at all?
    pub(crate) ttimeout: bool,
    pub(crate) callbacks: TermInputCallbacks,
    pub(crate) key_encoding: KeyEncoding,
    /// `'ttimeoutlen'`: how long to wait for the rest of a sequence.
    pub(crate) ttimeoutlen: Integer,
    /// termkey's parser, holding whatever sequence is half-read. `None`
    /// until the input layer is initialised and after it is destroyed.
    pub(crate) tk: Option<termkey::Reader>,
    /// Keys named but not yet sent. One `nvim_input` carries as many as have
    /// accumulated by the end of a read.
    pub(crate) key_buffer: [u8; KEY_BUFFER_SIZE],
    pub(crate) key_buffer_len: usize,
}

/// What the TUI wants to be told about.
#[derive(Debug)]
pub(crate) struct TermInputCallbacks {
    /// Called on the next reply to a device-attributes query, once. The TUI
    /// sends such a query after resetting the terminal, so the reply is what
    /// says the reset has been processed.
    pub(crate) primary_device_attr: Option<fn(&mut TUIData)>,
}

/// The extra capability strings nvim carries because terminfo has no slot
/// for them.
pub(crate) type TerminfoExt = terminfo::quirks::Extensions;

/// How the terminal reports modified keys: 0 for nothing asked of it.
pub(crate) type KeyEncoding = core::ffi::c_uint;
pub(crate) const KEY_ENCODING_XTERM: KeyEncoding = 2;
/// The terminal speaks the kitty keyboard protocol.
pub(crate) const KEY_ENCODING_KITTY: KeyEncoding = 1;
