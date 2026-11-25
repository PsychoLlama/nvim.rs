//! [`replace_termcodes`]: a whole string of `<>` notation, as a mapping
//! writes it, into key bytes.

#![forbid(unsafe_code)]

use unicode::cluster_len;

use crate::Key;
use crate::encoding::{K_SPECIAL, KE_FILLER, KS_EXTRA, KS_SPECIAL, KsBytes};
use crate::extra::KE_SNR;
use crate::host::Host;
use crate::notation::{NotationError, ParseFlags, parse_key};

crate::flags::flag_set! {
    /// How [`replace_termcodes`] reads its text.
    pub struct ReplaceFlags: u8;

    /// The text is the left-hand side of a mapping, so a trailing CTRL-V
    /// (or backslash, under [`Self::BACKSLASH`]) is kept rather than
    /// dropped.
    const FROM_PART = 1;
    /// Translate `<lt>` as well; without it a literal `<lt>` is passed
    /// through, for a later pass to read.
    const DO_LT = 2;
    /// Do not accept `<key>` notation at all: only CTRL-V and the
    /// `K_SPECIAL` escaping are done.
    const NO_SPECIAL = 4;
    /// Keep `<C-H>` as a key code with a modifier instead of folding it
    /// to 0x08.
    const NO_SIMPLIFY = 8;
    /// A backslash quotes the next character, as CTRL-V does. This is Vim
    /// with `B` taken out of 'cpoptions'; with the default options a
    /// backslash is an ordinary character.
    const BACKSLASH = 16;
}

/// What [`replace_termcodes`] made of a text.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Replaced {
    /// The key bytes.
    pub bytes: Vec<u8>,
    /// Whether a Ctrl modifier was folded into a key somewhere (`<C-H>`
    /// to 0x08), so that a caller can keep the unsimplified spelling as
    /// well: [`ReplaceFlags::NO_SIMPLIFY`] gives it.
    pub simplified: bool,
    /// What the notation refused, in the order it was met. The names
    /// concerned were left in [`bytes`](Replaced::bytes) as text.
    pub errors: Vec<NotationError>,
}

/// Encode a text written in `<>` notation into key bytes. (This does *not*
/// process raw terminal escape sequences, despite the legacy "termcode"
/// name.)
///
/// Parses `<C-Up>`, `<CR>`, `<Esc>`, `<F1>`, `<Leader>`, `<SID>` and the
/// rest, and emits the `K_SPECIAL` byte sequences for them; a literal
/// `K_SPECIAL` byte in the text is escaped as `K_SPECIAL KS_SPECIAL
/// KE_FILLER`. This is how both sides of a mapping, the right-hand side of
/// a menu and the input of `feedkeys()` are read.
///
/// - CTRL-V takes the next character literally and is removed.
/// - `<Leader>` and `<LocalLeader>` become what the host says they are, or
///   a backslash.
/// - `<SID>` becomes `<SNR>` and the host's script number and an
///   underscore, which is how a script-local function's name is spelled.
/// - A name that is no key stays as text. So does one that is an error
///   (`<SID>` with no script, `<Char-x>`): the translation carries on and
///   reports it in [`Replaced::errors`].
///
/// ```
/// use keys::{PlainHost, ReplaceFlags, replace_termcodes};
///
/// let host = PlainHost::new();
/// let keys = replace_termcodes(b":w<CR><C-Left><M-x>", ReplaceFlags::NONE, &host);
/// assert_eq!(keys.bytes, b":w\r\x80\xfdU\x80\xfc\x08x");
///
/// // Not a key: text.
/// assert_eq!(replace_termcodes(b"<Foo>", ReplaceFlags::NONE, &host).bytes, b"<Foo>");
/// ```
pub fn replace_termcodes(text: &[u8], flags: ReplaceFlags, host: &impl Host) -> Replaced {
    let mut errors = Vec::new();
    let (bytes, simplified) = replace_termcodes_with(text, flags, None, host, |e| errors.push(e))
        .expect("an unbounded translation always answers");
    Replaced {
        bytes,
        simplified,
        errors,
    }
}

/// [`replace_termcodes`] for a caller with a say in how it runs: the bytes
/// and whether a Ctrl modifier was folded into a key
/// ([`Replaced::simplified`]).
///
/// `on_error` is told of each error at the moment the translation meets
/// it, before anything further is asked of `host`.
///
/// `room` is the size of a fixed buffer the translation is headed for
/// (Vim reads a mapping's left-hand side into 128 bytes): the answer is
/// `None` when a step would start with fewer than 64 bytes of it free,
/// which is Vim's test. With no `room` the answer is never `None`.
pub fn replace_termcodes_with(
    text: &[u8],
    flags: ReplaceFlags,
    room: Option<usize>,
    host: &impl Host,
    mut on_error: impl FnMut(NotationError),
) -> Option<(Vec<u8>, bool)> {
    let at = |i: usize| text.get(i).copied().unwrap_or(0);
    // How many bytes past `i` the last one is -- the C's `end - src`.
    let gap = |i: usize| text.len().saturating_sub(i + 1);
    let opens = |i: usize, lit: &[u8]| {
        text.get(i..i + lit.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(lit))
    };
    let do_backslash = flags.has(ReplaceFlags::BACKSLASH);
    let do_special = !flags.has(ReplaceFlags::NO_SPECIAL);
    let mut out: Vec<u8> = Vec::with_capacity(room.unwrap_or(text.len() * 6 + 1));
    let mut simplified = false;

    let mut src = 0;
    while src < text.len() {
        if room.is_some_and(|room| out.len() + 64 > room) {
            return None;
        }
        // Check for special <> keycodes, like "<C-S-LeftMouse>". Every name
        // below opens with a `<`, so nothing else needs the comparisons.
        let opens_name = at(src) == b'<';
        if do_special
            && opens_name
            && (flags.has(ReplaceFlags::DO_LT)
                || (gap(src) >= 3 && text.get(src..src + 4) != Some(b"<lt>")))
        {
            // <SID>Func becomes K_SNR <script-nr> _Func, which is how a
            // script-local function's name is spelled.
            if gap(src) >= 4 && opens(src, b"<SID>") {
                match host.script_id() {
                    None => on_error(NotationError::SidOutsideScript),
                    Some(sid) => {
                        src += 5;
                        out.extend_from_slice(&[K_SPECIAL, KS_EXTRA, KE_SNR]);
                        out.extend_from_slice(sid.to_string().as_bytes());
                        out.push(b'_');
                        continue;
                    }
                }
            }

            let how = ParseFlags::KEYCODE
                | ParseFlags::SIMPLIFY.when(!flags.has(ReplaceFlags::NO_SIMPLIFY));
            match parse_key(&text[src..], how) {
                Ok(Some(found)) => {
                    out.extend_from_slice(found.encode(KsBytes::Escaped).as_bytes());
                    simplified |= found.simplified;
                    src += found.len;
                    continue;
                }
                Ok(None) => {}
                Err(error) => on_error(error),
            }
        }

        if do_special && opens_name {
            // <Leader> and <LocalLeader> take the value of "mapleader" and
            // "maplocalleader"; a backslash stands in when either is unset.
            let (len, value) = if gap(src) >= 7 && opens(src, b"<Leader>") {
                (8, host.leader())
            } else if gap(src) >= 12 && opens(src, b"<LocalLeader>") {
                (13, host.local_leader())
            } else {
                (0, None)
            };
            if len != 0 {
                // Up to 8 * 6 characters of "mapleader" are allowed.
                let leader: &[u8] = match &value {
                    Some(value) if !value.is_empty() && value.len() <= 8 * 6 => value,
                    _ => b"\\",
                };
                out.extend_from_slice(leader);
                src += len;
                continue;
            }
        }

        // Remove CTRL-V and take the next character literally. On the "from"
        // side a trailing CTRL-V is kept, on the "to" side it is dropped, so
        // that ":map xx ^V" maps xx to nothing. Without 'B' in 'cpoptions' a
        // backslash does the same job.
        let quoted = at(src);
        if Key::byte(quoted) == Key::CTRL_V || (do_backslash && quoted == b'\\') {
            src += 1;
            if src >= text.len() {
                if flags.has(ReplaceFlags::FROM_PART) {
                    out.push(quoted);
                }
                break;
            }
        }

        // Copy one whole character, hiding a literal K_SPECIAL byte. A NUL
        // is a byte of its own, copied like any other.
        let len = cluster_len(&text[src..]);
        for &byte in &text[src..src + len] {
            if byte == K_SPECIAL {
                out.extend_from_slice(&[K_SPECIAL, KS_SPECIAL, KE_FILLER]);
            } else {
                out.push(byte);
            }
        }
        src += len;
    }
    Some((out, simplified))
}
