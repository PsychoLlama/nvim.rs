//! `nvim_win_*`: the window entry points.

#![forbid(unsafe_code)]

use crate::api::private::helpers::{
    api_try, dict_get_value, dict_set_var, find_buffer_by_handle, find_window_by_handle,
    normalize_index, scope_vars,
};
use crate::api::private::validate::handle_arg;
use crate::context::is_ctx_win;
use crate::context::{CtxSwitch, CtxSwitchFlags};
use crate::cursor::check_cursor_col;
use crate::drawscreen::{UPD_NOT_VALID, UPD_VALID};
use crate::eval::window::RUN_IN_WIN;
use crate::ex_docmd::ex_win_close;
use crate::narrow::number_as_lnum;
use crate::types::ColNr;
use crate::types::DictBuilder;
use crate::types::Handle;
use crate::winlayer::TabPage;
use luajit::stack::Stack;

use crate::api::keysets::{KeyDict_win_resize, KeyDict_win_text_height};
use crate::api::private::validate::{
    Bad, err_conflict, err_expected, err_invalid, err_out_of_range, err_required,
};
use crate::lua::executor::nlua_call_ref_onto;
use crate::message::emsg;
use crate::message::{E_AUTOCMD_CLOSE, E_CMDWIN};
use crate::r#move::{update_topline, validate_cursor};
use crate::narrow::number_as_int;
use crate::os::cshim::gettext;
use crate::os::libc::{int64_t, size_t};
use crate::plines::win_get_fill;
use crate::pos::MAXCOL;
use crate::types::{
    ApiDict, ApiString, Array, Boolean, BufferHandle, Error, Integer, LineNr, LuaRef, Object,
    TabpageHandle, WindowHandle,
};
use crate::window::{
    can_close_in_cmdwin, setheight_win_anchored, setwidth_win_anchored, win_close,
    win_close_othertab, win_find_tabpage, win_get_tabwin, win_set_buf,
};
use crate::winlayer::Win;
use crate::winlayer::graph::{CMDWIN_BUF, CMDWIN_OLD_CURWIN, CMDWIN_WIN};
use std::ffi::CString;

/// The buffer `win` is showing.
pub fn nvim_win_get_buf(win: WindowHandle) -> Result<BufferHandle, Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(Handle::NONE);
    };
    Ok(w.buffer().handle() as BufferHandle)
}

/// Show `buf` in `win`.
pub fn nvim_win_set_buf(win: WindowHandle, buf: BufferHandle) -> Result<(), Error> {
    let w = find_window_by_handle(win)?;
    let b = find_buffer_by_handle(buf)?;
    let (Some(w), Some(b)) = (w, b) else {
        return Ok(());
    };
    if CMDWIN_WIN.get() == Some(w.id())
        || CMDWIN_OLD_CURWIN.get() == Some(w.id())
        || CMDWIN_BUF.get() == Some(b.id())
    {
        return Err(Error::exception(E_CMDWIN));
    }
    win_set_buf(w, b)
}

/// `win`'s cursor, as a `[line, column]` pair.
pub fn nvim_win_get_cursor(win: WindowHandle) -> Result<Array, Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(Array::new());
    };
    let mut rv = Vec::with_capacity(2 as size_t);
    let (lnum, col) = (
        Integer::from(w.cursor().lnum()),
        Integer::from(w.cursor().col()),
    );
    rv.push(Object::integer(lnum));
    rv.push(Object::integer(col));
    Ok(rv.into())
}

/// Move `win`'s cursor to the `[line, column]` `pos` names.
pub fn nvim_win_set_cursor(win: WindowHandle, pos: Array) -> Result<(), Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(());
    };
    let items = (pos.len() == 2).then(|| (&pos[0], &pos[1]));
    let rowcol = items
        .and_then(|(row, col)| row.as_integer().zip(col.as_integer()))
        .map(|(row, col)| (row as int64_t, col as int64_t));
    let Some((row, col)) = rowcol else {
        return Err(err_expected(c"pos", c"[row, col] array", None));
    };
    if row <= 0 || row > int64_t::from(w.buffer().line_count()) {
        return Err(err_out_of_range(c"cursor line"));
    }
    if col > int64_t::from(MAXCOL) || col < 0 {
        return Err(err_out_of_range(c"cursor column"));
    }
    w.cursor().set_lnum(number_as_lnum(row));
    w.cursor().set_col(ColNr::new(number_as_int(col)));
    w.cursor().set_coladd(0);
    check_cursor_col(w);
    w.set_w_set_curswant(true);
    // `None`: the window may be on any tab page, and the switch stays here.
    let (switch, _) = CtxSwitch::to_win(
        w,
        None,
        CtxSwitchFlags::NO_EVENTS | CtxSwitchFlags::NO_DISPLAY,
    );
    update_topline(Win::current());
    validate_cursor(Win::current());
    switch.restore();
    w.redraw_later(UPD_VALID);
    w.set_w_redr_status(true);
    Ok(())
}

/// `win`'s height in text lines.
pub fn nvim_win_get_height(win: WindowHandle) -> Result<Integer, Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(0 as Integer);
    };
    Ok(Integer::from(w.w_height()))
}

/// `win`'s width in screen columns.
pub fn nvim_win_get_width(win: WindowHandle) -> Result<Integer, Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(0 as Integer);
    };
    Ok(Integer::from(w.w_width()))
}

/// The window-scoped variable `name`.
pub fn nvim_win_get_var(win: WindowHandle, name: ApiString) -> Result<Object, Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(Object::Nil);
    };
    dict_get_value(&scope_vars(&w.read().w_winvar), &name)
}

/// Set the window-scoped variable `name`.
pub fn nvim_win_set_var(win: WindowHandle, name: ApiString, value: Object) -> Result<(), Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(());
    };
    dict_set_var(&scope_vars(&w.read().w_winvar), &name, value, false, false).map(|_| ())
}

/// Remove the window-scoped variable `name`.
pub fn nvim_win_del_var(win: WindowHandle, name: ApiString) -> Result<(), Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(());
    };
    dict_set_var(
        &scope_vars(&w.read().w_winvar),
        &name,
        Object::Nil,
        true,
        false,
    )
    .map(|_| ())
}

/// `win`'s top-left corner, as a `[row, column]` pair of screen cells.
pub fn nvim_win_get_position(win: WindowHandle) -> Result<Array, Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(Array::new());
    };
    let mut rv = Vec::with_capacity(2 as size_t);
    let (row, col) = (Integer::from(w.w_winrow()), Integer::from(w.w_wincol()));
    rv.push(Object::integer(row));
    rv.push(Object::integer(col));
    Ok(rv.into())
}

/// The tab page a window the API just looked up is on. Every live window is
/// on one, so the `Option` `win_find_tabpage` answers is `Some` here.
fn tab_of(win: Win) -> TabPage {
    win_find_tabpage(win.id()).expect("a live window is on a tab page")
}

/// The tab page `win` is on.
pub fn nvim_win_get_tabpage(win: WindowHandle) -> Result<TabpageHandle, Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(Handle::NONE);
    };
    let handle = tab_of(w).handle();
    Ok(handle as TabpageHandle)
}

/// `win`'s 1-based position within its tab page, as `CTRL-W w` counts.
pub fn nvim_win_get_number(win: WindowHandle) -> Result<Integer, Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(0 as Integer);
    };
    let (_, winnr) = win_get_tabwin(w.handle());
    Ok(Integer::from(winnr))
}

/// Whether `win` still names a window.
pub fn nvim_win_is_valid(win: WindowHandle) -> Boolean {
    // A handle that names nothing is not an error here, only a `false`.
    find_window_by_handle(win).unwrap_or_default().is_some()
}

/// Close `win`, keeping its buffer loaded -- `:hide`.
pub fn nvim_win_hide(win: WindowHandle) -> Result<(), Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(());
    };
    if !can_close_in_cmdwin(w)? {
        return Ok(());
    }
    let tabpage = tab_of(w);
    let is_aucmd = is_ctx_win(w);
    let same_tab = tabpage.is_current();
    api_try(|| {
        if is_aucmd {
            emsg(gettext(E_AUTOCMD_CLOSE));
        } else if same_tab {
            let _ = win_close(w, false, false);
        } else {
            let _ = win_close_othertab(w, false, tabpage, false);
        }
    })
}

/// Close `win`, unloading its buffer when it was the last window on it.
pub fn nvim_win_close(win: WindowHandle, force: Boolean) -> Result<(), Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(());
    };
    if !can_close_in_cmdwin(w)? {
        return Ok(());
    }
    let tabpage = tab_of(w);
    // `ex_win_close` reads an absent tab page as "the current one", which is
    // the only case where it may close the window the user is in.
    let other_tab = (!tabpage.is_current()).then_some(tabpage);
    api_try(|| {
        ex_win_close(::core::ffi::c_int::from(force), w, other_tab);
    })
}

/// Call the Lua function `r#fn` with `win` as the current window. Called
/// from Lua, every value it returns is left on `stack` for the binding to
/// hand back, and the answer is nil.
pub fn nvim_win_call(
    win: WindowHandle,
    r#fn: LuaRef,
    stack: Option<&mut Stack>,
) -> Result<Object, Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(Object::Nil);
    };
    let tabpage = tab_of(w);
    // The inner `Result` is the call's own; the outer one is whatever the
    // bracket caught, which outranks it.
    api_try(|| {
        let mut res = Ok(Object::Nil);
        let (switch, entered) = CtxSwitch::to_win(w, Some(tabpage), RUN_IN_WIN);
        if entered {
            // The call runs Lua, which `api_try` catches.
            res = nlua_call_ref_onto(stack, r#fn);
        }
        switch.restore();
        res
    })?
}

/// Point `win` at highlight namespace `ns_id`, or at the global one for -1.
pub fn nvim_win_set_hl_ns(win: WindowHandle, ns_id: Integer) -> Result<(), Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(());
    };
    if ns_id < -1 {
        return Err(err_invalid(c"namespace", Bad::Unsaid));
    }
    w.set_w_ns_hl(handle_arg(c"namespace", ns_id)?);
    w.set_w_hl_needs_update(true);
    w.redraw_later(UPD_NOT_VALID);
    Ok(())
}

/// How many screen lines a range of `win`'s buffer occupies once wrapping,
/// folds and virtual lines are taken into account.
pub fn nvim_win_text_height(
    win: WindowHandle,
    opts: &mut KeyDict_win_text_height,
) -> Result<ApiDict, Error> {
    // Upstream asks for two and writes four (`all`, `fill`, `end_row`,
    // `end_vcol`), so every successful call overruns the arena block by two
    // `KeyValuePair`s.  `dict_put`'s capacity assertion is what found it.
    let mut rv = DictBuilder::with_capacity(4 as size_t);
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(rv.into());
    };
    let buf = w.buffer();
    let line_count: LineNr = w.buffer().line_count();

    let opts = &*opts;
    let mut start_lnum: LineNr = LineNr::ONE;
    let mut end_lnum: LineNr = line_count;
    let mut oob: bool = false;
    if let Some(row) = opts.start_row {
        start_lnum = normalize_index(buf, row, false, &mut oob);
    }
    if let Some(row) = opts.end_row {
        end_lnum = normalize_index(buf, row, false, &mut oob);
    }
    if oob {
        return Err(Error::validation(c"Line index out of bounds"));
    }
    if start_lnum > end_lnum {
        return Err(Error::validation(c"'start_row' is higher than 'end_row'"));
    }

    let mut start_vcol: int64_t = -1;
    if let Some(vcol) = opts.start_vcol {
        if opts.start_row.is_none() {
            return Err(Error::validation(
                c"'start_vcol' specified without 'start_row'",
            ));
        }
        start_vcol = vcol as int64_t;
        if !(0..=int64_t::from(MAXCOL)).contains(&start_vcol) {
            return Err(err_out_of_range(c"start_vcol"));
        }
    }
    let mut end_vcol: int64_t = -1;
    if let Some(vcol) = opts.end_vcol {
        if opts.end_row.is_none() {
            return Err(Error::validation(c"'end_vcol' specified without 'end_row'"));
        }
        end_vcol = vcol as int64_t;
        if !(0..=int64_t::from(MAXCOL)).contains(&end_vcol) {
            return Err(err_out_of_range(c"end_vcol"));
        }
    }
    let max: int64_t = match opts.max_height {
        Some(max_height) if max_height <= 0 => return Err(err_out_of_range(c"max_height")),
        Some(max_height) => max_height as int64_t,
        None => int64_t::MAX,
    };
    if start_lnum == end_lnum && start_vcol >= 0 && end_vcol >= 0 && start_vcol > end_vcol {
        return Err(Error::validation(c"'start_vcol' is higher than 'end_vcol'"));
    }

    let mut fill: int64_t = 0;
    let mut all: int64_t = w.text_height(
        start_lnum,
        start_vcol,
        &mut end_lnum,
        &mut end_vcol,
        Some(&mut fill),
        max,
    );
    if opts.end_row.is_none() {
        // With no 'end_row' the answer covers the whole buffer, so the virtual
        // lines below its last line count too.
        //
        let end_fill = int64_t::from(win_get_fill(w, line_count + 1));
        fill += end_fill;
        all += end_fill;
    }
    rv.insert(c"all", Object::integer(all));
    rv.insert(c"fill", Object::integer(fill));
    let end_row = Object::integer(Integer::from(end_lnum - 1));
    rv.insert(c"end_row", end_row);
    rv.insert(c"end_vcol", Object::integer(end_vcol));
    Ok(rv.into())
}

/// Resize `win` to `width` columns and/or `height` rows, -1 leaving that
/// dimension alone.
///
/// The window takes its room from the side that moves first, then from the
/// anchored one. `opts.anchor` names the edge that stays put: "top" (the
/// default) or "bottom" for the height, "left" (the default) or "right" for
/// the width; the other dimension keeps its default.
pub fn nvim_win_resize(
    win: WindowHandle,
    width: Integer,
    height: Integer,
    opts: &mut KeyDict_win_resize,
) -> Result<(), Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(());
    };
    if height < -1 {
        return Err(err_expected(c"height", c"non-negative number or -1", None));
    }
    if width < -1 {
        return Err(err_expected(c"width", c"non-negative number or -1", None));
    }
    if height < 0 && width < 0 {
        return Err(err_required(c"'height' or 'width'"));
    }
    let mut from_top = true;
    let mut from_left = true;
    if let Some(anchor) = opts.anchor.as_ref() {
        // The C string the messages quote: up to a NUL, as upstream's.
        let quoted = anchor
            .as_bytes()
            .split(|&b| b == 0)
            .next()
            .unwrap_or_default();
        let quoted = CString::new(quoted).expect("split at the first NUL");
        let anchor = anchor.as_bytes();
        let is_height = matches!(anchor, b"top" | b"bottom");
        let is_width = matches!(anchor, b"left" | b"right");
        if !is_height && !is_width {
            return Err(err_expected(
                c"anchor",
                c"\"top\", \"bottom\", \"left\" or \"right\"",
                Some(&quoted),
            ));
        }
        // The anchor has to belong to a dimension that is being resized.
        if (is_height && height == -1) || (is_width && width == -1) {
            let other = if is_width { c"width" } else { c"height" };
            return Err(err_conflict(&quoted, other));
        }
        from_top = anchor != b"bottom";
        from_left = anchor != b"right";
    }
    if height >= 0 {
        api_try(|| setheight_win_anchored(number_as_int(height), w, from_top))?;
    }
    if width >= 0 {
        api_try(|| setwidth_win_anchored(number_as_int(width), w, from_left))?;
    }
    Ok(())
}
