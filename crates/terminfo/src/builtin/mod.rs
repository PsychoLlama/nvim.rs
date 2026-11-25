//! The built-in terminal descriptions.
//!
//! The crate carries its own copy of a handful of terminfo entries, for the
//! systems that have no terminfo database, for a `$TERM` the database does
//! not know, and for the terminals whose shipped description is worse than
//! the one ncurses has. [`Builtin::for_term`] is the way in: give it
//! `$TERM`, get back a description with the name it goes by.
//!
//! The descriptions themselves live in the submodules, written the way a
//! terminal description is written -- only the capabilities the terminal
//! actually has, each one named. [`Builtin::entry`] expands one into the
//! dense [`Entry`] a program reads.

#![forbid(unsafe_code)]

mod consoles;
mod emulators;
mod multiplexers;
mod windows;

use crate::caps::{Cap, KeyCap};
use crate::entry::Entry;
use crate::is_term_family;

/// One special key of a built-in description: which key, the sequence it
/// sends, and the sequence it sends with Shift held.
pub(crate) type BuiltinKey = (KeyCap, &'static [u8], Option<&'static [u8]>);

/// A built-in terminal description: what the terminal can do, in the sparse
/// form it is written in.
#[derive(Debug)]
pub struct Builtin {
    /// The family name the description goes by: `xterm`, not
    /// `xterm-256color`.
    pub(crate) name: &'static str,
    pub(crate) bce: bool,
    /// Advertises truecolour, through either the `Tc` or the `RGB` extension.
    pub(crate) has_tc_or_rgb: bool,
    /// Advertises the `Su` extension: underline styles beyond the plain one.
    pub(crate) su: bool,
    pub(crate) max_colors: i32,
    pub(crate) lines: i32,
    pub(crate) columns: i32,
    /// The string capabilities the terminal has.
    pub(crate) defs: &'static [(Cap, &'static [u8])],
    /// The special keys the terminal sends: the sequence and its shifted
    /// variant.
    pub(crate) keys: &'static [BuiltinKey],
    /// `key_f1` upward. Gaps are real -- one description skips a number.
    pub(crate) f_keys: &'static [Option<&'static [u8]>],
}

impl Builtin {
    /// Every built-in description, in the order the generator emits them.
    pub const ALL: [&'static Builtin; 16] = [
        &consoles::ANSI,
        &emulators::GHOSTTY,
        &consoles::INTERIX_8COLOUR,
        &emulators::ITERM_256COLOUR,
        &consoles::LINUX_16COLOUR,
        &emulators::PUTTY_256COLOUR,
        &emulators::RXVT_256COLOUR,
        &multiplexers::SCREEN_256COLOUR,
        &emulators::ST_256COLOUR,
        &multiplexers::TMUX_256COLOUR,
        &emulators::VTE_256COLOUR,
        &emulators::XTERM_256COLOUR,
        &windows::CYGWIN,
        &windows::WIN32CON,
        &windows::CONEMU,
        &windows::VTPCON,
    ];

    /// Pick the built-in description for the terminal called `term`
    /// (`$TERM`; the empty name when there is none).
    ///
    /// This is the fallback for termcap systems, an unrecognised `$TERM`,
    /// and anything else that leaves the database empty-handed. It does not
    /// try to detect xterm pretenders.
    ///
    /// The order is upstream's, and it matters: `xterm` is tested before the
    /// terminals whose `$TERM` merely starts with something xterm-like would
    /// match, and everything unrecognised lands on `ansi`.
    pub fn for_term(term: impl AsRef<[u8]>) -> &'static Builtin {
        let name = term.as_ref();
        let family = |f: &[u8]| is_term_family(name, f);
        if name == b"ghostty" || name == b"xterm-ghostty" {
            &emulators::GHOSTTY
        } else if family(b"xterm") {
            &emulators::XTERM_256COLOUR
        } else if family(b"screen") {
            &multiplexers::SCREEN_256COLOUR
        } else if family(b"tmux") {
            &multiplexers::TMUX_256COLOUR
        } else if family(b"rxvt") {
            &emulators::RXVT_256COLOUR
        } else if family(b"putty") {
            &emulators::PUTTY_256COLOUR
        } else if family(b"linux") {
            &consoles::LINUX_16COLOUR
        } else if family(b"interix") {
            &consoles::INTERIX_8COLOUR
        } else if family(b"iterm")
            || family(b"iterm2")
            || family(b"iTerm.app")
            || family(b"iTerm2.app")
        {
            &emulators::ITERM_256COLOUR
        } else if family(b"st") {
            &emulators::ST_256COLOUR
        } else if family(b"gnome") || family(b"vte") {
            &emulators::VTE_256COLOUR
        } else if family(b"cygwin") {
            &windows::CYGWIN
        } else if family(b"win32con") {
            &windows::WIN32CON
        } else if family(b"conemu") {
            &windows::CONEMU
        } else if family(b"vtpcon") {
            &windows::VTPCON
        } else {
            &consoles::ANSI
        }
    }

    /// The name the description goes by: the terminal family, as in
    /// `xterm` for every `xterm-*`.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Expand to the dense entry a program reads.
    ///
    /// The sequences are borrowed from this crate's read-only data, so the
    /// entry holds nothing that can go away; its owner may then patch
    /// individual capabilities.
    pub fn entry(&self) -> Entry {
        Entry::from_builtin(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::MAX_FUNCTION_KEY;

    /// The name of the terminfo entry each description was compiled from,
    /// in [`Builtin::ALL`]'s order: what the checksum below was taken over.
    const SOURCE_NAMES: [&str; 16] = [
        "ansi",
        "ghostty",
        "interix_8colour",
        "iterm_256colour",
        "linux_16colour",
        "putty_256colour",
        "rxvt_256colour",
        "screen_256colour",
        "st_256colour",
        "tmux_256colour",
        "vte_256colour",
        "xterm_256colour",
        "cygwin",
        "win32con",
        "conemu",
        "vtpcon",
    ];

    /// Expand a description's sparse capability lists into the dense slot
    /// arrays the entry it produces has.
    fn dense<T: Copy>(len: usize, filled: impl Iterator<Item = (usize, T)>) -> Vec<Option<T>> {
        let mut slots = vec![None; len];
        for (slot, value) in filled {
            slots[slot] = Some(value);
        }
        slots
    }

    struct Fnv(u64);

    impl Fnv {
        fn update(&mut self, bytes: &[u8]) {
            for &b in bytes {
                self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
            }
        }

        /// A present capability hashes as its bytes and a NUL; an absent
        /// one as a byte that cannot start a sequence.
        fn capability(&mut self, seq: Option<&[u8]>) {
            match seq {
                Some(seq) => {
                    self.update(seq);
                    self.update(&[0]);
                }
                None => self.update(&[0xff]),
            }
        }
    }

    /// The descriptions are contract: they decide what is written to a
    /// terminal the system's terminfo database cannot describe, and they
    /// were generated from Dickey's terminfo.src. The checksum was computed
    /// from nvim `v0.12.4`'s `terminfo_builtin.h`, so it locks the port to
    /// the C source capability for capability rather than merely to itself.
    #[test]
    fn builtin_descriptions_match_the_generated_table() {
        let mut fnv = Fnv(0xcbf2_9ce4_8422_2325);
        for (name, description) in SOURCE_NAMES.iter().zip(Builtin::ALL) {
            fnv.update(name.as_bytes());
            fnv.update(&[0]);
            fnv.update(&[
                u8::from(description.bce),
                u8::from(description.has_tc_or_rgb),
                u8::from(description.su),
            ]);
            for number in [
                description.max_colors,
                description.lines,
                description.columns,
            ] {
                fnv.update(&number.to_le_bytes());
            }

            let defs = dense(
                Cap::COUNT,
                description
                    .defs
                    .iter()
                    .map(|&(cap, seq)| (cap.index(), seq)),
            );
            for (slot, seq) in defs.iter().enumerate() {
                fnv.update(&[u8::try_from(slot).unwrap()]);
                fnv.capability(*seq);
            }

            let keys = dense(
                KeyCap::COUNT,
                description
                    .keys
                    .iter()
                    .map(|&(key, seq, shifted)| (key.index(), (seq, shifted))),
            );
            for (slot, pair) in keys.iter().enumerate() {
                fnv.update(&[u8::try_from(slot).unwrap()]);
                fnv.capability(pair.map(|(seq, _)| seq));
                fnv.capability(pair.and_then(|(_, shifted)| shifted));
            }

            for slot in 0..MAX_FUNCTION_KEY {
                fnv.update(&[u8::try_from(slot).unwrap()]);
                fnv.capability(description.f_keys.get(slot).copied().flatten());
            }
        }
        assert_eq!(fnv.0, 0x4ec1_0bcc_c4de_7dbb);
    }

    /// The dense entry says what the sparse description does: the checksum
    /// above, taken through the public accessors instead.
    #[test]
    fn expansion_loses_nothing() {
        let mut fnv = Fnv(0xcbf2_9ce4_8422_2325);
        for (name, description) in SOURCE_NAMES.iter().zip(Builtin::ALL) {
            let entry = description.entry();
            fnv.update(name.as_bytes());
            fnv.update(&[0]);
            fnv.update(&[
                u8::from(entry.back_color_erase()),
                u8::from(entry.truecolor()),
                u8::from(entry.extended_underline()),
            ]);
            for number in [entry.max_colors(), entry.lines(), entry.columns()] {
                fnv.update(&number.to_le_bytes());
            }
            for &cap in Cap::ALL {
                fnv.update(&[u8::try_from(cap.index()).unwrap()]);
                fnv.capability(entry.get(cap));
            }
            for &key in KeyCap::ALL {
                fnv.update(&[u8::try_from(key.index()).unwrap()]);
                fnv.capability(entry.key(key));
                fnv.capability(entry.shifted_key(key));
            }
            for number in 1..=MAX_FUNCTION_KEY {
                fnv.update(&[u8::try_from(number - 1).unwrap()]);
                fnv.capability(entry.function_key(number));
            }
        }
        assert_eq!(fnv.0, 0x4ec1_0bcc_c4de_7dbb);
    }

    #[test]
    fn descriptions_stay_inside_their_arrays() {
        for description in Builtin::ALL {
            assert!(
                description.f_keys.len() <= MAX_FUNCTION_KEY,
                "{}: {} function keys",
                description.name,
                description.f_keys.len()
            );
        }
    }

    /// Each description's slots are written in ascending order and never
    /// repeat, which is how a duplicated or misplaced capability shows up.
    #[test]
    fn capabilities_are_written_in_slot_order() {
        for description in Builtin::ALL {
            let name = description.name;
            assert!(
                description
                    .defs
                    .windows(2)
                    .all(|w| w[0].0.index() < w[1].0.index()),
                "{name}: defs out of order"
            );
            assert!(
                description
                    .keys
                    .windows(2)
                    .all(|w| w[0].0.index() < w[1].0.index()),
                "{name}: keys out of order"
            );
        }
    }

    /// Every description has a name of its own, and its name picks it.
    #[test]
    fn names_pick_their_own_description() {
        for description in Builtin::ALL {
            assert!(
                std::ptr::eq(Builtin::for_term(description.name()), description),
                "{}",
                description.name()
            );
        }
    }

    #[test]
    fn expansion_puts_sequences_in_their_named_slots() {
        let xterm = Builtin::for_term("xterm-256color");
        assert_eq!(xterm.name(), "xterm");
        let entry = xterm.entry();
        assert_eq!(entry.get(Cap::ToStatusLine), None);
        assert_eq!(entry.get(Cap::CarriageReturn), Some(&b"\r"[..]));
        assert_eq!(entry.key(KeyCap::Left), Some(&b"\x1bOD"[..]));
        assert_eq!(entry.shifted_key(KeyCap::Left), Some(&b"\x1b[1;2D"[..]));
        assert_eq!(entry.function_key(1), Some(&b"\x1bOP"[..]));
        assert!(entry.back_color_erase());
        assert_eq!(entry.max_colors(), 256);
    }

    /// The `$TERM` matching upstream does, including the cases that are not
    /// simple family prefixes.
    #[test]
    fn term_names_pick_the_expected_description() {
        for (term, want) in [
            ("ghostty", "ghostty"),
            ("xterm-ghostty", "ghostty"),
            ("xterm", "xterm"),
            ("xterm-256color", "xterm"),
            ("screen.xterm-256color", "screen"),
            ("tmux-256color", "tmux"),
            ("rxvt-unicode-256color", "rxvt"),
            ("putty-256color", "putty"),
            ("linux", "linux"),
            ("interix", "interix"),
            ("iTerm2.app", "iterm"),
            ("st-256color", "st"),
            ("gnome-256color", "vte"),
            ("vte", "vte"),
            ("cygwin", "cygwin"),
            ("vtpcon", "vtpcon"),
            ("wezterm", "ansi"),
            ("", "ansi"),
        ] {
            assert_eq!(Builtin::for_term(term).name(), want, "$TERM={term}");
        }
    }

    /// A description with no `$TERM` at all still expands, and `ansi` is
    /// what it falls back to.
    #[test]
    fn the_fallback_is_usable() {
        let entry = Builtin::for_term("").entry();
        assert_eq!(entry.get(Cap::CarriageReturn), Some(&b"\r"[..]));
        assert_eq!(entry.get(Cap::SetUnderlineStyle), None);
        assert_eq!(entry.max_colors(), 8);
    }
}
