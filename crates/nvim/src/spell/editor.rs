//! The editor as the [`Host`] of the spell code: its interrupt flag, its
//! messages and its encodings.

#![forbid(unsafe_code)]

use crate::cstr;
use crate::input::state::GOT_INT;
use crate::mbyte::{CONV_NONE, VimConv, canonize};
use crate::message::state::{MSG_COL, MSG_DIDOUT};
use crate::message::{
    msg, msg_clr_eos, msg_display_elided, msg_start, verbose_enter, verbose_leave,
};
use crate::message_fmt::{report_emsg, report_msg, to_bytes};
use crate::option::vars::p_verbose;
use crate::os::input::{fast_breakcheck, line_breakcheck, os_breakcheck};
use crate::ui::ui_flush;
use ::spell::host::{BuildHost, Decoder, Host, Pace, UnknownEncoding};

/// The editor, for looking words up and reading spell files.
#[derive(Debug)]
pub(crate) struct Editor;

impl Host for Editor {
    fn interrupted(&self) -> bool {
        GOT_INT.get()
    }

    fn poll(&self, pace: Pace) {
        match pace {
            Pace::Line => line_breakcheck(),
            Pace::Node => fast_breakcheck(),
            Pace::Now => os_breakcheck(),
        }
    }

    fn error(&self, text: &str) {
        report_emsg(|| text.to_owned());
    }
}

/// The editor, for `:mkspell`.
#[derive(Debug)]
pub(crate) struct Mkspell {
    /// The spell file is being made because a word was added: what the build
    /// is doing is only of interest under `'verbose'`.
    pub(crate) quiet: bool,
}

impl Host for Mkspell {
    fn interrupted(&self) -> bool {
        Editor.interrupted()
    }

    fn poll(&self, pace: Pace) {
        Editor.poll(pace);
    }

    fn error(&self, text: &str) {
        Editor.error(text);
    }
}

impl BuildHost for Mkspell {
    fn warn(&self, text: &str) {
        report_msg(0, || text.to_owned());
    }

    fn note(&self, text: &str) {
        if self.quiet && p_verbose() <= 2 {
            return;
        }
        if self.quiet {
            verbose_enter();
        }
        msg(&cstr::owned(&to_bytes(text)), 0);
        ui_flush();
        if self.quiet {
            verbose_leave();
        }
    }

    fn status(&self, text: &str) {
        if self.quiet {
            return;
        }
        msg_start();
        msg_display_elided(&cstr::owned(&to_bytes(text)), 0);
        msg_clr_eos();
        MSG_DIDOUT.set(false);
        MSG_COL.set(0);
        ui_flush();
    }

    fn verbose(&self) -> bool {
        p_verbose() > 0
    }

    fn decoder(&self, encoding: &[u8]) -> Result<Option<Box<dyn Decoder>>, UnknownEncoding> {
        let from = canonize(encoding);
        let mut conv = VimConv::default();
        // 'encoding' is always UTF-8.
        if conv.setup(Some(from.as_cstr()), Some(c"utf-8")).is_err() {
            return Err(UnknownEncoding(from.to_vec()));
        }
        conv.vc_fail = true;
        Ok((conv.vc_type != CONV_NONE).then(|| Box::new(conv) as Box<dyn Decoder>))
    }
}

impl Decoder for VimConv {
    fn decode(&self, text: &[u8]) -> Option<Vec<u8>> {
        self.convert(text)
    }
}
