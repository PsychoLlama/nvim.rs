//! Who is on the other end of a channel.
//!
//! `nvim_set_client_info` records a client's name, version, methods and
//! attributes against its channel, and `nvim_get_chan_info` renders that
//! back for one channel (`nvim_list_chans` for all of them).
//! `nvim_get_api_info` is what a client calls first: its own channel id
//! plus the packed api metadata.

#![forbid(unsafe_code)]

use super::*;
use crate::api::keysets::KeyDict_chan_set;
use crate::api::private::validate::err_bad_number;
use crate::autocmd::defs::AutoEvent;
use crate::channel::channel_event;
use crate::types::DictBuilder;

pub fn nvim_get_api_info(channel_id: uint64_t) -> Array {
    let mut rv = Vec::with_capacity(2 as size_t);
    debug_assert!(
        channel_id <= 9223372036854775807 as uint64_t,
        "channel_id <= INT64_MAX"
    );
    rv.push(Object::integer(channel_id.cast_signed()));
    rv.push(api_metadata());
    rv.into()
}

pub fn nvim_set_client_info(
    channel_id: uint64_t,
    name: ApiString,
    mut version: ApiDict,
    type_0: ApiString,
    methods: ApiDict,
    attributes: ApiDict,
) {
    let mut info = DictBuilder::with_capacity(5);
    info.insert(c"name", Object::string(name));
    // A client that did not say which major version it speaks is version 0.
    let has_major = version.iter().any(|pair| pair.key.bytes() == b"major");
    if !has_major {
        let mut grown = version.into_builder();
        grown.insert(c"major", Object::integer(0 as Integer));
        version = grown.finish();
    }
    info.insert(c"version", Object::dict(version));
    info.insert(c"type", Object::string(type_0));
    info.insert(c"methods", Object::dict(methods));
    info.insert(c"attributes", Object::dict(attributes));
    rpc_set_client_info(channel_id, info.finish());
}

/// Set properties of channel `chan` (0: the calling RPC channel): `detach`
/// (closing it does not exit Nvim), `trust` (accept the peer's API calls),
/// `addr` (the address the peer reaches this server by, which `:restart`
/// hands back to a UI).
pub fn nvim_chan_set(
    channel_id: uint64_t,
    mut chan: Integer,
    config: &mut KeyDict_chan_set,
) -> Result<(), Error> {
    if chan == 0 && !is_internal_call(channel_id) {
        chan = channel_id.cast_signed();
    }
    let found = u64::try_from(chan).ok().and_then(|id| {
        with_channel(id, |channel| {
            if let Some(detach) = config.detach {
                channel.detach = detach;
            }
            if let Some(trust) = config.trust {
                channel.trust = trust;
            }
            if let Some(addr) = &config.addr {
                // An empty address clears the hint.
                channel.addr = (!addr.is_empty()).then(|| addr.as_cstr().to_owned());
            }
        })
        .map(|()| id)
    });
    let Some(id) = found else {
        return Err(err_bad_number(c"chan", chan));
    };
    if config.detach.is_some() || config.trust.is_some() || config.addr.is_some() {
        channel_event(id, AutoEvent::ChanInfo);
    }
    Ok(())
}

pub fn nvim_get_chan_info(channel_id: uint64_t, mut chan: Integer) -> ApiDict {
    if chan < 0 as Integer {
        return ApiDict::new();
    }
    if chan == 0 as Integer && !is_internal_call(channel_id) {
        debug_assert!(
            channel_id <= 9223372036854775807 as uint64_t,
            "channel_id <= INT64_MAX"
        );
        chan = channel_id.cast_signed();
    }
    channel_info(chan.cast_unsigned())
}

pub fn nvim_list_chans() -> Array {
    channel_all_info()
}

pub fn nvim_list_uis() -> Array {
    ui_array()
}
