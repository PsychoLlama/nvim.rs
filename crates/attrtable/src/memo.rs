//! Answers remembered by the pair of numbers they came from.

use core::hash::{BuildHasherDefault, Hasher};
use std::collections::HashMap;

/// splitmix64's finaliser, which makes every bit of the answer depend on every
/// bit of the key. The numbers are small and consecutive, and a screen looks
/// them up per cell, which is where SipHash would show.
#[derive(Default, Debug)]
struct PairHasher(u64);

impl Hasher for PairHasher {
    fn write_u64(&mut self, n: u64) {
        let n = (n ^ (n >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let n = (n ^ (n >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        self.0 = n ^ (n >> 31);
    }

    fn write(&mut self, bytes: &[u8]) {
        // Not reached: the only key is a `u64`.
        for &byte in bytes {
            self.write_u64(self.0.wrapping_mul(31).wrapping_add(u64::from(byte)));
        }
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

/// What each pair of attribute numbers became.
#[derive(Debug, Default)]
pub(crate) struct Memo(HashMap<u64, i32, BuildHasherDefault<PairHasher>>);

impl Memo {
    pub(crate) const fn new() -> Self {
        Self(HashMap::with_hasher(BuildHasherDefault::new()))
    }

    #[inline]
    pub(crate) fn get(&self, first: i32, second: i32) -> Option<i32> {
        self.0.get(&pair(first, second)).copied()
    }

    pub(crate) fn insert(&mut self, first: i32, second: i32, id: i32) {
        self.0.insert(pair(first, second), id);
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

/// The two numbers as one key. A number may be negative; the pair only has to
/// be distinct.
#[inline]
fn pair(first: i32, second: i32) -> u64 {
    (u64::from(first.cast_unsigned()) << 32) | u64::from(second.cast_unsigned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_halves_of_a_pair_do_not_swap() {
        let mut memo = Memo::new();
        assert_eq!(memo.get(3, 4), None);
        memo.insert(3, 4, 7);
        memo.insert(-1, 4, 8);
        assert_eq!(memo.get(3, 4), Some(7));
        assert_eq!(memo.get(-1, 4), Some(8));
        assert_eq!(memo.get(4, 3), None);
        memo.clear();
        assert_eq!(memo.get(3, 4), None);
    }
}
