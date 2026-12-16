//! What a file search asks of the editor.

#![forbid(unsafe_code)]

use crate::cstr;
use crate::input::state::GOT_INT;
use crate::memory::XString;
use crate::message::emsg;
use crate::option::vars::p_fic;
use crate::os::fs::{FileID, current_dir, file_info};
use crate::os::input::os_breakcheck;
use crate::path::{ExpandFlags, OnDisk, expand_wildcards, full_name_save};
use crate::semsg;
use ::filesearch::{Host, Refused, Status};
use i18n::gettext;
use std::ffi::CStr;

/// How the directories of a search are expanded. `NOTWILD` because a directory
/// that was expanded before may hold wildcard characters, which are to be
/// taken literally from then on.
const DIRECTORIES: ExpandFlags = ExpandFlags::DIR
    .or(ExpandFlags::ADDSLASH)
    .or(ExpandFlags::SILENT)
    .or(ExpandFlags::NOTWILD);

impl Host for OnDisk {
    fn status(&self, name: &[u8]) -> Option<Status<FileID>> {
        cstr::with_terminated(name, file_info).map(|info| Status {
            file: info.id(),
            is_directory: info.is_dir(),
        })
    }

    fn full_name(&self, name: &[u8], force: bool) -> Vec<u8> {
        cstr::with_terminated(name, |name| full_name_save(name, force)).into_bytes()
    }

    fn current_dir(&self) -> Option<Vec<u8>> {
        current_dir().map(XString::into_bytes)
    }

    fn expand(&self, patterns: &[&[u8]]) -> Vec<Vec<u8>> {
        let patterns: Vec<_> = patterns
            .iter()
            .map(|pattern| XString::from_bytes(pattern))
            .collect();
        let patterns: Vec<&CStr> = patterns.iter().map(XString::as_cstr).collect();
        // Upstream ignores a failure, which is finding nothing.
        let names = expand_wildcards(&patterns, DIRECTORIES).unwrap_or_default();
        names.into_iter().map(XString::into_bytes).collect()
    }

    fn ignore_case(&self) -> bool {
        p_fic()
    }

    fn interrupted(&self) -> bool {
        os_breakcheck();
        GOT_INT.get()
    }

    fn refused(&self, why: Refused) {
        match why {
            Refused::TooLong => {
                emsg(gettext(c"E854: Path too long for completion"));
            }
            Refused::AfterStars => {
                let arg0 = "/";
                semsg!(
                    "E343: Invalid path: '**[number]' must be at the end of the path or be followed by '{arg0}'."
                );
            }
        }
    }
}
