//! Listing buffers, windows and tabpages, and switching between them.
//!
//! Ten accessors of one shape -- `nvim_list_*` walks the editor's own list
//! into an `Array` of handles, `nvim_get_current_*` reads the pointer and
//! `nvim_set_current_*` moves it -- plus `nvim_create_buf`, which is the
//! only one that builds something.

#![forbid(unsafe_code)]

use super::*;
use crate::api::private::helpers::{
    api_try, find_buffer_by_handle, find_tab_by_handle, find_window_by_handle,
};
use crate::buffer::BCO_ENTER;
use crate::buffer::BCO_NOHELP;
use crate::buffer::BLN_LISTED;
use crate::buffer::BLN_NEW;
use crate::buffer::BLN_NOOPT;
use crate::buffer::DOBUF_FIRST;
use crate::buffer::DOBUF_GOTO;
use crate::option::defs::OptionSetFlags;

use crate::buffer::BufRef;
use crate::winlayer::{Buf, TabPage, Win, buffers, tab_windows, tabs};

/// Every listed and unlisted buffer's handle.
pub fn nvim_list_bufs() -> Array {
    let n: size_t = buffers().count();
    let mut rv = Vec::with_capacity(n);
    for buf in buffers() {
        rv.push(Object::buffer(buf.handle()));
    }
    rv.into()
}

/// The current buffer's handle.
pub fn nvim_get_current_buf() -> BufferHandle {
    Buf::current().handle()
}

/// Make `buf` the current buffer, as `:buffer` does.
pub fn nvim_set_current_buf(buf: BufferHandle) -> Result<(), Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(());
    };
    let handle = b.handle();
    api_try(|| {
        let _ = do_buffer(
            DOBUF_GOTO,
            DOBUF_FIRST,
            FORWARD as ::core::ffi::c_int,
            handle.get(),
            0 as ::core::ffi::c_int,
        );
    })?;
    Ok(())
}

/// Every window of the current tab page, in layout order.
pub fn nvim_list_wins() -> Array {
    let n: size_t = tab_windows().count();
    let mut rv = Vec::with_capacity(n);
    for win in tab_windows() {
        rv.push(Object::window(win.handle()));
    }
    rv.into()
}

/// The current window's handle.
pub fn nvim_get_current_win() -> WindowHandle {
    Win::current().handle()
}

/// Make `win` the current window, entering its tab page if need be.
pub fn nvim_set_current_win(win: WindowHandle) -> Result<(), Error> {
    let Some(w) = find_window_by_handle(win)? else {
        return Ok(());
    };
    api_try(|| {
        if !w.w_buffer().is_current() {
            reset_visual_and_resel();
        }
        // Ending Visual mode fires `ModeChanged`, whose autocommand may
        // have closed `w`: then there is nothing left to enter.
        let Some(tab) = win_find_tabpage(w.id()) else {
            return;
        };
        goto_tabpage_win(tab, w);
    })?;
    Ok(())
}

/// A new empty buffer: `listed` for one `:ls` shows, `scratch` for one with
/// `'buftype'` `nofile`, `'bufhidden'` `hide` and no swap file.
pub fn nvim_create_buf(listed: Boolean, scratch: Boolean) -> Result<BufferHandle, Error> {
    let ret = api_try(|| create_buf(listed, scratch))?;
    if ret == Handle::NONE {
        return Err(Error::exception(c"Failed to create buffer"));
    }
    Ok(ret)
}

/// [`nvim_create_buf`]'s body, inside the try/catch bracket.
fn create_buf(listed: Boolean, scratch: Boolean) -> BufferHandle {
    block_autocmds();
    let flags = BLN_NOOPT | BLN_NEW | if listed { BLN_LISTED } else { 0 };
    // A new buffer with neither a file name nor a short name.
    let buf = buflist_new(None, None, LineNr::ZERO, flags);
    let opened = buf.is_some() && ml_open(buf.expect("a live handle")).is_ok();
    if !opened {
        unblock_autocmds();
        return Handle::NONE;
    }
    let b = buf.expect("`buflist_new` answered a buffer");
    let tick = buf_get_changedtick(b);
    b.set_b_last_changedtick(tick);
    b.set_b_last_changedtick_i(tick);
    b.set_b_last_changedtick_pum(tick);
    buf_copy_options(buf.expect("a live handle"), BCO_ENTER | BCO_NOHELP);
    if scratch {
        let local = OptionSetFlags::LOCAL;
        let hide = OptVal::static_string(c"hide");
        set_option_direct_for(OPT_BUFHIDDEN, hide, local, 0, OptionTarget::Buf(b));
        let nofile = OptVal::static_string(c"nofile");
        set_option_direct_for(OPT_BUFTYPE, nofile, local, 0, OptionTarget::Buf(b));
        debug_assert!(b.swap_file_closed(), "buf->b_ml.ml_mfp->mf_fd < 0");
        b.set_b_p_swf(0);
        b.set_b_p_ml(0);
    }
    unblock_autocmds();
    let bufref = BufRef::of_opt(Some(b));
    let event = AutoEvent::BufNew;
    let wiped = apply_autocmds(event, None, None, false, buf) && !bufref.valid();
    if wiped {
        return Handle::NONE;
    }
    let event = AutoEvent::BufAdd;
    let wiped = listed && apply_autocmds(event, None, None, false, buf) && !bufref.valid();
    if wiped {
        return Handle::NONE;
    }
    // The autocommands above left the buffer alive.
    buf.map_or(Handle::NONE, |b| b.handle())
}

/// Record the command-line window's type (`:`, `/` or `?`, the first byte of
/// `type_`) and buffer, or forget both when either is empty/0. Internal:
/// `vim._core.cmdwin` keeps the record as it opens and closes the window.
// `nvim__cmdwin_set` is an API method's own name, published over msgpack-RPC.
#[allow(non_snake_case)]
pub fn nvim__cmdwin_set(type_: ApiString, buf: BufferHandle) -> Result<(), Error> {
    if type_.is_empty() || buf == Handle::NONE {
        CMDWIN_TYPE.set(0);
        CMDWIN_BUF.set(None);
        return Ok(());
    }
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(());
    };
    CMDWIN_TYPE.set(type_.as_bytes()[0]);
    CMDWIN_BUF.set(Some(b.id()));
    Ok(())
}

/// Every tab page's handle, in order.
pub fn nvim_list_tabpages() -> Array {
    let n: size_t = tabs().count();
    let mut rv = Vec::with_capacity(n);
    for tp in tabs() {
        rv.push(Object::tabpage(tp.handle()));
    }
    rv.into()
}

/// The current tab page's handle.
pub fn nvim_get_current_tabpage() -> TabpageHandle {
    TabPage::current().handle()
}

/// Make `tabpage` the current one, as `:tabnext` does.
pub fn nvim_set_current_tabpage(tabpage: TabpageHandle) -> Result<(), Error> {
    let Some(tp) = find_tab_by_handle(tabpage)? else {
        return Ok(());
    };
    api_try(|| {
        goto_tabpage_tp(tp, true, true);
    })?;
    Ok(())
}
