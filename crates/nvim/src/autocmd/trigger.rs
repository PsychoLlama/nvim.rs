//! Everything that fires an event on purpose.
//!
//! [`do_doautocmd`] is `:doautocmd` and [`ex_doautoall`] is `:doautoall`,
//! which runs the event in every loaded buffer.  Below them are the
//! editor's own triggers: the deferred queue
//! ([`aucmd_defer`]/[`deferred_event`], for events that must not fire inside
//! the code that noticed them), [`do_termresponse_autocmd`], the
//! UIEnter/UILeave pair, FocusGained/Lost, VimSuspend/VimResume and
//! FileType.

#![forbid(unsafe_code)]

use super::*;
use crate::api::private::converter::object_ref_to_vim;
use crate::buffer::BufRef;
use crate::buffer::buf_is_nofile;
use crate::charset::skip;
use crate::context::{CtxSwitch, CtxSwitchFlags, is_ctx_win};
use crate::drawscreen::NO_SCREEN;
use crate::eval::vars::with_vim_var_str;
use crate::guard::Depth;
use crate::memory::XString;
use crate::message_fmt::msg_bytes;
use crate::option::apply_optionset_autocmd_now;
use crate::option::defs::OptionSetFlags;
use crate::options::OPT_MODIFIED;
use crate::optionstr::OptString;
use crate::smsg;
use crate::types::Failed;
use crate::types::Vv;
use crate::winlayer::Win;
use crate::winlayer::{Buf, buffers};
use eventloop::queue::{put_job_in, put_job_on_main_loop};

/// `:doautocmd [group] {event} [fname]`, for each of the comma-separated
/// events named.
///
/// `Ok` unless the argument was malformed or an autocommand aborted;
/// `did_something` (when given) says whether any autocommand ran.
pub fn do_doautocmd(
    arg_start: &CStr,
    do_msg: bool,
    mut did_something: Option<&mut bool>,
) -> Result<(), Failed> {
    let arg = arg_start.to_bytes();
    // The byte at `at`, a NUL past the end, as the C walk read it.
    let byte = |at: usize| arg.get(at).copied().unwrap_or(0);
    let mut nothing_done = true;

    if let Some(did) = did_something.as_deref_mut() {
        *did = false;
    }

    // A leading word that is not a group name stays part of the events.
    let (group, mut at) = arg_augroup_get(arg);

    if byte(at) == b'*' {
        emsg(gettext(c"E217: Can't execute autocommands for ALL events"));
        return Err(Failed);
    }

    // Validate every event name before running any of them.
    let Ok(events_len) = arg_event_skip(&arg[at..], group != AUGROUP_ALL) else {
        return Err(Failed);
    };
    let mut fname_at = at + events_len;
    fname_at += skip::white(&arg[fname_at..]);
    let pattern = &arg[fname_at..];

    while byte(at) != 0
        && !ends_excmd(byte(at))
        && !ascii_iswhite(::core::ffi::c_int::from(byte(at)))
    {
        let (event, consumed) = event_name2nr(&arg[at..]);
        at += consumed;
        // An unknown name fires nothing, and the walk has already stepped
        // past it.
        let Some(event) = event else {
            continue;
        };
        let ran = apply_autocmds_group(
            event,
            Some(XString::from_bytes(pattern)),
            None,
            true,
            group,
            Buf::current_or_none(),
            None,
            None,
            None,
            false,
        );
        if ran {
            nothing_done = false;
        }
    }

    if nothing_done && do_msg && !aborting() {
        let arg_start = msg_bytes(arg_start.to_bytes());
        smsg!(0, "No matching autocommands: {arg_start}");
    }
    if let Some(did) = did_something {
        *did = !nothing_done;
    }

    if aborting() { Err(Failed) } else { Ok(()) }
}

/// `:doautoall`: run the event in every loaded buffer, the current one
/// last.
///
/// Buffers without a window are given one for the duration (a
/// [`CtxSwitch`]), because commands expect `curwin->w_buffer == curbuf`.  An autocommand that deletes the buffer under us stops the
/// sweep, which is what the `bufref` is for.
pub fn ex_doautoall(excmd: &mut ExArg) {
    let (call_do_modelines, skip) = check_nomodeline(excmd.line.arg());
    let arg = excmd.line.cstr_from(excmd.line.arg + skip).to_owned();
    let arg = arg.as_c_str();
    let mut did_aucmd = false;

    let mut retval = Ok(());
    // `buffers()` steps on from a buffer only once the body is done with
    // it, and the body stops the walk when that buffer was deleted.
    for buf in buffers() {
        // Loaded buffers only, and the current one is done last.
        if buf.ml().is_open() && buf.raw() != Buf::current_raw() {
            let switch = CtxSwitch::to_buf(buf, CtxSwitchFlags::NONE);
            let bufref = BufRef::of(buf);

            retval = do_doautocmd(arg, false, Some(&mut did_aucmd));

            if call_do_modelines && did_aucmd {
                // Don't set window-local options when the window we are
                // in belongs to another buffer.
                do_modelines(if is_ctx_win(Win::current()) {
                    OptionSetFlags::NOWIN
                } else {
                    OptionSetFlags::NONE
                });
            }
            switch.restore();

            // Stop on an error, or if the buffer was deleted under us.
            if retval.is_err() || !bufref.valid() {
                retval = Err(Failed);
                break;
            }
        }
    }

    if retval.is_ok() {
        let _ = do_doautocmd(arg, false, Some(&mut did_aucmd));
        if call_do_modelines && did_aucmd {
            do_modelines(OptionSetFlags::NONE);
        }
    }
}

/// Queue `event` to fire at the next event-loop tick, rather than inside
/// the code that noticed it.
///
/// Everything is copied: `fname`, `fname_io` and `data` are the caller's.
/// The *handle* of `buffer` is kept, not the buffer: it may be gone by the
/// time the queued event runs, and `deferred_event` looks it up again.
pub fn aucmd_defer(
    event: AutoEvent,
    fname: Option<&CStr>,
    fname_io: Option<&CStr>,
    group: ::core::ffi::c_int,
    buffer: Buf,
    data: Option<&Object>,
) {
    let fname = fname.map(XString::from_cstr);
    let fname_io = fname_io.map(XString::from_cstr);
    let handle: BufferHandle = buffer.handle();
    let data = data.cloned();
    put_job_in(
        &DEFERRED_EVENTS,
        Box::new(move || deferred_event(event, fname, fname_io, group, handle, data)),
    );
}

/// Run a queued [`aucmd_defer`] event.
fn deferred_event(
    event: AutoEvent,
    fname: Option<XString>,
    fname_io: Option<XString>,
    group: ::core::ffi::c_int,
    handle: BufferHandle,
    data: Option<Object>,
) {
    let mut err = Error::none();
    // The buffer may well have gone since the event was queued, which is
    // why the *handle* was stored and is resolved here.
    let Some(buf) = find_buffer_by_handle(handle).unwrap_or_default() else {
        return;
    };
    let mut save_v_event = SaveVEvent::default();
    let v_event = get_v_event(&mut save_v_event);
    if let Some(items) = data.as_ref().and_then(Object::as_dict) {
        for item in items {
            let mut tv = object_ref_to_vim(&item.value);
            // A value `v:event` cannot hold is dropped, not fatal.
            if !err.is_set() {
                let _ = v_event.edit().add_tv(item.key.bytes(), &tv);
                tv_clear(&mut tv);
            } else {
                err.clear();
            }
        }
    }
    v_event.edit().set_keys_readonly();

    // `ev.win` is the window current before the switch may make another.
    let win = Win::current_or_none();
    let switch = CtxSwitch::to_buf(buf, CtxSwitchFlags::NONE);
    apply_autocmds_group(
        event,
        fname,
        fname_io,
        false,
        group,
        Some(buf),
        win,
        None,
        data.as_ref(),
        false,
    );
    switch.restore();
    restore_v_event(v_event, &mut save_v_event);
}

/// Queue `OptionSet` for 'modified' on `buffer`, which just became
/// modified (`new_val`) or unmodified.
///
/// Deferred because the flag flips deep inside editing -- `changed()`,
/// `unchanged()`, a write of some other buffer -- where user code must not
/// run. Skipped when nothing listens, for an unlisted "nofile" buffer (a
/// plugin's scratch space), and inside another `OptionSet`.
pub(crate) fn aucmd_defer_modified(buffer: Buf, new_val: bool) {
    if !has_event(AutoEvent::OptionSet)
        || (buf_is_nofile(Some(buffer)) && buffer.b_p_bl() == 0)
        || !with_vim_var_str(Vv::OptionType, CStr::is_empty)
    {
        return;
    }
    let handle: BufferHandle = buffer.handle();
    put_job_in(
        &DEFERRED_EVENTS,
        Box::new(move || deferred_optionset_modified(handle, new_val)),
    );
}

/// Run a queued [`aucmd_defer_modified`] event in its buffer, if the
/// buffer is still there.
fn deferred_optionset_modified(handle: BufferHandle, new_val: bool) {
    let Some(buf) = find_buffer_by_handle(handle).unwrap_or_default() else {
        return;
    };
    let old = OptVal::Boolean(Some(!new_val));
    let new = OptVal::Boolean(Some(new_val));
    let switch = CtxSwitch::to_buf(buf, CtxSwitchFlags::NONE);
    apply_optionset_autocmd_now(
        OPT_MODIFIED,
        OptionSetFlags::LOCAL,
        old.clone(),
        old.clone(),
        old,
        new,
    );
    switch.restore();
}

/// Fire `TermResponse` with the terminal's reply in `v:event.sequence`.
pub fn do_termresponse_autocmd(sequence: ApiString, channel_id: u64) {
    let mut data = DictBuf::<2>::new();
    data.insert(c"sequence", Object::string(sequence));
    // A channel id fits an Integer: ids count up from 1.
    let chan = Integer::try_from(channel_id).expect("a channel id fits an Integer");
    let event_data = data.insert(c"chan", Object::integer(chan)).object();
    apply_autocmds_group(
        AutoEvent::TermResponse,
        None,
        None,
        true,
        AUGROUP_ALL,
        None,
        None,
        None,
        Some(&event_data),
        false,
    );
    TERMRESPONSE_CHANGED.set(true);
    TERMRESPONSE_CHAN_ID.set(channel_id);
}

/// Fire `VimSuspend`/`VimResume`, at most once per suspension.
///
/// [`SuspendLatch`] is what makes that true. `VimResume` fires from the
/// event loop, not from the signal handler's caller.
pub fn may_trigger_vim_suspend_resume(suspend: bool) {
    if suspend && PENDING_VIMRESUME.get() == SuspendLatch::Idle {
        PENDING_VIMRESUME.set(SuspendLatch::Firing);
        fire_autocmds(AutoEvent::VimSuspend, false, None);
        PENDING_VIMRESUME.set(SuspendLatch::ResumeOwed);
    } else if !suspend && PENDING_VIMRESUME.get() == SuspendLatch::ResumeOwed {
        PENDING_VIMRESUME.set(SuspendLatch::Firing);
        put_job_on_main_loop(Box::new(|| {
            fire_autocmds(AutoEvent::VimResume, false, None);
            PENDING_VIMRESUME.set(SuspendLatch::Idle);
        }));
    }
}

/// Fire `UIEnter`/`UILeave` for the channel that attached or detached.
pub fn do_autocmd_uienter(chanid: uint64_t, attached: bool) {
    if starting.get() == NO_SCREEN || UIENTER_BUSY.get() {
        return;
    }
    UIENTER_BUSY.set(true);

    let mut save_v_event = SaveVEvent::default();
    let dict = get_v_event(&mut save_v_event);
    debug_assert!(chanid < VarNumber::MAX as uint64_t);
    let _ = dict.edit().add_number(b"chan", chanid.cast_signed());
    dict.edit().set_keys_readonly();

    fire_autocmds(
        if attached {
            AutoEvent::UIEnter
        } else {
            AutoEvent::UILeave
        },
        false,
        Buf::current_or_none(),
    );
    restore_v_event(dict, &mut save_v_event);

    UIENTER_BUSY.set(false);
}

/// Fire `FocusGained`/`FocusLost`, and re-check file timestamps on a gain
/// -- but not more often than every two seconds.
pub fn do_autocmd_focusgained(gained: bool) {
    if FOCUSGAINED_BUSY.get() {
        return;
    }
    FOCUSGAINED_BUSY.set(true);

    fire_autocmds(
        if gained {
            AutoEvent::FocusGained
        } else {
            AutoEvent::FocusLost
        },
        false,
        Buf::current_or_none(),
    );
    if gained && FOCUSGAINED_LAST_TIME.get().wrapping_add(2000 as Timestamp) < os_now() {
        check_timestamps(true);
        FOCUSGAINED_LAST_TIME.set(os_now());
    }

    FOCUSGAINED_BUSY.set(false);
}

/// Fire `FileType` for `buffer`, with `secure` cleared and recursion counted.
///
/// A nested `FileType` only fires when `force` says so; the *inner* one
/// then does not `force` the autocommands themselves, which is what the
/// `FT_RECURSIVE == 1` test says.
pub fn do_filetype_autocmd(buffer: Buf, force: bool) -> bool {
    if FT_RECURSIVE.get() > 0 && !force {
        return false;
    }

    let secure_save = SECURE.get();
    SECURE.set(0);
    let ft_recursing = Depth::of(FT_RECURSIVE);

    buffer.set_b_did_filetype(true);
    let arg0 = Some(buffer.read().b_p_ft.get());
    let arg1 = buffer.read().name.shown().map(XString::from_cstr);
    let ret = apply_autocmds(
        AutoEvent::FileType,
        arg0,
        arg1,
        force || FT_RECURSIVE.get() == 1,
        Some(buffer),
    );

    drop(ft_recursing);
    SECURE.set(secure_save);
    ret
}
