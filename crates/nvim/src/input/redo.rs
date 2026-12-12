//! The redo state: what `.` replays.
//!
//! A change is captured as a [`CmdSpec`]: the command's fields, of which only
//! the register and the count are *functional* -- they are the
//! `["x][count]` prefix, composed from the fields whenever the keys are
//! needed ([`redo_prefix`]) -- and a `body`, the keys of the command itself
//! as it ran, without that prefix. The command preps its redo
//! ([`prep_redo`]), which moves the previous change aside and appends the
//! command's own characters; anything it reads interactively afterwards
//! (inserted text, a search pattern, a command line) it appends itself
//! ([`redo_append_str`] and friends).
//!
//! `.` composes prefix and body into `readbuf2` ([`start_redo`]): a new count
//! replaces the captured one, a numbered register steps to the next one, and
//! the expression register is re-evaluated. Keeping the prefix as fields is
//! what makes each of those a field update instead of a parse of the keys.
//!
//! [`RedoState::old`] is the change before the current one, which `CTRL-O .`
//! in Insert mode repeats (the insert session's own prep moved the change the
//! user means there) and [`redo_cancel`] restores when a change aborts.

#![forbid(unsafe_code)]

use super::*;
use crate::input::cmdatom::{atom_redo_cancel, atom_redo_prepped};
use crate::mbyte::{char_at, char_len};
use crate::register::{RegName, register_key};
use crate::types::{Failed, Key};
use core::ffi::c_int;

/// A command, as the redo prefix and the command atom see it: a projection
/// of the transient `CmdArg`/`OpArg` pair.
///
/// Used two ways. Captured ([`prep_redo`]), the command appends its own keys
/// to `body` and only `regname` and `count` are functional (the prefix); the
/// rest describes the command. Reconstructed (a command that preps no redo,
/// such as a motion), `body` is empty and [`redo_keys`] composes the keys
/// from the fields alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CmdSpec {
    /// The effective count; 0 for none.
    pub(crate) count: c_int,
    /// The `"x` prefix; [`RegName::UNNAMED`] for none.
    pub(crate) regname: RegName,
    /// The operator's character (`d`; `g` for `g~`).
    pub(crate) op: Key,
    /// The operator's second character (`~` for `g~`).
    pub(crate) op_extra: Key,
    /// A forced motion type: `v`, `V` or CTRL-V.
    pub(crate) motion_force: Key,
    /// The command or motion character (`J`, `p`, `f`, `<Left>`).
    pub(crate) cmd: Key,
    /// The second character of a two-character command (`J` for `gJ`).
    pub(crate) cmd2: Key,
    /// The command's operand (`x` for `fx`, `a` for `ma`).
    pub(crate) cmdarg: Key,
    /// The captured keys, without the `["x][count]` prefix; empty where only
    /// the fields matter.
    pub(crate) body: Vec<u8>,
}

impl CmdSpec {
    /// No command: every field empty. The state the redo pair starts in.
    pub(crate) const EMPTY: CmdSpec = CmdSpec {
        count: 0,
        regname: RegName::UNNAMED,
        op: Key::NUL,
        op_extra: Key::NUL,
        motion_force: Key::NUL,
        cmd: Key::NUL,
        cmd2: Key::NUL,
        cmdarg: Key::NUL,
        body: Vec::new(),
    };
}

/// The redo pair: the pending change and the one before it.
///
/// Also the shape [`save_redobuff`] sets the pair aside in, around user code.
#[derive(Clone, Debug, Default)]
pub(crate) struct RedoState {
    /// The pending change: `.` replays it.
    pub(crate) cur: CmdSpec,
    /// The change before it: an insert session's own prep moved the change
    /// `CTRL-O .` means here.
    pub(crate) old: CmdSpec,
}

impl RedoState {
    /// Nothing captured yet.
    pub(crate) const EMPTY: RedoState = RedoState {
        cur: CmdSpec::EMPTY,
        old: CmdSpec::EMPTY,
    };
}

/// The redo pair. Every access is one short borrow: nothing in this module
/// reaches user code while holding it.
static REDO: GlobalCell<RedoState> = GlobalCell::new(RedoState::EMPTY);

/// How a [`prep_redo`] relates to the command's atom.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(crate) enum RedoPrep {
    /// The redo also defines the command's atom.
    Atom,
    /// As [`Atom`](Self::Atom), but the operand (`cmdarg`) is left out: an
    /// interactively typed operand may need CTRL-V quoting or its composing
    /// characters, which the caller appends itself.
    AtomOperand,
    /// Prep-exempt: the redo is captured, but the atom comes from elsewhere
    /// (an insert session's entry or restart, `z=`).
    Exempt,
}

/// Append the `["x][count]` prefix of `spec` to `buf`: step one of composing
/// the keys of a change, the body or [`redo_chars`] being step two.
///
/// `replay` composes an actual replay ([`start_redo`]): the expression
/// register then gets its `<CR>`, which re-evaluates the last expression.
fn redo_prefix(spec: &CmdSpec, buf: &mut Vec<u8>, replay: bool) {
    if !spec.regname.is_unnamed() {
        buf.put_char(Key::ascii(b'"'));
        buf.put_char(register_key(spec.regname));
        if replay && spec.regname == RegName::EXPRESSION {
            buf.put_char(Key::CAR);
        }
    }
    if spec.count != 0 {
        buf.put_num(spec.count);
    }
}

/// Append the command characters of `spec` to `buf`: step two of composing
/// the keys of a change, after [`redo_prefix`]. `arg_meta` leaves the
/// operand out (see [`RedoPrep::AtomOperand`]).
fn redo_chars(spec: &CmdSpec, buf: &mut Vec<u8>, arg_meta: bool) {
    for c in [
        spec.op,
        spec.op_extra,
        spec.motion_force,
        spec.cmd,
        spec.cmd2,
    ] {
        if !c.is_nul() {
            buf.put_char(c);
        }
    }
    if !spec.cmdarg.is_nul() && !arg_meta {
        buf.put_char(spec.cmdarg);
    }
}

/// The keys of `spec` -- or of the pending change when `spec` is `None` --
/// as `.` would type them: `["x][count]` and then the body, or the
/// command's characters when the body is empty. Empty when there is
/// nothing to type.
pub(crate) fn redo_keys(spec: Option<&CmdSpec>) -> Vec<u8> {
    let compose = |spec: &CmdSpec| {
        let mut buf = Vec::new();
        redo_prefix(spec, &mut buf, false);
        if spec.body.is_empty() {
            redo_chars(spec, &mut buf, false);
        } else {
            buf.extend_from_slice(&spec.body);
        }
        buf
    };
    match spec {
        Some(spec) => compose(spec),
        None => REDO.with(|redo| compose(&redo.cur)),
    }
}

/// The pending change's fields, without its body.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the command atom derives a prepped command's spec from it"
    )
)]
pub(crate) fn redo_spec() -> CmdSpec {
    REDO.with(|redo| CmdSpec {
        body: Vec::new(),
        ..redo.cur.clone_fields()
    })
}

impl CmdSpec {
    /// The fields, with an empty body; cheaper than a whole clone.
    fn clone_fields(&self) -> CmdSpec {
        CmdSpec {
            count: self.count,
            regname: self.regname,
            op: self.op,
            op_extra: self.op_extra,
            motion_force: self.motion_force,
            cmd: self.cmd,
            cmd2: self.cmd2,
            cmdarg: self.cmdarg,
            body: Vec::new(),
        }
    }
}

/// Start capturing a new change: store `spec`, whose body the caller then
/// appends. The outgoing change moves to [`RedoState::old`], for `CTRL-O .`
/// in Insert mode or for [`redo_cancel`] to put back.
///
/// `spec` comes with an empty body; [`CmdSpec::EMPTY`] when the caller only
/// appends keys.
pub(crate) fn redo_new(spec: CmdSpec) {
    debug_assert!(spec.body.is_empty(), "a new change starts with no body");
    if BLOCK_REDO.get() {
        return;
    }
    REDO.with_mut(|redo| redo.old = core::mem::replace(&mut redo.cur, spec));
}

/// Prepare the redo of a command: store `spec` and append its characters.
pub(crate) fn prep_redo(how: RedoPrep, spec: CmdSpec) {
    if how != RedoPrep::Exempt {
        atom_redo_prepped();
    }
    if BLOCK_REDO.get() {
        return;
    }
    REDO.with_mut(|redo| {
        let mut body = Vec::new();
        redo_chars(&spec, &mut body, how == RedoPrep::AtomOperand);
        redo.old = core::mem::replace(&mut redo.cur, CmdSpec { body, ..spec });
    });
}

/// Prepare the redo of a Visual-mode command: the body opens with `keys`, the
/// selection, so that `.` re-executes it at the cursor; the prefix and the
/// command characters of `spec` follow. The stored spec has neither register
/// nor count, so that the replay does not prefix them a second time.
pub(crate) fn prep_redo_visual(keys: &[u8], spec: &CmdSpec) {
    atom_redo_prepped();
    if BLOCK_REDO.get() {
        return;
    }
    let mut body = keys.to_vec();
    redo_prefix(spec, &mut body, false);
    redo_chars(spec, &mut body, false);
    let stored = CmdSpec {
        regname: RegName::UNNAMED,
        count: 0,
        body,
        ..spec.clone_fields()
    };
    REDO.with_mut(|redo| redo.old = core::mem::replace(&mut redo.cur, stored));
}

/// Discard the pending change and put the previous one back. Both readahead
/// buffers are emptied too.
pub(crate) fn redo_cancel() {
    if BLOCK_REDO.get() {
        return;
    }
    atom_redo_cancel();
    REDO.with_mut(|redo| redo.cur = core::mem::take(&mut redo.old));
    readbuf1().set(StuffBuf::EMPTY);
    readbuf2().set(StuffBuf::EMPTY);
}

/// Move the redo pair into `save_redo`, leaving a *copy* of the pending
/// change behind and no previous one.
///
/// Used around autocommands and user functions, which must not change the
/// caller's redo. The copy is what makes `:normal .` inside a function
/// repeat the change the function's caller made.
pub(crate) fn save_redobuff(save_redo: &mut RedoState) {
    REDO.with_mut(|redo| {
        *save_redo = core::mem::take(redo);
        redo.cur = save_redo.cur.clone();
    });
}

/// Put back what [`save_redobuff`] set aside.
pub(crate) fn restore_redobuff(save_redo: &mut RedoState) {
    REDO.set(core::mem::take(save_redo));
}

/// Append `s`, already in typeahead encoding, to the pending change's body.
/// It is read up to its first NUL.
pub(crate) fn redo_append_str(s: &[u8]) {
    if !BLOCK_REDO.get() {
        REDO.with_mut(|redo| redo.cur.body.put(up_to_nul(s)));
    }
}

/// Append `s` to `buf` literally, quoting with CTRL-V whatever would
/// otherwise act as a command, and escaping `K_SPECIAL`.
///
/// `s` is read as a C string, up to its first NUL; with `len`, no further
/// than that either. A `0` or `^` at the very end of the string -- where the
/// NUL is, not where `len` stops -- is quoted too, in case a CTRL-D follows:
/// both delete the indent rather than being inserted.
fn sb_add_lit(buf: &mut Vec<u8>, s: &[u8], len: Option<usize>) {
    let s = up_to_nul(s);
    let limit = len.map_or(s.len(), |len| len.min(s.len()));
    // The byte at `at`, NUL at the end of the string.
    let at_nul = |at: usize| at >= s.len();
    let mut at = 0;
    while at < limit {
        // Append a run of ordinary characters in one go; that is faster.
        let start = at;
        while at < limit && (b' '..DEL_BYTE).contains(&s[at]) {
            at += 1;
        }
        // The run reached the end of the string only by taking at least one
        // byte, so the look-back is in bounds.
        if at_nul(at) && matches!(s[at - 1], b'0' | b'^') {
            at -= 1;
        }
        if at > start {
            buf.put(&s[start..at]);
        }
        if at >= limit {
            break;
        }

        // Then the special or multibyte character that stopped the run.
        // Composing characters are handled separately, one at a time.
        let rest = &s[at..];
        let c = Key::from_code(char_at(rest));
        at += char_len(rest);
        let last = at_nul(at);
        if c < Key::SPACE || c == Key::DEL || (last && (c.is('0') || c.is('^'))) {
            buf.put_char(Key::CTRL_V);
        }
        if last && c.is('0') {
            // CTRL-V '0' must be inserted as CTRL-V 048.
            buf.put(b"048");
        } else {
            buf.put_char(c);
        }
    }
}

/// `DEL` as the byte that ends a run of ordinary characters.
const DEL_BYTE: u8 = 0x7f;

/// Append `s` to the pending change's body literally; see [`sb_add_lit`].
/// Nothing while an insert repeat is reading the body.
pub(crate) fn redo_append_lit(s: &[u8]) {
    if !BLOCK_REDO.get() {
        REDO.with_mut(|redo| sb_add_lit(&mut redo.cur.body, s, None));
    }
}

/// As [`redo_append_lit`], stopping after `len` bytes of `s`. The end of `s`
/// itself is still where a trailing `0` or `^` gets quoted.
pub(crate) fn redo_append_lit_len(s: &[u8], len: usize) {
    if !BLOCK_REDO.get() {
        REDO.with_mut(|redo| sb_add_lit(&mut redo.cur.body, s, Some(len)));
    }
}

/// Append `s` to `buf`, up to its first NUL, passing three-byte key codes
/// through unmodified and escaping every other `K_SPECIAL` byte. Unlike
/// [`sb_add_lit`] there is no CTRL-V: for text read raw (`<Cmd>`), not typed
/// into a command line.
pub(crate) fn sb_add_spec(buf: &mut Vec<u8>, s: &[u8]) {
    let mut s = up_to_nul(s);
    while let Some(&first) = s.first() {
        if first == K_SPECIAL && s.len() >= 3 {
            // Insert the special key literally.
            buf.put(&s[..3]);
            s = &s[3..];
        } else {
            let c = Key::from_code(char_at(s));
            s = &s[char_len(s)..];
            buf.put_char(c);
        }
    }
}

/// Append `s` to the pending change's body; see [`sb_add_spec`].
pub(crate) fn redo_append_spec(s: &[u8]) {
    if !BLOCK_REDO.get() {
        REDO.with_mut(|redo| sb_add_spec(&mut redo.cur.body, s));
    }
}

/// Append character `c` to the pending change's body, in typeahead
/// encoding.
pub(crate) fn redo_append_char(c: Key) {
    if !BLOCK_REDO.get() {
        REDO.with_mut(|redo| redo.cur.body.put_char(c));
    }
}

/// Append byte or special key `c` to the pending change's body; see
/// [`KeySink::put_byte`].
pub(crate) fn redo_append_byte(c: Key) {
    if !BLOCK_REDO.get() {
        REDO.with_mut(|redo| redo.cur.body.put_byte(c));
    }
}

/// `.`: compose the last change into `readbuf2`. A new `count` replaces the
/// captured one; a numbered register steps to the next (`"1p` then `.` puts
/// `"2`), so `.` walks the delete history; the expression register is
/// re-evaluated, silently.
///
/// With `old_redo` the change before the last is repeated instead, which is
/// what `CTRL-O .` in Insert mode wants. Answers `Err` when there is nothing
/// to redo.
pub(crate) fn start_redo(count: c_int, old_redo: bool) -> Result<(), Failed> {
    let (prefix, body, regname) = REDO.with(|redo| {
        let rd = if old_redo { &redo.old } else { &redo.cur };
        if rd.body.is_empty() && rd.regname.is_unnamed() && rd.count == 0 {
            return Err(Failed); // nothing to redo
        }
        // Tweak the captured spec for the replay.
        let mut spec = rd.clone_fields();
        if (b'1'..b'9').contains(&spec.regname.byte()) {
            // A numbered register: `.` steps through the delete history.
            spec.regname = RegName::from_byte(spec.regname.byte() + 1);
        }
        if count != 0 {
            spec.count = count; // the new count replaces the captured one
        }
        let mut prefix = Vec::new();
        redo_prefix(&spec, &mut prefix, true);
        Ok((prefix, rd.body.clone(), spec.regname))
    })?;
    readbuf2().add_bytes(&prefix);
    if regname == RegName::EXPRESSION {
        CMD_SILENT.set(true);
    }
    readbuf2().add_bytes(&body);
    Ok(())
}

/// Repeat the last insert (`R`, `o`, `O`, `a`, `A`, `i` or `I`) by stuffing
/// the text of the pending change's body into `readbuf2` (a counted insert:
/// `3iZ<Esc>`). Answers `Err` when there is nothing to repeat.
pub(crate) fn start_redo_ins() -> Result<(), Failed> {
    let body = REDO.with(|redo| redo.cur.body.clone());
    if body.is_empty() {
        return Err(Failed);
    }
    start_stuff();

    // Skip to the insert command; the rest of the keys is the inserted text.
    let mut at = 0;
    while at < body.len() {
        if body[at] == K_SPECIAL && body.len() - at >= 3 {
            at += 3; // a special key is never the insert command
            continue;
        }
        let c = body[at];
        at += 1;
        if b"AaIiRrOo".contains(&c) {
            if c == b'O' || c == b'o' {
                // `o`/`O` opened the line; repeating the insert alone needs
                // the newline put back.
                readbuf2().add_bytes(b"\n");
            }
            break;
        }
    }

    // Then the text that was typed.
    readbuf2().add_bytes(&body[at..]);
    BLOCK_REDO.set(true);
    Ok(())
}

/// Stop blocking changes to the redo state; the pair of [`start_redo_ins`].
pub(crate) fn stop_redo_ins() {
    BLOCK_REDO.set(false);
}

#[cfg(test)]
mod tests {
    //! The redo state, observed from outside: what [`start_redo`] and
    //! [`start_redo_ins`] stuff into the read buffers for a change built
    //! through the same entry points the editor uses.

    use super::*;
    use crate::global_cell::{editor_state::Held, editor_state_lock};
    use crate::keycodes::{SpecialKey, key_escape};

    /// The editor's key buffers are process-wide; hold the lock and start
    /// from empty ones. Dropping the answer leaves them empty again.
    #[derive(Debug)]
    struct Fresh(#[allow(dead_code, reason = "held for its drop")] Held);

    impl Fresh {
        fn new() -> Self {
            let held = editor_state_lock();
            clear();
            Fresh(held)
        }
    }

    impl Drop for Fresh {
        fn drop(&mut self) {
            clear();
        }
    }

    /// Empty the redo pair and both read buffers.
    fn clear() {
        stop_redo_ins();
        REDO.set(RedoState::EMPTY);
        CMD_SILENT.set(false);
        drain();
    }

    /// Read the read buffers out, as `vgetc` would: the escaped bytes.
    fn drain() -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let c = read_readbuffers(true);
            if c == 0 {
                return out;
            }
            out.push(c);
        }
    }

    /// A change: `spec` prepped, then `body` appended one character at a time.
    fn change(spec: CmdSpec, body: &str) {
        prep_redo(RedoPrep::Atom, spec);
        for ch in body.chars() {
            redo_append_char(Key::from_char(ch));
        }
    }

    /// A command of one character with a count.
    fn cmd(count: c_int, c: u8) -> CmdSpec {
        CmdSpec {
            count,
            cmd: Key::ascii(c),
            ..CmdSpec::EMPTY
        }
    }

    #[test]
    fn nothing_to_redo_fails() {
        let _fresh = Fresh::new();
        assert!(start_redo(0, false).is_err());
        assert!(start_redo(0, true).is_err());
        assert!(start_redo_ins().is_err());
        assert!(drain().is_empty());
    }

    #[test]
    fn a_count_replaces_the_one_captured() {
        let _fresh = Fresh::new();
        let dw = CmdSpec {
            count: 3,
            op: Key::ascii(b'd'),
            cmd: Key::ascii(b'w'),
            ..CmdSpec::EMPTY
        };
        change(dw, "");
        assert_eq!(redo_keys(None), b"3dw");
        start_redo(0, false).unwrap();
        assert_eq!(drain(), b"3dw");
        start_redo(25, false).unwrap();
        assert_eq!(drain(), b"25dw");
        // The pending change itself is left alone by the replay.
        start_redo(0, false).unwrap();
        assert_eq!(drain(), b"3dw");
    }

    #[test]
    fn a_numbered_register_steps_up() {
        let _fresh = Fresh::new();
        let put = |reg| CmdSpec {
            regname: RegName::from_byte(reg),
            cmd: Key::ascii(b'p'),
            ..CmdSpec::EMPTY
        };
        change(put(b'1'), "");
        start_redo(0, false).unwrap();
        assert_eq!(drain(), b"\"2p");
        // The step is on the replay only: the change still says `"1`.
        assert_eq!(redo_keys(None), b"\"1p");
        change(put(b'8'), "");
        start_redo(0, false).unwrap();
        assert_eq!(drain(), b"\"9p");
        change(put(b'9'), "");
        start_redo(0, false).unwrap();
        assert_eq!(drain(), b"\"9p");
    }

    #[test]
    fn the_expression_register_is_evaluated_again_silently() {
        let _fresh = Fresh::new();
        change(
            CmdSpec {
                regname: RegName::EXPRESSION,
                cmd: Key::ascii(b'p'),
                ..CmdSpec::EMPTY
            },
            "",
        );
        assert_eq!(redo_keys(None), b"\"=p");
        start_redo(2, false).unwrap();
        assert_eq!(drain(), b"\"=\r2p");
        assert!(CMD_SILENT.get());
    }

    #[test]
    fn the_operand_is_left_to_the_caller() {
        let _fresh = Fresh::new();
        let r = CmdSpec {
            count: 2,
            cmd: Key::ascii(b'r'),
            cmdarg: Key::ascii(b'x'),
            ..CmdSpec::EMPTY
        };
        prep_redo(RedoPrep::AtomOperand, r.clone());
        redo_append_char(Key::CTRL_V);
        redo_append_char(Key::ascii(b'x'));
        assert_eq!(redo_keys(None), b"2r\x16x");
        // Composed from the fields alone, the operand is there.
        assert_eq!(redo_keys(Some(&r)), b"2rx");
    }

    #[test]
    fn a_visual_change_carries_its_prefix_in_the_body() {
        let _fresh = Fresh::new();
        let spec = CmdSpec {
            regname: RegName::from_byte(b'a'),
            count: 3,
            op: Key::ascii(b'd'),
            ..CmdSpec::EMPTY
        };
        prep_redo_visual(b"1v", &spec);
        assert_eq!(redo_keys(None), b"1v\"a3d");
        assert_eq!(redo_spec().count, 0);
        assert!(redo_spec().regname.is_unnamed());
        assert_eq!(redo_spec().op, Key::ascii(b'd'));
        // A count to `.` goes in front of the selection.
        start_redo(2, false).unwrap();
        assert_eq!(drain(), b"21v\"a3d");
    }

    #[test]
    fn the_body_holds_characters_added_a_byte_at_a_time() {
        let _fresh = Fresh::new();
        redo_new(CmdSpec::EMPTY);
        let mut expected = Vec::new();
        for ch in "aaaaaaaaaaaaaaaaaaaé\u{80}".chars() {
            redo_append_char(Key::from_char(ch));
        }
        expected.extend_from_slice("aaaaaaaaaaaaaaaaaaaé".as_bytes());
        // U+0080, whose second UTF-8 byte is the escape byte itself.
        expected.push(0xC2);
        expected.extend_from_slice(&key_escape(Key::byte(K_SPECIAL)));
        // A special key: one character, three bytes.
        redo_append_char(SpecialKey::Left.into());
        expected.extend_from_slice(&key_escape(SpecialKey::Left.into()));
        start_redo(0, false).unwrap();
        assert_eq!(drain(), expected);
    }

    #[test]
    fn repeating_an_insert_skips_the_command() {
        let _fresh = Fresh::new();
        change(cmd(3, b'i'), "hello\x1b");
        start_redo_ins().unwrap();
        assert_eq!(drain(), b"hello\x1b");
        // The repeat blocks the redo state until it is over.
        change(cmd(0, b'z'), "z");
        start_redo(0, false).unwrap();
        assert_eq!(drain(), b"3ihello\x1b");
        stop_redo_ins();

        change(cmd(2, b'O'), "ab");
        start_redo_ins().unwrap();
        assert_eq!(drain(), b"\nab");
        stop_redo_ins();

        // A special key in front of the command is skipped whole.
        redo_new(CmdSpec::EMPTY);
        redo_append_char(SpecialKey::PasteStart.into());
        redo_append_str(b"ax");
        start_redo_ins().unwrap();
        assert_eq!(drain(), b"x");
    }

    #[test]
    fn the_previous_change_is_one_new_change_back() {
        let _fresh = Fresh::new();
        let dw = CmdSpec {
            op: Key::ascii(b'd'),
            cmd: Key::ascii(b'w'),
            ..CmdSpec::EMPTY
        };
        change(dw, "");
        change(cmd(0, b'x'), "");
        start_redo(0, true).unwrap();
        assert_eq!(drain(), b"dw");
        start_redo(0, false).unwrap();
        assert_eq!(drain(), b"x");
        // Cancelling puts the previous one back, and leaves no previous.
        redo_cancel();
        start_redo(0, false).unwrap();
        assert_eq!(drain(), b"dw");
        assert!(start_redo(0, true).is_err());
    }

    #[test]
    fn literal_text_is_quoted() {
        let _fresh = Fresh::new();
        redo_new(CmdSpec::EMPTY);
        redo_append_lit(b"a\tb0");
        assert_eq!(redo_keys(None), b"a\x16\tb\x16048");
        // Stopping short of the end does not quote what the string goes on with.
        redo_new(CmdSpec::EMPTY);
        redo_append_lit_len(b"ab0cd", 3);
        assert_eq!(redo_keys(None), b"ab0");
        redo_new(CmdSpec::EMPTY);
        redo_append_lit_len(b"ab^", 3);
        assert_eq!(redo_keys(None), b"ab\x16^");
    }

    #[test]
    fn a_save_leaves_a_copy_and_no_previous() {
        let _fresh = Fresh::new();
        change(cmd(0, b'x'), "");
        change(cmd(2, b'J'), "");
        let mut saved = RedoState::default();
        save_redobuff(&mut saved);
        assert_eq!(redo_keys(None), b"2J");
        assert!(start_redo(0, true).is_err());
        change(cmd(0, b'~'), "");
        restore_redobuff(&mut saved);
        assert_eq!(redo_keys(None), b"2J");
        start_redo(0, true).unwrap();
        assert_eq!(drain(), b"x");
    }
}
