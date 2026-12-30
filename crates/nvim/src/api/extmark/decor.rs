//! Removing marks, and the decoration provider bridge.
//!
//! `nvim_buf_del_extmark` takes one mark and `nvim_buf_clear_namespace` a
//! range's worth.  `nvim_set_decoration_provider` is the other half of the
//! family: instead of marks stored in the buffer, a set of `LuaRef` callbacks
//! the redraw loop asks for decorations per window, line and buffer.
//! `parse_virt_text` is shared with it -- the `[[text, hl], ..]` chunk array
//! decoder every virtual-text entry point uses.

#![forbid(unsafe_code)]

use super::*;
use crate::api::private::validate::{err_bad_number, err_expected, err_out_of_range, handle_arg};
use crate::charset::transstr_owned;
use crate::mbyte::c_string_cells;
use crate::narrow::{len_as_int, number_as_int, number_as_u32};

pub fn nvim_buf_del_extmark(
    buf: BufferHandle,
    ns_id: Integer,
    id: Integer,
) -> Result<Boolean, Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(false);
    };
    if !ns_initialized(number_as_u32(ns_id)) {
        return Err(err_bad_number(c"ns_id", ns_id));
    }
    Ok(extmark_del_id(b, number_as_u32(ns_id), number_as_u32(id)))
}

pub fn nvim_buf_clear_namespace(
    buf: BufferHandle,
    ns_id: Integer,
    line_start: Integer,
    mut line_end: Integer,
) -> Result<(), Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(());
    };
    if !(line_start >= 0 && line_start < Integer::from(MAXLNUM)) {
        return Err(err_out_of_range(c"line number"));
    }
    if line_end < 0 || line_end > Integer::from(MAXLNUM) {
        line_end = Integer::from(MAXLNUM);
    }
    // A negative namespace means every one of them.
    let ns = if ns_id < 0 { 0 } else { number_as_u32(ns_id) };
    let start = number_as_int(line_start);
    let end = number_as_int(line_end) - 1;
    extmark_clear(b, ns, start, ColNr::ZERO, end, ColNr::MAX);
    Ok(())
}

pub fn nvim_set_decoration_provider(
    ns_id: Integer,
    opts: &mut KeyDict_set_decoration_provider,
) -> Result<(), Error> {
    let ns = handle_arg(c"ns_id", ns_id)?;
    with_decor_provider(ns, true, decor_provider_clear);
    redraw_all_later(UPD_NOT_VALID);
    // Each callback the caller named moves into the provider, and the
    // keyset gives up its reference so that the release walk does not free
    // what the provider now holds.
    with_decor_provider(ns, true, |p| {
        let callbacks: [(&mut Option<LuaRef>, &mut LuaRef); 10] = [
            (&mut opts.on_start, &mut p.redraw_start),
            (&mut opts.on_buf, &mut p.redraw_buf),
            (&mut opts.on_win, &mut p.redraw_win),
            (&mut opts.on_line, &mut p.redraw_line),
            (&mut opts.on_range, &mut p.redraw_range),
            (&mut opts.on_end, &mut p.redraw_end),
            (&mut opts._on_hl_def, &mut p.hl_def),
            (&mut opts._on_spell_nav, &mut p.spell_nav),
            (&mut opts._on_conceal_line, &mut p.conceal_line),
            (&mut opts._on_conceal, &mut p.conceal),
        ];
        for (source, dest) in callbacks {
            if source.is_some_and(|reference| reference > 0) {
                *dest = source.take().expect("just tested");
            }
        }
        p.state = DECOR_PROVIDER_ACTIVE;
        p.hl_valid += 1;
        p.hl_cached = false;
    });
    Ok(())
}

/// Enables (or disables) the `_on_conceal` decoration providers for `buf`:
/// measuring a row runs them first, so rows not yet drawn are measured
/// concealed. Each enable needs one disable.
// `nvim__buf_set_conceal_provider` is an API method's own name.
#[allow(non_snake_case)]
pub fn nvim__buf_set_conceal_provider(buf: BufferHandle, enabled: Boolean) -> Result<(), Error> {
    let Some(b) = find_buffer_by_handle(buf)? else {
        return Ok(());
    };
    let count = b.read().b_conceal_providers + if enabled { 1 } else { -1 };
    if count < 0 {
        return Err(Error::validation(c"Conceal provider is not enabled"));
    }
    b.edit().b_conceal_providers = count;
    // Only the first enable and the last disable change the layout.
    if count != ::core::ffi::c_int::from(enabled) {
        return Ok(());
    }
    for wp in crate::winlayer::tab_windows() {
        if wp.w_buffer() == b {
            wp.changed_window_setting();
        }
    }
    Ok(())
}

/// The `[[text, hl], ..]` chunk array every virtual-text entry point decodes.
///
/// `width` takes the total display width of the chunks, for the callers that
/// need it to lay the text out. With `untab` a tab is shown as `^I` like any
/// other control character, as a float's title and footer want (70cfeabe23).
pub fn parse_virt_text(
    chunks: &Array,
    width: Option<&mut ::core::ffi::c_int>,
    untab: bool,
) -> Result<VirtText, Error> {
    let mut virt_text = VirtText::new();
    let mut cells = 0;
    for chunk in chunks.iter() {
        push_chunk(chunk, &mut virt_text, &mut cells, untab)?;
    }
    if let Some(width) = width {
        *width = cells;
    }
    Ok(virt_text)
}

/// Decode one `[text, hl]` chunk into `into`, growing `cells` by its width.
fn push_chunk(
    chunk: &Object,
    into: &mut VirtText,
    cells: &mut ::core::ffi::c_int,
    untab: bool,
) -> Result<(), Error> {
    let Some(chunk) = chunk.as_array() else {
        let want = api_typename(OBJECT_TYPE_ARRAY);
        let got = api_typename(chunk.kind());
        return Err(err_expected(c"chunk", want, Some(got)));
    };
    let head = match chunk.len() {
        1..=2 => chunk[0].as_string(),
        _ => None,
    };
    let Some(str) = head else {
        let why = c"Invalid chunk: expected Array with 1 or 2 Strings";
        return Err(Error::validation(why));
    };
    let what = c"virt_text highlight";
    let mut hl_id = -1;
    if let Some(hl) = chunk.get(1) {
        match hl.as_array() {
            // A stack of groups: every one but the last becomes a chunk of
            // its own with no text, and the last is this chunk's.
            Some(groups) => {
                for (n, group) in groups.iter().enumerate() {
                    hl_id = object_to_hl_id(group, what)?;
                    if n + 1 < groups.len() {
                        into.push(VirtTextChunk { text: None, hl_id });
                    }
                }
            }
            None => hl_id = object_to_hl_id(hl, what)?,
        }
    }
    let text = printable_text(str.as_bytes(), untab);
    *cells += len_as_int(c_string_cells(text.to_bytes()));
    into.push(VirtTextChunk {
        text: Some(text),
        hl_id,
    });
    Ok(())
}

/// `bytes` made printable for the screen, up to the first NUL as upstream's
/// `transstr` of the C string reads it; `untab` shows a tab as `^I` too.
pub(crate) fn printable_text(bytes: &[u8], untab: bool) -> ::std::ffi::CString {
    let shown = transstr_owned(crate::cstr::until_nul(bytes), untab);
    ::std::ffi::CString::from_vec_with_nul(shown.into_vec_with_nul())
        .expect("transstr writes no NUL before its terminator")
}
