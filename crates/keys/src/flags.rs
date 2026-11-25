//! A set of flags as a newtype over its word.

#![forbid(unsafe_code)]

/// Declare a family of bit flags as a newtype over an integer word: the
/// members as associated constants, the tests a reader makes of them, and
/// `|`, `|=`, `-=` (drop the flags) and `^=`.
macro_rules! flag_set {
    (
        $(#[$meta:meta])*
        $vis:vis struct $Name:ident : $word:ty;
        $( $(#[$cmeta:meta])* const $MEMBER:ident = $value:expr; )+
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
        #[repr(transparent)]
        $vis struct $Name($word);

        impl $Name {
            /// No flag at all.
            $vis const NONE: Self = Self(0);

            $( $(#[$cmeta])* $vis const $MEMBER: Self = Self($value); )+

            /// The flag word as a bare integer.
            #[inline]
            $vis const fn bits(self) -> $word {
                self.0
            }

            /// The flags a bare integer holds. Bits no member names are
            /// kept.
            #[inline]
            $vis const fn from_bits(bits: $word) -> Self {
                Self(bits)
            }

            /// Whether *any* of `flags`' bits are set.
            #[inline]
            $vis const fn has(self, flags: Self) -> bool {
                self.0 & flags.0 != 0
            }

            /// Whether *every* one of `flags`' bits is set.
            #[inline]
            $vis const fn has_all(self, flags: Self) -> bool {
                self.0 & flags.0 == flags.0
            }

            /// Both sets of flags: `|`, in a `const` context.
            #[inline]
            $vis const fn or(self, flags: Self) -> Self {
                Self(self.0 | flags.0)
            }

            /// `self` when `cond` holds and nothing otherwise.
            #[inline]
            $vis const fn when(self, cond: bool) -> Self {
                if cond { self } else { Self::NONE }
            }

            /// Only the bits `flags` names.
            #[inline]
            $vis const fn masked(self, flags: Self) -> Self {
                Self(self.0 & flags.0)
            }

            /// Every flag of `self` that is not in `flags`.
            #[inline]
            $vis const fn without(self, flags: Self) -> Self {
                Self(self.0 & !flags.0)
            }

            /// Whether no flag is set.
            #[inline]
            $vis const fn is_empty(self) -> bool {
                self.0 == 0
            }
        }

        impl ::core::ops::BitOr for $Name {
            type Output = Self;

            #[inline]
            fn bitor(self, rhs: Self) -> Self {
                self.or(rhs)
            }
        }

        impl ::core::ops::BitOrAssign for $Name {
            #[inline]
            fn bitor_assign(&mut self, rhs: Self) {
                self.0 |= rhs.0;
            }
        }

        /// Drop `rhs`'s flags in place.
        impl ::core::ops::SubAssign for $Name {
            #[inline]
            fn sub_assign(&mut self, rhs: Self) {
                self.0 &= !rhs.0;
            }
        }

        /// Flip `rhs`'s flags in place.
        impl ::core::ops::BitXorAssign for $Name {
            #[inline]
            fn bitxor_assign(&mut self, rhs: Self) {
                self.0 ^= rhs.0;
            }
        }

        impl ::core::fmt::Debug for $Name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                write!(f, "{}({:#x})", ::core::stringify!($Name), self.0)
            }
        }
    };
}

pub(crate) use flag_set;
