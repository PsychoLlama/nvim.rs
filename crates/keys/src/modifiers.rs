//! [`ModMask`]: the modifiers held down with a key.

#![forbid(unsafe_code)]

use crate::tables;

crate::flags::flag_set! {
    /// Modifier bits, as they travel in a `K_SPECIAL KS_MODIFIER <bits>`
    /// sequence and beside a [`Key`](crate::Key) that could not take them
    /// in.
    ///
    /// Every flag is in the low byte ([`ModMask::byte`]); the word is an
    /// `i32` because that is how an editor carries it. Two of the eight
    /// bits are not a flag at all: together they are a *count* of mouse
    /// clicks, and [`Self::MULTI_CLICK`] is the sub-field they occupy.
    ///
    /// ```
    /// use keys::ModMask;
    ///
    /// let held = ModMask::CTRL | ModMask::SHIFT;
    /// assert!(held.has(ModMask::SHIFT));
    /// assert_eq!(held.without(ModMask::SHIFT), ModMask::CTRL);
    /// assert_eq!(ModMask::from_letter(b'c'), Some(ModMask::CTRL));
    /// ```
    pub struct ModMask: i32;

    /// `S-`.
    const SHIFT = 0x02;
    /// `C-`.
    const CTRL = 0x04;
    /// `M-`, also written `A-`.
    const ALT = 0x08;
    /// `T-`.
    const META = 0x10;
    /// `2-`: click count 1 in the two-bit sub-field.
    const TWO_CLICK = 0x20;
    /// `3-`: click count 2 -- *not* [`Self::TWO_CLICK`] with another bit
    /// set.
    const THREE_CLICK = 0x40;
    /// `4-`: click count 3, which is both bits at once and so overlaps the
    /// two above.
    const FOUR_CLICK = 0x60;
    /// `D-`, the command (super) key.
    const CMD = 0x80;

    /// The two bits the click counts live in.
    const MULTI_CLICK = Self::TWO_CLICK.bits() | Self::THREE_CLICK.bits();
}

impl ModMask {
    /// The modifiers as the one byte they travel as after `KS_MODIFIER`.
    /// Every flag lives in the low byte, so nothing is lost.
    #[inline]
    pub const fn byte(self) -> u8 {
        self.bits().to_le_bytes()[0]
    }

    /// The modifiers a `KS_MODIFIER` byte carries.
    #[inline]
    pub const fn from_byte(byte: u8) -> Self {
        Self::from_bits(i32::from_le_bytes([byte, 0, 0, 0]))
    }

    /// The modifier a `<X-Key>` prefix letter names -- `S` for shift, `C`
    /// for ctrl, `M` or `A` for alt -- or `None` when it names none. ASCII
    /// case is folded.
    pub fn from_letter(letter: u8) -> Option<ModMask> {
        tables::modifier_for_letter(letter)
    }
}
