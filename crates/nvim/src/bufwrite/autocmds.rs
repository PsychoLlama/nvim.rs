//! The autocommands that bracket a write.
//!
//! [`Buf::write_autocmds`] fires the `*WritePre`/`*WriteCmd` family before
//! anything is written, and has to cope with what they may have done: deleted
//! the buffer, renamed it, changed its line count, or written the file
//! themselves. [`Buf::write_post_autocmds`] fires the matching `*WritePost`
//! family afterwards.
//!
//! Which event fires depends on how the write was asked for, which is what
//! [`WriteMode`] carries; the names the write is about can be changed
//! underneath it, which is what [`WriteNames`] is for.

#![forbid(unsafe_code)]

use crate::autocmd::defs::AutoEvent;
use crate::buffer::{BufFlags, buf_is_nofilename, current_buf};
use crate::ex_docmd::cmdmod_has;
use crate::message_fmt::msg_bytes;
use crate::semsg;

use crate::option::defs::CpoFlag;
use crate::types::{CmdModFlags, Failed};

use super::*;
use crate::buffer::BufRef;
use crate::option::cpo_has;
use crate::path::path_try_shorten_fname;
use crate::winlayer::Buf;

/// How a write was asked for. Chooses which autocommand events fire, and is
/// carried through `buf_write` because most of its decisions turn on these.
#[derive(Copy, Clone, Debug)]
pub(crate) struct WriteMode {
    /// What the caller asked for.
    pub req: WriteRequest,
    /// The whole buffer is being written, not just a line range.
    pub whole: bool,
    /// The target is the file the buffer itself was read from.
    pub overwriting: bool,
}

/// One of the names a write is about: a copy of its text, and the address
/// it had when the write began.
///
/// Upstream holds the buffer's own names by pointer and tells them from a
/// caller's by address, so that a write follows an autocommand that renames
/// the buffer. The copy is what the write reads (an autocommand can free the
/// buffer's storage, never this); the address is only ever compared, against
/// where the buffer keeps its names, to ask the same question.
#[derive(Clone, Debug)]
pub(crate) struct WriteNameCopy {
    pub text: XString,
    addr: usize,
}

impl WriteNameCopy {
    pub(crate) fn new(text: &CStr, addr: usize) -> Self {
        WriteNameCopy {
            text: XString::from_cstr(text),
            addr,
        }
    }

    pub(crate) fn as_cstr(&self) -> &CStr {
        self.text.as_cstr()
    }

    /// Whether this was the name the buffer keeps at `name`'s address.
    fn is(&self, name: Option<&CStr>) -> bool {
        name.is_some_and(|name| name.as_ptr().addr() == self.addr)
    }

    /// Take the buffer's name of the moment, when it still has one.
    fn reread(&mut self, name: Option<&CStr>) {
        if let Some(name) = name {
            self.text = XString::from_cstr(name);
            self.addr = name.as_ptr().addr();
        }
    }
}

/// The three names a write is about: the one being written (`fname`, the
/// short name on Unix), the short name and the full name.
///
/// Autocommands may rename the buffer while they run. Any of the three that
/// was the buffer's own `b_ffname`/`b_sfname` is re-read from the buffer
/// afterwards. One the autocommands took away altogether (`:0file`) keeps
/// the name it had: upstream would go on with a null name.
#[derive(Debug)]
pub(crate) struct WriteNames {
    pub fname: WriteNameCopy,
    pub sfname: WriteNameCopy,
    pub ffname: WriteNameCopy,
}

/// The `'[` and `']` marks as they were before the write set them to the
/// line range, so `:lockmarks` can put them back.
#[derive(Copy, Clone, Debug)]
pub(crate) struct OpMarks {
    pub start: Pos,
    pub end: Pos,
}

/// What the pre-write autocommands left for `buf_write` to do.
#[derive(Debug)]
pub(crate) enum PreWrite {
    /// Nothing was written; go ahead with the write.
    Proceed,
    /// The write is over before it began — either a `*WriteCmd` autocommand
    /// did it, or something went wrong. This is `buf_write`'s return value,
    /// and `NO_WAIT_RETURN` has already been decremented.
    Finished(Result<(), Failed>),
}

/// Fire one `*WritePre` event.
///
/// Returns true for the `E676` case: an `acwrite`-style buffer being written
/// over its own name has nothing but a `*WriteCmd` autocommand to write it,
/// and none matched.
fn apply_pre(
    event: AutoEvent,
    sfname: &XString,
    excmd: Option<&mut ExArg>,
    overwriting: bool,
) -> bool {
    if overwriting && buf_is_nofilename(current_buf()) {
        return true;
    }
    apply_autocmds_exarg(
        event,
        Some(sfname.clone()),
        Some(sfname.clone()),
        false,
        Buf::current_or_none(),
        excmd,
    );
    false
}

impl Buf {
    /// Apply the pre-write autocommands, and work out whether the write should
    /// still happen.
    ///
    /// Careful: the autocommands may call `buf_write` recursively.
    pub(crate) fn write_autocmds(
        self,
        names: &mut WriteNames,
        start: LineNr,
        end: &mut LineNr,
        mut excmd: Option<&mut ExArg>,
        mode: WriteMode,
        orig: OpMarks,
    ) -> PreWrite {
        let old_line_count = self.line_count();
        let msg_save = MSG_SCROLL.get();
        let empty_memline = self.ml().ml_mfp.is_none();

        // Which of the three names are the buffer's own, and so have to be
        // re-read if the autocommands rename it.
        let buf_ffname = names.ffname.is(self.read().name.full());
        let buf_sfname = names.sfname.is(self.read().name.short());
        let buf_fname_f = names.fname.is(self.read().name.full());
        let buf_fname_s = names.fname.is(self.read().name.short());

        // Set curwin/curbuf to buf and save a few things.
        let switch = CtxSwitch::to_buf(self, CtxSwitchFlags::NONE);
        let bufref = BufRef::of_opt(Some(self));
        // The short name the events are fired with, each firing its own --
        // relative to the buffer's own directory when the switch entered it.
        let sfname = if switch.entered_dir() {
            XString::from_cstr(path_try_shorten_fname(names.ffname.as_cstr()))
        } else {
            names.sfname.text.clone()
        };

        // One firing of a `*WriteCmd`-family event against the short name.
        // `with_io` names the file as `<afile>` too.
        let fire = |event, with_io: bool, excmd| {
            apply_autocmds_exarg(
                event,
                with_io.then(|| sfname.clone()),
                Some(sfname.clone()),
                false,
                Buf::current_or_none(),
                excmd,
            )
        };

        // Did a "Cmd" autocommand write the file itself?
        let mut did_cmd = false;
        let mut nofile_err = false;
        if mode.req.append {
            let event = AutoEvent::FileAppendCmd;
            did_cmd = fire(event, true, excmd.as_deref_mut());
            if !did_cmd {
                let pre = AutoEvent::FileAppendPre;
                nofile_err = apply_pre(pre, &sfname, excmd.as_deref_mut(), mode.overwriting);
            }
        } else if mode.req.filtering {
            // No <afile>: the filter's output file is not what the event is
            // about.
            let event = AutoEvent::FilterWritePre;
            fire(event, false, excmd.as_deref_mut());
        } else if mode.req.reset_changed && mode.whole {
            let was_changed = curbuf_is_changed();
            let event = AutoEvent::BufWriteCmd;
            did_cmd = fire(event, true, excmd.as_deref_mut());
            if did_cmd {
                if was_changed && !curbuf_is_changed() {
                    // BufWriteCmd wrote everything correctly and reset
                    // 'modified': correct the undo information so that an
                    // undo now sets it again.
                    u_unchanged(Buf::current());
                    u_update_save_nr(Buf::current());
                }
            } else {
                let pre = AutoEvent::BufWritePre;
                nofile_err = apply_pre(pre, &sfname, excmd.as_deref_mut(), mode.overwriting);
            }
        } else {
            let event = AutoEvent::FileWriteCmd;
            did_cmd = fire(event, true, excmd.as_deref_mut());
            if !did_cmd {
                let pre = AutoEvent::FileWritePre;
                nofile_err = apply_pre(pre, &sfname, excmd, mode.overwriting);
            }
        }

        // Restore curwin/curbuf and a few other things.
        switch.restore();

        // The buffer is gone if the autocommands deleted or unloaded it.
        let live = bufref.valid().then_some(self);

        // In three situations the file is not written here: the buffer is
        // gone, script processing was aborted, or one of the "Cmd"
        // autocommands already did it.
        let unloaded = |b: &Buf| b.ml().ml_mfp.is_none() && !empty_memline;
        if live.is_none_or(|b| unloaded(&b)) || did_cmd || nofile_err || aborting() {
            if let Some(b) = live.filter(|_| cmdmod_has(CmdModFlags::LOCKMARKS)) {
                b.set_b_op_start(orig.start);
                b.set_b_op_end(orig.end);
            }
            NO_WAIT_RETURN.set(NO_WAIT_RETURN.get() - 1);
            MSG_SCROLL.set(msg_save);
            if nofile_err {
                let buftype = Buf::current().read().b_p_bt.clone().unwrap_or_default();
                let buftype = msg_bytes(&buftype);
                semsg!("E676: No matching autocommands for buftype={buftype} buffer");
            }
            if nofile_err || aborting() {
                // An aborting error, interrupt or exception in the
                // autocommands.
                return PreWrite::Finished(Err(Failed));
            }
            if did_cmd {
                let Some(written) = live else {
                    // The buffer was deleted. Assume it was written; there is
                    // no retrying anyway.
                    return PreWrite::Finished(Ok(()));
                };
                if mode.overwriting {
                    // Assume the written was written; update the timestamp.
                    ml_timestamp(written);
                    if mode.req.append {
                        written.edit().b_flags -= BufFlags::NEW;
                    } else {
                        written.edit().b_flags -= BufFlags::WRITE_MASK;
                    }
                }
                if mode.req.reset_changed
                    && written.b_changed() != 0
                    && !mode.req.append
                    && (mode.overwriting || cpo_has(CpoFlag::PLUS))
                {
                    // Buffer still changed: the autocommands didn't work
                    // properly.
                    return PreWrite::Finished(Err(Failed));
                }
                return PreWrite::Finished(Ok(()));
            }
            if !aborting() {
                let why = gettext(c"E203: Autocommands deleted or unloaded buffer to be written");
                emsg(why);
            }
            return PreWrite::Finished(Err(Failed));
        }

        // The autocommands may have changed the number of lines in the file.
        // When writing the whole file, adjust the end. When writing part of
        // it, assume they only changed the number of lines to be written
        // (tricky!).
        let line_count = self.line_count();
        if line_count != old_line_count {
            if mode.whole {
                *end = line_count;
            } else if line_count > old_line_count {
                *end += line_count - old_line_count;
            } else {
                *end -= old_line_count - line_count;
                if *end < start {
                    NO_WAIT_RETURN.set(NO_WAIT_RETURN.get() - 1);
                    MSG_SCROLL.set(msg_save);
                    let why =
                        gettext(c"E204: Autocommand changed number of lines in unexpected way");
                    emsg(why);
                    return PreWrite::Finished(Err(Failed));
                }
            }
        }

        // The autocommands may have renamed the buffer; the names that came
        // from it have to be re-read. A directory change may also have
        // dropped the short name: the shown one falls back to the full name.
        if buf_ffname {
            names.ffname.reread(self.read().name.full());
        }
        if buf_sfname {
            names.sfname.reread(self.read().name.shown());
        }
        if buf_fname_f {
            names.fname.reread(self.read().name.full());
        }
        if buf_fname_s {
            names.fname.reread(self.read().name.shown());
        }
        PreWrite::Proceed
    }

    /// Apply the post-write autocommands, against the write's copy of the
    /// name (`ffname` the full one).
    ///
    /// Careful: the autocommands may call `buf_write` recursively.
    pub(crate) fn write_post_autocmds(
        self,
        fname: &CStr,
        ffname: &CStr,
        excmd: Option<&mut ExArg>,
        mode: WriteMode,
    ) {
        // In case it was set by the previous read.
        Buf::current().set_b_no_eol_lnum(LineNr::ZERO);

        let switch = CtxSwitch::to_buf(self, CtxSwitchFlags::NONE);
        // Relative to the buffer's own directory when the switch entered it.
        let fname = if switch.entered_dir() {
            path_try_shorten_fname(ffname)
        } else {
            fname
        };

        let event = if mode.req.append {
            AutoEvent::FileAppendPost
        } else if mode.req.filtering {
            AutoEvent::FilterWritePost
        } else if mode.req.reset_changed && mode.whole {
            AutoEvent::BufWritePost
        } else {
            AutoEvent::FileWritePost
        };
        // As for FilterWritePre, the filter's file is not the <afile>.
        let afile = (!mode.req.filtering).then(|| XString::from_cstr(fname));
        apply_autocmds_exarg(
            event,
            afile,
            Some(XString::from_cstr(fname)),
            false,
            Buf::current_or_none(),
            excmd,
        );

        // Restore curwin/curbuf and a few other things.
        switch.restore();
    }
}
