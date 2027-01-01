//! Progress messages: `nvim_echo`'s `progress` kind.
//!
//! A progress message carries an id and a status, replaces its previous self
//! in the history rather than appending
//! ([`crate::message::msg_hist_add_multihl`]), and fires the
//! `Progress` autocommand ([`do_autocmd_progress`]).

#![forbid(unsafe_code)]

use super::*;
use crate::autocmd::Fire;
use crate::types::builders::DictBuf;
use core::ffi::{CStr, c_int};

/// The highlight group a progress message's title takes from its status.
///
/// An unrecognised status -- and a null one -- leaves the title unhighlighted.
fn status_hl_id(status: &ApiString) -> c_int {
    let group: &CStr = match status.as_bytes() {
        _ if status.is_null() => return 0,
        b"success" => c"OkMsg",
        b"failed" => c"ErrorMsg",
        b"running" => c"MoreMsg",
        b"cancel" => c"WarningMsg",
        _ => return 0,
    };
    syn_check_group(group.to_bytes())
}

/// `hl_msg` prefixed with the "title: percent% " a progress message displays
/// as, or `None` when there is neither a title nor a percentage.
pub(crate) fn format_progress_message(
    hl_msg: &[HlMessageChunk],
    msg_data: &MessageData,
) -> Option<HlMessage> {
    let mut updated = HlMessage::new();

    if !msg_data.title.is_empty() {
        updated.push(HlMessageChunk {
            text: msg_data.title.clone(),
            hl_id: status_hl_id(&msg_data.status),
        });
        updated.push(HlMessageChunk {
            text: ApiString::from_cstr(c": "),
            hl_id: 0,
        });
    }

    // A negative percentage is "unknown": no figure at all.
    if msg_data.percent >= 0 {
        // Upstream formats into a ten-byte buffer, so a percentage past
        // seven digits is cut there.
        let text = crate::formatted!(10, b"%3ld%% ", msg_data.percent);
        updated.push(HlMessageChunk {
            text: ApiString::from_bytes(&text),
            hl_id: syn_check_group(b"WarningMsg"),
        });
    }

    if updated.is_empty() {
        return None;
    }
    updated.extend_from_slice(hl_msg);
    Some(updated)
}

/// How [`msg_with_id`] shows its text.
#[derive(Clone, Debug, Default)]
pub(crate) struct IdMsgStyle {
    pub(crate) hl_id: c_int,
    /// Add the text to the message history.
    pub(crate) hist: bool,
    /// Cut the text at the head to avoid a hit-enter prompt.
    pub(crate) trunc: bool,
    /// Show it as an error message.
    pub(crate) err: bool,
}

/// Show `text` as a progress message from `id`, in state `status`; a
/// non-"running" `status` ends the message and announces the task as done.
/// `percent` is -1 when unknown. A `None` text ends the message without
/// showing anything.
///
/// Answers the text that was actually shown, which `trunc` may have cut at
/// the head.
pub(crate) fn msg_progress<'t>(
    text: Option<&'t CStr>,
    id: &CStr,
    status: &CStr,
    percent: c_int,
    style: IdMsgStyle,
) -> Option<Cow<'t, [u8]>> {
    // Straight to `msg_multihl` rather than through `nvim_echo`, which
    // refuses the "nvim" source to everyone else.
    let data = MessageData {
        source: ApiString::from_cstr(c"nvim"),
        percent: i64::from(percent),
        // Upstream leaves this field zeroed, so `title.data` is null
        // rather than a pointer to "".
        title: ApiString::NULL,
        status: ApiString::from_cstr(status),
        data: ApiDict::new(),
    };
    msg_with_id(text, id, c"progress", Some(&data), style)
}

/// Show `text` with message id `id`, of kind `kind`: it replaces the message
/// with the same id, if any. `data` is a progress message's. A `None` text
/// shows nothing (it only ends a progress message).
///
/// Answers the text that was actually shown, which `style.trunc` may have
/// cut at the head.
pub(crate) fn msg_with_id<'t>(
    text: Option<&'t CStr>,
    id: &CStr,
    kind: &CStr,
    data: Option<&MessageData>,
    style: IdMsgStyle,
) -> Option<Cow<'t, [u8]>> {
    let shown = text.map(|text| {
        // Under ext_messages the UI keeps the untruncated text, so history
        // gets the original either way; on a grid it gets what fits.
        if style.hist && (!style.trunc || ui_has(UI_MESSAGES)) {
            msg_hist_add(text.to_bytes(), 0);
        }
        if style.trunc {
            fit_head(text.to_bytes(), false)
        } else {
            Cow::Borrowed(text.to_bytes())
        }
    });
    let chunks: Vec<HlMessageChunk> = shown
        .iter()
        .map(|shown| HlMessageChunk {
            text: ApiString::from_bytes(shown),
            hl_id: style.hl_id,
        })
        .collect();
    let id = Object::string(ApiString::from_cstr(id));
    let mut clear = false;
    msg_ext_no_fast();
    msg_multihl(
        id,
        &chunks,
        Some(kind),
        false,
        style.err,
        data,
        &mut clear,
        false,
    );
    ui_flush();
    shown
}

/// Fire the `Progress` autocommand for a progress message.
pub fn do_autocmd_progress(msg_id: Object, msg: &[HlMessageChunk], msg_data: Option<&MessageData>) {
    if !has_event(AutoEvent::Progress) {
        return;
    }

    // The event carries copies: the message and its data block outlive the
    // autocommand and go on being the caller's.
    let mut messages = Vec::with_capacity(msg.len());
    for chunk in msg {
        messages.push(Object::string(chunk.text.clone()));
    }

    let mut data = DictBuf::<7>::new();
    data.insert(c"id", msg_id);
    data.insert(c"text", Object::array(messages));
    if let Some(msg_data) = msg_data {
        // An unknown percentage (`percent=nil`) is left out.
        if msg_data.percent >= 0 {
            data.insert(c"percent", Object::integer(msg_data.percent));
        }
        data.insert(c"source", Object::string(msg_data.source.clone()));
        data.insert(c"status", Object::string(msg_data.status.clone()));
        data.insert(c"title", Object::string(msg_data.title.clone()));
        data.insert(c"data", Object::dict(msg_data.data.clone()));
    }

    // The autocommand pattern is the message's source, so an autocommand
    // can match one producer's progress.
    let pattern = match msg_data {
        Some(msg_data) if !msg_data.source.is_empty() => {
            XString::from_cstr(msg_data.source.as_cstr())
        }
        _ => XString::new(),
    };
    let event_data = data.object();
    // No file name, no buffer and no `:autocmd` argument block: the pattern
    // and the data are the whole of what this event carries.
    let data = Some(&event_data);
    Fire::new(AutoEvent::Progress, None)
        .pattern(pattern)
        .force(true)
        .data(data)
        .run();
}
