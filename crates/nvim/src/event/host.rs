//! The editor as the host of its streams and children.

#![forbid(unsafe_code)]

use core::ffi::{CStr, c_int};

use crate::input::state::GOT_INT;
use crate::memory::{BLOCK_SIZE, block_vec, recycle_block};
use crate::os::cshim::gettext;
use crate::os::proc::os_proc_tree_kill;
use crate::startup::{
    EXITING, UI_CLIENT_CHANNEL_ID, UI_CLIENT_FORWARD_STDIN, os_exit, preserve_exit,
};

// A stream reads into one of the editor's pool blocks.
const _: () = assert!(streams::ARENA_BLOCK_SIZE == BLOCK_SIZE);

static HOST: streams::Host = streams::Host {
    interrupted: || GOT_INT.get(),
    clear_interrupt: || GOT_INT.set(false),
    exiting: || EXITING.get(),
    exit,
    forward_stdin: || UI_CLIENT_FORWARD_STDIN.get(),
    kill_tree: |pid, signal| {
        os_proc_tree_kill(pid, signal);
    },
    take_block: block_vec,
    recycle_block,
    translate,
};

/// Make the editor the host of every stream and child, and set up the
/// job-control handles on the loop. Called as the loop comes up, before
/// the first stream is opened.
pub(crate) fn job_control_init() {
    streams::install(&HOST);
    streams::proc::job_control_init();
}

/// The editor's link to the outside is gone: a UI client exits with its
/// server's status, and anything else preserves its swap files and exits.
fn exit(status: c_int) {
    if !EXITING.get() {
        if UI_CLIENT_CHANNEL_ID.get() != 0 {
            os_exit(status);
        } else {
            // The only other caller is `rpc_close`, which passes 0.
            debug_assert!(status == 0);
            preserve_exit(None);
        }
    }
}

fn translate(msgid: &'static CStr) -> &'static CStr {
    gettext(msgid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_cell::editor_state_lock;

    /// A stream reads a whole block's worth into what the host hands it,
    /// and what it gives back is what the pool hands out next.
    #[test]
    fn a_block_from_the_host_is_the_pools() {
        let _held = editor_state_lock();
        let block = (HOST.take_block)();
        assert!(block.is_empty());
        assert!(block.capacity() >= streams::ARENA_BLOCK_SIZE);
        let address = block.as_ptr();
        (HOST.recycle_block)(block);
        let again = (HOST.take_block)();
        assert_eq!(again.as_ptr(), address);
    }

    /// Without a catalogue a message is its own translation.
    #[test]
    fn an_unknown_message_translates_to_itself() {
        let msgid = c"no catalogue has this streams message";
        assert_eq!(translate(msgid), msgid);
    }
}
