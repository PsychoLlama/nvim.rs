//! Everything a buffer *is*, rather than what it holds.
//!
//! The buffer-local variables, the buffer-local mappings, the name, the
//! change tick, and the validity/loaded/delete trio.  All of them are one
//! handle lookup plus a call into the layer that owns the property, so they
//! share nothing but that shape.

#![forbid(unsafe_code)]

use super::*;
use crate::api::private::helpers::{api_try, scope_vars};
use crate::buffer::DOBUF_FIRST;
use crate::buffer::DOBUF_UNLOAD;
use crate::buffer::DOBUF_WIPE;
use crate::guard::Suppress;
use crate::path::fix_fname;
use crate::types::Failed;

use crate::winlayer::Buf;

pub fn nvim_buf_get_var(buf: BufferHandle, name: ApiString) -> Result<Object, Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(Object::Nil);
    };
    dict_get_value(&scope_vars(&b.read().b_bufvar), &name)
}

pub fn nvim_buf_get_changedtick(buf: BufferHandle) -> Result<Integer, Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(-1 as Integer);
    };
    Ok(buf_get_changedtick(b))
}

pub fn nvim_buf_get_keymap(buf: BufferHandle, mode: ApiString) -> Result<Array, Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(Array::new());
    };
    Ok(keymap_array(mode, Some(b)))
}

pub fn nvim_buf_set_keymap(
    channel_id: uint64_t,
    buf: BufferHandle,
    mode: ApiString,
    lhs: ApiString,
    rhs: ApiString,
    opts: &mut KeyDict_keymap,
) -> Result<(), Error> {
    modify_keymap(channel_id, buf, MAPTYPE_MAP, mode, lhs, rhs, Some(opts))
}

pub fn nvim_buf_del_keymap(
    channel_id: uint64_t,
    buf: BufferHandle,
    mode: ApiString,
    lhs: ApiString,
    opts: &mut KeyDict_keymap_del,
) -> Result<(), Error> {
    let rhs: ApiString = ApiString::from_cstr(c"");
    // `lhs` matches the left-hand side only, never a mapping whose RHS is
    // `lhs`.
    let maptype = if opts.lhs.unwrap_or(false) {
        MAPTYPE_UNMAP_LHS
    } else {
        MAPTYPE_UNMAP
    };
    modify_keymap(channel_id, buf, maptype, mode, lhs, rhs, None)
}

pub fn nvim_buf_set_var(buf: BufferHandle, name: ApiString, value: Object) -> Result<(), Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(());
    };
    let vars = scope_vars(&b.read().b_bufvar);
    dict_set_var(&vars, &name, value, false, false).map(|_| ())
}

pub fn nvim_buf_del_var(buf: BufferHandle, name: ApiString) -> Result<(), Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(());
    };
    let vars = scope_vars(&b.read().b_bufvar);
    dict_set_var(&vars, &name, Object::Nil, true, false).map(|_| ())
}

pub fn nvim_buf_get_name(buf: BufferHandle) -> Result<ApiString, Error> {
    let rv: ApiString = ApiString::NULL;
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(rv);
    };
    Ok(b.read().name.full().map_or(rv, ApiString::from_cstr))
}

pub fn nvim_buf_set_name(buf: BufferHandle, name: ApiString) -> Result<(), Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(());
    };
    // What the bracket caught outranks the rename's own failure.
    let renamed = api_try(|| {
        let is_curbuf: bool = b == Buf::current();
        let save_acd = p_acd();
        let redraw_off = (!is_curbuf).then(Suppress::redraw);
        if !is_curbuf {
            P_ACD.set(false);
        }
        // A relative name is resolved before the switch, which may enter
        // the buffer's own directory (`:bcd`).
        let ffname = (!name.as_cstr().is_empty()).then(|| fix_fname(name.as_cstr()));
        // `rename_buffer` runs autocommands, in the context of `b`.
        let switch = CtxSwitch::to_buf(b, CtxSwitchFlags::NONE);
        let new_name = match &ffname {
            Some(ffname) if switch.entered_dir() => ffname.as_cstr(),
            _ => name.as_cstr(),
        };
        let ren_ret = rename_buffer(new_name);
        switch.restore();
        drop(redraw_off);
        if !is_curbuf {
            P_ACD.set(save_acd);
        }
        ren_ret
    })?;
    renamed.map_err(|Failed| Error::exception(c"Failed to rename buffer"))
}

pub fn nvim_buf_is_loaded(buf: BufferHandle) -> Boolean {
    // A handle that names nothing is not an error here, only a `false`.
    let b = find_buffer_by_handle(buf).unwrap_or_default();
    b.is_some_and(|b| b.ml().ml_mfp.is_some())
}

pub fn nvim_buf_delete(buf: BufferHandle, opts: &mut KeyDict_buf_delete) -> Result<(), Error> {
    let b = find_buffer_by_handle(buf)?.expect("a resolved handle names a live buffer");
    let force: bool = opts.force.unwrap_or(false);
    let unload: bool = opts.unload.unwrap_or(false);
    let result: Result<(), Failed> = do_buffer(
        if ::core::ffi::c_int::from(unload) != 0 {
            DOBUF_UNLOAD
        } else {
            DOBUF_WIPE
        },
        DOBUF_FIRST,
        FORWARD as ::core::ffi::c_int,
        b.handle().get(),
        ::core::ffi::c_int::from(force),
    );
    if result.is_err() {
        return Err(Error::exception(c"Failed to unload buffer."));
    }
    Ok(())
}

pub fn nvim_buf_is_valid(buf: BufferHandle) -> Boolean {
    // A handle that names nothing is not an error here, only a `false`.
    find_buffer_by_handle(buf).unwrap_or_default().is_some()
}
