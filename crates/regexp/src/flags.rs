//! A set of flags as a newtype over its word.

#![forbid(unsafe_code)]

/// Declare a family of bit flags as a newtype over an integer word: the
/// members as associated constants, and the tests the engines make of
/// them.
macro_rules! flag_set {
    (
        $(#[$meta:meta])*
        $vis:vis struct $Name:ident;
        $($members:tt)+
    ) => {
        $crate::flags::flag_set! {
            $(#[$meta])*
            $vis struct $Name: ::core::ffi::c_int;
            $($members)+
        }
    };
    (
        $(#[$meta:meta])*
        $vis:vis struct $Name:ident : $word:ty;
        $( $(#[$cmeta:meta])* const $MEMBER:ident = $value:expr; )+
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
        #[repr(transparent)]
        $vis struct $Name($word);

        // Every family gets the whole vocabulary whether or not it happens
        // to need all of it.
        #[allow(dead_code)]
        impl $Name {
            /// No flag at all.
            $vis const NONE: Self = Self(0);

            $( $(#[$cmeta])* $vis const $MEMBER: Self = Self($value); )+

            /// The flag word as a bare integer.
            #[inline]
            $vis const fn bits(self) -> $word {
                self.0
            }

            /// Whether *any* of `flags`' bits are set.
            #[inline]
            $vis const fn has(self, flags: Self) -> bool {
                self.0 & flags.0 != 0
            }

            /// Both sets of flags: `|`, in a `const` context.
            #[inline]
            $vis const fn or(self, flags: Self) -> Self {
                Self(self.0 | flags.0)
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

        impl ::core::fmt::Debug for $Name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                write!(f, "{}({:#x})", ::core::stringify!($Name), self.0)
            }
        }
    };
}

pub(crate) use flag_set;
