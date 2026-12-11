//! TextPutPre and TextPutPost: the `v:event` a put describes itself with.

#![forbid(unsafe_code)]

use crate::guard::Lock;
use crate::input::captured_stuff;
use crate::normal::defs::MotionType;
use crate::normal::visual_active;
use crate::winlayer::Buf;

use super::*;

/// The text a put reports in `regcontents`.
#[derive(Clone, Copy, Debug)]
pub(super) enum PutText<'a> {
    /// `".`: the keys the put stuffed, captured on their way into the read
    /// buffer (see `StuffCapture`).
    LastInsert,
    /// A computed register's value, one string.
    Computed(&'a [u8]),
    /// A real register, or the one a caller handed `do_put`.
    Register(&'a YankReg),
}

/// Whether TextPutPre (`post` false) or TextPutPost has autocommands.
pub(super) fn has_put_event(post: bool) -> bool {
    has_event(if post {
        AutoEvent::TextPutPost
    } else {
        AutoEvent::TextPutPre
    })
}

/// Fire TextPutPre (`post` false) or TextPutPost for a put of `text` from
/// `regname`, `dir` being `BACKWARD` for `P` and `FORWARD` for `p`.
///
/// Not fired from inside one of their own autocommands, nor for a computed
/// black-hole put (`:put _`); `nvim_put` hands its lines over as a register
/// named `_`, and that does fire. Runs arbitrary autocommands, under
/// `TEXTLOCK`.
pub(super) fn put_do_autocmd(regname: RegName, text: PutText<'_>, post: bool, dir: Direction) {
    static RECURSIVE: GlobalCell<bool> = GlobalCell::new(false);

    let computed = !matches!(text, PutText::Register(_));
    if RECURSIVE.get() || (regname == b'_' && computed) {
        return;
    }

    let mut save_v_event = SaveVEvent {
        sve_did_save: false,
        sve_hashtab: DictTab::new(),
    };
    let dict = get_v_event(&mut save_v_event);

    let (contents, regtype): (Vec<Vec<u8>>, _) = match text {
        PutText::LastInsert => (
            captured_stuff().into_iter().collect(),
            format_reg_type(MotionType::CharWise, 0),
        ),
        PutText::Computed(value) => (
            vec![value.to_vec()],
            format_reg_type(MotionType::CharWise, 0),
        ),
        PutText::Register(reg) => (
            reg.lines.iter().map(|line| line.to_vec()).collect(),
            format_reg_type(reg.kind, reg.width),
        ),
    };
    let list = tv_list_alloc(ptrdiff_t::try_from(contents.len().max(1)).unwrap_or(ptrdiff_t::MAX));
    for line in &contents {
        list.edit().push_bytes(Some(line));
    }
    list_set_lock(Some(&mut list.edit()), VarLock::Fixed);
    let _ = dict.edit().add_list(b"regcontents", Some(list));

    // The register's name, or empty for the unnamed register.
    let name = [regname.byte()];
    let name: &[u8] = if regname.is_unnamed() { &[] } else { &name };
    let _ = dict.edit().add_str_len(b"regname", Some(name));
    let operator: &[u8] = if dir == BACKWARD { b"P" } else { b"p" };
    let _ = dict.edit().add_str_len(b"operator", Some(operator));
    let _ = dict.edit().add_str(b"regtype", Some(&regtype));
    let visual = if visual_active() {
        BOOL_VAR_TRUE
    } else {
        BOOL_VAR_FALSE
    };
    let _ = dict.edit().add_bool(b"visual", visual);
    dict.edit().set_keys_readonly();

    RECURSIVE.set(true);
    let locked = Lock::text();
    let event = if post {
        AutoEvent::TextPutPost
    } else {
        AutoEvent::TextPutPre
    };
    apply_autocmds(event, None, None, false, Buf::current_or_none());
    drop(locked);
    RECURSIVE.set(false);

    restore_v_event(dict, &mut save_v_event);
}
