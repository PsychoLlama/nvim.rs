//! Attaching to a buffer, and running code with it current.
//!
//! `nvim_buf_attach` registers the update callbacks a channel or a Lua
//! table receives on every change, and `nvim_buf_detach` drops them.
//! `nvim_buf_call` is the other direction -- it makes a buffer current for
//! the duration of one callback -- and `api_buf_ensure_loaded` is the
//! load-on-demand every accessor in the family funnels through.

#![forbid(unsafe_code)]

use super::*;
use crate::lua::executor::nlua_call_ref_onto;
use crate::narrow::len_as_integer;
use crate::types::DictBuilder;
use crate::winlayer::Buf;
use luajit::stack::Stack;

pub(crate) fn api_buf_ensure_loaded(buffer: BufferHandle) -> Result<Option<Buf>, Error> {
    let Some(b) = find_buffer_by_handle(buffer)? else {
        return Ok(None);
    };
    if !b.ml().is_open() && !buf_ensure_loaded(b) {
        return Err(Error::exception(c"Failed to load buffer"));
    }
    Ok(Some(b))
}

pub fn nvim_buf_attach(
    channel_id: uint64_t,
    buf: BufferHandle,
    send_buffer: Boolean,
    opts: &mut KeyDict_buf_attach,
) -> Result<Boolean, Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(false);
    };
    let mut cb: BufUpdateCallbacks = BUF_UPDATE_CALLBACKS_INIT;
    if channel_id == LUA_INTERNAL_CALL {
        // The callbacks move into the registration, so the keyset gives up
        // each reference it hands over.
        if let Some(reference) = opts.on_lines.take() {
            cb.on_lines = reference;
        }
        if let Some(reference) = opts.on_bytes.take() {
            cb.on_bytes = reference;
        }
        if let Some(reference) = opts.on_changedtick.take() {
            cb.on_changedtick = reference;
        }
        if let Some(reference) = opts.on_detach.take() {
            cb.on_detach = reference;
        }
        if let Some(reference) = opts.on_reload.take() {
            cb.on_reload = reference;
        }
        cb.utf_sizes = opts.utf_sizes.unwrap_or(false);
        cb.preview = opts.preview.unwrap_or(false);
    }
    Ok(buf_updates_register(b, channel_id, cb, send_buffer))
}

pub fn nvim_buf_detach(channel_id: uint64_t, buf: BufferHandle) -> Result<Boolean, Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(false);
    };
    buf_updates_unregister(b, channel_id);
    Ok(true)
}

/// Call the Lua function `r#fn` with `buf` as the current buffer. Called
/// from Lua, every value it returns is left on `stack` for the binding to
/// hand back, and the answer is nil.
pub fn nvim_buf_call(
    buf: BufferHandle,
    r#fn: LuaRef,
    stack: Option<&mut Stack>,
) -> Result<Object, Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(Object::Nil);
    };
    let mut tstate: TryState = TryState::INIT;
    try_enter(&mut tstate);
    let switch = CtxSwitch::to_buf(b, CtxSwitchFlags::NONE);
    let res = nlua_call_ref_onto(stack, r#fn);
    switch.restore();
    // The bracket outranks the call's own failure, as it did when both went
    // through one slot.
    try_leave(&tstate)?;
    res
}

// `nvim__buf_stats` is an API method's own name, published over msgpack-RPC.
#[allow(non_snake_case)]
pub fn nvim__buf_stats(buf: BufferHandle) -> Result<ApiDict, Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(ApiDict::new());
    };
    let buffer = b;
    let mut rv = DictBuilder::with_capacity(8 as size_t);
    let d_flush_count = Object::integer(Integer::from(b.ml().flush_count()));
    rv.insert(c"flush_count", d_flush_count);
    let d_current_lnum = Object::integer(Integer::from(b.ml().cached_lnum()));
    rv.insert(c"current_lnum", d_current_lnum);
    let d_line_dirty = Object::boolean(b.ml().line_is_dirty());
    rv.insert(c"line_dirty", d_line_dirty);
    let d_dirty_bytes = Object::integer(len_as_integer(b.deleted_bytes()));
    rv.insert(c"dirty_bytes", d_dirty_bytes);
    let d_dirty_bytes2 = Object::integer(len_as_integer(b.deleted_bytes2()));
    rv.insert(c"dirty_bytes2", d_dirty_bytes2);
    let total = buf_meta_total(buffer, MT_META_LINES);
    let d_virt_blocks = Object::integer(Integer::from(total));
    rv.insert(c"virt_blocks", d_virt_blocks);
    let d_conceal_providers = Object::integer(Integer::from(b.read().b_conceal_providers));
    rv.insert(c"conceal_providers", d_conceal_providers);
    let undo = buffer.undo();
    let nearest = undo.change(undo.nearest());
    let extmarks = nearest.map(|change| change.data.extmarks.len());
    drop(undo);
    if let Some(extmarks) = extmarks {
        rv.insert(
            c"uhp_extmark_size",
            Object::integer(len_as_integer(extmarks)),
        );
    }
    Ok(rv.into())
}
