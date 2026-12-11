//! `nvim_win_set_height()`/`nvim_win_set_width()`, which `nvim_win_resize()`
//! replaced at API level 15.

#![forbid(unsafe_code)]

use crate::api::private::helpers::{api_try, find_window_by_handle};
use crate::narrow::number_as_int;
use crate::types::{Error, Integer, WindowHandle};
use crate::window::{win_setheight_win, win_setwidth_win};

/// Resize `win` to `height` text lines, taking from or giving to its
/// neighbours. Deprecated: `nvim_win_resize(win, -1, height, {})`.
pub fn nvim_win_set_height(win: WindowHandle, height: Integer) -> Result<(), Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(());
    };
    api_try(|| win_setheight_win(number_as_int(height), w))?;
    Ok(())
}

/// Resize `win` to `width` screen columns. Deprecated:
/// `nvim_win_resize(win, width, -1, {})`.
pub fn nvim_win_set_width(win: WindowHandle, width: Integer) -> Result<(), Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(());
    };
    api_try(|| win_setwidth_win(number_as_int(width), w))?;
    Ok(())
}
