//! The `:tag` family of commands.
//!
//! [`do_tag`] is all of `:tag`, `:tselect`, `:tjump`, `:tnext`, `:tprev`,
//! `:tfirst`, `:tlast`, `:ltag`, `:pop` and `CTRL-T`. It decides which
//! match of which tag the user asked for, records the jump on the window's
//! tag stack, and hands the match to [`jumpto_tag`].
//!
//! The matches of the last tag looked up are remembered between calls, so
//! that `:tnext` does not have to read the tags files again.

#![forbid(unsafe_code)]

use super::Jumped;
use super::*;
use crate::buffer::GETF_SETMARK;
use crate::formatted;
use crate::highlight_group::HLF_W;
use crate::memory::{ThinCString, XString};
use crate::message::IOSIZE;
use crate::message::{MSG_IOBUFF_LEN, msg};
use crate::message_fmt::{msg_cstr, to_message};
use crate::narrow::const_len_as_int;
use crate::semsg;
use crate::smsg;
use crate::types::{Handle, Vv};
use crate::winlayer::{Buf, Win, WinId};
use core::ffi::{CStr, c_int, c_uint};
use i18n::tr;

/// The matches of the tag last looked up, in the order they are numbered.
static TAG_MATCHES: GlobalCell<Vec<TagMatch>> = GlobalCell::new(Vec::new());

/// How many matches there are.
fn match_count() -> c_int {
    TAG_MATCHES.with(|found| c_int::try_from(found.len()).unwrap_or(c_int::MAX))
}

/// A copy of match `i`, which must be one of them.
fn match_at(i: c_int) -> TagMatch {
    let i = usize::try_from(i).expect("a match index");
    TAG_MATCHES.with(|found| found[i].clone())
}

/// The limit the last search used. `MAXCOL` means every match was found,
/// so there is no point looking again for a later one.
static MATCH_LIMIT: GlobalCell<c_int> = GlobalCell::new(0);

/// The preview window's entry: the match it shows, and the buffer it came
/// from.
fn ptag_position() -> (c_int, Option<Handle>) {
    PREVIEW_ENTRY.with(|entry| (entry.cur_match, entry.cur_fnum))
}

/// Remember where the preview window got to.
fn set_ptag_position(cur_match: c_int, cur_fnum: Option<Handle>) {
    PREVIEW_ENTRY.with_mut(|entry| {
        entry.cur_match = cur_match;
        entry.cur_fnum = cur_fnum;
    });
}

/// Forget the previous preview tag and remember `tag` instead.
fn restart_ptag(tag: &XString) {
    PREVIEW_ENTRY.with_mut(|entry| {
        tagstack_clear_entry(entry);
        entry.tagname = Some(ThinCString::from_bytes(tag));
    });
}

/// Jump to a tag, or move about the tag stack.
///
/// `excmd` is the Ex command this is (handed to Lua when the user is asked
/// to pick a match), `None` for a caller that is not one (`CTRL-T`,
/// `:help`). `tag` is the tag or pattern, empty for the forms that take
/// none. `kind` is the command, `count` its count, `forceit` its `!`, and
/// `verbose` asks for "tag not found" to be reported. `target` is the window
/// to land in.
pub(crate) fn do_tag(
    excmd: Option<&ExArg>,
    tag: &CStr,
    kind: TagCmd,
    count: c_int,
    forceit: c_int,
    verbose: bool,
    target: TagTarget,
) {
    if TAGFUNC_RUNNING.get() {
        // The stack is what `'tagfunc'` is being asked to describe.
        tag_emsg(c"E986: Cannot modify the tag stack within tagfunc");
        return;
    }
    if target.replaces_current() && check_can_set_curbuf_forceit(forceit != 0).is_err() {
        return;
    }

    let mut cmd = DoTag::new(tag, kind, count, forceit, verbose, target);
    if cmd.prepare() {
        cmd.set_priority_buffer();
        cmd.run(excmd);
    }
    cmd.finish();
}

/// One `:tag`-family command in progress.
#[derive(Debug)]
struct DoTag {
    /// The tag or pattern given, empty for the argument-less forms.
    tag: XString,
    /// Which command this is. `Help` becomes `Tag`, and a retry after a
    /// missing file becomes `Next`.
    kind: TagCmd,
    count: c_int,
    forceit: c_int,
    verbose: bool,
    /// The window to land in.
    target: TagTarget,

    /// The window whose tag stack the command works on, by identity:
    /// `'tagfunc'` may close it, and comparing it against the current
    /// window afterwards is how that is noticed.
    win: WinId,
    /// Our own copy of the stack index and length, written back at the end.
    idx: c_int,
    len: c_int,
    /// Where the index was when the command started, to go back to when a
    /// `:pop` fails.
    old_idx: c_int,
    /// Where it was before a selection that the user may cancel.
    prev_idx: c_int,

    /// Which match to jump to, and the buffer the matches were ordered for.
    cur_match: c_int,
    cur_fnum: Option<Handle>,
    /// The match whose file turned out not to exist, so that the message
    /// is given once.
    error_cur_match: c_int,

    /// These matches are for a tag not looked up before.
    new_tag: bool,
    /// A `:help` tag is never read as a regexp.
    no_regexp: bool,
    /// `'tagfunc'` may answer for this command.
    use_tfu: bool,
    /// The jump is recorded on the window's tag stack.
    use_tagstack: bool,
    /// The cursor position is worth remembering on the stack entry.
    save_pos: bool,
    /// An error was already reported; don't add "tag N of M" to it.
    skip_msg: bool,

    /// Where the cursor was, put back when a `:tselect` is cancelled.
    saved_fmark: FileMark,
    /// The name of the buffer matches are prioritised against, a copy:
    /// `'tagfunc'` may rename the buffer.
    buf_ffname: Option<XString>,
    /// How many matches the previous command found.
    prev_num_matches: c_int,
}

impl DoTag {
    fn new(
        tag: &CStr,
        kind: TagCmd,
        count: c_int,
        forceit: c_int,
        verbose: bool,
        target: TagTarget,
    ) -> Self {
        let win = Win::current();
        // `:help` tags are literal, and 'tagfunc' has no business
        // answering for them.
        let help = kind == TagCmd::Help;
        let idx = win.w_tagstackidx();

        let cmd = DoTag {
            tag: XString::from_cstr(tag),
            kind: if help { TagCmd::Tag } else { kind },
            count,
            forceit,
            verbose,
            target,
            win: win.id(),
            idx,
            len: win.w_tagstacklen(),
            old_idx: idx,
            prev_idx: idx,
            cur_match: 0,
            cur_fnum: Some(Buf::current().handle()),
            error_cur_match: 0,
            new_tag: false,
            no_regexp: help,
            use_tfu: !help,
            use_tagstack: false,
            save_pos: false,
            skip_msg: false,
            saved_fmark: FileMark {
                mark: Pos::default(),
                in_buffer: Handle::NONE,
                timestamp: 0,
                view: FileMarkView::NONE,
                extra: None,
            },
            buf_ffname: Buf::current().read().name.full().map(XString::from_cstr),
            prev_num_matches: match_count(),
        };
        drop(MISSING_FILE.take());
        cmd
    }

    /// Work on stack entry `at` of the window the command started in.
    ///
    /// Answers `None` when that window has gone, or the entry is not one
    /// the stack has.
    fn with_entry<R>(&self, at: c_int, f: impl FnOnce(&mut Taggy) -> R) -> Option<R> {
        let win = self.win.get()?;
        let at = usize::try_from(at).ok()?;
        win.edit().w_tagstack.get_mut(at).map(f)
    }

    /// [`with_entry`](Self::with_entry) for the entry the command stands on.
    fn with_current<R>(&self, f: impl FnOnce(&mut Taggy) -> R) -> Option<R> {
        self.with_entry(self.idx, f)
    }

    /// Work out which tag and which of its matches is wanted, and record
    /// the jump on the stack.
    ///
    /// Answers `false` when the command is already finished — an empty
    /// stack, a `:pop` that walked off the end, or a `CTRL-T` that has
    /// already jumped.
    fn prepare(&mut self) -> bool {
        if !p_tgst() && !self.tag.is_empty() {
            // 'tagstack' is off: jump without recording anything.
            self.use_tagstack = false;
            self.new_tag = true;
            if self.target.is_preview() {
                restart_ptag(&self.tag);
            }
            return true;
        }

        // A preview tag has its own one-entry stack.
        self.use_tagstack = !self.target.is_preview();

        let named = matches!(
            self.kind,
            TagCmd::Tag | TagCmd::Select | TagCmd::Jump | TagCmd::LTag
        );
        if !self.tag.is_empty() && named {
            self.push_new_tag();
            self.new_tag = true;
        } else if !self.walk_stack() {
            return false;
        }

        if self.target.is_preview() {
            if !self.selecting() {
                set_ptag_position(self.cur_match, self.cur_fnum);
            }
        } else {
            self.record_position();
        }
        true
    }

    /// Whether the command shows a list and asks the user to pick.
    fn selecting(&self) -> bool {
        matches!(self.kind, TagCmd::Select | TagCmd::Jump)
    }

    /// A new tag was named: put it on the stack (or on the preview entry).
    fn push_new_tag(&mut self) {
        if self.target.is_preview() {
            let same = PREVIEW_ENTRY.with(|entry| {
                entry
                    .tagname
                    .as_ref()
                    .is_some_and(|previous| previous.as_bytes() == &self.tag[..])
            });
            if same {
                // Jumping to the same tag again: keep the current
                // match, so that the CursorHold example works.
                (self.cur_match, self.cur_fnum) = ptag_position();
            } else {
                restart_ptag(&self.tag);
            }
            return;
        }

        let Some(win) = self.win.get() else {
            return;
        };
        let mut edit = win.edit();
        let stack = &mut edit.w_tagstack;
        // Anything above the entry last used is now unreachable.
        while self.idx < self.len {
            self.len -= 1;
            tagstack_clear_entry(&mut stack[stack_index(self.len)]);
        }

        self.len += 1;
        if self.len > const_len_as_int(TAGSTACKSIZE) {
            // Full: drop the oldest entry and shift the rest down.
            self.len = const_len_as_int(TAGSTACKSIZE);
            drop_oldest(&mut stack[..stack_index(self.len)]);
            self.idx -= 1;
        }

        stack[stack_index(self.idx)].tagname = Some(ThinCString::from_bytes(&self.tag));
        drop(edit);
        win.set_w_tagstacklen(self.len);
        // Worth remembering where the cursor was.
        self.save_pos = true;
    }

    /// No tag was named: move about the stack instead.
    ///
    /// Answers `false` when the command is finished — the stack was empty,
    /// or a `:pop` has already done the jump.
    fn walk_stack(&mut self) -> bool {
        let empty = if self.target.is_preview() {
            PREVIEW_ENTRY.with(|entry| entry.tagname.is_none())
        } else {
            self.len == 0
        };
        if empty {
            tag_emsg(c"E73: Tag stack empty");
            return false;
        }

        match self.kind {
            TagCmd::Pop => return self.pop_older(),
            TagCmd::Tag | TagCmd::LTag => {
                if !self.go_newer() {
                    return false;
                }
                self.new_tag = true;
            }
            _ => self.go_other_match(),
        }
        true
    }

    /// `:pop` and `CTRL-T`: go back to where a jump started.
    ///
    /// This does the whole jump itself, so it always answers `false`.
    fn pop_older(&mut self) -> bool {
        // Opening the file resets it.
        let old_key_typed = KEY_TYPED.get();

        self.idx -= self.count;
        if self.idx < 0 {
            tag_emsg(c"E555: At bottom of tag stack");
            // Off the bottom: go all the way there, unless we were
            // already at the bottom, in which case nothing happens.
            let was_at_bottom = self.idx + self.count == 0;
            self.idx = 0;
            if was_at_bottom {
                return false;
            }
        } else if self.idx >= self.len {
            // count == 0.
            tag_emsg(c"E556: At top of tag stack");
            return false;
        }

        // A copy: autocommands may invalidate the stack before it is
        // used.
        let Some(mark) = self.with_current(|entry| entry.fmark.clone()) else {
            return false;
        };
        self.saved_fmark = mark.clone();
        if mark.fnum() != Some(Buf::current().handle()) {
            // Another file. If it cannot be opened (it may have
            // changed) keep the original position on the stack.
            if buflist_getfile(mark.fnum(), mark.mark.lnum, GETF_SETMARK, self.forceit).is_err() {
                self.idx = self.old_idx;
                return false;
            }
            // A BufReadPost autocommand may jump to the '" mark, which
            // is not wanted here.
            Win::current().cursor().set_lnum(mark.mark.lnum);
        } else {
            setpcmark();
            Win::current().cursor().set_lnum(mark.mark.lnum);
        }
        Win::current().cursor().set_col(mark.mark.col);
        Win::current().set_w_set_curswant(true);
        if JOP_FLAGS.get() & OPT_JOP_FLAG_VIEW as c_uint != 0 {
            mark_view_restore(Some(&self.saved_fmark));
        }
        check_cursor(Win::current());
        if FDO_FLAGS.get() & OPT_FDO_FLAG_TAG as c_uint != 0 && old_key_typed {
            fold_open_cursor();
        }

        // The remembered matches are for a tag we have left.
        forget_matches();
        tag_freematch();
        false
    }

    /// `:tag` with no argument: go to the newer entry on the stack.
    ///
    /// Answers `false` when the command is finished.
    fn go_newer(&mut self) -> bool {
        if self.target.is_preview() {
            (self.cur_match, self.cur_fnum) = ptag_position();
            return true;
        }

        self.save_pos = true;
        self.idx += self.count - 1;
        if self.idx >= self.len {
            // Beyond the last: say so, go to the last one, and don't
            // store the cursor position there.
            self.idx = self.len - 1;
            tag_emsg(c"E556: At top of tag stack");
            self.save_pos = false;
        } else if self.idx < 0 {
            // count == 0.
            tag_emsg(c"E555: At bottom of tag stack");
            self.idx = 0;
            return false;
        }
        if let Some(position) = self.with_current(|entry| (entry.cur_match, entry.cur_fnum)) {
            (self.cur_match, self.cur_fnum) = position;
        }
        true
    }

    /// `:tnext` and friends: another match of the tag already on the stack.
    fn go_other_match(&mut self) {
        // Where to go back to if the selection is cancelled.
        self.prev_idx = self.idx;

        if self.target.is_preview() {
            (self.cur_match, self.cur_fnum) = ptag_position();
        } else {
            self.idx = (self.idx - 1).max(0);
            if let Some(position) = self.with_current(|entry| (entry.cur_match, entry.cur_fnum)) {
                (self.cur_match, self.cur_fnum) = position;
            }
        }

        match self.kind {
            TagCmd::First => self.cur_match = self.count - 1,
            TagCmd::Select | TagCmd::Jump | TagCmd::Last => self.cur_match = c_int::MAX - 1,
            TagCmd::Next => self.cur_match += self.count,
            TagCmd::Prev => self.cur_match -= self.count,
            _ => {}
        }
        if self.cur_match == c_int::MAX {
            self.cur_match = c_int::MAX - 1;
        } else if self.cur_match < 0 {
            tag_emsg(c"E425: Cannot go before first matching tag");
            self.skip_msg = true;
            self.cur_match = 0;
            self.cur_fnum = Some(Buf::current().handle());
        }
    }

    /// Remember on the stack where the jump is starting from.
    fn record_position(&mut self) {
        let save_pos = self.save_pos;
        let selecting = self.selecting();
        let (cur_match, cur_fnum) = (self.cur_match, self.cur_fnum);
        let cursor = Win::current().w_cursor();
        let view = mark_view_make(Win::current(), cursor);
        let handle = Buf::current().handle();
        let saved = self.with_current(|entry| {
            let saved = entry.fmark.clone();
            if save_pos {
                entry.fmark.mark = cursor;
                entry.fmark.set_fnum(Some(handle));
                entry.fmark.view = view;
            }
            if !selecting {
                entry.cur_match = cur_match;
                entry.cur_fnum = cur_fnum;
            }
            saved
        });
        if let Some(saved) = saved {
            self.saved_fmark = saved;
        }

        // `curwin` changes in `jumpto_tag` for `:stag`, or when an
        // autocommand jumps to another window, so store the index now.
        Win::current().set_w_tagstackidx(self.idx);
    }

    /// Prioritise matches against the buffer `cur_fnum` names.
    ///
    /// Using a remembered `cur_match` only makes sense if the order the
    /// matches came out in is the same as it was then.
    fn set_priority_buffer(&mut self) {
        if self.cur_fnum == Some(Buf::current().handle()) {
            return;
        }
        if let Some(buf) = find_buf(self.cur_fnum) {
            self.buf_ffname = buf.read().name.full().map(XString::from_cstr);
        }
    }

    /// Find the matches, choose one, and jump to it — retrying with the
    /// next match when the file a match names does not exist.
    fn run(&mut self, excmd: Option<&ExArg>) {
        loop {
            let mut name = self.tag_name();
            // Whether the remembered matches are for a different tag.
            // Read before `search` replaces the remembered name.
            let other = MATCHES_ARE_FOR.with(|remembered| {
                remembered
                    .as_ref()
                    .is_none_or(|remembered| remembered != &name)
            });
            if (self.new_tag
                || (self.cur_match >= match_count() && MATCH_LIMIT.get() != c_int::MAX)
                || other)
                && !self.search(&mut name, other)
            {
                return;
            }

            if match_count() <= 0 {
                if self.verbose {
                    let name = msg_cstr(name.as_cstr());
                    semsg!("E426: Tag not found: {name}");
                }
                return;
            }
            if !self.choose(excmd, &name) {
                return;
            }
            match self.jump(&name) {
                Ok(true) => {}
                Ok(false) => return,
                Err(err) => {
                    err.report();
                    return;
                }
            }
        }
    }

    /// The name to look up — the stack entry's, the preview entry's, or the
    /// command's own argument — as a copy: `'tagfunc'` may rewrite the
    /// stack under us.
    fn tag_name(&self) -> XString {
        let from_entry = |entry: &Taggy| {
            entry
                .tagname
                .as_ref()
                .map_or_else(XString::new, |name| XString::from_bytes(name.as_bytes()))
        };
        if self.use_tagstack {
            self.with_current(|entry| from_entry(entry))
                .unwrap_or_default()
        } else if self.target.is_preview() {
            PREVIEW_ENTRY.with(from_entry)
        } else {
            self.tag.clone()
        }
    }

    /// Read the tags files (or ask `'tagfunc'`) for `name`, stepping it
    /// past the `/` that makes it a regexp: what the messages after this
    /// name is the pattern.
    ///
    /// Answers `false` when the window went away while searching.
    fn search(&mut self, name: &mut XString, other: bool) -> bool {
        if other {
            MATCHES_ARE_FOR.set(Some(name.clone()));
        }

        if matches!(self.kind, TagCmd::Select | TagCmd::Jump | TagCmd::LTag) {
            // Every match is wanted, to list them.
            self.cur_match = c_int::MAX - 1;
        }
        MATCH_LIMIT.set(if self.kind == TagCmd::Tag {
            c_int::MAX
        } else {
            self.cur_match + 1
        });

        // An argument starting with '/' is a regexp; anything else is
        // a literal name, and case is then not folded.
        let mut flags = match &name[..] {
            [b'/', rest @ ..] if !self.no_regexp => {
                *name = XString::from_bytes(rest);
                TagFlags::REGEXP
            }
            _ => TagFlags::NOIC,
        };
        if self.verbose {
            flags |= TagFlags::VERBOSE;
        }
        if !self.use_tfu {
            flags |= TagFlags::NO_TAGFUNC;
        }

        let buf_ffname = self.buf_ffname.as_ref().map(XString::as_cstr);
        let found = find_tags(name, flags, MATCH_LIMIT.get(), buf_ffname);
        let mut new_matches = match found {
            Some(found) => {
                if c_int::try_from(found.len()).is_ok_and(|n| n < MATCH_LIMIT.get()) {
                    // Fewer than the limit: that is all of them.
                    MATCH_LIMIT.set(c_int::MAX);
                }
                found
            }
            None => Vec::new(),
        };

        // A tag function may do anything, which may make all sorts of
        // things invalid. At least check that the window whose stack we
        // are working on is still the current one.
        if Win::current().id() != self.win {
            tag_emsg(c"E1299: Window unexpectedly closed while searching for tags");
            return false;
        }

        if !self.new_tag && !other {
            TAG_MATCHES.with(|old| reorder_matches(old, &mut new_matches));
        }
        TAG_MATCHES.set(new_matches);
        true
    }

    /// Settle on which match to jump to. `:tselect` and an ambiguous
    /// `:tjump` hand the matches of `name` to the user to pick from instead
    /// and answer `false`: the choice arrives later, as a new command.
    fn choose(&mut self, excmd: Option<&ExArg>, name: &[u8]) -> bool {
        let found = match_count();
        if self.kind == TagCmd::Tag && !self.tag.is_empty() {
            // A count on ":tag <name>" picks that match.
            self.cur_match = (self.count - 1).max(0);
        } else if self.kind == TagCmd::Select || (self.kind == TagCmd::Jump && found > 1) {
            // A copy: Lua may do anything to the remembered matches.
            let matches = TAG_MATCHES.with(Clone::clone);
            let excmd = excmd.expect("only an Ex command lists tags to choose from");
            select_tag_match(
                excmd,
                self.new_tag,
                self.use_tagstack,
                self.target,
                &matches,
                name,
            );
            // Nothing is chosen yet: roll back what the stack was given.
            if self.use_tagstack {
                let saved = self.saved_fmark.clone();
                self.with_current(|entry| entry.fmark = saved);
                self.idx = self.prev_idx;
            }
            return false;
        } else if self.kind == TagCmd::LTag {
            let matches = TAG_MATCHES.with(Clone::clone);
            add_llist_tags(&self.tag, &matches);
            // Jump to the first tag.
            self.cur_match = 0;
        }

        if self.cur_match >= found {
            // Don't give this error when a file was not found and we
            // are looking for a match in another file that was not
            // found either: E429 says so below.
            if matches!(self.kind, TagCmd::Next | TagCmd::First)
                && MISSING_FILE.with(Option::is_none)
            {
                tag_emsg(if found == 1 {
                    c"E427: There is only one matching tag"
                } else {
                    c"E428: Cannot go beyond last matching tag"
                });
                self.skip_msg = true;
            }
            self.cur_match = found - 1;
        }

        if self.use_tagstack {
            self.record_choice();
            self.idx += 1;
        } else if self.target.is_preview() {
            set_ptag_position(self.cur_match, self.cur_fnum);
        }
        true
    }

    /// Record which match was taken on the stack entry, with whatever
    /// `'tagfunc'` attached to it.
    fn record_choice(&mut self) {
        let (cur_match, cur_fnum) = (self.cur_match, self.cur_fnum);
        let user_data = if self.use_tfu {
            let found = match_at(self.cur_match);
            let user_data = found.entry().details().user_data();
            user_data.map(ThinCString::from_bytes)
        } else {
            None
        };
        self.with_current(|entry| {
            entry.cur_match = cur_match;
            entry.cur_fnum = cur_fnum;
            if user_data.is_some() {
                entry.user_data = user_data;
            }
        });
    }

    /// Jump to the chosen match.
    ///
    /// Answers `true` when the file it named did not exist and the next
    /// match is worth trying; E429 when none is.
    fn jump(&mut self, name: &XString) -> Result<bool, TagError> {
        // Only when about to try the next match: otherwise E429 below
        // reports it.
        if self.error_cur_match != self.cur_match
            && let Some(missing) = MISSING_FILE.with(Clone::clone)
        {
            let arg0 = msg_cstr(missing.as_cstr());
            smsg!(0, "File \"{arg0}\" does not exist");
        }

        let found = match_at(self.cur_match);
        let ignored_case = usize::from(found.priority) & MT_IC_OFF != 0;
        self.report_count(ignored_case);

        // Let the SwapExists event know what tag is being jumped to, cut
        // where upstream's `IOSIZE` scratch cut it.
        let swapcmd = formatted!(IOSIZE as usize, b":ta %s\r", &name[..]);
        set_vim_var_string(Vv::Swapcommand, Some(&swapcmd));
        let result = jumpto_tag(found, self.forceit, true, self.target);
        set_vim_var_string(Vv::Swapcommand, None);

        if result != Ok(Jumped::NoSuchFile) {
            // We may have jumped to another window; check the index is
            // still one this window has.
            if self.use_tagstack && self.idx > Win::current().w_tagstacklen() {
                self.idx = Win::current().w_tagstackidx();
            }
            return Ok(false);
        }

        // The file does not exist: try the next matching tag, if there
        // can be one.
        let more = (self.kind == TagCmd::Prev && self.cur_match > 0)
            || (matches!(self.kind, TagCmd::Tag | TagCmd::Next | TagCmd::First)
                && (MATCH_LIMIT.get() != c_int::MAX || self.cur_match < match_count() - 1));
        if !more {
            let missing = MISSING_FILE.with(Clone::clone).unwrap_or_default();
            return Err(TagError::NoSuchFile(missing.as_cstr().into()));
        }
        self.error_cur_match = self.cur_match;
        if self.use_tagstack {
            self.idx -= 1;
        }
        if self.kind == TagCmd::Prev {
            self.cur_match -= 1;
        } else {
            self.kind = TagCmd::Next;
            self.cur_match += 1;
        }
        Ok(true)
    }

    /// Say which of how many matches this is, when that is worth saying.
    fn report_count(&self, ignored_case: bool) {
        let found = match_count();
        if self.selecting()
            || self.kind == TagCmd::Tag
            || (found <= 1 && !ignored_case)
            || self.skip_msg
        {
            return;
        }
        let more = if MATCH_LIMIT.get() != c_int::MAX {
            tr!(" or more")
        } else {
            String::new()
        };
        let mut text = tr!("tag {} of {}{}", self.cur_match + 1, found, more);
        if ignored_case {
            text.push_str(&tr!(" Using tag with different case!"));
        }
        // `IObuff` is where upstream assembled this, and it truncated there.
        let report = to_message(text, MSG_IOBUFF_LEN);
        if (found > self.prev_num_matches || self.new_tag) && found > 1 {
            msg(&report, if ignored_case { HLF_W } else { 0 });
            // Don't overwrite this message.
            MSG_SCROLL.set(1);
        } else {
            give_warning(&report, ignored_case, true);
        }
        if ignored_case && MSG_SCROLLED.get() == 0 && MSG_SILENT.get() == 0 {
            msg_delay(1007, true);
        }
    }

    /// Write the stack index back.
    fn finish(&mut self) {
        // Only when using the tag stack, and only when the index is
        // one this window still has.
        if self.use_tagstack && self.idx <= Win::current().w_tagstacklen() {
            Win::current().set_w_tagstackidx(self.idx);
        }
    }
}

/// A stack position as an index; the command keeps them in range.
fn stack_index(at: c_int) -> usize {
    usize::try_from(at).expect("a tag stack index")
}

/// Move the matches we already had to the front of the new list.
///
/// Keeps the order from changing when `:tnext` jumps to another file,
/// which would otherwise re-prioritise everything. Two matches are the
/// same when their lines are.
fn reorder_matches(old: &[TagMatch], new: &mut [TagMatch]) {
    let mut at = 0;
    for previous in old {
        if let Some(i) = (at..new.len()).find(|&i| new[i].line() == previous.line()) {
            new[at..=i].rotate_right(1);
            at += 1;
        }
    }
}

/// Throw the remembered matches away.
pub(crate) fn forget_matches() {
    TAG_MATCHES.set(Vec::new());
}
