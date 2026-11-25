#![forbid(unsafe_code)]

//! The three sets of switches: how a reader reads, which of two spellings
//! of a key it prefers, and how a key is written out.
//!
//! These are libtermkey's `TERMKEY_FLAG_*`, `TERMKEY_CANON_*` and
//! `TERMKEY_FORMAT_*`, Copyright (c) 2007-2011 Paul Evans, under the MIT
//! license; the notice is reproduced in licenses/libtermkey-LICENSE.txt.

use core::ops::{BitOr, BitOrAssign};

macro_rules! flag_set {
    (
        $(#[$meta:meta])*
        $name:ident { $($(#[$flag_meta:meta])* $flag:ident = $bit:literal;)* }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Default, Debug)]
        pub struct $name(u16);

        impl $name {
            /// None of them.
            pub const NONE: Self = Self(0);
            $($(#[$flag_meta])* pub const $flag: Self = Self($bit);)*

            /// Are all of `other`'s switches on in this set?
            pub const fn contains(self, other: Self) -> bool {
                self.0 & other.0 == other.0
            }

            /// This set with `other`'s switches turned on.
            #[must_use]
            pub const fn with(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }

            /// This set with `other`'s switches turned off.
            #[must_use]
            pub const fn without(self, other: Self) -> Self {
                Self(self.0 & !other.0)
            }
        }

        impl BitOr for $name {
            type Output = Self;

            fn bitor(self, other: Self) -> Self {
                self.with(other)
            }
        }

        impl BitOrAssign for $name {
            fn bitor_assign(&mut self, other: Self) {
                *self = self.with(other);
            }
        }
    };
}

flag_set! {
    /// How a [`Reader`](crate::Reader) reads its input.
    Flags {
        /// Do not read the C0 controls and DEL as the keys they usually
        /// are: Tab, Enter and Escape stay Ctrl-I, Ctrl-M and Ctrl-[, and
        /// DEL stays a character.
        NOINTERPRET = 1;
        /// Report the keypad's keys as the characters printed on them.
        CONVERTKP = 2;
        /// The input is UTF-8. Without this every byte from 0xa0 up is a
        /// character of its own.
        UTF8 = 8;
        /// Report the space bar as [`Sym::Space`](crate::Sym::Space) and
        /// not as a character. The same switch as
        /// [`Canon::SPACESYMBOL`]: setting either sets the other.
        SPACESYMBOL = 32;
        /// Leave the C0 controls as the characters they are, with no
        /// modifier: 0x01 is U+0001, not Ctrl-A.
        KEEPC0 = 512;
    }
}

flag_set! {
    /// Which of two spellings of the same key a [`Reader`](crate::Reader)
    /// reports.
    Canon {
        /// Space is [`Sym::Space`](crate::Sym::Space), not the character.
        SPACESYMBOL = 1;
        /// DEL (0x7f) is [`Sym::Backspace`](crate::Sym::Backspace), not
        /// [`Sym::Del`](crate::Sym::Del).
        DELBS = 2;
    }
}

flag_set! {
    /// How [`Key::format`](crate::Key::format) spells a key.
    Format {
        /// `Ctrl-`, `Alt-` and `Shift-` in full, not `C-`, `A-`, `S-`.
        LONGMOD = 1;
        /// A control character alone as `^X`.
        CARETCTRL = 2;
        /// Alt is called Meta: `M-`, or `Meta-`.
        ALTISMETA = 4;
        /// `<` and `>` around anything but a bare character.
        WRAPBRACKET = 8;
        /// A space after a modifier, not a hyphen.
        SPACEMOD = 16;
        /// The modifiers in lower case.
        LOWERMOD = 32;
        /// A key's name in lower case, its words apart: `page up`.
        LOWERSPACE = 64;
        /// A mouse event followed by where it happened.
        MOUSE_POS = 256;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sets_combine_and_test() {
        let flags = Flags::UTF8 | Flags::KEEPC0;
        assert!(flags.contains(Flags::UTF8));
        assert!(flags.contains(Flags::UTF8 | Flags::KEEPC0));
        assert!(!flags.contains(Flags::UTF8 | Flags::CONVERTKP));
        assert_eq!(flags.without(Flags::UTF8), Flags::KEEPC0);
        assert_eq!(Flags::default(), Flags::NONE);
        // The empty set is in every set.
        assert!(Flags::NONE.contains(Flags::NONE));
    }
}
