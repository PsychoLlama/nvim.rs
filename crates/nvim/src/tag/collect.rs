//! Recording a match.
//!
//! [`FindTags::add_match`] files a line under one of the sixteen
//! `MT_*` priorities — whether the match was exact, whether it came from
//! this file, whether it is static — in the shape the caller of
//! [`find_tags`](super::find_tags) will read it back in, and drops it if
//! an equal one is already there.

#![forbid(unsafe_code)]

use super::*;
use ::tagsfile::{Hit, How};
use core::ffi::{CStr, c_int};

/// The room upstream gave a help match's score: ten bytes, less the
/// terminator.
const SCORE_ROOM: usize = 10;

impl FindTags {
    /// File `hit` under the priority it deserves.
    #[inline]
    pub(crate) fn add_match(&mut self, hit: &Hit<'_>, buf_ffname: Option<&CStr>) {
        let Hit { line, entry, how } = hit;
        let is_current = test_for_current(entry.file, &self.tag_fname[..], buf_ffname);
        let bucket = Self::bucket(entry.is_static(), is_current, how);

        if self.help_only {
            let found = self.help_match(entry.name, how, bucket);
            self.record(bucket, found);
        } else if self.flags.has(TagFlags::NAMES) {
            self.record(bucket, Found::new(entry.name.to_vec(), bucket));
            // If wanted, the long form too.
            if STATE.get() & MODE_INSERT != 0
                && p_sft()
                && let Some(pattern) = search_pattern_match(entry.rest)
            {
                self.record(bucket, Found::new(pattern.to_vec(), bucket));
            }
        } else {
            // The whole line, for a caller that wants to jump to the tag:
            // `<tags file>NUL<line>`.
            let key = [&self.tag_fname[..], &[0], line].concat();
            self.record(bucket, Found::new(key, bucket));
        }
    }

    /// A help match: `{name}@{lang}`, and the heuristic score that orders
    /// the matches later — which takes no part in finding duplicates.
    fn help_match(&self, name: &[u8], how: &How, bucket: usize) -> Found {
        let key = [name, b"@", &self.help_lang].concat();
        let offset = how
            .pattern_at
            .map_or(0, |at| c_int::try_from(at).unwrap_or(c_int::MAX));
        let score = help_heuristic(name, offset, !how.with_case) + self.help_pri;
        let mut score = format!("{score:06}").into_bytes();
        // What `snprintf` had room for.
        score.truncate(SCORE_ROOM);

        let mut found = Found::new(key, bucket);
        found.score = score;
        found
    }
}

/// `'showfulltag'`: the pattern in `command`, without the `/^` that opens it
/// and the `$/` that may close it.
///
/// Answers `None` when there is no pattern to take, which is how a line
/// addressed by number reads.
fn search_pattern_match(command: &[u8]) -> Option<&[u8]> {
    if command.first() != Some(&b'/') {
        return None;
    }
    let end = command
        .iter()
        .position(|b| matches!(b, b'\r' | b'\n' | b'$'));
    let pattern = command[..end.unwrap_or(command.len())].get(2..)?;
    (!pattern.is_empty()).then_some(pattern)
}
