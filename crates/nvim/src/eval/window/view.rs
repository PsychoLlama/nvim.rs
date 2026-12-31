//! Window geometry: the saved view, the resize commands, and moving a window
//! or one of its separators.

#![forbid(unsafe_code)]

use super::*;
use crate::eval::funcs::builtin::EvalFuncData;
use crate::narrow::number_as_int;
use crate::narrow::number_as_lnum;
use crate::types::{ColNr, Failed, LineNr, TypVal, VarNumber};
use crate::window::SplitFlags;

/// `getwinpos([{timeout}])` — the GUI's window position, which a terminal
/// never has.
pub fn f_getwinpos(_args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut list = tv_list_alloc_ret(result, 2);
    (*list).push_number(-1);
    (*list).push_number(-1);
}

/// `getwinposx()` — always -1; there is no GUI window.
pub fn f_getwinposx(_args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_number(-1);
}

/// `getwinposy()` — always -1; there is no GUI window.
pub fn f_getwinposy(_args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_number(-1);
}

/// The window and the offset a `win_move_*()` call names, once the window has
/// been checked for the two things neither of them can move: a float, which
/// has no separators, and a window in another tab page, whose sizes are not
/// the ones on screen.
fn drag_target(args: &[TypVal]) -> Result<Option<(Win, c_int)>, Failed> {
    let Some(wp) = arg_win(args, 0) else {
        return Ok(None);
    };
    if wp.w_floating() {
        return Ok(None);
    }
    if !win_valid(wp.id()) {
        crate::semsg!("E1308: Cannot resize a window in another tab page");
        return Err(Failed);
    }
    // The drag measures a negative offset by negating it: `INT_MIN` drags
    // as far as `-INT_MAX`, both past any screen.
    let offset = number_as_int(arg_number(args, 1)).max(-c_int::MAX);
    Ok(Some((wp, offset)))
}

/// `win_move_separator({nr}, {offset})` — drag a vertical separator.
pub fn f_win_move_separator(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_number(0);
    let Ok(Some((wp, offset))) = drag_target(args) else {
        return;
    };
    win_drag_vsep_line(wp, offset);
    result.write_number(1);
}

/// `win_move_statusline({nr}, {offset})` — drag a status line.
pub fn f_win_move_statusline(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_number(0);
    let Ok(Some((wp, offset))) = drag_target(args) else {
        return;
    };
    win_drag_status_line(wp, offset);
    result.write_number(1);
}

/// `win_screenpos({nr})` — the window's top-left cell, one-based; `[0, 0]` for
/// a window that does not exist.
pub fn f_win_screenpos(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut list = tv_list_alloc_ret(result, 2);
    let wp = arg_win(args, 0);
    let (row, col) = wp.map_or((0, 0), |wp| (wp.w_winrow() + 1, wp.w_wincol() + 1));
    (*list).push_number(VarNumber::from(row));
    (*list).push_number(VarNumber::from(col));
}

/// The `{options}` dictionary `win_splitmove()` takes: the split flags and the
/// size to give the moved window.
fn splitmove_options(opts: &TypVal) -> (SplitFlags, c_int) {
    let d = (*opts).dict_ref();
    let mut flags = SplitFlags::NONE;
    if dict_get_number(d.as_deref(), b"vertical") != 0 {
        flags |= SplitFlags::VERT;
    }
    if let Some(di) = dict_find(d.as_deref(), b"rightbelow") {
        let below = tv_get_number(&di.di_tv);
        flags |= if below != 0 {
            SplitFlags::BELOW
        } else {
            SplitFlags::ABOVE
        };
    }
    (flags, number_as_int(dict_get_number(d.as_deref(), b"size")))
}

/// `win_splitmove({nr}, {target} [, {options}])` — 0 when the window moved.
pub fn f_win_splitmove(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    result.write_number(-1);
    let wp = arg_win(args, 0);
    let targetwin = arg_win(args, 1);
    let oldwin = Win::current();
    let (Some(wp), Some(targetwin)) = (wp, targetwin) else {
        crate::semsg!("E957: Invalid window number");
        return;
    };
    if wp == targetwin
        || !win_valid(wp.id())
        || !win_valid(targetwin.id())
        || targetwin.w_floating()
    {
        crate::semsg!("E957: Invalid window number");
        return;
    }
    let (flags, size) = if args.len() > 2 {
        if tv_check_for_nonnull_dict_arg(args, 2).is_err() {
            return;
        }
        splitmove_options(&args[2])
    } else {
        (SplitFlags::NONE, 0)
    };
    if is_ctx_win(wp) || text_or_buf_locked() || check_split_disallowed(wp).is_err() {
        return;
    }
    if !targetwin.is_current() {
        win_goto(targetwin);
    }
    if targetwin.is_current() && win_valid(wp.id()) {
        if splitmove(wp, size, flags).is_ok() {
            result.write_number(0);
        }
    } else {
        crate::semsg!("E855: Autocommands caused command to abort");
    }
    if !oldwin.is_current() && win_valid(oldwin.id()) {
        win_goto(oldwin);
    }
}

/// `wincol()` — the cursor's screen column within the window, one-based.
pub fn f_wincol(_args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let win = Win::current();
    win.validate_cursor();
    result.write_number(VarNumber::from(win.w_wcol() + 1));
}

/// `winline()` — the cursor's screen row within the window, one-based.
pub fn f_winline(_args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let win = Win::current();
    win.validate_cursor();
    result.write_number(VarNumber::from(win.w_wrow() + 1));
}

/// `winheight({nr})` — text height, -1 for a window that does not exist.
pub fn f_winheight(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let wp = arg_win(args, 0);
    result.write_number(wp.map_or(-1, |wp| VarNumber::from(wp.w_view_height())));
}

/// `winwidth({nr})` — text width, -1 for a window that does not exist.
pub fn f_winwidth(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let wp = arg_win(args, 0);
    result.write_number(wp.map_or(-1, |wp| VarNumber::from(wp.w_view_width())));
}

/// `winrestcmd()` — the `:resize` commands that rebuild the current tab page's
/// window sizes.
///
/// The whole thing is emitted twice: setting one window's height changes its
/// neighbours', so a single pass cannot land on the sizes it names.
pub fn f_winrestcmd(_args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut cmds = Vec::<u8>::new();
    let tp = TabPage::current();
    // Scoped so the buffer it borrows is free again for the tail below.
    {
        let mut emit = |prefix: &str, winnr: c_int, size: c_int| {
            cmds.extend_from_slice(format!("{prefix}{winnr}resize {size}|").as_bytes());
        };
        let numbered = || (1..).zip(windows_in_tab(tp).filter(|wp| wp.has_winnr(tp)));
        for _ in 0..2 {
            for (winnr, wp) in numbered() {
                emit(":", winnr, wp.w_height());
                emit("vert :", winnr, wp.w_width());
            }
        }
    }
    result.write_string(Some(cmds.into()));
}

/// `winrestview({dict})` — put back what `winsaveview()` saved.
///
/// Every key is optional: what the dictionary does not mention keeps its
/// current value.
pub fn f_winrestview(args: &[TypVal], _result: &mut TypVal, _fptr: EvalFuncData) {
    if tv_check_for_nonnull_dict_arg(args, 0).is_err() {
        return;
    }
    let dict = args[0].dict_ref();
    let win = Win::current();
    let entry =
        |key: &CStr| dict_find(dict.as_deref(), key.to_bytes()).map(|di| tv_get_number(&di.di_tv));

    if let Some(v) = entry(c"lnum") {
        win.cursor().set_lnum(number_as_lnum(v));
    }
    if let Some(v) = entry(c"col") {
        win.cursor().set_col(ColNr::new(number_as_int(v)));
    }
    if let Some(v) = entry(c"coladd") {
        win.cursor().set_coladd(number_as_int(v));
    }
    if let Some(v) = entry(c"curswant") {
        win.set_w_curswant(ColNr::new(number_as_int(v)));
        win.set_w_set_curswant(false);
    }
    if let Some(v) = entry(c"topline") {
        // Not a plain assignment: 'scrolloff' and folds decide where the
        // window can actually start.
        let prev_topline = win.w_topline();
        set_topline(win, number_as_lnum(v));
        if win.w_topline() != prev_topline {
            // The skipcol only holds for the topline it was taken on.
            win.set_w_skipcol(ColNr::ZERO);
        }
    }
    if let Some(v) = entry(c"topfill") {
        win.set_w_topfill(number_as_int(v));
    }
    if let Some(v) = entry(c"leftcol") {
        win.set_w_leftcol(ColNr::new(number_as_int(v)));
    }
    if let Some(v) = entry(c"skipcol") {
        win.set_w_skipcol(ColNr::new(number_as_int(v)));
    }

    check_cursor(win);
    win_new_height(win, win.w_height());
    win_new_width(win, win.w_width());
    win.changed_window_setting();
    let line_count = Buf::current().line_count();
    win.set_w_topline(restored_topline(win.w_topline(), line_count));
    win.check_topfill(true);
}

/// The line `winrestview()` leaves `w_topline` at: a saved view from a buffer
/// that has since shrunk can name a line that no longer exists.
///
/// The two bounds are deliberately *not* a `clamp`. Upstream applies them in
/// this order, so when there are no lines at all the second undoes the first
/// and the answer is 0 rather than 1. Only an unloaded buffer has no lines,
/// and `winrestview()` cannot reach one, but the order is what upstream does
/// and a differential would see any other answer.
fn restored_topline(topline: LineNr, line_count: LineNr) -> LineNr {
    let topline = if topline <= LineNr::ZERO {
        1
    } else {
        topline.get()
    };
    if topline > line_count.get() {
        line_count
    } else {
        LineNr::new(topline)
    }
}

/// `winsaveview()` — everything `winrestview()` puts back.
pub fn f_winsaveview(_args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    tv_dict_alloc_ret(result);
    let mut dict = result.dict_mut().expect("just allocated");
    let win = Win::current();
    let mut nr = |key: &CStr, value: VarNumber| {
        let _ = dict.add_number(key.to_bytes(), value);
    };

    nr(c"lnum", VarNumber::from(win.cursor().lnum()));
    nr(c"col", VarNumber::from(win.cursor().col()));
    nr(c"coladd", VarNumber::from(win.cursor().coladd()));
    // 'curswant' is only up to date once the cursor move has been resolved.
    update_curswant();
    nr(c"curswant", VarNumber::from(win.w_curswant()));
    nr(c"topline", VarNumber::from(win.w_topline()));
    nr(c"topfill", VarNumber::from(win.w_topfill()));
    nr(c"leftcol", VarNumber::from(win.w_leftcol()));
    nr(c"skipcol", VarNumber::from(win.w_skipcol()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_restored_topline_is_pulled_inside_the_buffer() {
        // Inside the buffer, nothing moves.
        assert_eq!(restored_topline(LineNr::ONE, LineNr::new(10)), LineNr::ONE);
        assert_eq!(
            restored_topline(LineNr::new(10), LineNr::new(10)),
            LineNr::new(10)
        );
        // Above the first line, and past the last.
        assert_eq!(restored_topline(LineNr::ZERO, LineNr::new(10)), LineNr::ONE);
        assert_eq!(
            restored_topline(LineNr::new(-5), LineNr::new(10)),
            LineNr::ONE
        );
        assert_eq!(
            restored_topline(LineNr::new(11), LineNr::new(10)),
            LineNr::new(10)
        );
    }

    #[test]
    fn an_empty_buffer_leaves_the_restored_topline_at_zero() {
        // Not `clamp(1, line_count)`, which would panic on the crossed
        // bounds, and not `max(1)`, which would answer 1: the second bound is
        // applied after the first and wins.
        assert_eq!(restored_topline(LineNr::ZERO, LineNr::ZERO), LineNr::ZERO);
        assert_eq!(restored_topline(LineNr::new(5), LineNr::ZERO), LineNr::ZERO);
    }
}
