//! The client: a channel to a server, and a terminal to show it on.
//!
//! [`run`] attaches to the server as a UI and then does one thing for good:
//! turn each `redraw` event the server sends into a change to the terminal
//! ([`apply`]). What is not here is anything about the terminal: this
//! module knows only the protocol.

#![forbid(unsafe_code)]

mod events;
mod grid;
mod session;

pub use events::MAX_ATTR_ID;
pub(crate) use events::{Handler, handler};
pub use session::{
    announced_exit, channel, forwards_stdin, is_client, reattach_to_restarted_server, run,
    set_channel, set_forwards_stdin, stop, stop_with_error,
};
pub(crate) use session::{attach, detach, notify, set_size};

use crate::redraw::{Call, Event};

/// Put `event` on the screen. One that arrives while the client is attached
/// to no server is dropped.
pub fn apply(event: Event) {
    if !session::is_attached() {
        return;
    }
    match event.0 {
        Call::Line(line) => grid::raw_line(&line),
        Call::Other(apply, args) => {
            if let Some(args) = args.into_array() {
                apply(args);
            }
        }
        Call::Unknown => {}
    }
}
