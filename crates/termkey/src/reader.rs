//! libtermkey's core: the input buffer, the two drivers, and the translation
//! of a byte run into a key.
//!
//! Ported from libtermkey, Copyright (c) 2007-2011 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libtermkey-LICENSE.txt.

#![forbid(unsafe_code)]

use crate::driver_csi::{self, ESC};
use crate::driver_ti;
use crate::flags::{Canon, Flags};
use crate::key::{EventKind, Key, Modifiers, Read, Sym, UnknownCsi, Utf8};
use crate::raw::{Body, Peek, RawKey};
use crate::report::{Mouse, Position};
use crate::trie::KeyTrie;
use crate::utf8::{self, Decoded, UNICODE_INVALID};
use terminfo::Entry;

/// How much input is held before [`Reader::push_bytes`] starts refusing it.
const DEFAULT_BUFFER_SIZE: usize = 256;

/// The symbol each C0 control byte stands for, or `None` where it has none
/// and the Ctrl-letter reading applies instead.
///
/// Upstream registered these three at construction time into a per-instance
/// array, with room for a modifier mask and set that every registration left
/// at zero and nothing else ever wrote.
static C0_SYMS: [Option<Sym>; 32] = {
    let mut table = [None; 32];
    table[0x09] = Some(Sym::Tab);
    table[0x0d] = Some(Sym::Enter);
    table[0x1b] = Some(Sym::Escape);
    table
};

/// A key reader: bytes go in through [`Reader::push_bytes`], keys come out
/// of [`Reader::read`].
///
/// It owns no terminal. Whoever reads the terminal pushes what arrived, and
/// reads keys until the answer is no longer [`Read::Key`]; on
/// [`Read::Again`] it waits for more input for as long as it thinks a
/// sequence may take to arrive, and then asks [`Reader::read_forced`] what
/// the bytes spell as they stand.
///
/// ```
/// use termkey::{Flags, Key, Modifiers, Read, Reader, Sym};
///
/// let mut reader = Reader::new(Flags::UTF8);
/// reader.push_bytes(b"\x1b[1;5A\x1b");
///
/// let Read::Key(key) = reader.read() else {
///     panic!("a whole sequence was pushed");
/// };
/// assert!(matches!(key, Key::Sym { sym: Sym::Up, .. }));
/// assert_eq!(key.modifiers(), Modifiers::CTRL);
///
/// // A lone escape may be the Escape key or the start of a sequence.
/// assert_eq!(reader.read(), Read::Again);
/// let key = reader.read_forced().expect("the escape is still buffered");
/// assert!(matches!(key, Key::Sym { sym: Sym::Escape, .. }));
/// assert_eq!(reader.read(), Read::None);
/// ```
#[derive(Debug)]
pub struct Reader {
    flags: Flags,
    canon: Canon,
    /// The input buffer, its whole length usable.
    buffer: Vec<u8>,
    /// Where the unread input starts, and how much of it there is. The pair
    /// walks forward through `buffer` until a read compacts it.
    pub(crate) start: usize,
    pub(crate) count: usize,
    /// Bytes of an unrecognised control sequence held back so the key that
    /// reports them can borrow them, and discarded at the start of the next
    /// read.
    pub(crate) hightide: usize,
    /// The sequences the terminal's description names, which have first
    /// refusal of the input.
    pub(crate) keys: KeyTrie,
    /// The payload of the last control string read, which the key that
    /// reports it borrows.
    pub(crate) saved_string: Vec<u8>,
}

impl Reader {
    /// A reader that knows nothing of the terminal but what every terminal
    /// shares: the control sequences of ECMA-48 and xterm, and the kitty
    /// keyboard protocol.
    pub fn new(flags: Flags) -> Self {
        Self::build(flags, KeyTrie::default())
    }

    /// A reader for the terminal `entry` describes: the sequences its
    /// description gives the special keys are matched before the generic
    /// ones.
    pub fn for_terminal(entry: &Entry, flags: Flags) -> Self {
        Self::for_terminal_with(Some(entry), flags, |_, from_entry| {
            from_entry.map(<[u8]>::to_vec)
        })
    }

    /// A reader for the terminal `entry` describes -- `None` when nothing
    /// is known about it -- with the last word on each key capability left
    /// to `key_sequence`.
    ///
    /// `key_sequence` is asked once for every key capability the reader
    /// loads: it is given the capability's terminfo name (`key_backspace`,
    /// `key_sleft`, `key_f12`) and what the description holds for it, and
    /// answers the sequence to match, or `None` for none. That is where a
    /// program corrects a description it knows better than -- the erase
    /// character of the line discipline against `key_backspace`, say.
    ///
    /// Two rules of libtermkey's are kept: a shifted key (`key_sleft`) is
    /// only asked about when its unshifted one answered a sequence, and the
    /// function keys are asked in order until the first that answers none.
    pub fn for_terminal_with(
        entry: Option<&Entry>,
        flags: Flags,
        key_sequence: impl Fn(&str, Option<&[u8]>) -> Option<Vec<u8>>,
    ) -> Self {
        Self::build(flags, driver_ti::load(entry, &key_sequence))
    }

    fn build(flags: Flags, keys: KeyTrie) -> Self {
        let mut reader = Self {
            flags,
            canon: Canon::NONE,
            buffer: vec![0; DEFAULT_BUFFER_SIZE],
            start: 0,
            count: 0,
            hightide: 0,
            keys,
            saved_string: Vec::new(),
        };
        // The two spellings of "a space is a symbol, not a character" are
        // kept in step in both directions.
        if flags.contains(Flags::SPACESYMBOL) {
            reader.canon |= Canon::SPACESYMBOL;
        }
        reader
    }

    /// How the reader reads.
    pub fn flags(&self) -> Flags {
        self.flags
    }

    /// Which spellings the reader prefers.
    pub fn canon(&self) -> Canon {
        self.canon
    }

    /// Say which spellings the reader prefers. [`Canon::SPACESYMBOL`] and
    /// [`Flags::SPACESYMBOL`] are one switch, so this sets that flag too.
    pub fn set_canon(&mut self, canon: Canon) {
        self.canon = canon;
        self.flags = if canon.contains(Canon::SPACESYMBOL) {
            self.flags.with(Flags::SPACESYMBOL)
        } else {
            self.flags.without(Flags::SPACESYMBOL)
        };
    }

    /// How many bytes the input buffer holds.
    pub fn buffer_size(&self) -> usize {
        self.buffer.len()
    }

    /// Resize the input buffer, keeping what is in it.
    ///
    /// # Panics
    /// A later read panics if the buffer was shrunk below what it holds
    /// ([`Reader::buffer_size`] less [`Reader::buffer_remaining`]).
    pub fn set_buffer_size(&mut self, size: usize) {
        self.buffer.resize(size, 0);
    }

    /// How much more input the buffer can take.
    pub fn buffer_remaining(&self) -> usize {
        self.buffer.len() - self.count
    }

    /// Does the unread input start with a DCS/OSC/APC string whose content
    /// starts with a digit? That is what a terminal's answer to a query
    /// looks like (`ESC ] 52;c;…`, `ESC P 1+r…`), and not `<M-P>`, `<M-]>`
    /// or `<M-_>`.
    pub fn response_pending(&self) -> bool {
        matches!(
            self.buffered(),
            [ESC, b'P' | b']' | b'_', digit, ..] if digit.is_ascii_digit()
        )
    }

    /// The input that has been pushed in and not yet read out.
    pub(crate) fn buffered(&self) -> &[u8] {
        &self.buffer[self.start..self.start + self.count]
    }

    /// Consume `count` bytes of input.
    fn eat_bytes(&mut self, count: usize) {
        if count >= self.count {
            self.start = 0;
            self.count = 0;
        } else {
            self.start += count;
            self.count -= count;
        }
    }

    /// Hand more input to the reader. Answers how much of it was taken --
    /// all of it, or as much as the buffer had room for.
    pub fn push_bytes(&mut self, bytes: &[u8]) -> usize {
        if self.start != 0 {
            // Slide what is left of the previous read back to the front.
            let (start, count) = (self.start, self.count);
            self.buffer.copy_within(start..start + count, 0);
            self.start = 0;
        }
        let taken = bytes.len().min(self.buffer.len() - self.count);
        let count = self.count;
        self.buffer[count..count + taken].copy_from_slice(&bytes[..taken]);
        self.count += taken;
        taken
    }

    /// Read the next key, consuming it.
    ///
    /// [`Read::Again`] means the input ends inside a sequence that could
    /// still grow: nothing is consumed, and the caller either pushes more
    /// and reads again or settles it with [`Reader::read_forced`].
    pub fn read(&mut self) -> Read<'_> {
        let mut key = RawKey::new();
        match self.peek_key(&mut key, false) {
            Peek::Key(len) => {
                self.eat_bytes(len);
                Read::Key(self.surface(&key))
            }
            Peek::Again => Read::Again,
            Peek::None => Read::None,
        }
    }

    /// [`Reader::read`], taking a sequence that could still grow as
    /// complete: a lone escape is the Escape key, `ESC [` is Alt-[, half a
    /// UTF-8 character is U+FFFD. `None` only when no input is buffered.
    pub fn read_forced(&mut self) -> Option<Key<'_>> {
        let mut key = RawKey::new();
        match self.peek_key(&mut key, true) {
            Peek::Key(len) => {
                self.eat_bytes(len);
                Some(self.surface(&key))
            }
            // Nothing a forced read reaches asks for more input.
            Peek::Again | Peek::None => None,
        }
    }

    /// The key a finished read hands out, borrowing what `key` only points
    /// at: the saved control string, or the held-back tail of a control
    /// sequence.
    fn surface(&self, key: &RawKey) -> Key<'_> {
        let modifiers = Modifiers::from_bits(key.modifiers);
        let event = key.event;
        match key.body {
            Body::Char { codepoint, utf8 } => Key::Char {
                codepoint,
                utf8,
                modifiers,
                event,
            },
            Body::Function(number) => Key::Function {
                number,
                modifiers,
                event,
            },
            Body::Sym(sym) => Key::Sym {
                sym,
                modifiers,
                event,
            },
            Body::Mouse(ref report) => {
                let (event, button) = report.decode();
                Key::Mouse {
                    event,
                    button,
                    line: report.position.line,
                    col: report.position.col,
                    modifiers,
                }
            }
            Body::Position(Position { line, col }) => Key::Position { line, col },
            Body::Mode(ref report) => Key::ModeReport {
                initial: report.initial,
                mode: report.mode,
                value: report.value,
            },
            Body::Dcs => Key::Dcs(self.control_string()),
            Body::Osc => Key::Osc(self.control_string()),
            Body::Apc => Key::Apc(self.control_string()),
            Body::UnknownCsi => {
                // The sequence is still sitting at the head of the buffer:
                // the read consumed only its introducer and parked the rest
                // under `hightide`, which the next read discards.
                let tail = &self.buffered()[..self.hightide.min(self.count)];
                Key::UnknownCsi(
                    UnknownCsi::parse(tail, modifiers, event)
                        .expect("the CSI driver parsed this sequence to report it"),
                )
            }
        }
    }

    /// The saved control string up to its first NUL, as upstream's C string
    /// ended there.
    fn control_string(&self) -> &[u8] {
        let saved = &self.saved_string;
        saved.split(|&byte| byte == 0).next().unwrap_or(saved)
    }

    /// Turn a codepoint into a key, applying the C0 and C1 readings.
    pub(crate) fn emit_codepoint(&self, codepoint: i32, key: &mut RawKey) {
        let ctrl = Modifiers::CTRL.bits();
        let interpret = !self.flags.contains(Flags::NOINTERPRET);
        let no_bytes = Utf8::default();
        if codepoint == 0 {
            // NUL is Ctrl-Space, which has no character of its own.
            key.body = Body::Sym(Sym::Space);
            key.modifiers = ctrl;
        } else if let Some(c0) = usize::try_from(codepoint)
            .ok()
            .filter(|&c0| c0 < C0_SYMS.len() && !self.flags.contains(Flags::KEEPC0))
        {
            // Upstream asked only whether the codepoint was below 0x20 and
            // indexed its table with a negative one, which a terminal can
            // send (`CSI 0 ^A u`); that is a character like any other, if
            // not one of Unicode's, and falls through to the last arm.
            match C0_SYMS[c0].filter(|_| interpret) {
                Some(sym) => {
                    key.body = Body::Sym(sym);
                    key.modifiers = 0;
                }
                None => {
                    // Ctrl-letter: C0 codes map onto '@' through '_', but
                    // the lower-case letter is the friendlier name for A-Z.
                    let upper = codepoint + 0x40;
                    let base = if (i32::from(b'A')..=i32::from(b'Z')).contains(&upper) {
                        0x60
                    } else {
                        0x40
                    };
                    key.set_char(codepoint + base, no_bytes);
                    key.modifiers = ctrl;
                }
            }
        } else if codepoint == 0x7f && interpret {
            key.body = Body::Sym(Sym::Del);
            key.modifiers = 0;
        } else if (0x80..0xa0).contains(&codepoint) {
            // The C1 controls are Alt-Ctrl-letter.
            key.set_char(codepoint - 0x40, no_bytes);
            key.modifiers = (Modifiers::CTRL | Modifiers::ALT).bits();
        } else {
            key.set_char(codepoint, no_bytes);
        }
        self.canonicalise(key);
        if let Body::Char { codepoint, utf8 } = &mut key.body {
            *utf8 = spelling(*codepoint);
        }
    }

    /// Apply the consumer's preferences about which of two equivalent
    /// spellings a key gets: space as a symbol or a character, and DEL as
    /// backspace.
    fn canonicalise(&self, key: &mut RawKey) {
        if self.canon.contains(Canon::SPACESYMBOL) {
            if matches!(
                key.body,
                Body::Char {
                    codepoint: 0x20,
                    ..
                }
            ) {
                key.body = Body::Sym(Sym::Space);
            }
        } else if key.body == Body::Sym(Sym::Space) {
            key.body = Body::Char {
                codepoint: 0x20,
                utf8: spelling(0x20),
            };
        }
        if self.canon.contains(Canon::DELBS) && key.body == Body::Sym(Sym::Del) {
            key.body = Body::Sym(Sym::Backspace);
        }
    }

    /// Read the next key without consuming it. `force` means "decide now":
    /// a sequence that could still grow is taken as complete instead of
    /// waiting.
    fn peek_key(&mut self, key: &mut RawKey, force: bool) -> Peek {
        key.event = EventKind::Press;
        if self.hightide != 0 {
            // The tail of an unrecognised control sequence, held back for
            // the key that reported it.
            self.start += self.hightide;
            self.count -= self.hightide;
            self.hightide = 0;
        }
        let mut again = false;
        // The terminfo driver has first refusal (its sequences come from the
        // terminal's own description), then the CSI driver's generic
        // parsing.
        for probe in 0..2 {
            let found = if probe == 0 {
                driver_ti::peek_key(self, key, force)
            } else {
                driver_csi::peek_key(self, key, force)
            };
            match found {
                Peek::Key(_) => {
                    // Reclaim the front half of the buffer once reads have
                    // walked past its midpoint, so a long run does not push
                    // the start off the end. Only worth doing when a key
                    // was actually consumed.
                    let halfsize = self.buffer.len() / 2;
                    if self.start > halfsize {
                        self.buffer.copy_within(halfsize..halfsize * 2, 0);
                        self.start -= halfsize;
                    }
                    return found;
                }
                Peek::Again => again |= !force,
                Peek::None => {}
            }
        }
        if again {
            return Peek::Again;
        }
        self.peek_simple(key, force)
    }

    /// Whatever neither driver claimed: a plain character, or an escape
    /// prefix that makes the key after it an Alt- key (unless that key is a
    /// repeat or release, or a terminal response).
    fn peek_simple(&mut self, key: &mut RawKey, force: bool) -> Peek {
        if self.count == 0 {
            return Peek::None;
        }
        let first = self.buffered()[0];
        if first == ESC {
            if self.count == 1 {
                if !force {
                    return Peek::Again;
                }
                // Nothing followed it, so it was the escape key itself.
                self.emit_codepoint(i32::from(first), key);
                return Peek::Key(1);
            }
            // Read what follows as its own key, then add the Alt modifier.
            self.start += 1;
            self.count -= 1;
            let found = self.peek_key(key, force);
            self.start -= 1;
            self.count += 1;
            return match found {
                Peek::Key(_)
                    if matches!(key.event, EventKind::Repeat | EventKind::Release)
                        || matches!(key.body, Body::Dcs | Body::Osc | Body::Apc) =>
                {
                    // A repeat or release carries its modifiers in its own
                    // escape sequence, and a DCS/OSC/APC string (a terminal
                    // response) is not a key, so the escape before it
                    // cannot be its Alt: it was the escape key, pressed on
                    // its own.
                    key.event = EventKind::Press;
                    // Whatever that key parked for itself is not this
                    // key's: the sequence is still unread, whole.
                    self.hightide = 0;
                    self.emit_codepoint(i32::from(first), key);
                    Peek::Key(1)
                }
                Peek::Key(len) => {
                    key.modifiers |= Modifiers::ALT.bits();
                    Peek::Key(len + 1)
                }
                other => other,
            };
        }
        if first < 0xa0 {
            self.emit_codepoint(i32::from(first), key);
            return Peek::Key(1);
        }
        if self.flags.contains(Flags::UTF8) {
            let bytes = self.buffered();
            let (codepoint, found) = match utf8::decode(bytes) {
                Decoded::Char { codepoint, len } => (codepoint, Peek::Key(len)),
                // Out of patience: take what there is as one bad character.
                Decoded::Incomplete if force => (UNICODE_INVALID, Peek::Key(bytes.len())),
                Decoded::Incomplete => return Peek::Again,
            };
            self.emit_codepoint(codepoint, key);
            return found;
        }
        // No UTF-8: every byte is its own character.
        key.set_char(i32::from(first), Utf8::from_byte(first));
        Peek::Key(1)
    }

    /// Decode an X10 mouse report: three bytes of button-and-modifiers,
    /// column and line, each offset by a space so they stay printable.
    pub(crate) fn peek_mouse(&self, key: &mut RawKey) -> Peek {
        let &[code, col, line, ..] = self.buffered() else {
            return Peek::Again;
        };
        let (code, modifiers) = Mouse::split_code(code.wrapping_sub(0x20));
        key.body = Body::Mouse(Mouse {
            code,
            position: Position::new(
                i32::from(col.wrapping_sub(0x20)),
                i32::from(line.wrapping_sub(0x20)),
            ),
            sgr_release: false,
        });
        key.modifiers = modifiers;
        Peek::Key(3)
    }
}

/// A character key's bytes, up to the first NUL among them: upstream kept
/// them as a C string. Only a codepoint no terminal should send -- a
/// negative one whose low byte is zero -- has one.
fn spelling(codepoint: i32) -> Utf8 {
    Utf8::encode(codepoint).until_nul()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(reader: &mut Reader, bytes: &[u8]) -> Vec<String> {
        assert_eq!(reader.push_bytes(bytes), bytes.len());
        let mut keys = Vec::new();
        while let Some(key) = reader.read_forced() {
            keys.push(
                String::from_utf8_lossy(&key.format(crate::Format::WRAPBRACKET)).into_owned(),
            );
        }
        keys
    }

    #[test]
    fn the_c0_controls_read_three_ways() {
        let mut interpreted = Reader::new(Flags::NONE);
        assert_eq!(
            read(&mut interpreted, b"\x09\x0d\x01\x7f"),
            ["<Tab>", "<Enter>", "<C-a>", "<DEL>"]
        );
        let mut literal = Reader::new(Flags::NOINTERPRET);
        assert_eq!(
            read(&mut literal, b"\x09\x0d\x1c\x7f"),
            ["<C-i>", "<C-m>", "<C-\\>", "\x7f"]
        );
        let mut kept = Reader::new(Flags::KEEPC0);
        assert_eq!(read(&mut kept, b"\x09\x01"), ["\x09", "\x01"]);
    }

    #[test]
    fn the_c1_controls_are_alt_ctrl_letters() {
        let mut reader = Reader::new(Flags::NONE);
        assert_eq!(read(&mut reader, b"\x81"), ["<A-C-A>"]);
    }

    #[test]
    fn an_escape_before_a_key_is_its_alt() {
        let mut reader = Reader::new(Flags::NONE);
        assert_eq!(
            read(&mut reader, b"\x1ba\x1b\x1b[A\x1b"),
            ["<A-a>", "<A-Up>", "<Escape>"]
        );
    }

    #[test]
    fn an_escape_before_a_release_is_the_escape_key() {
        let mut reader = Reader::new(Flags::NONE);
        assert_eq!(reader.push_bytes(b"\x1b\x1b[97;1:3u"), 10);
        let Read::Key(key) = reader.read() else {
            panic!("a whole sequence");
        };
        assert!(matches!(
            key,
            Key::Sym {
                sym: Sym::Escape,
                ..
            }
        ));
        assert_eq!(key.event(), EventKind::Press);
        let Read::Key(key) = reader.read() else {
            panic!("the release is still there");
        };
        assert_eq!(key.as_char(), Some('a'));
        assert_eq!(key.event(), EventKind::Release);
    }

    #[test]
    fn an_escape_before_a_response_is_the_escape_key() {
        let mut reader = Reader::new(Flags::NONE);
        let bytes = b"\x1b\x1bP1$r0m\x1b\\";
        assert_eq!(reader.push_bytes(bytes), bytes.len());
        let Read::Key(key) = reader.read() else {
            panic!("a whole sequence");
        };
        assert!(matches!(
            key,
            Key::Sym {
                sym: Sym::Escape,
                ..
            }
        ));
        let Read::Key(key) = reader.read() else {
            panic!("the response is still there");
        };
        assert!(matches!(key, Key::Dcs(b"1$r0m")));
        assert_eq!(key.modifiers(), Modifiers::NONE);
    }

    #[test]
    fn a_response_is_pending_by_its_first_digit() {
        let mut reader = Reader::new(Flags::NONE);
        reader.push_bytes(b"\x1b]11;rgb:");
        assert!(reader.response_pending());
        let mut reader = Reader::new(Flags::NONE);
        reader.push_bytes(b"\x1b]a");
        assert!(!reader.response_pending());
        let mut reader = Reader::new(Flags::NONE);
        reader.push_bytes(b"\x1bP");
        assert!(!reader.response_pending());
    }

    #[test]
    fn a_codepoint_no_table_holds_is_a_character() {
        // `CSI 0 ^A u`: the control byte stays in the parameter and takes
        // it below zero. Upstream indexed its C0 table with that.
        let mut reader = Reader::new(Flags::NONE);
        assert_eq!(reader.push_bytes(b"\x1b[0\x01u"), 5);
        let Read::Key(Key::Char { codepoint, .. }) = reader.read() else {
            panic!("a character key");
        };
        assert_eq!(codepoint, 1 - 48);
    }

    #[test]
    fn a_full_buffer_takes_what_fits() {
        let mut reader = Reader::new(Flags::NONE);
        reader.set_buffer_size(4);
        assert_eq!(reader.push_bytes(b"abcdef"), 4);
        assert_eq!(reader.buffer_remaining(), 0);
        assert_eq!(reader.push_bytes(b"x"), 0);
        assert_eq!(read(&mut reader, b""), ["a", "b", "c", "d"]);
    }

    #[test]
    fn half_a_character_is_the_replacement_once_forced() {
        let mut reader = Reader::new(Flags::UTF8);
        reader.push_bytes(b"\xe2\x82");
        assert_eq!(reader.read(), Read::Again);
        let key = reader.read_forced().expect("the bytes are buffered");
        assert_eq!(key.as_char(), Some('\u{fffd}'));
        assert_eq!(reader.read_forced(), None);
    }

    #[test]
    fn without_utf8_a_high_byte_is_its_own_character() {
        let mut reader = Reader::new(Flags::NONE);
        reader.push_bytes(b"\xe9");
        let Read::Key(Key::Char {
            codepoint, utf8, ..
        }) = reader.read()
        else {
            panic!("a character key");
        };
        assert_eq!(codepoint, 0xe9);
        assert_eq!(utf8.as_bytes(), b"\xe9");
    }
}
