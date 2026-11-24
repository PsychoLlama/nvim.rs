//! Case folding and case-insensitive comparison.
//!
//! **Folding** ([`Codepoint::fold`]) maps a character to a canonical form for
//! *matching*. It is not lowercasing and the result need not be a character
//! anyone would type -- the only promise is that two characters that should
//! match fold to the same value. Case *mapping* (what `gU` produces) is a
//! question of locale and settings, and is the host's.
//!
//! **Comparison** ([`strnicmp_in`]) is built on folding, and has to decode
//! both sides rather than walk bytes: two characters that fold together can
//! encode to different numbers of bytes.

#![forbid(unsafe_code)]

use crate::utf8proc::{UTF8PROC_CASEFOLD, utf8proc_decompose_char, utf8proc_int32_t};
use crate::{Codepoint, MB_MAXCHAR, UTF8LEN_TAB_ZERO, char_at, encode_char};
use core::cmp::Ordering;

impl Codepoint {
    /// The case-folded form, for matching: upstream's `utf_fold`.
    ///
    /// Two characters match case-insensitively exactly when their folds are
    /// equal.
    pub fn fold(self) -> Codepoint {
        let a = self.get();
        if a < 0x80 {
            // ASCII, without consulting a table.
            return if (0x41..=0x5a).contains(&a) {
                Codepoint::new(a + 32)
            } else {
                self
            };
        }

        // utf8proc only implements *full* case folding, where one character
        // can fold to several. Two characters are held back from it because
        // that breaks nvim elsewhere: ß folds to "ss", which makes the spell
        // tests raise E763 against the checked-in spell files, and İ folds to
        // "i" plus a combining dot. Upstream calls this a workaround and so
        // is this.
        if a == 0xdf || a == 0x130 {
            return self;
        }

        let mut folded = [0 as utf8proc_int32_t; 1];
        let n = utf8proc_decompose_char(a, &mut folded, UTF8PROC_CASEFOLD, None);
        // Anything that folds to more than one character keeps its own value.
        if n == 1 {
            Codepoint::new(folded[0])
        } else {
            self
        }
    }
}

/// Read one character off the front of `text`, stepping past it.
///
/// Answers 0 when nothing is left (a NUL reads as nothing left, and is
/// stepped over), and −1 for a byte sequence that is not a character —
/// including a valid-looking one whose value equals its own first byte,
/// which is how an overlong encoding is caught. `0xC3 0x83` (Ã) is exempted
/// because it decodes to 0xC3, the value of its own lead byte, and is a real
/// character. A sequence that is not read is not stepped over either.
fn read_char(text: &mut &[u8]) -> i32 {
    let Some(&first) = text.first() else {
        return 0;
    };
    let len = usize::from(UTF8LEN_TAB_ZERO[usize::from(first)]);
    if len == 1 {
        *text = &text[1..];
        return i32::from(first);
    }
    if len <= text.len() {
        let c = char_at(text);
        if c != first || (c == 0xc3 && text.get(1) == Some(&0x83)) {
            *text = &text[len..];
            return c.get();
        }
    }
    -1
}

/// Compare two strings case-insensitively, each to its own end. A NUL ends a
/// string early.
///
/// Characters are compared folded, so the answer does not depend on the case
/// either side was written in. Once either side runs out or hits a byte
/// sequence that is not a character, the comparison finishes **bytewise** —
/// which is upstream's, and deliberate: an arbitrary but consistent answer
/// for malformed input keeps `<?`/`>?` transitive, which a "these are
/// incomparable" answer would not.
///
/// The slice form of `utf_strnicmp`.
pub fn strnicmp_in(mut s1: &[u8], mut s2: &[u8]) -> i32 {
    let (c1, c2) = loop {
        let c1 = read_char(&mut s1);
        let c2 = read_char(&mut s2);
        if c1 <= 0 || c2 <= 0 {
            break (c1, c2);
        }
        if c1 == c2 {
            continue;
        }
        let cdiff = Codepoint::new(c1).fold().get() - Codepoint::new(c2).fold().get();
        if cdiff != 0 {
            return cdiff;
        }
    };

    // A string ended. The shorter one sorts first; both ended, equal.
    if c1 == 0 || c2 == 0 {
        return match (c1 == 0, c2 == 0) {
            (true, true) => 0,
            (true, false) => -1,
            _ => 1,
        };
    }

    // Exactly one side failed to decode. Compare the *folded* form of the
    // good side against the bad side's raw bytes, so the answer does not
    // depend on which case the good side was written in. Folding one
    // character is enough: the first byte comparison decides it.
    let mut folded = [0u8; MB_MAXCHAR];
    let (s1, s2): (&[u8], &[u8]) = if c1 != -1 && c2 == -1 {
        let len = encode_char(Codepoint::new(c1).fold(), &mut folded);
        (&folded[..len], s2)
    } else if c2 != -1 && c1 == -1 {
        let len = encode_char(Codepoint::new(c2).fold(), &mut folded);
        (s1, &folded[..len])
    } else {
        (s1, s2)
    };

    // Bytewise, each side ending at its end or its first NUL.
    let end = |s: &[u8]| s.iter().position(|&b| b == 0).unwrap_or(s.len());
    let (s1, s2) = (&s1[..end(s1)], &s2[..end(s2)]);
    for (&b1, &b2) in s1.iter().zip(s2) {
        let cdiff = i32::from(b1) - i32::from(b2);
        if cdiff != 0 {
            return cdiff;
        }
    }
    ordering(s1.len().cmp(&s2.len()))
}

/// `strcmp` or [`strnicmp_in`], whichever `ic` asks for. The slice form of
/// `mb_strcmp_ic`.
/// An ordering as the `strcmp` answer it stands for.
fn ordering(order: Ordering) -> i32 {
    match order {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

pub fn strcmp_ic_in(ic: bool, s1: &[u8], s2: &[u8]) -> i32 {
    if ic {
        strnicmp_in(s1, s2)
    } else {
        ordering(s1.cmp(s2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ASCII fast path, and the two characters held back from utf8proc.
    #[test]
    fn folding() {
        for c in 0..0x80 {
            let want = if (0x41..=0x5a).contains(&c) {
                c + 32
            } else {
                c
            };
            assert_eq!(Codepoint::new(c).fold(), Codepoint::new(want), "{c:#x}");
        }
        assert_eq!(Codepoint::new(0xdf).fold(), Codepoint::new(0xdf)); // ß, held back
        assert_eq!(Codepoint::new(0x130).fold(), Codepoint::new(0x130)); // İ, held back
        assert_eq!(Codepoint::new(0xc4).fold(), Codepoint::new(0xe4)); // Ä folds to ä
        assert_eq!(Codepoint::new(0x391).fold(), Codepoint::new(0x3b1)); // Α folds to α
    }
}
