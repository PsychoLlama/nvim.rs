//! The hasher behind the tree's id tables.

use core::hash::{BuildHasherDefault, Hasher};
use std::collections::HashMap;

/// A `HashMap` on [`IdHasher`]: `const`-constructible, which
/// `std::collections::HashMap`'s randomly seeded default is not, and an empty
/// tree is a `const`.
pub(crate) type IdMap<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;

/// An empty [`IdMap`]. The keys are lookup handles and node ids the tree
/// made itself, so there is nothing for a seeded hasher to defend against.
pub(crate) const fn id_map<K, V>() -> IdMap<K, V> {
    HashMap::with_hasher(BuildHasherDefault::new())
}

/// Mixes an id so the top bits — which the hash table probes first — depend
/// on all of it: splitmix64's finaliser. Ids are small and consecutive,
/// which the identity hash spreads badly and SipHash costs too much for.
#[derive(Default, Debug)]
pub(crate) struct IdHasher(u64);

impl IdHasher {
    fn mix(&mut self, x: u64) {
        let x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        self.0 = x ^ (x >> 31);
    }
}

impl Hasher for IdHasher {
    fn write_u64(&mut self, n: u64) {
        self.mix(n);
    }

    fn write_u32(&mut self, n: u32) {
        self.mix(u64::from(n));
    }

    fn write(&mut self, _bytes: &[u8]) {
        unreachable!("the tree's tables are keyed by integers");
    }

    fn finish(&self) -> u64 {
        self.0
    }
}
