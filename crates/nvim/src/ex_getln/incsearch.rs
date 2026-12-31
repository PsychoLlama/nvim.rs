//! `'incsearch'`: previewing a `/`, `?` or `:s` pattern while it is typed.
//!
//! [`may_do_incsearch_highlighting`] runs on every command-line change and,
//! for the commands that take a pattern, searches from the saved view state
//! and highlights what it found.  [`parse_pattern_and_range`] is what decides
//! whether the line being typed *is* such a command, and the `ViewState`
//! pair saves and restores the window the preview scrolled.

#![forbid(unsafe_code)]

use super::*;
use crate::charset::skip;
use crate::cstr;
use crate::mbyte::CaseMap;
use crate::mbyte::Codepoint;
use crate::strings::has_char;
use crate::window::may_trigger_win_scrolled_resized;
use crate::winlayer::{Buf, Win};

use crate::guard::Suppress;
use crate::mbyte::cluster_len;
use crate::narrow::len_as_int;
use crate::types::Failed;
use core::ffi::CStr;

/// Fire a `Cmdline*` / `Cmdwin*` autocommand whose `<afile>` and `<amatch>`
/// are the command-line type character.
pub(crate) fn trigger_cmd_autocmd(typechar: u8, evt: AutoEvent) {
    let typestr = [typechar, 0];
    cmdline_autocmd(evt, cstr::in_bytes(&typestr));
}

/// C's `apply_autocmds(evt, fname, fname, false, CURBUF)`: the one shape
/// every `Cmdline*`/`Cmdwin*` event is fired with, where `<afile>` and
/// `<amatch>` are the same string.
///
/// Some of these fire on every key typed on the command line, so the names
/// are only built for an event something listens to.
pub(crate) fn cmdline_autocmd(evt: AutoEvent, name: &CStr) -> bool {
    if !has_event(evt) {
        return false;
    }
    let name = XString::from_cstr(name);
    apply_autocmds(
        evt,
        Some(name.clone()),
        Some(name),
        false,
        Buf::current_or_none(),
    )
}

/// Record everything about `window`'s view that an incremental search may scroll.
///
/// C wrote through a `ViewState *`; the structure is seven scalars and
/// `Copy`, so answering by value says the same thing in safe code.
pub(crate) fn save_viewstate(window: Win) -> ViewState {
    ViewState {
        vs_curswant: window.w_curswant(),
        vs_leftcol: window.w_leftcol(),
        vs_skipcol: window.w_skipcol(),
        vs_topline: window.w_topline(),
        vs_topfill: window.w_topfill(),
        vs_botline: window.w_botline(),
        vs_empty_rows: window.w_empty_rows(),
    }
}

/// Put back what [`save_viewstate`] recorded.
pub(crate) fn restore_viewstate(window: Win, vs: &ViewState) {
    window.set_w_curswant(vs.vs_curswant);
    window.set_w_leftcol(vs.vs_leftcol);
    window.set_w_skipcol(vs.vs_skipcol);
    window.set_w_topline(vs.vs_topline);
    window.set_w_topfill(vs.vs_topfill);
    window.set_w_botline(vs.vs_botline);
    window.set_w_empty_rows(vs.vs_empty_rows);
}

/// Start an incremental search from where the cursor and view are now.
pub(crate) fn init_incsearch_state(s: &mut IncsearchState) {
    s.winid = Win::current().handle();
    s.match_start = Win::current().w_cursor();
    s.did_incsearch = false;
    s.incsearch_postponed = false;
    clearpos(&mut s.match_end);
    s.save_cursor = Win::current().w_cursor();
    s.search_start = Win::current().w_cursor();
    s.init_viewstate = save_viewstate(Win::current());
    s.old_viewstate = save_viewstate(Win::current());
}

/// Move `t` to the end of the match the last search found, clamped to the
/// last line of the buffer.
pub(crate) fn set_search_match(t: &mut Pos) {
    t.lnum += SEARCH_MATCH_LINES.get();
    t.col = SEARCH_MATCH_ENDCOL.get();
    if t.lnum > Buf::current().line_count() {
        t.lnum = Buf::current().line_count();
        coladvance(Win::current(), ColNr::MAX);
    }
}

/// Where `'incsearch'` finds the pattern in the command line: the
/// delimiter, how many bytes come before the pattern, and its length.
#[derive(Debug)]
pub(crate) struct PatternSpan {
    pub(crate) delim: ::core::ffi::c_int,
    pub(crate) skiplen: ::core::ffi::c_int,
    pub(crate) patlen: ::core::ffi::c_int,
    /// Whether the pattern is 'magic': the option, unless the command is
    /// `:smagic` or `:snomagic`.
    pub(crate) magic: bool,
}

/// Parse a `:[range]s/foo`-style command line into the parts `'incsearch'`
/// and wildmenu completion need.
///
/// Answers where the pattern is when the line holds a valid one, having set
/// `SEARCH_FIRST_LINE` and `SEARCH_LAST_LINE`.
pub(crate) fn parse_pattern_and_range(incsearch_start: Pos) -> Option<PatternSpan> {
    let mut delim_optional = false;
    let mut magic: Magic = 0;
    let mut is_magic = p_magic();

    // A copy of what is typed so far: the scan below only reads it, and an
    // offset into the copy is the same offset into the line.
    let line = CmdLine::from_bytes(cstr::until_nul(&Cc::current().bytes()));

    // Default range: all lines.
    SEARCH_FIRST_LINE.set(LineNr::ZERO);
    SEARCH_LAST_LINE.set(MAXLNUM);

    let mut ea = ExArg {
        line1: LineNr::ONE,
        line2: LineNr::ONE,
        number1: 1,
        number2: 1,
        line,
        addr_type: CmdAddr::Lines,
        ..ExArg::EMPTY
    };

    // Uninitialised in the C; `parse_command_modifiers` only writes it.
    let mut dummy_cmdmod = CmdMod::default();
    let _ = ea.parse_modifiers(&mut dummy_cmdmod, true);

    // Skip over the range to find the command.
    let cmd = ea.line.cmd + skip_range(ea.line.tail(ea.line.cmd), None);
    let span = {
        // The walk is over the line's own bytes, terminator included, and
        // ends before anything else reaches the line; what outlives it is
        // offsets.
        let buf = ea.line.buffer();
        let at = |q: usize| cstr::byte_at(buf, q);
        // C's `skipwhite` over the same string.
        let skip_ws = |q: usize| q + skip::white(buf.get(q..).unwrap_or_default());
        if !has_char(c"sgvlu", Codepoint::from(at(cmd))) {
            return None;
        }

        // Skip over the command name to find the pattern separator.
        let mut p = cmd;
        while at(p).is_ascii_alphabetic() {
            p += 1;
        }
        if at(skip_ws(p)) == 0 {
            return None;
        }

        // C's `strncmp(cmd, name, MAX(p - cmd, min))`: is what has been
        // typed an abbreviation of `name`?  `min` is the shortest form
        // upstream accepts, and 0 where it imposes none.
        let namelen = p - cmd;
        let typed = &buf[cmd..];
        let abbreviates =
            |name: &CStr, min: usize| cstr::ncmp_eq(typed, name.to_bytes(), namelen.max(min));

        if abbreviates(c"substitute", 0)
            || abbreviates(c"smagic", 0)
            || abbreviates(c"snomagic", 3)
            || abbreviates(c"vglobal", 0)
        {
            if at(cmd) == b's' && at(cmd + 1) == b'm' {
                is_magic = true;
            } else if at(cmd) == b's' && at(cmd + 1) == b'n' {
                is_magic = false;
            }
        } else if abbreviates(c"sort", 3) || abbreviates(c"uniq", 3) {
            // Skip over "!" and the flags.
            if at(p) == b'!' {
                p = skip_ws(p + 1);
            }
            loop {
                p = skip_ws(p);
                if !at(p).is_ascii_alphabetic() {
                    break;
                }
                p += 1;
            }
            if at(p) == 0 {
                return None;
            }
        } else if abbreviates(c"vimgrep", 3)
            || abbreviates(c"vimgrepadd", 8)
            || abbreviates(c"lvimgrep", 2)
            || abbreviates(c"lvimgrepadd", 9)
            || abbreviates(c"global", 0)
        {
            // Skip an optional "!".
            if at(p) == b'!' {
                p += 1;
                if at(skip_ws(p)) == 0 {
                    return None;
                }
            }
            if at(cmd) != b'g' {
                delim_optional = true;
            }
        } else {
            return None;
        }

        p = skip_ws(p);
        let delim = ::core::ffi::c_int::from(
            if delim_optional && vim_is_ident_char(Codepoint::from(at(p))) {
                b' '
            } else {
                let c = at(p);
                p += 1;
                c
            },
        );

        let end = p + skip_pattern(&buf[p.min(buf.len())..], delim, is_magic, &mut magic);
        let use_last_pat = end == p && ::core::ffi::c_int::from(at(end)) == delim;

        if end == p && !use_last_pat {
            return None;
        }

        // Skip if the pattern matches everything (e.g. for 'hlsearch').
        if !use_last_pat && empty_pattern_magic(&buf[p..end], magic) {
            return None;
        }

        // Found a non-empty pattern, or "//".
        PatternSpan {
            delim,
            skiplen: len_as_int(p),
            patlen: len_as_int(end - p),
            magic: is_magic,
        }
    };

    // Parse the address range.
    let save_cursor = Win::current().w_cursor();
    Win::current().set_w_cursor(incsearch_start);

    // A range that does not parse is no range: nothing to say while typing.
    let _ = parse_cmd_address(&mut ea, true);

    if ea.addr_count > 0 {
        // Allow for a reverse match.
        SEARCH_FIRST_LINE.set(ea.line2.min(ea.line1));
        SEARCH_LAST_LINE.set(ea.line2.max(ea.line1));
    } else if ea.line.byte_at(cmd) == b's' && ea.line.byte_at(cmd + 1) != b'o' {
        // :s defaults to the current line.
        SEARCH_LAST_LINE.set(Win::current().cursor().lnum());
        SEARCH_FIRST_LINE.set(SEARCH_LAST_LINE.get());
    }

    Win::current().set_w_cursor(save_cursor);
    Some(span)
}

/// [`parse_pattern_and_range`] for a caller that wants only where the
/// pattern starts and how long it is: `None` when the command line has no
/// pattern in it.
pub(crate) fn parse_pattern_and_range_of(
    incsearch_start: Pos,
) -> Option<(::core::ffi::c_int, ::core::ffi::c_int)> {
    parse_pattern_and_range(incsearch_start).map(|span| (span.skiplen, span.patlen))
}

/// Whether `'incsearch'` highlighting should be done for this command line,
/// and if so where its pattern is (having set its address range).
///
/// May change the last search pattern.
pub(crate) fn do_incsearch_highlighting(
    firstc: u8,
    is_state: &IncsearchState,
) -> Option<PatternSpan> {
    if !p_is() || CMD_SILENT.get() {
        return None;
    }

    // By default search all lines.
    SEARCH_FIRST_LINE.set(LineNr::ZERO);
    SEARCH_LAST_LINE.set(MAXLNUM);

    if firstc == b'/' || firstc == b'?' {
        return Some(PatternSpan {
            delim: ::core::ffi::c_int::from(firstc),
            skiplen: 0,
            patlen: Cc::current().len(),
            magic: p_magic(),
        });
    }

    if firstc != b':' {
        return None;
    }

    let _no_emsg = Suppress::emsg();
    parse_pattern_and_range(is_state.search_start)
}

/// Do the `'incsearch'` preview, if it is wanted here.
pub(crate) fn may_do_incsearch_highlighting(
    firstc: u8,
    count: ::core::ffi::c_int,
    s: &mut IncsearchState,
) {
    let cc = Cc::current();

    // Parsing the range may already set the last search pattern.
    // NOTE: restore_last_search_pattern() must run before every return.
    save_last_search_pattern();

    let Some(PatternSpan {
        delim: search_delim,
        skiplen,
        patlen,
        magic,
    }) = do_incsearch_highlighting(firstc, s)
    else {
        restore_last_search_pattern();
        finish_incsearch_highlighting(false, s, true);
        return;
    };

    // If there is a character waiting, search and redraw later.
    if char_avail() {
        restore_last_search_pattern();
        s.incsearch_postponed = true;
        return;
    }
    s.incsearch_postponed = false;

    // Use the previous pattern for ":s//".
    let next_char = cc.byte_at(skiplen + patlen);
    let use_last_pat = patlen == 0 && skiplen > 0 && cc.byte_at(skiplen - 1) == next_char;

    if patlen != 0 || use_last_pat {
        ui_busy_start();
        ui_flush();
    }

    if SEARCH_FIRST_LINE.get() == LineNr::ZERO {
        // Start at the original cursor position.
        Win::current().set_w_cursor(s.search_start);
    } else if SEARCH_FIRST_LINE.get() > Buf::current().line_count() {
        // Start after the last line.
        Win::current()
            .cursor()
            .set_lnum(Buf::current().line_count());
        Win::current().cursor().set_col(ColNr::MAX);
    } else {
        // Start at the first line in the range.
        Win::current().cursor().set_lnum(SEARCH_FIRST_LINE.get());
        Win::current().cursor().set_col(ColNr::ZERO);
    }

    // The do_search() result.
    let mut found = false;

    if patlen != 0 || use_last_pat {
        let mut search_flags = SearchFlags::OPT | SearchFlags::NOOF | SearchFlags::PEEK;
        if !p_hls() {
            search_flags |= SearchFlags::KEEP;
        }
        if SEARCH_FIRST_LINE.get() != LineNr::ZERO {
            search_flags |= SearchFlags::START;
        }
        // Half a second of search time.
        let tm: ProfTime = profile_setlimit(500);
        let mut sia = SearchItArg {
            sa_tm: Some(&tm),
            ..SearchItArg::default()
        };
        // So it doesn't beep on a bad expression.
        let no_emsg = Suppress::emsg();
        let dir = ::core::ffi::c_int::from(if firstc == b':' { b'/' } else { firstc });
        // A copy of the pattern: the `patlen` bytes of the command line
        // from `skiplen`.
        let pat = pattern_of(cc, skiplen, patlen);
        let flags = search_flags;
        found = do_search(
            None,
            dir,
            search_delim,
            &pat,
            count,
            flags,
            magic,
            Some(&mut sia),
        )
        .is_some();
        drop(no_emsg);

        if Win::current().cursor().lnum() < SEARCH_FIRST_LINE.get()
            || Win::current().cursor().lnum() > SEARCH_LAST_LINE.get()
        {
            // The match is outside the address range.
            found = false;
            Win::current().set_w_cursor(s.search_start);
        }

        // Interrupted while searching: behave as if it failed.
        if GOT_INT.get() {
            // Don't abandon the command line.
            GOT_INT.set(false);
            found = false;
        } else if char_avail() {
            // Searching was cancelled because a character was typed.
            s.incsearch_postponed = true;
        }
        ui_busy_stop();
    } else {
        // Turn off the previous highlight.
        set_no_hlsearch(true);
        redraw_all_later(UPD_SOME_VALID);
    }

    // Add or remove the search match position.
    SEARCH_HL_MATCH.set(found);

    // First restore the old curwin values, so the screen is positioned the
    // same way the real search command would leave it.
    restore_viewstate(Win::current(), &s.old_viewstate);
    curwin_cursor_moved();

    let mut end_pos = Win::current().w_cursor();
    if found {
        s.match_start = Win::current().w_cursor();
        set_cursor_to_search_match();
        validate_curwin_cursor();
        s.match_end = Win::current().w_cursor();
        Win::current().set_w_cursor(end_pos);
        end_pos = s.match_end;
    }

    // Disable 'hlsearch' highlighting if the pattern matches everything.
    // Avoids a flash when typing "foo\|".
    if !use_last_pat
        && empty_pattern(&pattern_of(cc, skiplen, patlen), search_delim)
        && !NO_HLSEARCH.get()
    {
        redraw_all_later(UPD_SOME_VALID);
        set_no_hlsearch(true);
    }

    validate_curwin_cursor();

    // May redraw the status line to show the cursor position.
    if p_ru() && (Win::current().w_status_height() > 0 || global_stl_height() > 0) {
        Win::current().set_w_redr_status(true);
    }

    redraw_later(Win::current(), UPD_SOME_VALID);
    let _ = update_screen();
    SEARCH_HL_MATCH.set(false);
    restore_last_search_pattern();

    // Leave the cursor at the end so CTRL-R CTRL-W works — but not when
    // it is beyond the end of the pattern, as for ":s/pat/".
    if cc.byte_at(skiplen + patlen) != 0 {
        Win::current().set_w_cursor(s.search_start);
    } else if found {
        Win::current().set_w_cursor(end_pos);
        // Mark as valid for the cmdline_show redraw.
        Win::current().set_w_valid_cursor(end_pos);
        Win::current().set_topline_valid();
    }

    msg_starthere();
    redrawcmdline();
    s.did_incsearch = true;
    // WinScrolled/WinResized last, once all the state is final: the
    // autocommand may change the window or the command line.
    may_trigger_win_scrolled_resized();
}

/// CTRL-L: add the character under the match to the pattern, and say so in
/// `*c`.
///
/// Answers `Ok` when the caller should treat the key as unchanged.
pub(crate) fn may_add_char_to_search(
    firstc: u8,
    c: &mut Key,
    s: &mut IncsearchState,
) -> Result<(), Failed> {
    // Parsing the range may already set the last search pattern.
    // NOTE: restore_last_search_pattern() must run before every return.
    save_last_search_pattern();

    let Some(PatternSpan {
        delim: search_delim,
        skiplen,
        ..
    }) = do_incsearch_highlighting(firstc, s)
    else {
        restore_last_search_pattern();
        return Err(Failed);
    };
    restore_last_search_pattern();

    if s.did_incsearch {
        Win::current().set_w_cursor(s.match_end);
        // The character after the match, which becomes the key typed: a
        // codepoint read from the text, as the C's `int` was.
        let mut ch = gchar_cursor();
        *c = Key::from_code(ch);
        if ch != Codepoint::NUL {
            // With 'ignorecase' and 'smartcase' set and no uppercase in
            // the command line, lowercase the character.
            if p_ic()
                && p_scs()
                // The pattern starts `skiplen` bytes into the command line.
                && !pat_has_uppercase(&pattern_of(Cc::current(), skiplen, ::core::ffi::c_int::MAX))
            {
                ch = ch.to_lower();
            }
            let magics = if p_magic() { c"\\~^$.*[" } else { c"\\^$" };
            if ch.get() == search_delim || has_char(magics, ch) {
                // Put a backslash before the special characters.
                stuff_readbuf_char(Key::from_code(ch));
                ch = Codepoint::byte(b'\\');
            }
            // Add any composing characters.
            let cursor_len = || len_as_int(with_cursor_rest(cluster_len));
            if utf_char2len(ch) != cursor_len() {
                let save_c = ch;
                while utf_char2len(ch) != cursor_len() {
                    Win::current()
                        .cursor()
                        .set_col(Win::current().cursor().col() + utf_char2len(ch));
                    ch = gchar_cursor();
                    stuff_readbuf_char(Key::from_code(ch));
                }
                ch = save_c;
            }
            *c = Key::from_code(ch);
            return Err(Failed);
        }
    }
    Ok(())
}

/// Undo the preview: put the cursor and the view back where the command line
/// found them, and clear the match highlight.
pub(crate) fn finish_incsearch_highlighting(
    gotesc: bool,
    s: &mut IncsearchState,
    call_update_screen: bool,
) {
    if !s.did_incsearch {
        return;
    }

    s.did_incsearch = false;
    if gotesc {
        Win::current().set_w_cursor(s.save_cursor);
    } else {
        if !equalpos(s.save_cursor, s.search_start) {
            // Put the previous-context mark at the original position.
            Win::current().set_w_cursor(s.save_cursor);
            setpcmark();
        }
        Win::current().set_w_cursor(s.search_start);
    }
    restore_viewstate(Win::current(), &s.old_viewstate);
    SEARCH_HL_MATCH.set(false);

    // By default search all lines.
    SEARCH_FIRST_LINE.set(LineNr::ZERO);
    SEARCH_LAST_LINE.set(MAXLNUM);

    // Needed for TAB.
    validate_curwin_cursor();
    status_redraw_all();
    redraw_all_later(UPD_SOME_VALID);
    if call_update_screen {
        let _ = update_screen();
        may_trigger_win_scrolled_resized();
    }
}

/// CTRL-G / CTRL-T: move the `'incsearch'` preview to the next or previous
/// match.
///
/// Answers `Ok` when there was no incremental search to move, `Err`
/// otherwise (which is what tells the key loop the line did not change).
pub(crate) fn may_do_command_line_next_incsearch(
    firstc: u8,
    count: ::core::ffi::c_int,
    s: &mut IncsearchState,
    next_match: bool,
) -> Result<(), Failed> {
    let cc = Cc::current();

    // Parsing the range may already set the last search pattern.
    // NOTE: restore_last_search_pattern() must run before every return.
    save_last_search_pattern();

    let Some(PatternSpan {
        delim: search_delim,
        skiplen,
        patlen,
        magic,
    }) = do_incsearch_highlighting(firstc, s)
    else {
        restore_last_search_pattern();
        return Ok(());
    };
    if patlen == 0 && cc.byte_at(skiplen) == 0 {
        restore_last_search_pattern();
        return Err(Failed);
    }

    ui_busy_start();
    ui_flush();

    let mut search_flags = SearchFlags::NOOF;

    // The pattern and any offset after it, up to the end of the line: do
    // not search for the search end delimiter, unless it is part of the
    // pattern. An empty pattern searches for the last one.
    let rest = pattern_of(cc, skiplen, ::core::ffi::c_int::MAX);
    let (pat, offset) = split_search_offset(&rest, search_delim);

    let mut t: Pos;
    if next_match {
        t = s.match_end;
        if s.match_start.is_before(s.match_end) {
            // Start searching at the end of the match, not at the
            // beginning of the next column.
            decl(&mut t);
        }
        search_flags |= SearchFlags::COL;
    } else {
        t = s.match_start;
    }
    if !p_hls() {
        search_flags |= SearchFlags::KEEP;
    }

    let no_emsg = Suppress::emsg();
    let (w, b) = (Some(Win::current()), Buf::current());
    let dir = if next_match { FORWARD } else { BACKWARD } as Direction;
    let re = RE_SEARCH as ::core::ffi::c_int;
    let found = searchit(
        w,
        b,
        &mut t,
        None,
        dir,
        &pat,
        count,
        search_flags,
        re,
        magic,
        None,
    );
    drop(no_emsg);
    ui_busy_stop();

    if found.is_ok() {
        // Where the previous match puts the cursor, its offset applied.
        s.search_start = s.match_start;
        let mut off = offset.off;
        if !offset.line && (offset.end || off != 0) {
            if offset.end {
                s.search_start = s.match_end;
                decl(&mut s.search_start);
            }
            while off > 0 && incl(&mut s.search_start) != Moved::Stuck {
                off -= 1;
            }
            while off < 0 && decl(&mut s.search_start) != Moved::Stuck {
                off += 1;
            }
        }
        s.match_end = t;
        s.match_start = t;
        if !next_match && firstc != b'?' {
            // Move just before the current match, so that when nv_search
            // finishes the cursor is put back on the match.
            s.search_start = t;
            decl(&mut s.search_start);
        } else if next_match && firstc == b'?' {
            // Move just after the current match, for the same reason.
            s.search_start = t;
            incl(&mut s.search_start);
        }
        if t.is_before(s.search_start) && next_match {
            // Wrapped around.
            s.search_start = t;
            if firstc == b'?' {
                incl(&mut s.search_start);
            } else {
                decl(&mut s.search_start);
            }
        }

        set_search_match(&mut s.match_end);
        Win::current().set_w_cursor(s.match_start);
        curwin_cursor_moved();
        validate_curwin_cursor();
        SEARCH_HL_MATCH.set(true);
        s.old_viewstate = save_viewstate(Win::current());
        redraw_later(Win::current(), UPD_NOT_VALID);
        let _ = update_screen();
        SEARCH_HL_MATCH.set(false);
        redrawcmdline();
        Win::current().set_w_cursor(s.match_end);
    } else {
        vim_beep(OPT_BO_FLAG_ERROR as ::core::ffi::c_uint);
    }

    restore_last_search_pattern();
    Err(Failed)
}

/// Guess whether the pattern `pat` matches everything.
///
/// Only finds specific cases, such as a trailing `\\|`, which can happen while
/// a pattern is being typed.
pub(crate) fn empty_pattern(pat: &[u8], delim: ::core::ffi::c_int) -> bool {
    if pat.is_empty() {
        return true;
    }
    // The 'magic' the pattern ends under, read up to its end as C read it
    // up to the NUL it wrote there.
    let mut text = Vec::with_capacity(pat.len() + 1);
    text.extend_from_slice(pat);
    text.push(0);
    let mut magic_val: Magic = MAGIC_ON;
    skip_pattern(&text, delim, p_magic(), &mut magic_val);
    empty_pattern_magic(pat, magic_val)
}

/// [`empty_pattern`] with the `'magic'` level already known.
pub(crate) fn empty_pattern_magic(pat: &[u8], magic_val: Magic) -> bool {
    let mut len = pat.len();
    let at = |i: usize| pat[i];

    // Remove a trailing \v and the like.
    while len >= 2 && at(len - 2) == b'\\' && has_char(c"mMvVcCZ", Codepoint::from(pat[len - 1])) {
        len -= 2;
    }

    // True if the pattern is empty, or ends with \| and 'magic' is set (or
    // ends with '|' and very magic is set).
    len == 0
        || len > 1
            && at(len - 1) == b'|'
            && (at(len - 2) == b'\\' && magic_val == MAGIC_ON
                || at(len - 2) != b'\\' && magic_val == MAGIC_ALL)
}

/// C's `skip_regexp_ex(p, delim, is_magic, NULL, NULL, &magic)`: how
/// long the pattern `text` starts with is, and what magicness it ended
/// under. `text` holds a NUL.
fn skip_pattern(
    text: &[u8],
    delim: ::core::ffi::c_int,
    is_magic: bool,
    magic: &mut Magic,
) -> usize {
    let is_magic = ::core::ffi::c_int::from(is_magic);
    let (end, ended) = skip_regexp_magic(text, delim, is_magic);
    *magic = ended;
    end
}

/// A copy of `len` bytes of the command line from `start`, cut at its end.
fn pattern_of(cc: Cc, start: ::core::ffi::c_int, len: ::core::ffi::c_int) -> Vec<u8> {
    let line = cc.bytes();
    let from = usize::try_from(start).unwrap_or(0).min(line.len());
    let to = from
        .saturating_add(usize::try_from(len).unwrap_or(0))
        .min(line.len());
    line[from..to].to_vec()
}

/// [`set_search_match`] on the window's own cursor: move it to the end of
/// the match, clamping it to the last line with the column advanced there.
fn set_cursor_to_search_match() {
    let mut t = Win::current().w_cursor();
    t.lnum += SEARCH_MATCH_LINES.get();
    t.col = SEARCH_MATCH_ENDCOL.get();
    let past_end = t.lnum > Buf::current().line_count();
    if past_end {
        t.lnum = Buf::current().line_count();
    }
    Win::current().set_w_cursor(t);
    if past_end {
        coladvance(Win::current(), ColNr::MAX);
    }
}

/// C's `changed_cline_bef_curs(curwin); update_topline(curwin);`, the pair
/// that follows every cursor move the preview makes.
fn curwin_cursor_moved() {
    Win::current().invalidate_above_cursor();
    Win::current().update_topline();
}

/// C's `validate_cursor(curwin)`.
fn validate_curwin_cursor() {
    Win::current().validate_cursor();
}
