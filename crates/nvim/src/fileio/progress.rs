//! The progress message of a slow read or write.
//!
//! A read or write that takes longer than [`slow_io_ns`] shows a progress
//! message (with the percentage done) under an id of its own, e.g.
//! `nvim.bufread "foo.txt"`, and ends it with the final status. A fast one
//! shows none: no `Progress` event fires, and terminals don't flash a
//! spinner for every `:write`.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};
use std::fs::File;

use super::report::Report;
use crate::buffer::buf_get_changedtick;
use crate::eval::vars::testing_enabled;
use crate::memory::XString;
use crate::message::{IOSIZE, IdMsgStyle, msg_progress};
use crate::os::time::os_hrtime;
use crate::startup::NVIM_TESTING;
use crate::types::VarNumber;
use crate::winlayer::Buf;

/// Nanoseconds a file read or write may take before it shows a progress
/// message. Zero under `$NVIM_TEST` with `v:testing` set, so tests see the
/// messages without being slow.
pub(crate) fn slow_io_ns() -> u64 {
    if NVIM_TESTING.get() && testing_enabled() {
        0
    } else {
        1_000_000_000 / 2
    }
}

/// The progress of one file read into the current buffer.
#[derive(Debug)]
pub(crate) struct ReadProgress {
    /// The file message is shown at all; `'shortmess'` F does not stop the
    /// progress message, `:silent` does.
    show_msg: bool,
    msg_id: XString,
    sfname: Option<XString>,
    start: u64,
    /// The progress message is out.
    shown: bool,
    /// The last percentage shown; -1 for an unknown size (a fifo).
    percent: c_int,
}

impl ReadProgress {
    pub(crate) fn new(show_msg: bool, sfname: Option<&CStr>) -> Self {
        ReadProgress {
            show_msg,
            msg_id: Report::fname_msg_id(b"nvim.bufread", Buf::current(), sfname),
            sfname: sfname.map(XString::from_cstr),
            start: os_hrtime(),
            shown: false,
            percent: -1,
        }
    }

    /// The progress message is out, and has to be ended.
    pub(crate) fn shown(&self) -> bool {
        self.shown
    }

    /// After a block: show the progress message (with updated %) once the
    /// read has been slow.
    pub(crate) fn tick(&mut self, input: Option<&File>, filesize: i64) {
        if !self.show_msg || (!self.shown && os_hrtime() - self.start <= slow_io_ns()) {
            return;
        }
        let total = input
            .and_then(|file| file.metadata().ok())
            .map_or(0, |meta| meta.len());
        let percent = u64::try_from(filesize)
            .unwrap_or(0)
            .saturating_mul(100)
            .checked_div(total)
            .map_or(-1, |done| {
                c_int::try_from(done.min(100)).expect("at most 100")
            });
        if !self.shown || percent != self.percent {
            self.shown = true;
            self.percent = percent;
            let text = Report::quoted_fname(
                Buf::current(),
                self.sfname.as_ref().map(XString::as_cstr),
                IOSIZE as usize,
            );
            self.show(Some(text.as_cstr()), c"running", percent, false);
        }
    }

    /// Show `text` (or nothing) as the progress message, in state `status`:
    /// the shown text. The buffer is locked meanwhile, so a `Progress`
    /// handler cannot unload it while it is loading.
    pub(crate) fn show(
        &self,
        text: Option<&CStr>,
        status: &CStr,
        percent: c_int,
        hist: bool,
    ) -> Option<XString> {
        let buf = Buf::current();
        buf.set_b_locked(buf.b_locked() + 1);
        let style = IdMsgStyle {
            hist,
            trunc: text.is_some(),
            ..IdMsgStyle::default()
        };
        let shown = msg_progress(text, self.msg_id.as_cstr(), status, percent, style)
            .map(|shown| XString::from_bytes(&shown));
        buf.set_b_locked(buf.b_locked() - 1);
        shown
    }
}

/// The progress of one buffer write.
#[derive(Debug)]
pub(crate) struct WriteProgress {
    /// Not filtering, and not `:silent`.
    show_msg: bool,
    pub(crate) msg_id: XString,
    fname: XString,
    start: u64,
    /// The percentage last shown; -1 until the write turned out slow.
    percent: c_int,
    /// The character count at the last check.
    nchars: i64,
    /// `b:changedtick` when the write started: changes made after it (by a
    /// `Progress` handler, say) are not written.
    write_tick: VarNumber,
    /// A `Progress` handler changed the text while it was being written.
    pub(crate) changed: bool,
}

impl WriteProgress {
    pub(crate) fn new(show_msg: bool, buffer: Buf, fname: &CStr) -> Self {
        WriteProgress {
            show_msg,
            msg_id: Report::fname_msg_id(b"nvim.bufwrite", buffer, Some(fname)),
            fname: XString::from_cstr(fname),
            start: os_hrtime(),
            percent: -1,
            nchars: 0,
            write_tick: buf_get_changedtick(buffer),
            changed: false,
        }
    }

    /// Time the write from now, after its file message, and take the
    /// `b:changedtick` changes are measured against.
    pub(crate) fn restart_clock(&mut self, buffer: Buf) {
        self.start = os_hrtime();
        self.write_tick = buf_get_changedtick(buffer);
    }

    /// The buffer has not changed since the write started.
    pub(crate) fn unchanged_since_start(&self, buffer: Buf) -> bool {
        buf_get_changedtick(buffer) == self.write_tick
    }

    /// The write turned out slow: its progress message is out.
    pub(crate) fn is_slow(&self) -> bool {
        self.percent >= 0
    }

    /// After a line: when bytes went out since the last check, show the
    /// progress message (with updated %) once the write has been slow.
    ///
    /// Answers false when a `Progress` handler changed the text: the file
    /// would mix old and new lines, so the write is to be abandoned.
    pub(crate) fn tick(
        &mut self,
        buffer: Buf,
        (lnum, start, end): (i32, i32, i32),
        nchars: i64,
    ) -> bool {
        if !self.show_msg || nchars == self.nchars {
            return true;
        }
        self.nchars = nchars;
        let done = i64::from(lnum - start) * 100 / i64::from(end - start + 1);
        let percent = c_int::try_from(done).unwrap_or(c_int::MAX);
        if percent != self.percent && (self.percent >= 0 || os_hrtime() - self.start > slow_io_ns())
        {
            self.percent = percent;
            let text = Report::quoted_fname(buffer, Some(self.fname.as_cstr()), IOSIZE as usize);
            let style = IdMsgStyle {
                trunc: true,
                ..IdMsgStyle::default()
            };
            msg_progress(
                Some(text.as_cstr()),
                self.msg_id.as_cstr(),
                c"running",
                percent,
                style,
            );
            if !self.unchanged_since_start(buffer) {
                self.changed = true;
                return false;
            }
        }
        true
    }
}
