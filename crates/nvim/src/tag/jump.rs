//! Going to a tag.
//!
//! [`jumpto_tag`] takes one stored match, opens the file it names and runs
//! the search command (or line number) that follows, then puts the cursor
//! on the tag.

#![forbid(unsafe_code)]

use super::Jumped;
use super::*;
use crate::buffer::find_buffer_by_name;
use crate::cstr;
use crate::ex_docmd::{cmdmod_add_split, cmdmod_set_tab, cmdmod_tab};
use crate::guard::{Lock, Suppress};
use crate::memory::XString;
use crate::message::PromptRedraw;
use crate::option::cpo_has;
use crate::option::defs::CpoFlag;
use crate::option::vars::P_PVP;
use crate::os::fs::path_exists;
use crate::regexp::skip_regexp_at;
use crate::search::SearchFlags;
use crate::search::do_search_in;
use crate::strings::{FmtArg, format_into};
use crate::tag::LSIZE;
use crate::types::Failed;
use crate::window::SplitFlags;
use crate::window::tab_index;
use crate::winlayer::TabPage;
use crate::winlayer::{Buf, Win, WinId};
use core::ffi::{CStr, c_int, c_uint};

/// The name of the file a match points at, as the editor can open it.
pub(crate) fn tag_full_fname(found: &TagMatch) -> XString {
    expand_tag_fname(found.entry().file, found.tag_fname(), false)
}

/// Whether a match's file name, `fname` in the tags file `tag_fname`, names
/// the file the search started in.
pub(crate) fn test_for_current(fname: &[u8], tag_fname: &[u8], buf_ffname: Option<&CStr>) -> bool {
    let Some(buf_ffname) = buf_ffname else {
        // Nothing to compare against.
        return false;
    };
    let fullname = expand_tag_fname(fname, tag_fname, true);
    path_full_compare(fullname.as_cstr(), buf_ffname, true, true) as c_uint
        & crate::path::EQUAL_FILES as c_uint
        != 0
}

/// Jump to the tag one stored match describes.
///
/// Answers [`Jumped::NoSuchFile`] when the file the match names does
/// not exist — the caller reports that one, reading [`MISSING_FILE`].
///
/// With `keep_help` the destination keeps the help-buffer flag of wherever
/// the jump came from; `forceit` is the `!` of `:tag!`. The match is a copy
/// of its own: opening the file may replace the list it came from.
pub(crate) fn jumpto_tag(
    found: TagMatch,
    forceit: c_int,
    keep_help: bool,
    target: TagTarget,
) -> Result<Jumped, Failed> {
    if target.replaces_current() && check_can_set_curbuf_forceit(forceit != 0).is_err() {
        return Err(Failed);
    }

    let entry = found.entry();
    if entry.rest.is_empty() {
        // It does not say where to go.
        return Err(Failed);
    }
    let details = entry.details();
    Jump {
        name: entry.name,
        line: LineNr::new(details.line.unwrap_or(0)),
        pattern: Pattern::of_command(details.command),
        expanded: expand_tag_fname(entry.file, found.tag_fname(), true),
        full_fname: None,
        target,
        saved_win: None,
        reused_window: false,
        // Opening the file may reset it.
        key_typed: KEY_TYPED.get(),
    }
    .run(forceit, keep_help)
}

/// One jump in progress.
#[derive(Debug)]
struct Jump<'a> {
    /// The tag.
    name: &'a [u8],
    /// The line that a "line:" field names, or 0.
    line: LineNr,
    /// The tag's command, as a search pattern or an ex command.
    pattern: Pattern,
    /// The expanded name of the file the tag is in.
    expanded: XString,
    /// Its absolute form, made when a preview window is reused, because
    /// entering that window may change directory. Once it exists it is
    /// what gets opened.
    full_fname: Option<XString>,
    /// The window to land in.
    target: TagTarget,
    /// The window to go back to afterwards, for a preview jump. By
    /// identity, not by address: `getfile` below runs autocommands that may
    /// close it, and a freed `Window`'s address can be handed back out.
    saved_win: Option<WinId>,
    /// Whether `'switchbuf'` already put us in a window holding the file,
    /// so that the usual loading must be skipped.
    reused_window: bool,
    /// Whether the key that started the jump was typed. Remembered before
    /// opening the file, which resets it.
    key_typed: bool,
}

impl Jump<'_> {
    /// The name to open: the absolute form once a preview window made one.
    fn fname(&self) -> &CStr {
        self.full_fname.as_ref().unwrap_or(&self.expanded).as_cstr()
    }

    /// Open the file and run the tag's command in it.
    fn run(&mut self, forceit: c_int, keep_help: bool) -> Result<Jumped, Failed> {
        // Check the file exists before abandoning the current one. A
        // name a BufReadCmd autocommand claims (say "http://sys/file")
        // counts as existing.
        if !path_exists(self.fname()) && !has_autocmd(AutoEvent::BufReadCmd, self.fname(), None) {
            MISSING_FILE.set(Some(XString::from_cstr(self.fname())));
            return Ok(Jumped::NoSuchFile);
        }

        let redraw_off = Suppress::redraw();
        self.open_preview();
        if !self.open_window() {
            drop(redraw_off);
            return Err(Failed);
        }

        if keep_help {
            // A `:ta` from a help file keeps the help flag set. For
            // `:ptag` it is the flag of the window we came from.
            KEEP_HELP_FLAG.set(if self.target.is_preview() {
                // `open_preview` took the id a moment ago and nothing since
                // can have closed the window, but ask rather than assume.
                buf_is_help(
                    self.saved_win
                        .and_then(WinId::get)
                        .and_then(|w| w.buffer_or_none()),
                )
            } else {
                Buf::current().b_help()
            });
        }
        let opened = if self.reused_window {
            GETFILE_SAME_FILE as c_int
        } else {
            // Careful: this may trigger autocommands, which can call
            // `jumpto_tag` recursively. The name is this jump's own.
            getfile(
                0,
                Some(self.fname()),
                None,
                true,
                LineNr::ZERO,
                forceit != 0,
            )
        };
        KEEP_HELP_FLAG.set(false);

        // Anything above zero means the file could not be opened.
        if opened > 0 {
            drop(redraw_off);
            if matches!(self.target, TagTarget::Split(_)) {
                let _ = win_close(Win::current(), false, false);
            }
            return Err(Failed);
        }

        Win::current().set_w_set_curswant(true);
        let mut retval = self.run_command().map(|()| Jumped::Done);
        // Jumping to another file counts as success: at least the file
        // was found.
        if opened == GETFILE_OPEN_OTHER as c_int {
            retval = Ok(Jumped::Done);
        }
        if retval.is_ok() {
            // In a help buffer put the cursor line at the top of the
            // window: the help subject is below it.
            if Buf::current().b_help() {
                set_topline(Win::current(), Win::current().cursor().lnum());
            }
            if FDO_FLAGS.get() & OPT_FDO_FLAG_TAG as c_uint != 0 && self.key_typed {
                fold_open_cursor();
            }
        }
        // `getfile` above runs autocommands, so the window the jump started
        // from may be gone; ask the registry for it rather than the address.
        // `win_valid` is still the second question — the object may exist and
        // yet be off this tab page's list.
        let saved = self.saved_win.and_then(WinId::get);
        if self.target.is_preview()
            && let Some(saved) = saved
            && !saved.is_current()
            && win_valid(saved.id())
        {
            // Put the cursor back where it was.
            Win::current().validate_cursor();
            redraw_later(Win::current(), UPD_VALID);
            win_enter(saved, true);
        }
        drop(redraw_off);
        retval
    }

    /// For `:ptag`, make the preview window the current one.
    fn open_preview(&mut self) {
        let TagTarget::Preview { height } = self.target else {
            return;
        };
        self.saved_win = Some(Win::current().id());
        if !Win::current().wo_pvw() {
            // Entering a reused window may change directory
            // (autocommands), so make the name absolute first.
            self.full_fname = Some(full_name_save(self.fname(), false));
            prepare_tagpreview(height, true, P_PVP.first_byte() != 0);
        }
    }

    /// Get to the window the tag should land in.
    ///
    /// A `CTRL-W CTRL-]` or a `:tab tag` opens a new window or tab page,
    /// unless `'switchbuf'` says to go to one that already holds the file.
    /// Answers `false` when a split was wanted and failed.
    fn open_window(&mut self) -> bool {
        let switchbuf = SWB_FLAGS.get();
        let split = match self.target {
            TagTarget::Split(split) => Some(split),
            TagTarget::Here | TagTarget::Preview { .. } => None,
        };
        if split.is_some()
            && switchbuf & (OPT_SWB_FLAG_USEOPEN | OPT_SWB_FLAG_USETAB) as c_uint != 0
            && let Some(existing) = find_buffer_by_name(self.fname())
            && !swbuf_goto_win_with_buf(Some(existing)).is_none()
        {
            self.reused_window = true;
        }
        if self.reused_window || (split.is_none() && cmdmod_tab() == 0) {
            return true;
        }

        // A command run as text has lost the `:tab` it was asked with.
        if let Some(split) = split
            && cmdmod_tab() == 0
        {
            cmdmod_set_tab(split.tab);
        }
        // 'switchbuf' may ask for the new window to be a vertical
        // split, or for a whole new tab page.
        if switchbuf & OPT_SWB_FLAG_VSPLIT as c_uint != 0 {
            cmdmod_add_split(SplitFlags::VERT);
        }
        if switchbuf & OPT_SWB_FLAG_NEWTAB as c_uint != 0 && cmdmod_tab() == 0 {
            cmdmod_set_tab(tab_index(TabPage::current()) + 1);
        }
        let (size, flags) = split.map_or((0, SplitFlags::NONE), |split| (split.size, split.flags));
        if win_split(size, flags).is_err() {
            return false;
        }
        // A fresh window does not inherit the scroll and cursor binding.
        Win::current().set_wo_scb(false);
        Win::current().set_wo_crb(false);
        true
    }

    /// Run the tag's command: a search, or an ex command in the sandbox.
    fn run_command(&mut self) -> Result<(), Failed> {
        // Jumping to a tag is not a real search, so 'hlsearch' must
        // not light up because of it.
        let save_no_hlsearch = NO_HLSEARCH.get();
        // With 't' in 'cpoptions' the tag's pattern becomes the one
        // "n" repeats; without it, the pattern is not stored.
        let search_options = SearchFlags::KEEP.when(!cpo_has(CpoFlag::TAGPAT));

        let retval = if self.pattern.is_whole_search() {
            self.search(search_options)
        } else {
            self.pattern.execute();
            Ok(())
        };

        if !search_options.is_empty() {
            set_no_hlsearch(save_no_hlsearch);
        }
        retval
    }

    /// Search for the tag's pattern, guessing at it if it is not there;
    /// E434 when there is nothing to guess from.
    fn search(&mut self, search_options: SearchFlags) -> Result<(), Failed> {
        let save_p_ws = p_ws();
        let save_p_ic = p_ic();
        let save_p_scs = p_scs();
        // 'wrapscan' is needed for a backward search, and the pattern
        // was not typed by the user, so case must not be folded.
        P_WS.set(true);
        P_IC.set(false);
        P_SCS.set(false);

        let save_lnum = Win::current().cursor().lnum();
        // Start before the line the "line:" field named, or before the
        // first line.
        Win::current()
            .cursor()
            .set_lnum((self.line - 1).max(LineNr::ZERO));

        let found = if self.pattern.search(search_options) {
            Found::Exactly
        } else {
            // Try again, ignoring case this time.
            P_IC.set(true);
            if self.pattern.search(search_options) {
                Found::IgnoringCase
            } else {
                self.guess(self.name, search_options)
            }
        };

        let retval = match found {
            // The tag's own pattern matched: nothing to report.
            Found::Exactly => Ok(()),
            Found::Nowhere => {
                tag_emsg(c"E434: Can't find tag pattern");
                Win::current().cursor().set_lnum(save_lnum);
                Err(Failed)
            }
            Found::IgnoringCase | Found::Guessing => {
                // Only say so when it really was a guess, not when
                // 'ignorecase' was already set and the match turned up
                // once case was folded.
                if matches!(found, Found::Guessing) || !save_p_ic {
                    let s2 = gettext(c"E435: Couldn't find tag, just guessing!");
                    msg(s2, 0);
                    if MSG_SCROLLED.get() == 0 && MSG_SILENT.get() == 0 {
                        msg_delay(1010, true);
                    }
                }
                Ok(())
            }
        };

        P_WS.set(save_p_ws);
        P_IC.set(save_p_ic);
        P_SCS.set(save_p_scs);
        // A search command may have put the cursor beyond the end of
        // the line; correct that here.
        check_cursor(Win::current());
        retval
    }

    /// The pattern was not in the file: search for what a declaration of
    /// the tag `name` would look like instead.
    ///
    /// (Upstream calls `test_for_static` here and drops the answer; it
    /// has no side effects, so it is not repeated.)
    fn guess(&mut self, name: &[u8], search_options: SearchFlags) -> Found {
        // "^func  ("
        let found = self.pattern.search_for(b"^%s\\s\\*(", name, search_options)
            // "^char * \<func  ("
            || self.pattern.search_for(b"^\\[#a-zA-Z_]\\.\\*\\<%s\\s\\*(", name, search_options);
        if found {
            Found::Guessing
        } else {
            Found::Nowhere
        }
    }
}

/// How well the jump found the tag, which decides what the user is told.
#[derive(Debug)]
enum Found {
    /// The tag's own pattern matched.
    Exactly,
    /// It matched once case was folded.
    IgnoringCase,
    /// Only a guess at what the declaration looks like matched.
    Guessing,
    /// Not even a guess matched.
    Nowhere,
}

/// A tag's command, in the fixed buffer the guesses are written into.
#[derive(Debug)]
struct Pattern {
    /// `LSIZE` bytes, whatever the command's length: the guesses are
    /// formatted straight into it.
    buf: Vec<u8>,
    /// How much of it the command uses, not counting the terminator.
    len: usize,
}

impl Pattern {
    /// Copy a tag's command, up to a line break.
    fn of_command(command: &[u8]) -> Self {
        let mut buf = vec![0; LSIZE];
        // The copy stops one short of the buffer's end so that the
        // terminator always fits.
        let len = command
            .iter()
            .position(|b| matches!(b, 0 | b'\n' | b'\r'))
            .unwrap_or(command.len())
            .min(LSIZE - 1);
        buf[..len].copy_from_slice(&command[..len]);
        Pattern { buf, len }
    }

    /// Whether the command is a whole search command with nothing after
    /// it, which is the only form worth handing to `do_search`.
    fn is_whole_search(&self) -> bool {
        let delim = self.buf[0];
        let past = if matches!(delim, b'/' | b'?') {
            skip_regexp_at(&self.buf[1..], c_int::from(delim), 0) + 2
        } else {
            0
        };
        past >= self.len
    }

    /// Run the command as a search, its first byte the delimiter.
    fn search(&mut self, options: SearchFlags) -> bool {
        let delim = c_int::from(self.buf[0]);
        // A tag's search is always 'nomagic'.
        do_search_in(&self.buf[1..], delim, delim, options, false).is_some()
    }

    /// Format a guess into the buffer and search for that instead.
    ///
    /// The guess is cut where the buffer ends, as upstream's `snprintf`
    /// cut it.
    fn search_for(&mut self, fmt: &[u8], name: &[u8], options: SearchFlags) -> bool {
        self.len = format_into(&mut self.buf, fmt, &[FmtArg::Str(name)]);
        let slash = c_int::from(b'/');
        do_search_in(&self.buf, slash, slash, options, false).is_some()
    }

    /// Run the command as an ex command, in the sandbox: it came out of a
    /// tags file, which is not to be trusted.
    fn execute(&mut self) {
        // The command came out of a tags file, so it runs with `secure` set
        // and inside the sandbox -- and `secure` is *restored*, not cleared:
        // the editor may already have been in secure mode when the tag was
        // followed, and clearing it would hand the tags file a way out.
        let save_secure = SECURE.get();
        SECURE.set(1);
        let _sandboxed = Lock::sandbox();

        // Start the command in line 1.
        Win::current().set_w_cursor(Pos {
            lnum: LineNr::ONE,
            col: ColNr::ZERO,
            coladd: 0,
        });
        let _ = do_cmdline_cmd(cstr::in_bytes(&self.buf));

        // When the command did something that is not allowed, make
        // sure the error message can be seen.
        if SECURE.get() == 2 {
            wait_return(PromptRedraw::All);
        }
        SECURE.set(save_secure);
    }
}
