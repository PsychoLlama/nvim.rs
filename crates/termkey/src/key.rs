#![forbid(unsafe_code)]

//! What a read answers: a key, and the pieces a key is made of.
//!
//! These are libtermkey's public types, Copyright (c) 2007-2011 Paul Evans,
//! under the MIT license; the notice is reproduced in
//! licenses/libtermkey-LICENSE.txt. libtermkey's key is one record -- a
//! type tag, a union read according to it, modifiers, an event -- that
//! `termkey_interpret_*` decode after the fact; here each kind of key is a
//! variant carrying what it has, already decoded.

use crate::csi::{self, CsiSeq};
use crate::flags::Format;
use crate::utf8::{self, UTF8_MAX_BYTES};
use crate::{format, keynames};
use core::ops::{BitOr, BitOrAssign};

/// What [`Reader::read`](crate::Reader::read) found at the head of its
/// input.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Read<'a> {
    /// A whole key, which has been consumed.
    Key(Key<'a>),
    /// The beginning of a sequence that more input could still complete --
    /// or that is all there is, which only time tells. Nothing was consumed:
    /// push more bytes and read again, or stop waiting with
    /// [`Reader::read_forced`](crate::Reader::read_forced).
    Again,
    /// No input is buffered.
    None,
}

/// One thing the terminal sent: a keypress, a mouse event, or an answer to
/// something the program asked it.
///
/// The control strings and [`Key::UnknownCsi`] borrow the reader's buffer,
/// which is why a key is read, used and let go before the next read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key<'a> {
    /// A character key.
    Char {
        /// The character, as the number the terminal sent. Usually a
        /// Unicode scalar value ([`Key::as_char`]), but a terminal can send
        /// any number in a `CSI u` sequence and it is passed on as sent.
        codepoint: i32,
        /// The character's bytes: UTF-8 (in the lenient six-byte form, for
        /// a number past U+10FFFF), or the one raw byte of a reader that
        /// was not asked to decode UTF-8.
        utf8: Utf8,
        modifiers: Modifiers,
        event: EventKind,
    },
    /// A numbered function key: `F1` is 1.
    Function {
        number: u8,
        modifiers: Modifiers,
        event: EventKind,
    },
    /// A key with a name instead of a character.
    Sym {
        sym: Sym,
        modifiers: Modifiers,
        event: EventKind,
    },
    /// A mouse report, in any of the X10, rxvt and SGR encodings.
    Mouse {
        event: MouseEvent,
        /// 1 to 3 for left, middle and right, 4 to 7 for the wheel, 8 and 9
        /// for the first two extra buttons; 0 when the report names none,
        /// as an X10 release does not.
        button: u8,
        /// Counted from 1, as the terminal counts.
        line: u16,
        /// Counted from 1.
        col: u16,
        modifiers: Modifiers,
    },
    /// A cursor position report (`CSI ? line ; col R`).
    Position { line: u16, col: u16 },
    /// A mode report (DECRPM, `CSI [?] mode ; value $ y`).
    ModeReport {
        /// `b'?'` for a DEC private mode, 0 for an ANSI one.
        initial: u8,
        mode: u16,
        value: u8,
    },
    /// A device control string's payload, without its introducer and
    /// terminator -- and up to its first NUL, where upstream's C string
    /// ended.
    Dcs(&'a [u8]),
    /// An operating system command's payload, likewise.
    Osc(&'a [u8]),
    /// An application program command's payload, likewise.
    Apc(&'a [u8]),
    /// A complete control sequence that names no key or report this crate
    /// knows: the program's to interpret.
    UnknownCsi(UnknownCsi<'a>),
}

impl Key<'_> {
    /// The modifiers held with the key; none for a report or a control
    /// string, which has no notion of them.
    pub fn modifiers(&self) -> Modifiers {
        match *self {
            Key::Char { modifiers, .. }
            | Key::Function { modifiers, .. }
            | Key::Sym { modifiers, .. }
            | Key::Mouse { modifiers, .. } => modifiers,
            Key::UnknownCsi(csi) => csi.modifiers(),
            _ => Modifiers::NONE,
        }
    }

    /// Whether the key went down, repeated or came up. Only a terminal
    /// speaking the kitty keyboard protocol says; everything else is a
    /// press.
    pub fn event(&self) -> EventKind {
        match *self {
            Key::Char { event, .. } | Key::Function { event, .. } | Key::Sym { event, .. } => event,
            Key::UnknownCsi(csi) => csi.event(),
            _ => EventKind::Press,
        }
    }

    /// The character of a [`Key::Char`] whose codepoint is one.
    pub fn as_char(&self) -> Option<char> {
        match *self {
            Key::Char { codepoint, .. } => u32::try_from(codepoint).ok().and_then(char::from_u32),
            _ => None,
        }
    }

    /// Spell the key as text (`termkey_strfkey`): its modifiers, then its
    /// character, name or description, as `format` asks.
    ///
    /// The answer is bytes because a character key is spelled with its own
    /// bytes, which need not be valid UTF-8.
    ///
    /// ```
    /// use termkey::{EventKind, Format, Key, Modifiers, Sym};
    ///
    /// let key = Key::Sym {
    ///     sym: Sym::PageUp,
    ///     modifiers: Modifiers::CTRL | Modifiers::ALT,
    ///     event: EventKind::Press,
    /// };
    /// assert_eq!(key.format(Format::NONE), b"A-C-PageUp");
    /// assert_eq!(
    ///     key.format(Format::WRAPBRACKET | Format::ALTISMETA),
    ///     b"<M-C-PageUp>"
    /// );
    /// assert_eq!(
    ///     key.format(Format::LONGMOD | Format::LOWERSPACE),
    ///     b"Alt-Ctrl-page up"
    /// );
    /// ```
    pub fn format(&self, format: Format) -> Vec<u8> {
        format::render(self, format)
    }
}

/// The modifier keys held with a key.
///
/// libtermkey names three. A terminal speaking the kitty keyboard protocol
/// sends more in the same field (super is 8, hyper 16, meta 32, ...), and
/// those bits are passed through unnamed: [`Modifiers::bits`] reads them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub struct Modifiers(i32);

impl Modifiers {
    /// No modifier.
    pub const NONE: Self = Self(0);
    pub const SHIFT: Self = Self(1);
    pub const ALT: Self = Self(2);
    pub const CTRL: Self = Self(4);

    /// The modifiers as the bit set the terminal sent.
    pub const fn from_bits(bits: i32) -> Self {
        Self(bits)
    }

    /// The bit set: 1 for shift, 2 for alt, 4 for control, and whatever
    /// else the terminal sent above them.
    pub const fn bits(self) -> i32 {
        self.0
    }

    /// Are all of `other`'s modifiers among these?
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Does any of `other`'s modifiers appear among these?
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    /// Is no modifier held?
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for Modifiers {
    type Output = Self;

    fn bitor(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOrAssign for Modifiers {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// What happened to a key, where the terminal says (the kitty keyboard
/// protocol's event sub-parameter).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
pub enum EventKind {
    #[default]
    Press,
    Repeat,
    Release,
    /// The terminal named an event this crate has no reading of. A key
    /// sequence that does is not read as a key, so only a
    /// [`Key::UnknownCsi`] ever carries this.
    Unknown,
}

/// What a mouse report reports.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MouseEvent {
    /// A button code this crate has no reading of.
    Unknown,
    Press,
    Drag,
    Release,
}

impl MouseEvent {
    /// The event's name, as [`Key::format`] spells it.
    pub const fn name(self) -> &'static str {
        match self {
            MouseEvent::Unknown => "Unknown",
            MouseEvent::Press => "Press",
            MouseEvent::Drag => "Drag",
            MouseEvent::Release => "Release",
        }
    }
}

macro_rules! syms {
    ($($sym:ident,)*) => {
        /// A key with a name: libtermkey's symbols, under its names for
        /// them.
        ///
        /// Not every one can come out of a read -- the run from
        /// [`Sym::Cancel`] to [`Sym::Save`] is in the list for terminfo
        /// keys nothing here loads -- but each has its name.
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum Sym {
            $($sym,)*
        }

        impl Sym {
            /// Every symbol, in libtermkey's order.
            pub const ALL: &'static [Sym] = &[$(Sym::$sym,)*];
        }
    };
}

syms! {
    Backspace, Tab, Enter, Escape, Space, Del, Up, Down, Left, Right, Begin, Find, Insert,
    Delete, Select, PageUp, PageDown, Home, End, Cancel, Clear, Close, Command, Copy, Exit,
    Help, Mark, Message, Move, Open, Options, Print, Redo, Reference, Refresh, Replace, Restart,
    Resume, Save, Suspend, Undo, Kp0, Kp1, Kp2, Kp3, Kp4, Kp5, Kp6, Kp7, Kp8, Kp9, KpEnter,
    KpPlus, KpMinus, KpMult, KpDiv, KpComma, KpPeriod, KpEquals,
}

impl Sym {
    /// The symbol's name as libtermkey spells it: `PageUp`, `KPEnter`,
    /// `DEL`.
    pub fn name(self) -> &'static str {
        keynames::name(self)
    }

    /// Where the symbol sits in [`Sym::ALL`].
    pub(crate) const fn index(self) -> usize {
        self as usize
    }
}

/// A character key's bytes: up to six, held in the key.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Utf8 {
    bytes: [u8; UTF8_MAX_BYTES],
    len: u8,
}

impl Utf8 {
    /// The encoding of `codepoint`, in the lenient form that spells any
    /// number in up to six bytes.
    pub fn encode(codepoint: i32) -> Self {
        let (bytes, len) = utf8::encode(codepoint);
        Self {
            bytes,
            len: u8::try_from(len).expect("an encoding is at most six bytes"),
        }
    }

    /// One raw byte, for a reader that does not decode UTF-8.
    pub(crate) fn from_byte(byte: u8) -> Self {
        let mut bytes = [0; UTF8_MAX_BYTES];
        bytes[0] = byte;
        Self { bytes, len: 1 }
    }

    /// These bytes up to the first NUL among them.
    pub(crate) fn until_nul(self) -> Self {
        let len = self
            .as_bytes()
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(self.as_bytes().len());
        let mut bytes = [0; UTF8_MAX_BYTES];
        bytes[..len].copy_from_slice(&self.bytes[..len]);
        Self {
            bytes,
            len: u8::try_from(len).expect("at most six bytes"),
        }
    }

    /// The bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    /// Whether there are none: a key built by hand, whose bytes
    /// [`Key::format`] derives from its codepoint.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl core::fmt::Debug for Utf8 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Utf8({:?})", self.as_bytes().escape_ascii().to_string())
    }
}

/// A control sequence nothing in this crate recognises, for the program to
/// read: `CSI`, an optional private-use marker, parameters, an optional
/// intermediate byte and the final byte.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UnknownCsi<'a> {
    /// The sequence after its introducer, final byte included.
    bytes: &'a [u8],
    command: u32,
    modifiers: Modifiers,
    event: EventKind,
}

impl<'a> UnknownCsi<'a> {
    /// `bytes` begins with the sequence, after its introducer; `None` when
    /// it does not hold a whole one.
    pub(crate) fn parse(bytes: &'a [u8], modifiers: Modifiers, event: EventKind) -> Option<Self> {
        let seq = csi::parse(bytes, 0)?;
        Some(Self {
            bytes: &bytes[..seq.len],
            command: seq.command,
            modifiers,
            event,
        })
    }

    fn seq(&self) -> CsiSeq {
        csi::parse(self.bytes, 0).expect("the sequence parsed when the key was made")
    }

    /// The sequence's command packed into one number, as libtermkey
    /// reports it: the final byte, the private-use marker in bits 8-15 and
    /// the intermediate byte in bits 16-23.
    pub fn command(&self) -> u32 {
        self.command
    }

    /// The byte that ends the sequence and names what it is.
    pub fn final_byte(&self) -> u8 {
        self.command.to_le_bytes()[0]
    }

    /// The private-use marker after the introducer (`<`, `=`, `>` or `?`),
    /// or 0 when the sequence has none.
    pub fn initial(&self) -> u8 {
        self.command.to_le_bytes()[1]
    }

    /// The intermediate byte before the final one (0x20 to 0x2f), or 0
    /// when the sequence has none.
    pub fn intermediate(&self) -> u8 {
        self.command.to_le_bytes()[2]
    }

    /// The parameters as the terminal wrote them, sub-parameters and all;
    /// `None` for one that was left out (`CSI 1;;3 m`). At most sixteen are
    /// kept.
    pub fn params(&self) -> impl Iterator<Item = Option<&'a [u8]>> + use<'a> {
        let seq = self.seq();
        let bytes = self.bytes;
        (0..seq.nparams).map(move |i| seq.params[i].map(|(start, end)| &bytes[start..end]))
    }

    /// The parameters' values, ignoring any sub-parameters. One that was
    /// left out reads as -1, and a number too long for an `i32` stops at
    /// its bounds.
    pub fn values(&self) -> impl Iterator<Item = i32> + use<'a> {
        self.params().map(|param| csi::param_groups(param).0)
    }

    /// [`Modifiers::ALT`] when an escape came before the sequence, and
    /// nothing otherwise.
    pub fn modifiers(&self) -> Modifiers {
        self.modifiers
    }

    /// The event the sequence named, when it was one of the key encodings
    /// but not one that names a key: a numbered key off the table
    /// (`CSI 9 ; 1 : 3 ~`), or an event number nothing defines, which is
    /// [`EventKind::Unknown`]. [`EventKind::Press`] for everything else.
    pub fn event(&self) -> EventKind {
        self.event
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_combine_and_test() {
        let held = Modifiers::CTRL | Modifiers::SHIFT;
        assert!(held.contains(Modifiers::CTRL));
        assert!(!held.contains(Modifiers::CTRL | Modifiers::ALT));
        assert!(held.intersects(Modifiers::CTRL | Modifiers::ALT));
        assert_eq!(held.bits(), 5);
        assert!(Modifiers::NONE.is_empty());
        // The kitty protocol's extra bits pass through.
        assert!(Modifiers::from_bits(8 | 4).contains(Modifiers::CTRL));
    }

    #[test]
    fn an_unknown_sequence_reads_back_in_pieces() {
        let csi = UnknownCsi::parse(b"?1;;30$pZZ", Modifiers::NONE, EventKind::Press)
            .expect("a whole sequence");
        assert_eq!(csi.final_byte(), b'p');
        assert_eq!(csi.initial(), b'?');
        assert_eq!(csi.intermediate(), b'$');
        assert_eq!(
            csi.params().collect::<Vec<_>>(),
            [Some(&b"1"[..]), None, Some(&b"30"[..])]
        );
        assert_eq!(csi.values().collect::<Vec<_>>(), [1, -1, 30]);
        assert!(UnknownCsi::parse(b"1;2", Modifiers::NONE, EventKind::Press).is_none());
    }

    #[test]
    fn a_character_key_holds_its_own_bytes() {
        assert_eq!(Utf8::encode(0xe9).as_bytes(), "\u{e9}".as_bytes());
        assert_eq!(Utf8::encode(0x10ffff).as_bytes(), "\u{10ffff}".as_bytes());
        assert!(Utf8::default().is_empty());
        assert_eq!(Utf8::from_byte(0xe9).as_bytes(), b"\xe9");
        let key = Key::Char {
            codepoint: 0xe9,
            utf8: Utf8::encode(0xe9),
            modifiers: Modifiers::NONE,
            event: EventKind::Press,
        };
        assert_eq!(key.as_char(), Some('\u{e9}'));
    }

    #[test]
    fn the_symbols_are_in_libtermkey_order() {
        assert_eq!(Sym::ALL.len(), 59);
        for (index, sym) in Sym::ALL.iter().enumerate() {
            assert_eq!(sym.index(), index);
        }
        assert_eq!(Sym::PageUp.name(), "PageUp");
    }
}
