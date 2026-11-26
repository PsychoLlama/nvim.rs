//! The hand-written layouts, held to the library that is linked.
//!
//! libuv reports `sizeof` each handle and request struct at run time
//! (`uv_handle_size`, `uv_req_size`, `uv_loop_size`) so that a binding can
//! allocate them without the header. Here the same numbers check the header's
//! copy: a struct this crate lays out shorter than the library does would be
//! written past its end by the first call that takes it.
//!
//! Size is not the whole layout, but libuv's structs grow at the tail and
//! the fields the editor reads (`data`, `loop_0`, `type_0`, `flags`) sit in
//! the shared head, so a bump of the pinned library that changes one shows
//! up here.

use core::mem::size_of;
use uv::{
    uv_async_t, uv_connect_t, uv_fs_t, uv_getaddrinfo_t, uv_handle_size, uv_handle_t,
    uv_handle_type, uv_idle_t, uv_loop_size, uv_loop_t, uv_pipe_t, uv_process_t, uv_random_t,
    uv_req_size, uv_req_type, uv_shutdown_t, uv_signal_t, uv_stream_t, uv_tcp_t, uv_timer_t,
    uv_tty_t, uv_version, uv_write_t,
};

// `uv_handle_type`, in `UV_HANDLE_TYPE_MAP`'s order.
const UV_ASYNC: uv_handle_type = 1;
const UV_HANDLE: uv_handle_type = 5;
const UV_IDLE: uv_handle_type = 6;
const UV_PROCESS: uv_handle_type = 10;
const UV_STREAM: uv_handle_type = 11;
const UV_TCP: uv_handle_type = 12;
const UV_TIMER: uv_handle_type = 13;
const UV_SIGNAL: uv_handle_type = 16;

// `uv_req_type`, in `UV_REQ_TYPE_MAP`'s order.
const UV_CONNECT: uv_req_type = 2;
const UV_WRITE: uv_req_type = 3;
const UV_SHUTDOWN: uv_req_type = 4;
const UV_FS: uv_req_type = 6;
const UV_GETADDRINFO: uv_req_type = 8;
const UV_RANDOM: uv_req_type = 10;

#[test]
fn the_library_is_libuv_one() {
    assert_eq!(uv_version() >> 16, 1, "{:#x}", uv_version());
}

#[test]
fn the_loop_is_the_size_the_library_says() {
    assert_eq!(size_of::<uv_loop_t>(), uv_loop_size());
}

#[test]
fn every_handle_is_the_size_the_library_says() {
    let handles = [
        ("uv_async_t", size_of::<uv_async_t>(), UV_ASYNC),
        ("uv_handle_t", size_of::<uv_handle_t>(), UV_HANDLE),
        ("uv_idle_t", size_of::<uv_idle_t>(), UV_IDLE),
        ("uv_pipe_t", size_of::<uv_pipe_t>(), uv::UV_NAMED_PIPE),
        ("uv_process_t", size_of::<uv_process_t>(), UV_PROCESS),
        ("uv_signal_t", size_of::<uv_signal_t>(), UV_SIGNAL),
        ("uv_stream_t", size_of::<uv_stream_t>(), UV_STREAM),
        ("uv_tcp_t", size_of::<uv_tcp_t>(), UV_TCP),
        ("uv_timer_t", size_of::<uv_timer_t>(), UV_TIMER),
        ("uv_tty_t", size_of::<uv_tty_t>(), uv::UV_TTY),
    ];
    for (name, ours, kind) in handles {
        assert_eq!(ours, uv_handle_size(kind), "{name}");
    }
}

#[test]
fn every_request_is_the_size_the_library_says() {
    let requests = [
        ("uv_connect_t", size_of::<uv_connect_t>(), UV_CONNECT),
        ("uv_fs_t", size_of::<uv_fs_t>(), UV_FS),
        (
            "uv_getaddrinfo_t",
            size_of::<uv_getaddrinfo_t>(),
            UV_GETADDRINFO,
        ),
        ("uv_random_t", size_of::<uv_random_t>(), UV_RANDOM),
        ("uv_shutdown_t", size_of::<uv_shutdown_t>(), UV_SHUTDOWN),
        ("uv_write_t", size_of::<uv_write_t>(), UV_WRITE),
    ];
    for (name, ours, kind) in requests {
        assert_eq!(ours, uv_req_size(kind), "{name}");
    }
}

#[test]
fn a_type_the_library_does_not_know_has_no_size() {
    assert_eq!(uv_handle_size(uv::UV_UNKNOWN_HANDLE), usize::MAX);
    assert_eq!(uv_handle_size(uv::UV_FILE), usize::MAX);
}

#[test]
fn an_io_error_becomes_its_negated_errno() {
    let missing = std::io::Error::from_raw_os_error(libc::ENOENT);
    assert_eq!(uv::uv_code(&missing), uv::UV_ENOENT);
    let unnamed = std::io::Error::other("no code");
    assert_eq!(uv::uv_code(&unnamed), uv::UV_EIO);
}
