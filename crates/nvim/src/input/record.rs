//! Recording what was typed: registers, `'scriptout'`, `vim.on_key`, showcmd.
//!
//! Every key `vgetorpeek` hands out passes through [`gotchars`], which writes
//! it to the recording register, the `'scriptout'` file, and the buffer the
//! `vim.on_key()` callbacks are handed.
//!
//! Both [`gotchars`] and [`add_byte_to_showcmd`] are fed one *byte* at a time
//! but have to act on whole *keys*, so that whole keys reach the recording
//! and `ungetchars` takes whole keys back off. [`gotchars_add_byte`] is the
//! little state machine that reassembles them, and each caller keeps its own
//! copy of that state.

#![forbid(unsafe_code)]

use super::*;
use crate::input::cmdatom::atom_typed_add;
use crate::keycodes::{KE_IGNORE, KS_EXTRA, key_unescape};
use crate::keycodes::{ModMask, SpecialKey};
use crate::mbyte::MB_MAXBYTES;
use crate::mbyte::{char_at, unescape_at};
use crate::types::Key;

impl Default for GotcharsState {
    fn default() -> Self {
        GotcharsState::new()
    }
}

impl GotcharsState {
    /// A state machine with nothing pending.
    pub(crate) const fn new() -> Self {
        GotcharsState {
            buf: [0; MB_MAXBYTES * 3 + 4],
            prev_byte: 0,
            buflen: 0,
            pending_special: 0,
            pending_mbyte: 0,
        }
    }
}

/// Add one byte to `state`, answering whether that completed a whole key.
///
/// When it answers true, `state.buf[..state.buflen]` is the key's bytes and
/// the caller is expected to reset `buflen`.
pub(crate) fn gotchars_add_byte(state: &mut GotcharsState, byte: u8) -> bool {
    state.buf[state.buflen] = byte;
    state.buflen += 1;
    if state.buflen == state.buf.len() {
        // No key is this long: modifier prefixes with no key after them
        // (`'showcmd'` re-reads a waiting one every time round) never
        // complete. Upstream writes past its buffer here; the bytes are
        // handed on as they are and the state starts afresh.
        state.pending_special = 0;
        state.pending_mbyte = 0;
        state.prev_byte = 0;
        return true;
    }

    let in_special = state.pending_special > 0;
    let in_mbyte = state.pending_mbyte > 0;

    if in_special {
        state.pending_special -= 1;
    } else if byte == K_SPECIAL {
        // A special key sequence is held until all three bytes are in and
        // it is clear what they stand for.
        state.pending_special = 2;
    }

    let mut whole = false;
    if state.pending_special == 0 {
        if in_mbyte {
            state.pending_mbyte -= 1;
        } else {
            let key = if in_special {
                if state.prev_byte == KS_MODIFIER {
                    // A modifier prefix: wait for the key it modifies.
                    state.prev_byte = byte;
                    return false;
                }
                let key = key_unescape(state.prev_byte, byte);
                // K_COMPLETE_DELAY is no use in a recording: drop it.
                if key == SpecialKey::CompleteDelay {
                    state.buflen = 0;
                }
                key
            } else {
                Key::byte(byte)
            };
            // A multibyte character is held until all its bytes are in,
            // so that whole keys reach the recording and `ungetchars`
            // removes whole keys.
            let len = key
                .as_byte()
                .map_or(1, |b| usize::from(UTF8LEN_TAB[usize::from(b)]));
            state.pending_mbyte = len - 1;
        }
        whole = state.pending_mbyte == 0;
    }

    state.prev_byte = byte;
    whole
}

/// Record typed input.
///
/// It goes to the `'scriptout'` file, to the `vim.on_key()` buffer and, when
/// a register is being recorded into, to that. `chars` is the caller's own
/// copy, never a borrow of the typeahead: the loop reaches `'scriptout'` and
/// the swap files between bytes.
pub(crate) fn gotchars(chars: &[u8]) {
    for &byte in chars {
        if !GOTCHARS_PENDING.with_mut(|st| gotchars_add_byte(st, byte)) {
            continue;
        }
        // A copy of the finished key, so that nothing below holds the
        // state across `updatescript` or the callbacks.
        let key = GOTCHARS_PENDING.get();
        let buflen = key.buflen;

        // One byte at a time; no translation to be done.
        for &byte in &key.buf[..buflen] {
            updatescript(byte);
        }

        // A re-queued key (`ungetchars`) hides from vim.on_key() what it
        // could not take back off the report; that is the ignore count.
        if buflen > ON_KEY_IGNORE_LEN.get() {
            let from = ON_KEY_IGNORE_LEN.get();
            ON_KEY_BUF.with_mut(|buf| buf.extend_from_slice(&key.buf[from..buflen]));
            ON_KEY_IGNORE_LEN.set(0);
        } else {
            ON_KEY_IGNORE_LEN.set(ON_KEY_IGNORE_LEN.get() - buflen);
        }

        if REG_RECORDING.get() != 0 {
            recordbuff().add_bytes(&key.buf[..buflen]);
            // Remember how many characters were recorded last, so that
            // `get_recorded` can drop the keys that stopped the recording.
            LAST_RECORDED_LEN.set(LAST_RECORDED_LEN.get().wrapping_add(buflen));
        }

        // Typed keys consumed during 'operatorfunc' are the operator's
        // interactive payload.
        atom_typed_add(&key.buf[..buflen]);

        GOTCHARS_PENDING.with_mut(|st| st.buflen = 0);
    }

    may_sync_undo();

    // Output the "debug mode" message again next time round.
    DEBUG_DID_MSG.set(false);

    // Characters have been typed, so whatever follows counts as another
    // mapping. A search string is kept in the history.
    MAPTICK.set(MAPTICK.get() + 1);
}

/// Record an `<Ignore>` key, which nothing acts on.
///
/// Used after a timed-out `<Esc>` so that the ESC cannot combine with
/// whatever is typed next into a key code.
pub fn gotchars_ignore() {
    let nop = [K_SPECIAL, KS_EXTRA, KE_IGNORE];
    ON_KEY_IGNORE_LEN.set(ON_KEY_IGNORE_LEN.get() + 3);
    gotchars(&nop);
}

/// Add one byte to `'showcmd'` for a partially matched mapping, and show the
/// key once all of its bytes are in.
pub(crate) fn add_byte_to_showcmd(byte: u8) {
    if !p_sc() || MSG_SILENT.get() != 0 {
        return;
    }
    if !SHOWCMD_PENDING.with_mut(|st| gotchars_add_byte(st, byte)) {
        return;
    }
    // A copy of the finished key: `add_to_showcmd` below can reach the
    // screen.
    let pending = SHOWCMD_PENDING.get();
    let buflen = pending.buflen;
    SHOWCMD_PENDING.with_mut(|st| st.buflen = 0);

    // Split the key into its modifier prefix and the key itself. The key
    // is read up to its first NUL, as upstream's string is.
    let key = &pending.buf[..buflen];
    let mut key = &key[..key.iter().position(|&b| b == 0).unwrap_or(key.len())];
    let mut modifiers = ModMask::NONE;
    if let [K_SPECIAL, KS_MODIFIER, bits, rest @ ..] = key {
        modifiers = ModMask::from_byte(*bits);
        key = rest;
    }

    let mut c = Key::NUL;
    if let Some(&first) = key.first() {
        c = match unescape_at(key).filter(|_| first >= 0x80) {
            Some((ch, used)) => {
                key = &key[used..];
                Key::from_code(char_at(&ch))
            }
            None => {
                key = &key[1..];
                Key::byte(first)
            }
        };
        // A special key is below every character, as its negative number was.
        if c <= Key::DEL {
            // Fold the modifiers into the key where that has a spelling,
            // which reads better: CTRL-A rather than <C-> then A.
            let mut left = modifiers;
            let merged = merge_modifiers(c, &mut left);
            if left.is_empty() {
                modifiers = ModMask::NONE;
                c = merged;
            }
        }
    }

    // TODO(zeertzjq): is there a more readable and yet compact
    // representation of modifiers and special keys?
    if !modifiers.is_empty() {
        add_to_showcmd(Key::byte(K_SPECIAL));
        add_to_showcmd(Key::byte(KS_MODIFIER));
        add_to_showcmd(Key::byte(modifiers.byte()));
    }
    if !c.is_nul() {
        add_to_showcmd(c);
    }
    for &byte in key {
        add_to_showcmd(Key::byte(byte));
    }
}
