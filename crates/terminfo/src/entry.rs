#![forbid(unsafe_code)]

//! A terminal's description as a screen-painting program reads it.

use std::borrow::Cow;

use crate::builtin::Builtin;
use crate::caps::{BoolCap, Cap, KeyCap, MAX_FUNCTION_KEY, NumCap, StrCap};
use crate::database::{Description, Error};

/// One string capability: absent, or the bytes of its sequence.
///
/// The built-in descriptions and the sequences a program patches in are
/// static data and are borrowed; what the system's terminfo database
/// answered is copied in and owned, so the entry lives exactly as long as
/// the strings it holds.
type Capability = Option<Cow<'static, [u8]>>;

/// A terminal's working description: three flags, three numbers, the
/// sequences that drive the screen ([`Cap`]) and the sequences the special
/// keys send ([`KeyCap`], and the function keys by number).
///
/// It comes from the system database ([`Entry::from_database`]) or from a
/// description built into this crate ([`Entry::builtin`]), and is then the
/// program's to correct: real terminals misdescribe themselves, so every
/// field can be overwritten.
///
/// ```
/// use terminfo::{Cap, Entry, KeyCap};
///
/// let mut entry = Entry::builtin("xterm-256color");
/// assert_eq!(entry.max_colors(), 256);
/// assert_eq!(entry.get(Cap::ClrEol), Some(&b"\x1b[K"[..]));
/// assert_eq!(entry.key(KeyCap::Left), Some(&b"\x1bOD"[..]));
/// assert_eq!(entry.function_key(1), Some(&b"\x1bOP"[..]));
///
/// // The description has no undercurl; this terminal is known to.
/// assert!(!entry.has(Cap::SetUnderlineStyle));
/// entry.set(Cap::SetUnderlineStyle, &b"\x1b[4:%p1%dm"[..]);
/// assert!(entry.has(Cap::SetUnderlineStyle));
/// ```
#[derive(Debug)]
pub struct Entry {
    pub(crate) back_color_erase: bool,
    /// The `Tc` extension: 24-bit colour.
    pub(crate) tc: bool,
    /// The `RGB` extension: 24-bit colour, by its standard name.
    pub(crate) rgb: bool,
    pub(crate) extended_underline: bool,
    pub(crate) max_colors: i32,
    pub(crate) lines: i32,
    pub(crate) columns: i32,
    /// By [`Cap`]: the standard string capabilities, then the extensions.
    pub(crate) caps: [Capability; Cap::COUNT],
    /// By [`KeyCap`]: the sequence and its shifted variant.
    pub(crate) keys: [[Capability; 2]; KeyCap::COUNT],
    /// `key_f1` upward.
    pub(crate) function_keys: [Capability; MAX_FUNCTION_KEY],
}

impl Default for Entry {
    /// The empty description: nothing known, every number zero.
    fn default() -> Self {
        Self {
            back_color_erase: false,
            tc: false,
            rgb: false,
            extended_underline: false,
            max_colors: 0,
            lines: 0,
            columns: 0,
            caps: [const { None }; Cap::COUNT],
            keys: [const { [None, None] }; KeyCap::COUNT],
            function_keys: [const { None }; MAX_FUNCTION_KEY],
        }
    }
}

impl From<&Description> for Entry {
    /// Pick the working subset out of a database description.
    ///
    /// The sequences are copied out, so the entry owns them and outlives
    /// the description.
    fn from(description: &Description) -> Self {
        let owned = |val: Option<&[u8]>| val.map(|s| Cow::Owned(s.to_vec()));
        let number = |cap: NumCap| description.number(cap).unwrap_or(-1);

        let mut entry = Entry {
            back_color_erase: description.boolean(BoolCap::BACK_COLOR_ERASE),
            max_colors: number(NumCap::MAX_COLORS),
            lines: number(NumCap::LINES),
            columns: number(NumCap::COLUMNS),
            ..Entry::default()
        };
        for name in description.ext_booleans() {
            match name {
                b"Tc" => entry.tc = true,
                b"RGB" => entry.rgb = true,
                b"Su" => entry.extended_underline = true,
                _ => {}
            }
        }

        for &cap in Cap::ALL {
            let value = match (cap.standard(), cap.extension_name()) {
                (Some(standard), _) => description.string(standard),
                // The extensions are looked up by the name the description
                // gives them.
                (None, Some(name)) => description.ext_string(name.as_bytes()),
                (None, None) => None,
            };
            entry.caps[cap.index()] = owned(value);
        }
        for &key in KeyCap::ALL {
            if let Some(val) = description.string(key.standard()) {
                let slot = &mut entry.keys[key.index()];
                slot[0] = owned(Some(val));
                // The shifted variant is only consulted when the unshifted
                // one is there, so a description with only `key_sfoo` gets
                // neither.
                if let Some(shifted) = key.shifted() {
                    slot[1] = owned(description.string(shifted));
                }
            }
        }
        for (slot, number) in entry.function_keys.iter_mut().zip(1..) {
            *slot = owned(StrCap::key_f(number).and_then(|cap| description.string(cap)));
        }
        entry
    }
}

impl Entry {
    /// The system terminfo database's description of the terminal called
    /// `name`: [`Description::from_term`], narrowed to an entry.
    ///
    /// # Errors
    /// Whatever [`Description::from_term`] refuses.
    pub fn from_database(name: impl AsRef<[u8]>) -> Result<Self, Error> {
        Description::from_term(name).map(|description| Entry::from(&description))
    }

    /// The built-in description for the terminal called `term`:
    /// [`Builtin::for_term`]'s pick, expanded. There always is one --
    /// `ansi`, when the name is not recognised.
    pub fn builtin(term: impl AsRef<[u8]>) -> Self {
        Builtin::for_term(term).entry()
    }

    /// Does erasing fill with the current background colour (`bce`)?
    pub fn back_color_erase(&self) -> bool {
        self.back_color_erase
    }

    /// Say whether erasing fills with the current background colour.
    pub fn set_back_color_erase(&mut self, yes: bool) {
        self.back_color_erase = yes;
    }

    /// Does the description advertise 24-bit colour, through either the
    /// `Tc` or the `RGB` extension?
    pub fn truecolor(&self) -> bool {
        self.tc || self.rgb
    }

    /// Does the description carry the `Tc` extension?
    pub fn tc(&self) -> bool {
        self.tc
    }

    /// Does the description carry the `RGB` extension?
    pub fn rgb(&self) -> bool {
        self.rgb
    }

    /// Does the description advertise the `Su` extension: underline styles
    /// beyond the plain one?
    pub fn extended_underline(&self) -> bool {
        self.extended_underline
    }

    /// How many colours the terminal has (`colors`), -1 when the
    /// description does not say.
    pub fn max_colors(&self) -> i32 {
        self.max_colors
    }

    /// Say how many colours the terminal has.
    pub fn set_max_colors(&mut self, colors: i32) {
        self.max_colors = colors;
    }

    /// The screen's height (`lines`), -1 when the description does not say.
    pub fn lines(&self) -> i32 {
        self.lines
    }

    /// The screen's width (`cols`), -1 when the description does not say.
    pub fn columns(&self) -> i32 {
        self.columns
    }

    /// The sequence of capability `capability`, if the terminal has one.
    pub fn get(&self, capability: Cap) -> Option<&[u8]> {
        self.caps[capability.index()].as_deref()
    }

    /// Does the terminal have capability `capability` at all?
    pub fn has(&self, capability: Cap) -> bool {
        self.caps[capability.index()].is_some()
    }

    /// Give capability `capability` the sequence `seq`: static data is borrowed,
    /// a `Vec` is kept.
    pub fn set(&mut self, capability: Cap, seq: impl Into<Cow<'static, [u8]>>) {
        self.caps[capability.index()] = Some(seq.into());
    }

    /// Take capability `capability` away.
    pub fn clear(&mut self, capability: Cap) {
        self.caps[capability.index()] = None;
    }

    /// The sequence special key `key` sends, if the description names one.
    pub fn key(&self, key: KeyCap) -> Option<&[u8]> {
        self.keys[key.index()][0].as_deref()
    }

    /// The sequence `key` sends with Shift held. Only ever present beside
    /// the unshifted one.
    pub fn shifted_key(&self, key: KeyCap) -> Option<&[u8]> {
        self.keys[key.index()][1].as_deref()
    }

    /// The sequence function key `number` sends, counting from 1
    /// (`key_f1`); `None` for one the description lacks and for a number
    /// outside 1 to [`MAX_FUNCTION_KEY`].
    pub fn function_key(&self, number: usize) -> Option<&[u8]> {
        self.function_keys.get(number.checked_sub(1)?)?.as_deref()
    }

    /// The entry a built-in description expands to.
    pub(crate) fn from_builtin(builtin: &Builtin) -> Self {
        let mut entry = Entry {
            back_color_erase: builtin.bce,
            // No built-in description has either; the one flag says `Tc`.
            tc: builtin.has_tc_or_rgb,
            extended_underline: builtin.su,
            max_colors: builtin.max_colors,
            lines: builtin.lines,
            columns: builtin.columns,
            ..Entry::default()
        };
        let borrowed = |seq: &'static [u8]| Some(Cow::Borrowed(seq));
        for &(cap, seq) in builtin.defs {
            entry.caps[cap.index()] = borrowed(seq);
        }
        for &(key, seq, shifted) in builtin.keys {
            entry.keys[key.index()] = [borrowed(seq), shifted.and_then(borrowed)];
        }
        for (slot, seq) in entry.function_keys.iter_mut().zip(builtin.f_keys) {
            *slot = seq.and_then(borrowed);
        }
        entry
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_empty_entry_knows_nothing() {
        let entry = Entry::default();
        assert!(Cap::ALL.iter().all(|&cap| !entry.has(cap)));
        assert!(KeyCap::ALL.iter().all(|&key| entry.key(key).is_none()));
        assert_eq!(entry.function_key(1), None);
        assert_eq!(entry.max_colors(), 0);
    }

    #[test]
    fn function_keys_count_from_one() {
        let entry = Entry::builtin("xterm");
        assert_eq!(entry.function_key(0), None);
        assert_eq!(entry.function_key(1), Some(&b"\x1bOP"[..]));
        assert_eq!(entry.function_key(MAX_FUNCTION_KEY + 1), None);
    }

    #[test]
    fn capabilities_can_be_patched() {
        let mut entry = Entry::builtin("ansi");
        assert_eq!(entry.get(Cap::EnterCaMode), None);
        entry.set(Cap::EnterCaMode, &b"\x1b[?1049h"[..]);
        assert_eq!(entry.get(Cap::EnterCaMode), Some(&b"\x1b[?1049h"[..]));
        entry.set(Cap::EnterCaMode, b"owned".to_vec());
        assert_eq!(entry.get(Cap::EnterCaMode), Some(&b"owned"[..]));
        entry.clear(Cap::EnterCaMode);
        assert!(!entry.has(Cap::EnterCaMode));
        entry.set_max_colors(256);
        entry.set_back_color_erase(true);
        assert_eq!(entry.max_colors(), 256);
        assert!(entry.back_color_erase());
    }
}
