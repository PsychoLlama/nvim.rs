//! The callbacks the option table names for a boolean or numeric option
//! that just changed. The string options' callbacks live in
//! [`crate::optionstr`].
//!
//! Each one runs *after* the new value is already in the option's variable,
//! and reports a message when it does not like it — [`super::did_set_option`]
//! then puts the old value back. So a callback that only validates can
//! return early, but one that also updates derived state has to validate
//! first.
//!
//! The generated option table holds them as `OptDidSetCb` function
//! pointers, which is the only reason they are `pub`.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::autocmd::defs::AutoEvent;
use crate::autocmd::{fire_autocmds, fire_autocmds_for};
use crate::drawscreen::NO_SCREEN;
use crate::keycodes::SpecialKey;
use crate::narrow::number_as_int;
use crate::types::Key;
use crate::window::win_find_tabpage;
use crate::winlayer::{TabPage, current_topframe, windows_in_tab};
use core::ffi::{CStr, c_int};

use crate::buffer::{BufFlags, do_autochdir};
use crate::change::save_file_ff;
use crate::charset::buf_init_isk_chartab;
use crate::diff::diff_buf_adjust;
use crate::drawscreen::state::{CLEAR_CMDLINE, NEED_MAKETITLE, UPDATING_SCREEN};
use crate::drawscreen::{
    UPD_NOT_VALID, UPD_SOME_VALID, redraw_all_later, screen_resize, showmode, status_redraw_curbuf,
};
use crate::eval::vars::set_vim_var_string;
use crate::ex_docmd::set_no_hlsearch;
use crate::fold::{
    fold_update_all, foldmethod_is_diff, foldmethod_is_indent, foldmethod_is_syntax, new_fold_level,
};
use crate::global_cell::{GlobalCell, field};
use crate::guard::Depth;
use crate::highlight::hl_invalidate_blends;
use crate::indent_c::parse_cino;
use crate::memfile::mf_close_file;
use crate::memline::{ml_open_file, ml_open_files};
use crate::message::E_INVARG;
use crate::message::{msg, msg_source};
use crate::r#move::changed_window_setting;
use crate::normal::{do_check_scrollbind, get_vtopline};
use crate::option::defs::{OptError, OptIndex, OptSet, OptVal, OptionSetFlags};
use crate::option::vars::{
    P_ARSHAPE, P_CH, P_DECO, P_LNR, P_LRM, P_SJ, P_UL, P_WINDOW, p_arshape, p_ch, p_columns, p_ea,
    p_enc, p_hh, p_hls, p_lines, p_lnr, p_lrm, p_sj, p_tbidi, p_titlelen, p_uc, p_udf, p_wh,
    p_window, p_wiw,
};
use crate::options::{OPT_CHISTORY, OPT_KEYMAP, OPT_UNDOLEVELS, OPT_WINDOW};
use crate::optionstr::{OptString, OptStringRef, check_window_signcolumn};
use crate::os::cshim::gettext;
use crate::os::libc::uint8_t;
use crate::popupmenu::{pum_drawn, pum_redraw};
use crate::quickfix::qf_resize_stack;
use crate::runtime::{RuntimeOpts, source_runtime_vim_lua};
use crate::spell::parse_spelllang;
use crate::startup::{READONLYMODE, starting};
use crate::terminal::on_scrollback_changed_in;
use crate::types::{Buffer, ColNr, LineNr, OptInt, Vv};
use crate::ui::state::{COLUMNS, ROWS};
use crate::undo::{NO_LOCAL_UNDOLEVEL, buf_is_changed, u_compute_hash, u_read_undo, u_sync_buf};
use crate::window::{
    STATUS_HEIGHT, check_window_colorcolumn, command_height, global_stl_height, last_status,
    min_rows, new_height, tabline_height, win_comp_pos, win_equal, win_new_screen_rows,
    win_setheight, win_setwidth,
};
use crate::winfloat::win_float_update_statusline;
use crate::winlayer::graph::{FIRSTWIN, LASTWIN};

use super::{
    B_IMODE_NONE, B_IMODE_USE_INSERT, OptSlot, check_blending, did_set_title, option_key,
    option_var, option_was_set, redraw_titles, set_option_value, set_options_bin, write_slot,
};
use crate::highlight_group::HLF_W;
use crate::memory::XString;
use crate::winlayer::{self, Buf, Win};

use super::Local;

/// "E590", the one message a callback in this module reports.
const E_PREVIEW_WINDOW_EXISTS: &CStr = c"E590: A preview window already exists";

/// What the option table hands a callback, read out of the frame once so
/// that the rest of a callback is plain Rust.
///
/// The accessors below each belong to a callback whose option the table
/// declares as that type; the values now carry their own kind, so a
/// mismatch is a panic naming the option rather than a bad read.
#[derive(Clone, Debug)]
struct Frame {
    /// The variable that already holds the new value.
    varp: OptSlot,
    idx: OptIndex,
    flags: OptionSetFlags,
    /// The numeric or boolean halves of the two values: the callbacks here
    /// are all on numbers and booleans.
    old_number: Option<OptInt>,
    new_number: Option<OptInt>,
    old_boolean: Option<bool>,
    new_boolean: Option<bool>,
    /// The window the set is happening in.
    win: Win,
    /// The buffer the set is happening in.
    buf: Buf,
}

impl Frame {
    /// The frame's fields, copied out. The window and buffer are the ones
    /// the set is happening in -- `set_option` fills them from
    /// `curwin`/`CURBUF` -- and the handles carry that promise.
    fn read(args: &OptSet) -> Self {
        Frame {
            varp: args.os_varp,
            idx: args.os_idx,
            flags: args.os_flags,
            old_number: args.os_oldval.as_number(),
            new_number: args.os_newval.as_number(),
            old_boolean: args.os_oldval.as_boolean(),
            new_boolean: args.os_newval.as_boolean(),
            win: args.os_win,
            buf: args.os_buf,
        }
    }

    fn old_number(&self) -> OptInt {
        self.old_number
            .expect("the table declares this option numeric")
    }

    fn new_number(&self) -> OptInt {
        self.new_number
            .expect("the table declares this option numeric")
    }

    /// `None` is the unset global-local marker, not "false".
    fn old_boolean(&self) -> Option<bool> {
        self.old_boolean
    }

    fn new_boolean(&self) -> Option<bool> {
        self.new_boolean
    }
}

/// 'arabic': a bundle of other settings, plus the Arabic keymap.
pub(crate) fn did_set_arabic(args: &mut OptSet) -> Result<(), OptError> {
    let (keymap, local) = (OptVal::static_string(c"arabic"), OptionSetFlags::LOCAL);
    let win = Frame::read(args).win;
    if win.wo_arab() == 0 {
        if !p_tbidi() && win.wo_rl() != 0 {
            win.set_wo_rl(0);
            changed_window_setting(win);
        }
        // SAFETY: a live window's buffer is live.
        let buf = win.buffer();
        buf.set_b_p_iminsert(B_IMODE_NONE);
        buf.set_b_p_imsearch(B_IMODE_USE_INSERT);
        return Ok(());
    }

    if !p_tbidi() {
        // Right-to-left mode, and the shaping that is most of what
        // Arabic needs.
        if win.wo_rl() == 0 {
            win.set_wo_rl(1);
            changed_window_setting(win);
        }
        if !p_arshape() {
            P_ARSHAPE.set(true);
            redraw_all_later(UPD_NOT_VALID);
        }
    }
    if p_enc(|value| value.to_bytes() != b"utf-8") {
        let warning = c"W17: Arabic requires UTF-8, do ':set encoding=utf-8'";
        msg_source(HLF_W);
        msg(gettext(warning), HLF_W);
        set_vim_var_string(Vv::Warningmsg, Some(gettext(warning).to_bytes()));
    }
    P_DECO.set(true);
    set_option_value(OPT_KEYMAP, keymap, local)
}

/// 'autochdir': follow the current file's directory from now on.
pub(crate) fn did_set_autochdir(_args: &mut OptSet) -> Result<(), OptError> {
    do_autochdir();
    Ok(())
}

/// 'binary': override four text options for as long as it is on.
pub(crate) fn did_set_binary(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    let bin = f.buf.b_p_bin() != 0;
    set_options_bin(f.old_boolean() == Some(true), bin, f.flags);
    redraw_titles();
    Ok(())
}

/// 'buflisted': entering or leaving the buffer list is an event.
pub(crate) fn did_set_buflisted(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    if f.old_boolean() != Some(f.buf.b_p_bl() != 0) {
        let event = if f.buf.b_p_bl() != 0 {
            AutoEvent::BufAdd
        } else {
            AutoEvent::BufDelete
        };
        let __hoisted_0 = Some(f.buf);
        fire_autocmds(event as AutoEvent, true, __hoisted_0);
    }
    Ok(())
}

/// 'cmdheight': the command line cannot be taller than the screen leaves
/// room for, and growing or shrinking it moves every window below it.
pub(crate) fn did_set_cmdheight(args: &mut OptSet) -> Result<(), OptError> {
    let old_value = Frame::read(args).old_number();
    let room = OptInt::from(ROWS.get() - min_rows(TabPage::current()) + 1);
    if p_ch() > room {
        P_CH.set(room);
    }
    let laid_out =
        OptInt::from(tabline_height() + global_stl_height() + current_topframe().fr_height());
    if p_ch() != old_value || laid_out != OptInt::from(ROWS.get()) - p_ch() {
        command_height();
    }
    Ok(())
}

/// 'diff': joining or leaving the diff set redoes the folds.
pub(crate) fn did_set_diff(args: &mut OptSet) -> Result<(), OptError> {
    let win = Frame::read(args).win;
    diff_buf_adjust(win);
    if foldmethod_is_diff(win) {
        fold_update_all(win);
    }
    Ok(())
}

/// 'endoffile', 'endofline', 'fixendofline', 'bomb': all four show in the
/// window title.
pub(crate) fn did_set_eof_eol_fixeol_bomb(_args: &mut OptSet) -> Result<(), OptError> {
    redraw_titles();
    Ok(())
}

/// 'equalalways': switching it on evens the windows out once.
pub(crate) fn did_set_equalalways(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    if p_ea() && f.old_boolean() == Some(false) {
        win_equal(Some(f.win), false, 0);
    }
    Ok(())
}

/// 'foldlevel': open or close folds to match.
pub(crate) fn did_set_foldlevel(_args: &mut OptSet) -> Result<(), OptError> {
    new_fold_level();
    Ok(())
}

/// 'foldminlines': the fold sizes all change.
pub(crate) fn did_set_foldminlines(args: &mut OptSet) -> Result<(), OptError> {
    fold_update_all(Frame::read(args).win);
    Ok(())
}

/// 'foldnestmax': only the two computed fold methods have nesting to cap.
pub(crate) fn did_set_foldnestmax(args: &mut OptSet) -> Result<(), OptError> {
    let win = Frame::read(args).win;
    if foldmethod_is_syntax(win) || foldmethod_is_indent(win) {
        fold_update_all(win);
    }
    Ok(())
}

/// 'helpheight': grow the current window if it is a help window and now too
/// short.
pub(crate) fn did_set_helpheight(_args: &mut OptSet) -> Result<(), OptError> {
    if FIRSTWIN.get() != LASTWIN.get()
        && Buf::current().b_help()
        && OptInt::from(Win::current().w_height()) < p_hh()
    {
        win_setheight(number_as_int(p_hh()));
    }
    Ok(())
}

/// 'hlsearch': switching it on un-suppresses the current match highlight.
pub(crate) fn did_set_hlsearch(_args: &mut OptSet) -> Result<(), OptError> {
    set_no_hlsearch(false);
    Ok(())
}

/// 'ignorecase': what the search highlight matches changes with it.
pub(crate) fn did_set_ignorecase(_args: &mut OptSet) -> Result<(), OptError> {
    if p_hls() {
        redraw_all_later(UPD_SOME_VALID);
    }
    Ok(())
}

/// 'iminsert': the mode message names the input method.
pub(crate) fn did_set_iminsert(_args: &mut OptSet) -> Result<(), OptError> {
    showmode();
    status_redraw_curbuf();
    Ok(())
}

/// 'langnoremap': the deprecated inverse of 'langremap'.
pub(crate) fn did_set_langnoremap(_args: &mut OptSet) -> Result<(), OptError> {
    P_LRM.set(!p_lnr());
    Ok(())
}

/// 'langremap': keeps the deprecated 'langnoremap' in step.
pub(crate) fn did_set_langremap(_args: &mut OptSet) -> Result<(), OptError> {
    P_LNR.set(!p_lrm());
    Ok(())
}

/// 'laststatus': the global status line is a row the frame tree does not
/// own, so entering or leaving value 3 resizes the top frame by hand.
pub(crate) fn did_set_laststatus(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    let (old_value, value) = (f.old_number(), f.new_number());
    let top = current_topframe();
    if value == 3 && old_value != 3 {
        new_height(top, top.fr_height() - STATUS_HEIGHT, false, false, false);
        win_comp_pos();
        CLEAR_CMDLINE.set(true);
    }
    if old_value == 3 && value != 3 {
        new_height(top, top.fr_height() + STATUS_HEIGHT, false, false, false);
        win_comp_pos();
    }
    status_redraw_curbuf();
    last_status(false);
    win_float_update_statusline();
    Ok(())
}

/// 'lines'/'columns': a script asking for a different screen size.
///
/// Mid-redraw the request is refused outright — the value is put straight
/// back — because the grid the redraw is writing into cannot be resized
/// under it.
pub(crate) fn did_set_lines_or_columns(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    if p_lines() != OptInt::from(ROWS.get()) || p_columns() != OptInt::from(COLUMNS.get()) {
        if UPDATING_SCREEN.get() {
            write_slot(f.idx, f.varp, OptVal::Number(f.old_number()));
        } else {
            // There is always an internal screen, UI or not (c7c0f91990).
            screen_resize(number_as_int(p_columns()), number_as_int(p_lines()));
        }
        if p_window() >= OptInt::from(ROWS.get()) || !option_was_set(OPT_WINDOW) {
            P_WINDOW.set(OptInt::from(ROWS.get() - 1));
        }
    }
    if p_sj() >= OptInt::from(ROWS.get()) {
        P_SJ.set(OptInt::from(ROWS.get() / 2));
    }
    Ok(())
}

/// 'lisp': the word characters change with it.
pub(crate) fn did_set_lisp(args: &mut OptSet) -> Result<(), OptError> {
    // A value that does not parse was refused when it was set.
    let _ = buf_init_isk_chartab(Frame::read(args).buf);
    Ok(())
}

/// 'modifiable': shows in the window title.
pub(crate) fn did_set_modifiable(_args: &mut OptSet) -> Result<(), OptError> {
    redraw_titles();
    Ok(())
}

/// 'modified': clearing it makes the buffer's current file format the one it
/// will be written back in.
pub(crate) fn did_set_modified(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    if f.new_boolean() == Some(false) {
        save_file_ff(f.buf);
    }
    redraw_titles();
    f.buf.set_b_modified_was_set(f.new_boolean() != Some(false));
    Ok(())
}

/// 'number'/'relativenumber': both change how wide the number column is, and
/// a 'signcolumn' of `number` rides on it.
pub(crate) fn did_set_number_relativenumber(args: &mut OptSet) -> Result<(), OptError> {
    let win = Frame::read(args).win;
    // A 'statuscolumn' draws the number itself, so the cached width has
    // to be recomputed rather than reused.
    if !win.read().w_onebuf_opt.wo_stc.bytes().is_empty() {
        win.set_w_nrwidth_line_count(LineNr::ZERO);
    }
    let _ = check_window_signcolumn(win);
    Ok(())
}

/// 'numberwidth': the cached number-column width is stale.
pub(crate) fn did_set_numberwidth(args: &mut OptSet) -> Result<(), OptError> {
    Frame::read(args).win.set_w_nrwidth_line_count(LineNr::ZERO);
    Ok(())
}

/// 'previewwindow': there can be only one in a tab page, checked before a
/// window's own value turns on. The global value marks no window.
pub(crate) fn validate_previewwindow(args: &OptSet) -> Result<(), OptError> {
    if args.os_flags.has(OptionSetFlags::GLOBAL) || args.os_newval.as_boolean() != Some(true) {
        return Ok(());
    }
    let win = args.os_win;
    let tab = if win == Win::current() {
        Some(TabPage::current())
    } else {
        win_find_tabpage(win.id())
    };
    let others = tab.map_or(false, |tab| {
        windows_in_tab(tab).any(|wp| wp != win && wp.wo_pvw() != 0)
    });
    if others {
        return Err((E_PREVIEW_WINDOW_EXISTS).into());
    }
    Ok(())
}

/// 'pumblend': the blend of every highlight group is derived from it.
pub(crate) fn did_set_pumblend(_args: &mut OptSet) -> Result<(), OptError> {
    hl_invalidate_blends();
    if pum_drawn() {
        pum_redraw();
    }
    Ok(())
}

/// 'readonly': clearing it globally also clears the `-R` command-line flag,
/// and setting it re-arms the "changing a readonly file" warning.
pub(crate) fn did_set_readonly(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    if f.buf.b_p_ro() == 0 && !f.flags.has(OptionSetFlags::LOCAL) {
        READONLYMODE.set(false);
    }
    if f.buf.b_p_ro() != 0 {
        f.buf.set_b_did_warn(false);
    }
    redraw_titles();
    Ok(())
}

/// 'scrollback': only shrinking one has anything for the terminal to do.
pub(crate) fn did_set_scrollback(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    if f.new_number() < f.old_number() {
        on_scrollback_changed_in(f.buf);
    }
    Ok(())
}

/// 'scrollbind': line the window up with the others straight away.
pub(crate) fn did_set_scrollbind(args: &mut OptSet) -> Result<(), OptError> {
    let win = Frame::read(args).win;
    if win.wo_scb() == 0 {
        return Ok(());
    }
    do_check_scrollbind(false);
    win.set_w_scbind_pos(get_vtopline(win));
    Ok(())
}

/// 'shiftwidth'/'tabstop': indent folds and the C indenter both read them.
pub(crate) fn did_set_shiftwidth_tabstop(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    if foldmethod_is_indent(f.win) {
        fold_update_all(f.win);
    }
    // A zero 'shiftwidth' means "use 'tabstop'", so 'tabstop' feeds the
    // C indent options too.
    let own_sw = OptSlot::from(Local::Buf(f.buf, field!(Buffer, b_p_sw)));
    if f.varp == own_sw || f.buf.b_p_sw() == 0 {
        parse_cino(f.buf);
    }
    Ok(())
}

/// 'showtabline': the tab line takes a screen row from the windows.
pub(crate) fn did_set_showtabline(_args: &mut OptSet) -> Result<(), OptError> {
    win_new_screen_rows();
    Ok(())
}

/// 'smoothscroll': switching it off drops any partial-line scroll.
pub(crate) fn did_set_smoothscroll(args: &mut OptSet) -> Result<(), OptError> {
    let win = Frame::read(args).win;
    if win.wo_sms() == 0 {
        win.set_w_skipcol(ColNr::ZERO);
    }
    Ok(())
}

/// 'spell': switching it on is what loads the word lists.
pub(crate) fn did_set_spell(args: &mut OptSet) -> Result<(), OptError> {
    let win = Frame::read(args).win;
    if win.wo_spell() != 0 {
        return parse_spelllang(win);
    }
    Ok(())
}

/// 'swapfile': open or close the buffer's swap file to match.
pub(crate) fn did_set_swapfile(args: &mut OptSet) -> Result<(), OptError> {
    let buf = Frame::read(args).buf;
    if buf.b_p_swf() != 0 && p_uc() != 0 {
        ml_open_file(buf);
    } else {
        mf_close_file(buf, true);
    }
    Ok(())
}

/// 'textwidth': a 'colorcolumn' entry may be relative to it, in any window.
pub(crate) fn did_set_textwidth(_args: &mut OptSet) -> Result<(), OptError> {
    for wp in winlayer::tab_windows() {
        let _ = check_window_colorcolumn(wp);
    }
    Ok(())
}

/// 'title'/'icon': rebuild what the terminal is showing.
pub(crate) fn did_set_title_icon(_args: &mut OptSet) -> Result<(), OptError> {
    did_set_title();
    Ok(())
}

/// 'titlelen': the title is a percentage of the window width, so it has to
/// be rebuilt — but not before there is a screen to show it on.
pub(crate) fn did_set_titlelen(args: &mut OptSet) -> Result<(), OptError> {
    let old_value = Frame::read(args).old_number();
    if starting.get() != NO_SCREEN && old_value != p_titlelen() {
        NEED_MAKETITLE.set(true);
    }
    Ok(())
}

/// 'undofile': switching it on reads back the undo file of every unmodified
/// buffer it now applies to.
pub(crate) fn did_set_undofile(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    if f.buf.b_p_udf() == 0 && !p_udf() {
        return Ok(());
    }
    let mut hash: [uint8_t; 32] = [0; 32];
    for bp in winlayer::buffers() {
        // A `:setlocal` only reaches its own buffer; `:set` and
        // `:setglobal` reach all of them.
        let reaches = bp == f.buf || f.flags.has(OptionSetFlags::GLOBAL) || f.flags.is_empty();
        if reaches && !buf_is_changed(bp) && bp.ml().ml_mfp.is_some() {
            u_compute_hash(bp, &mut hash);
            let arg = bp.read().name.shown().map(CStr::to_owned);
            u_read_undo(None, &hash, arg.as_deref());
        }
    }
    Ok(())
}

/// 'undolevels': the pending change has to be closed off under the *old*
/// limit before the new one takes effect.
pub(crate) fn did_set_undolevels(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    let (value, old_value) = (f.new_number(), f.old_number());
    if f.varp == option_var(OPT_UNDOLEVELS) {
        P_UL.set(old_value);
        // A buffer that is not current may use the global value too, and a
        // change made to it while the value was negative left it unsynced
        // with no header: sync every such buffer (#42447).
        let current = Buf::current();
        for bp in winlayer::buffers() {
            if bp == current || bp.b_p_ul() == OptInt::from(NO_LOCAL_UNDOLEVEL) {
                u_sync_buf(bp, true);
            }
        }
        P_UL.set(value);
    } else if f.varp == OptSlot::from(Local::Buf(f.buf, field!(Buffer, b_p_ul))) {
        f.buf.set_b_p_ul(old_value);
        u_sync_buf(f.buf, true);
        f.buf.set_b_p_ul(value);
    }
    Ok(())
}

/// 'updatecount': switching it on from zero is what opens the swap files.
pub(crate) fn did_set_updatecount(args: &mut OptSet) -> Result<(), OptError> {
    if p_uc() != 0 && Frame::read(args).old_number() == 0 {
        ml_open_files();
    }
    Ok(())
}

/// 'wildchar'/'wildcharm': a key that already means something on the command
/// line cannot also start completion.
pub(crate) fn validate_wildchar(args: &OptSet) -> Result<(), OptError> {
    let number = args
        .os_newval
        .as_number()
        .expect("the table declares this option numeric");
    let key = option_key(number);
    let refused = [
        Key::CTRL_C,
        Key::ascii(b'\n'),
        Key::ascii(b'\r'),
        Key::from(SpecialKey::Kenter),
    ];
    if key.is_some_and(|key| refused.contains(&key)) {
        return Err((E_INVARG).into());
    }
    Ok(())
}

/// 'foldenable' in a window whose folds follow a diff: every other window
/// scroll-bound to the diff takes the same answer, set directly so that
/// none of them recurses through here.
pub(crate) fn did_set_foldenable(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    let win = f.win;
    if f.varp != super::win_var!(win, wo_fen) {
        return Ok(());
    }
    let enabled = win.wo_fen();
    if f.old_boolean() == Some(enabled != 0) || !foldmethod_is_diff(win) || win.wo_scb() == 0 {
        return Ok(());
    }
    for wp in winlayer::windows() {
        if wp != win && foldmethod_is_diff(wp) && wp.wo_scb() != 0 {
            wp.set_wo_fen(enabled);
            changed_window_setting(wp);
        }
    }
    Ok(())
}

/// 'follow': the multicursors that follow the buffer's changes are re-read.
pub(crate) fn did_set_follow(args: &mut OptSet) -> Result<(), OptError> {
    if Frame::read(args).buf == Buf::current() {
        // BRINGUP-STUB(m): upstream calls `atom_follow_changed()`. No
        // multicursor can exist in this port (`Q` refuses with E319), so
        // there is no atom to update and skipping the call changes nothing
        // observable; it is owed with the multicursors themselves.
    }
    Ok(())
}

/// 'winblend': the window's own blend, clamped, plus the highlight groups
/// that depend on it.
pub(crate) fn did_set_winblend(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    if f.new_number() != f.old_number() {
        let win = f.win;
        win.set_wo_winbl(win.wo_winbl().clamp(0, 100));
        win.set_w_hl_needs_update(true);
        check_blending(win);
    }
    Ok(())
}

/// 'window': the scroll amount `CTRL-F` uses, capped at the screen.
pub(crate) fn did_set_window(_args: &mut OptSet) -> Result<(), OptError> {
    if p_window() < 1 || p_window() >= OptInt::from(ROWS.get()) {
        P_WINDOW.set(OptInt::from(ROWS.get() - 1));
    }
    Ok(())
}

/// 'winheight': grow the current window if it is now too short.
pub(crate) fn did_set_winheight(_args: &mut OptSet) -> Result<(), OptError> {
    if FIRSTWIN.get() != LASTWIN.get() && OptInt::from(Win::current().w_height()) < p_wh() {
        win_setheight(number_as_int(p_wh()));
    }
    Ok(())
}

/// 'winwidth': widen the current window if it is now too narrow.
pub(crate) fn did_set_winwidth(_args: &mut OptSet) -> Result<(), OptError> {
    if FIRSTWIN.get() != LASTWIN.get() && OptInt::from(Win::current().w_width()) < p_wiw() {
        win_setwidth(number_as_int(p_wiw()));
    }
    Ok(())
}

/// 'wrap': the two scroll offsets are exclusive — a wrapped window scrolls
/// within a line, an unwrapped one scrolls sideways.
pub(crate) fn did_set_wrap(args: &mut OptSet) -> Result<(), OptError> {
    let win = Frame::read(args).win;
    if win.wo_wrap() != 0 {
        win.set_w_leftcol(ColNr::ZERO);
    } else {
        win.set_w_skipcol(ColNr::ZERO);
    }
    Ok(())
}

/// 'chistory'/'lhistory': how many quickfix or location lists to keep.
pub(crate) fn did_set_xhistory(args: &mut OptSet) -> Result<(), OptError> {
    let f = Frame::read(args);
    let arg = f.varp.number_var();
    if f.varp == option_var(OPT_CHISTORY) {
        qf_resize_stack(number_as_int(arg.get()));
    } else {
        f.win.resize_location_list_stack(number_as_int(arg.get()));
    }
    Ok(())
}

/// Fire the `Syntax` autocommand for a buffer whose 'syntax' just changed.
///
/// The recursion counter is what lets a syntax file set 'syntax' again (to
/// include another one) without the outer pass being treated as a no-op.
pub(crate) fn do_syntax_autocmd(buffer: Buf, value_changed: bool) {
    static SYN_RECURSIVE: GlobalCell<c_int> = GlobalCell::new(0);

    let _syn_recursive = Depth::of(&SYN_RECURSIVE);
    buffer.set_b_flags(buffer.b_flags() | BufFlags::SYN_SET);
    let arg0 = Some(buffer.read().b_p_syn.get());
    let arg1 = buffer.read().name.shown().map(XString::from_cstr);
    fire_autocmds_for(
        AutoEvent::Syntax,
        arg0,
        arg1,
        value_changed || SYN_RECURSIVE.get() == 1,
        Some(buffer),
        None,
    );
}

/// Source `spell/<lang>.vim` for a window whose 'spelllang' just changed.
///
/// Only the leading language name is used, and only the letters, digits and
/// hyphens of it — the rest of the value is regions and file names.
pub(crate) fn do_spelllang_source(win: Win) {
    // A copy: sourcing runs user code, which may set 'spelllang' again.
    let value = win.syntax().read().b_p_spl.get();
    // "cjk" is a modifier, not a language.
    let rest = value.strip_prefix(b"cjk,".as_slice()).unwrap_or(&value);
    let name_len = rest
        .iter()
        .take_while(|&&b| b.is_ascii_alphanumeric() || b == b'-')
        .count();
    if name_len == 0 {
        return;
    }
    // Upstream formats `spell/%.*s.*` into a 200-byte buffer; a name cut
    // there is the same cut.
    let mut fname = [&b"spell/"[..], &rest[..name_len], b".*"].concat();
    fname.truncate(199);
    let fname = XString::from_vec(fname);
    source_runtime_vim_lua(fname.as_cstr(), RuntimeOpts::ALL);
}
