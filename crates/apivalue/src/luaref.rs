//! References to Lua values, which a host owns.
//!
//! [`Object::LuaRef`](crate::Object::LuaRef) holds a slot of a Lua state's
//! registry. The value owns that slot -- a copy needs a slot of its own and
//! a drop frees it -- but the registry is the host's, so the host
//! [`install`]s the three things a value asks of it. A process that never
//! installs any has no registry: a reference there is a plain number, which
//! copies as it stands and releases nothing.

use std::sync::OnceLock;

use crate::object::LuaRef;

/// The reference that names nothing: Lua's `LUA_NOREF`. What a reference
/// is overwritten with once it has been released where it stands.
pub const NOREF: LuaRef = -2;

/// What a host does for the references its values hold.
#[derive(Debug)]
pub struct LuaRefs {
    /// A second reference to what `reference` names.
    pub retain: fn(reference: LuaRef) -> LuaRef,
    /// Free `reference`'s slot.
    pub release: fn(reference: LuaRef),
    /// How to show `reference` to a peer that cannot hold one, if the host
    /// knows more than its number.
    pub describe: fn(reference: LuaRef) -> Option<Vec<u8>>,
}

static HOST: OnceLock<&'static LuaRefs> = OnceLock::new();

/// Make `host` the owner of every reference from here on. The first call
/// decides; a later one changes nothing.
pub fn install(host: &'static LuaRefs) {
    HOST.get_or_init(|| host);
}

pub(crate) fn retain(reference: LuaRef) -> LuaRef {
    HOST.get()
        .map_or(reference, |host| (host.retain)(reference))
}

pub(crate) fn release(reference: LuaRef) {
    if let Some(host) = HOST.get() {
        (host.release)(reference);
    }
}

pub(crate) fn describe(reference: LuaRef) -> Option<Vec<u8>> {
    HOST.get().and_then(|host| (host.describe)(reference))
}
