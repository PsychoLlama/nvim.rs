#![forbid(unsafe_code)]
// libuv's own type names: the loop, its handles, its requests and the
// callback typedefs are that library's interface.
#![allow(non_camel_case_types)]

//! libuv's own types -- the loop, its handles and requests, the callback
//! typedefs -- laid out exactly as the library lays them out.

use libc::{gid_t, mode_t, off_t, pthread_mutex_t, pthread_rwlock_t, pthread_t, termios, uid_t};

pub use libc::{addrinfo, sockaddr};

pub type uv__io_cb =
    Option<unsafe extern "C" fn(*mut uv_loop_s, *mut uv__io_s, ::core::ffi::c_uint) -> ()>;
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct uv__io_s {
    pub cb: uv__io_cb,
    pub pending_queue: uv__queue,
    pub watcher_queue: uv__queue,
    pub pevents: ::core::ffi::c_uint,
    pub events: ::core::ffi::c_uint,
    pub fd: ::core::ffi::c_int,
}
pub type uv__io_t = uv__io_s;
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct uv__queue {
    pub next: *mut uv__queue,
    pub prev: *mut uv__queue,
}
#[repr(C)]
#[derive(Debug)]
pub struct uv__work {
    pub work: Option<unsafe extern "C" fn(*mut uv__work) -> ()>,
    pub done: Option<unsafe extern "C" fn(*mut uv__work, ::core::ffi::c_int) -> ()>,
    pub loop_0: *mut uv_loop_s,
    pub wq: uv__queue,
}
pub type uv_alloc_cb = Option<unsafe extern "C" fn(*mut uv_handle_t, usize, *mut uv_buf_t) -> ()>;
pub type uv_async_cb = Option<unsafe extern "C" fn(*mut uv_async_t) -> ()>;
#[repr(C)]
#[derive(Debug)]
pub struct uv_async_s {
    pub data: *mut ::core::ffi::c_void,
    pub loop_0: *mut uv_loop_t,
    pub type_0: uv_handle_type,
    pub close_cb: uv_close_cb,
    pub handle_queue: uv__queue,
    pub u: uv_async_s_u,
    pub next_closing: *mut uv_handle_t,
    pub flags: ::core::ffi::c_uint,
    pub async_cb: uv_async_cb,
    pub queue: uv__queue,
    pub pending: ::core::ffi::c_int,
}
#[repr(C)]
pub union uv_async_s_u {
    pub fd: ::core::ffi::c_int,
    pub reserved: [*mut ::core::ffi::c_void; 4],
}
pub type uv_async_t = uv_async_s;
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct uv_buf_t {
    pub base: *mut ::core::ffi::c_char,
    pub len: usize,
}
pub type uv_close_cb = Option<unsafe extern "C" fn(*mut uv_handle_t) -> ()>;
pub type uv_connect_cb = Option<unsafe extern "C" fn(*mut uv_connect_t, ::core::ffi::c_int) -> ()>;
#[repr(C)]
#[derive(Debug)]
pub struct uv_connect_s {
    pub data: *mut ::core::ffi::c_void,
    pub type_0: uv_req_type,
    /// `reserved[5]` + Unix's one-word `UV_REQ_PRIVATE_FIELDS` (libuv 1.53).
    pub reserved: [*mut ::core::ffi::c_void; 6],
    pub cb: uv_connect_cb,
    pub handle: *mut uv_stream_t,
    pub queue: uv__queue,
}
pub type uv_connect_t = uv_connect_s;
pub type uv_connection_cb =
    Option<unsafe extern "C" fn(*mut uv_stream_t, ::core::ffi::c_int) -> ()>;
#[repr(C)]
#[derive(Debug)]
pub struct uv_dirent_s {
    pub name: *const ::core::ffi::c_char,
    pub type_0: uv_dirent_type_t,
}
pub type uv_dirent_t = uv_dirent_s;
pub type uv_dirent_type_t = ::core::ffi::c_uint;
pub type uv_exit_cb =
    Option<unsafe extern "C" fn(*mut uv_process_t, i64, ::core::ffi::c_int) -> ()>;
pub type uv_file = ::core::ffi::c_int;
pub type uv_fs_cb = Option<unsafe extern "C" fn(*mut uv_fs_t) -> ()>;
#[repr(C)]
#[derive(Debug)]
pub struct uv_fs_s {
    pub data: *mut ::core::ffi::c_void,
    pub type_0: uv_req_type,
    /// `reserved[5]` + Unix's one-word `UV_REQ_PRIVATE_FIELDS` (libuv 1.53).
    pub reserved: [*mut ::core::ffi::c_void; 6],
    pub fs_type: uv_fs_type,
    pub loop_0: *mut uv_loop_t,
    pub cb: uv_fs_cb,
    pub result: isize,
    pub ptr: *mut ::core::ffi::c_void,
    pub path: *const ::core::ffi::c_char,
    pub statbuf: uv_stat_t,
    pub new_path: *const ::core::ffi::c_char,
    pub file: uv_file,
    pub flags: ::core::ffi::c_int,
    pub mode: mode_t,
    pub nbufs: ::core::ffi::c_uint,
    pub bufs: *mut uv_buf_t,
    pub off: off_t,
    pub uid: uv_uid_t,
    pub gid: uv_gid_t,
    pub atime: ::core::ffi::c_double,
    pub mtime: ::core::ffi::c_double,
    pub work_req: uv__work,
    pub bufsml: [uv_buf_t; 4],
}
pub type uv_fs_t = uv_fs_s;
pub type uv_fs_type = ::core::ffi::c_int;
pub type uv_getaddrinfo_cb =
    Option<unsafe extern "C" fn(*mut uv_getaddrinfo_t, ::core::ffi::c_int, *mut addrinfo) -> ()>;
#[repr(C)]
#[derive(Debug)]
pub struct uv_getaddrinfo_s {
    pub data: *mut ::core::ffi::c_void,
    pub type_0: uv_req_type,
    /// `reserved[5]` + Unix's one-word `UV_REQ_PRIVATE_FIELDS` (libuv 1.53).
    pub reserved: [*mut ::core::ffi::c_void; 6],
    pub loop_0: *mut uv_loop_t,
    pub work_req: uv__work,
    pub cb: uv_getaddrinfo_cb,
    pub hints: *mut addrinfo,
    pub hostname: *mut ::core::ffi::c_char,
    pub service: *mut ::core::ffi::c_char,
    pub addrinfo: *mut addrinfo,
    pub retcode: ::core::ffi::c_int,
}
pub type uv_getaddrinfo_t = uv_getaddrinfo_s;
pub type uv_gid_t = gid_t;
#[repr(C)]
#[derive(Debug)]
pub struct uv_handle_s {
    pub data: *mut ::core::ffi::c_void,
    pub loop_0: *mut uv_loop_t,
    pub type_0: uv_handle_type,
    pub close_cb: uv_close_cb,
    pub handle_queue: uv__queue,
    pub u: uv_handle_s_u,
    pub next_closing: *mut uv_handle_t,
    pub flags: ::core::ffi::c_uint,
}
#[repr(C)]
pub union uv_handle_s_u {
    pub fd: ::core::ffi::c_int,
    pub reserved: [*mut ::core::ffi::c_void; 4],
}
pub type uv_handle_t = uv_handle_s;
pub type uv_handle_type = ::core::ffi::c_uint;
pub const UV_TTY: uv_handle_type = 14;
pub const UV_NAMED_PIPE: uv_handle_type = 7;
pub const UV_TCP: uv_handle_type = 12;
pub const UV_FILE: uv_handle_type = 17;
pub const UV_UNKNOWN_HANDLE: uv_handle_type = 0;
pub type uv_idle_cb = Option<unsafe extern "C" fn(*mut uv_idle_t) -> ()>;
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct uv_idle_s {
    pub data: *mut ::core::ffi::c_void,
    pub loop_0: *mut uv_loop_t,
    pub type_0: uv_handle_type,
    pub close_cb: uv_close_cb,
    pub handle_queue: uv__queue,
    pub u: uv_idle_s_u,
    pub next_closing: *mut uv_handle_t,
    pub flags: ::core::ffi::c_uint,
    pub idle_cb: uv_idle_cb,
    pub queue: uv__queue,
}
#[derive(Copy, Clone)]
#[repr(C)]
pub union uv_idle_s_u {
    pub fd: ::core::ffi::c_int,
    pub reserved: [*mut ::core::ffi::c_void; 4],
}
pub type uv_idle_t = uv_idle_s;
#[repr(C)]
#[derive(Debug)]
pub struct uv_lib_t {
    pub handle: *mut ::core::ffi::c_void,
    pub errmsg: *mut ::core::ffi::c_char,
}
#[repr(C)]
#[derive(Debug)]
pub struct uv_loop_s {
    pub data: *mut ::core::ffi::c_void,
    pub active_handles: ::core::ffi::c_uint,
    pub handle_queue: uv__queue,
    pub active_reqs: uv_loop_s_active_reqs,
    pub internal_fields: *mut ::core::ffi::c_void,
    pub stop_flag: ::core::ffi::c_uint,
    pub flags: ::core::ffi::c_ulong,
    pub backend_fd: ::core::ffi::c_int,
    pub pending_queue: uv__queue,
    pub watcher_queue: uv__queue,
    pub watchers: *mut *mut uv__io_t,
    pub nwatchers: ::core::ffi::c_uint,
    pub nfds: ::core::ffi::c_uint,
    pub wq: uv__queue,
    pub wq_mutex: uv_mutex_t,
    pub wq_async: uv_async_t,
    pub cloexec_lock: uv_rwlock_t,
    pub closing_handles: *mut uv_handle_t,
    pub process_handles: uv__queue,
    pub prepare_handles: uv__queue,
    pub check_handles: uv__queue,
    pub idle_handles: uv__queue,
    pub async_handles: uv__queue,
    pub async_unused: Option<unsafe extern "C" fn() -> ()>,
    pub async_io_watcher: uv__io_t,
    pub async_wfd: ::core::ffi::c_int,
    pub timer_heap: uv_loop_s_timer_heap,
    pub timer_counter: u64,
    pub time: u64,
    pub signal_pipefd: [::core::ffi::c_int; 2],
    pub signal_io_watcher: uv__io_t,
    pub child_watcher: uv_signal_t,
    pub emfile_fd: ::core::ffi::c_int,
    pub inotify_read_watcher: uv__io_t,
    pub inotify_watchers: *mut ::core::ffi::c_void,
    pub inotify_fd: ::core::ffi::c_int,
}
#[repr(C)]
pub union uv_loop_s_active_reqs {
    pub unused: *mut ::core::ffi::c_void,
    pub count: ::core::ffi::c_uint,
}
#[repr(C)]
#[derive(Debug)]
pub struct uv_loop_s_timer_heap {
    pub min: *mut ::core::ffi::c_void,
    pub nelts: ::core::ffi::c_uint,
}
pub type uv_loop_t = uv_loop_s;
pub type uv_mutex_t = pthread_mutex_t;
/// glibc's `PTHREAD_MUTEX_INITIALIZER`, which is all-zero: what a `static`
/// libuv mutex starts as before `uv_mutex_init` runs.
pub const UV_MUTEX_INIT: uv_mutex_t = libc::PTHREAD_MUTEX_INITIALIZER;
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct uv_tty_s {
    pub data: *mut ::core::ffi::c_void,
    pub loop_0: *mut uv_loop_t,
    pub type_0: uv_handle_type,
    pub close_cb: uv_close_cb,
    pub handle_queue: uv__queue,
    pub u: uv_tty_s_u,
    pub next_closing: *mut uv_handle_t,
    pub flags: ::core::ffi::c_uint,
    pub write_queue_size: usize,
    pub alloc_cb: uv_alloc_cb,
    pub read_cb: uv_read_cb,
    pub connect_req: *mut uv_connect_t,
    pub shutdown_req: *mut uv_shutdown_t,
    pub io_watcher: uv__io_t,
    pub write_queue: uv__queue,
    pub write_completed_queue: uv__queue,
    pub connection_cb: uv_connection_cb,
    pub delayed_error: ::core::ffi::c_int,
    pub accepted_fd: ::core::ffi::c_int,
    pub queued_fds: *mut ::core::ffi::c_void,
    pub orig_termios: termios,
    pub mode: ::core::ffi::c_int,
}
#[derive(Copy, Clone)]
#[repr(C)]
pub union uv_tty_s_u {
    pub fd: ::core::ffi::c_int,
    pub reserved: [*mut ::core::ffi::c_void; 4],
}
pub type uv_tty_t = uv_tty_s;
pub type uv_tty_mode_t = ::core::ffi::c_uint;
pub const UV_TTY_MODE_NORMAL: uv_tty_mode_t = 0;
pub const UV_TTY_MODE_IO: uv_tty_mode_t = 2;
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct uv_pipe_s {
    pub data: *mut ::core::ffi::c_void,
    pub loop_0: *mut uv_loop_t,
    pub type_0: uv_handle_type,
    pub close_cb: uv_close_cb,
    pub handle_queue: uv__queue,
    pub u: uv_pipe_s_u,
    pub next_closing: *mut uv_handle_t,
    pub flags: ::core::ffi::c_uint,
    pub write_queue_size: usize,
    pub alloc_cb: uv_alloc_cb,
    pub read_cb: uv_read_cb,
    pub connect_req: *mut uv_connect_t,
    pub shutdown_req: *mut uv_shutdown_t,
    pub io_watcher: uv__io_t,
    pub write_queue: uv__queue,
    pub write_completed_queue: uv__queue,
    pub connection_cb: uv_connection_cb,
    pub delayed_error: ::core::ffi::c_int,
    pub accepted_fd: ::core::ffi::c_int,
    pub queued_fds: *mut ::core::ffi::c_void,
    pub ipc: ::core::ffi::c_int,
    pub pipe_fname: *const ::core::ffi::c_char,
}
#[derive(Copy, Clone)]
#[repr(C)]
pub union uv_pipe_s_u {
    pub fd: ::core::ffi::c_int,
    pub reserved: [*mut ::core::ffi::c_void; 4],
}
pub type uv_pipe_t = uv_pipe_s;
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct uv_process_options_s {
    pub exit_cb: uv_exit_cb,
    pub file: *const ::core::ffi::c_char,
    pub args: *mut *mut ::core::ffi::c_char,
    pub env: *mut *mut ::core::ffi::c_char,
    pub cwd: *const ::core::ffi::c_char,
    pub flags: ::core::ffi::c_uint,
    pub stdio_count: ::core::ffi::c_int,
    pub stdio: *mut uv_stdio_container_t,
    pub uid: uv_uid_t,
    pub gid: uv_gid_t,
}
pub type uv_process_options_t = uv_process_options_s;
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct uv_process_s {
    pub data: *mut ::core::ffi::c_void,
    pub loop_0: *mut uv_loop_t,
    pub type_0: uv_handle_type,
    pub close_cb: uv_close_cb,
    pub handle_queue: uv__queue,
    pub u: uv_process_s_u,
    pub next_closing: *mut uv_handle_t,
    pub flags: ::core::ffi::c_uint,
    pub exit_cb: uv_exit_cb,
    pub pid: ::core::ffi::c_int,
    pub queue: uv__queue,
    pub status: ::core::ffi::c_int,
}
#[derive(Copy, Clone)]
#[repr(C)]
pub union uv_process_s_u {
    pub fd: ::core::ffi::c_int,
    pub reserved: [*mut ::core::ffi::c_void; 4],
}
pub type uv_process_t = uv_process_s;
pub type uv_random_cb = Option<
    unsafe extern "C" fn(
        *mut uv_random_t,
        ::core::ffi::c_int,
        *mut ::core::ffi::c_void,
        usize,
    ) -> (),
>;
#[repr(C)]
#[derive(Debug)]
pub struct uv_random_s {
    pub data: *mut ::core::ffi::c_void,
    pub type_0: uv_req_type,
    /// `reserved[5]` + Unix's one-word `UV_REQ_PRIVATE_FIELDS` (libuv 1.53).
    pub reserved: [*mut ::core::ffi::c_void; 6],
    pub loop_0: *mut uv_loop_t,
    pub status: ::core::ffi::c_int,
    pub buf: *mut ::core::ffi::c_void,
    pub buflen: usize,
    pub cb: uv_random_cb,
    pub work_req: uv__work,
}
pub type uv_random_t = uv_random_s;
pub type uv_read_cb = Option<unsafe extern "C" fn(*mut uv_stream_t, isize, *const uv_buf_t) -> ()>;
pub type uv_req_type = ::core::ffi::c_uint;
pub type uv_run_mode = ::core::ffi::c_uint;
pub const UV_RUN_DEFAULT: uv_run_mode = 0;
pub const UV_RUN_ONCE: uv_run_mode = 1;
pub const UV_RUN_NOWAIT: uv_run_mode = 2;
pub type uv_rwlock_t = pthread_rwlock_t;
/// glibc's `PTHREAD_RWLOCK_INITIALIZER`, which is all-zero.
pub const UV_RWLOCK_INIT: uv_rwlock_t = libc::PTHREAD_RWLOCK_INITIALIZER;
pub type uv_thread_t = pthread_t;
pub type uv_shutdown_cb =
    Option<unsafe extern "C" fn(*mut uv_shutdown_t, ::core::ffi::c_int) -> ()>;
#[repr(C)]
#[derive(Debug)]
pub struct uv_shutdown_s {
    pub data: *mut ::core::ffi::c_void,
    pub type_0: uv_req_type,
    /// `reserved[5]` + Unix's one-word `UV_REQ_PRIVATE_FIELDS` (libuv 1.53).
    pub reserved: [*mut ::core::ffi::c_void; 6],
    pub handle: *mut uv_stream_t,
    pub cb: uv_shutdown_cb,
}
pub type uv_shutdown_t = uv_shutdown_s;
pub type uv_signal_cb = Option<unsafe extern "C" fn(*mut uv_signal_t, ::core::ffi::c_int) -> ()>;
#[repr(C)]
#[derive(Debug)]
pub struct uv_signal_s {
    pub data: *mut ::core::ffi::c_void,
    pub loop_0: *mut uv_loop_t,
    pub type_0: uv_handle_type,
    pub close_cb: uv_close_cb,
    pub handle_queue: uv__queue,
    pub u: uv_signal_s_u,
    pub next_closing: *mut uv_handle_t,
    pub flags: ::core::ffi::c_uint,
    pub signal_cb: uv_signal_cb,
    pub signum: ::core::ffi::c_int,
    pub tree_entry: uv_signal_s_tree_entry,
    pub caught_signals: ::core::ffi::c_uint,
    pub dispatched_signals: ::core::ffi::c_uint,
}
#[repr(C)]
#[derive(Debug)]
pub struct uv_signal_s_tree_entry {
    pub rbe_left: *mut uv_signal_s,
    pub rbe_right: *mut uv_signal_s,
    pub rbe_parent: *mut uv_signal_s,
    pub rbe_color: ::core::ffi::c_int,
}
#[repr(C)]
pub union uv_signal_s_u {
    pub fd: ::core::ffi::c_int,
    pub reserved: [*mut ::core::ffi::c_void; 4],
}
pub type uv_signal_t = uv_signal_s;
#[derive(Copy, Clone, Default, Debug)]
#[repr(C)]
pub struct uv_stat_t {
    pub st_dev: u64,
    pub st_mode: u64,
    pub st_nlink: u64,
    pub st_uid: u64,
    pub st_gid: u64,
    pub st_rdev: u64,
    pub st_ino: u64,
    pub st_size: u64,
    pub st_blksize: u64,
    pub st_blocks: u64,
    pub st_flags: u64,
    pub st_gen: u64,
    pub st_atim: uv_timespec_t,
    pub st_mtim: uv_timespec_t,
    pub st_ctim: uv_timespec_t,
    pub st_birthtim: uv_timespec_t,
}
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct uv_stdio_container_s {
    pub flags: uv_stdio_flags,
    pub data: uv_stdio_container_s_data,
}
#[derive(Copy, Clone)]
#[repr(C)]
pub union uv_stdio_container_s_data {
    pub stream: *mut uv_stream_t,
    pub fd: ::core::ffi::c_int,
}
pub type uv_stdio_container_t = uv_stdio_container_s;
pub type uv_stdio_flags = ::core::ffi::c_uint;
#[repr(C)]
#[derive(Debug)]
pub struct uv_stream_s {
    pub data: *mut ::core::ffi::c_void,
    pub loop_0: *mut uv_loop_t,
    pub type_0: uv_handle_type,
    pub close_cb: uv_close_cb,
    pub handle_queue: uv__queue,
    pub u: uv_stream_s_u,
    pub next_closing: *mut uv_handle_t,
    pub flags: ::core::ffi::c_uint,
    pub write_queue_size: usize,
    pub alloc_cb: uv_alloc_cb,
    pub read_cb: uv_read_cb,
    pub connect_req: *mut uv_connect_t,
    pub shutdown_req: *mut uv_shutdown_t,
    pub io_watcher: uv__io_t,
    pub write_queue: uv__queue,
    pub write_completed_queue: uv__queue,
    pub connection_cb: uv_connection_cb,
    pub delayed_error: ::core::ffi::c_int,
    pub accepted_fd: ::core::ffi::c_int,
    pub queued_fds: *mut ::core::ffi::c_void,
}
#[repr(C)]
pub union uv_stream_s_u {
    pub fd: ::core::ffi::c_int,
    pub reserved: [*mut ::core::ffi::c_void; 4],
}
pub type uv_stream_t = uv_stream_s;
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct uv_tcp_s {
    pub data: *mut ::core::ffi::c_void,
    pub loop_0: *mut uv_loop_t,
    pub type_0: uv_handle_type,
    pub close_cb: uv_close_cb,
    pub handle_queue: uv__queue,
    pub u: uv_tcp_s_u,
    pub next_closing: *mut uv_handle_t,
    pub flags: ::core::ffi::c_uint,
    pub write_queue_size: usize,
    pub alloc_cb: uv_alloc_cb,
    pub read_cb: uv_read_cb,
    pub connect_req: *mut uv_connect_t,
    pub shutdown_req: *mut uv_shutdown_t,
    pub io_watcher: uv__io_t,
    pub write_queue: uv__queue,
    pub write_completed_queue: uv__queue,
    pub connection_cb: uv_connection_cb,
    pub delayed_error: ::core::ffi::c_int,
    pub accepted_fd: ::core::ffi::c_int,
    pub queued_fds: *mut ::core::ffi::c_void,
}
#[derive(Copy, Clone)]
#[repr(C)]
pub union uv_tcp_s_u {
    pub fd: ::core::ffi::c_int,
    pub reserved: [*mut ::core::ffi::c_void; 4],
}
pub type uv_tcp_t = uv_tcp_s;
pub type uv_timer_cb = Option<unsafe extern "C" fn(*mut uv_timer_t) -> ()>;
#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct uv_timer_s {
    pub data: *mut ::core::ffi::c_void,
    pub loop_0: *mut uv_loop_t,
    pub type_0: uv_handle_type,
    pub close_cb: uv_close_cb,
    pub handle_queue: uv__queue,
    pub u: uv_timer_s_u,
    pub next_closing: *mut uv_handle_t,
    pub flags: ::core::ffi::c_uint,
    pub timer_cb: uv_timer_cb,
    pub node: uv_timer_s_node,
    pub timeout: u64,
    pub repeat: u64,
    pub start_id: u64,
}
#[derive(Copy, Clone)]
#[repr(C)]
pub union uv_timer_s_node {
    pub heap: [*mut ::core::ffi::c_void; 3],
    pub queue: uv__queue,
}
#[derive(Copy, Clone)]
#[repr(C)]
pub union uv_timer_s_u {
    pub fd: ::core::ffi::c_int,
    pub reserved: [*mut ::core::ffi::c_void; 4],
}
pub type uv_clock_id = ::core::ffi::c_uint;
pub const UV_CLOCK_REALTIME: uv_clock_id = 1;
#[repr(C)]
#[derive(Debug)]
pub struct uv_timespec64_t {
    pub tv_sec: i64,
    pub tv_nsec: i32,
}
pub type uv_timer_t = uv_timer_s;

impl Default for uv_timer_s {
    /// An uninitialised timer handle, every field what C's
    /// zero-initialisation would have left: `uv_timer_init` writes the ones
    /// libuv reads.
    fn default() -> Self {
        Self {
            data: ::core::ptr::null_mut(),
            loop_0: ::core::ptr::null_mut(),
            type_0: 0,
            close_cb: None,
            handle_queue: uv__queue {
                next: ::core::ptr::null_mut(),
                prev: ::core::ptr::null_mut(),
            },
            u: uv_timer_s_u { fd: 0 },
            next_closing: ::core::ptr::null_mut(),
            flags: 0,
            timer_cb: None,
            node: uv_timer_s_node {
                heap: [::core::ptr::null_mut(); 3],
            },
            timeout: 0,
            repeat: 0,
            start_id: 0,
        }
    }
}
/// libuv's own wall-clock struct, wide enough for a 64-bit `tv_sec` on every
/// platform (`uv_gettimeofday` fills it).
#[repr(C)]
#[derive(Debug)]
pub struct uv_timeval64_t {
    pub tv_sec: i64,
    pub tv_usec: i32,
}
#[derive(Copy, Clone, Default, Debug)]
#[repr(C)]
pub struct uv_timespec_t {
    pub tv_sec: ::core::ffi::c_long,
    pub tv_nsec: ::core::ffi::c_long,
}
pub type uv_uid_t = uid_t;
pub type uv_walk_cb =
    Option<unsafe extern "C" fn(*mut uv_handle_t, *mut ::core::ffi::c_void) -> ()>;
pub type uv_write_cb = Option<unsafe extern "C" fn(*mut uv_write_t, ::core::ffi::c_int) -> ()>;
#[repr(C)]
#[derive(Debug)]
pub struct uv_write_s {
    pub data: *mut ::core::ffi::c_void,
    pub type_0: uv_req_type,
    /// `reserved[5]` + Unix's one-word `UV_REQ_PRIVATE_FIELDS` (libuv 1.53).
    pub reserved: [*mut ::core::ffi::c_void; 6],
    pub cb: uv_write_cb,
    pub send_handle: *mut uv_stream_t,
    pub handle: *mut uv_stream_t,
    pub queue: uv__queue,
    pub write_index: ::core::ffi::c_uint,
    pub bufs: *mut uv_buf_t,
    pub nbufs: ::core::ffi::c_uint,
    pub error: ::core::ffi::c_int,
    pub bufsml: [uv_buf_t; 4],
}
pub type uv_write_t = uv_write_s;

// Zero-initialisers for the request types the transpile spelled out in full
// at every use. Hand-written because the raw-pointer fields have no `Default`
// of their own.

impl Default for uv__queue {
    fn default() -> Self {
        uv__queue {
            next: ::core::ptr::null_mut(),
            prev: ::core::ptr::null_mut(),
        }
    }
}

impl Default for uv__work {
    fn default() -> Self {
        uv__work {
            work: None,
            done: None,
            loop_0: ::core::ptr::null_mut(),
            wq: uv__queue::default(),
        }
    }
}

impl Default for uv_buf_t {
    fn default() -> Self {
        uv_buf_t {
            base: ::core::ptr::null_mut(),
            len: 0,
        }
    }
}

impl Default for uv_dirent_s {
    fn default() -> Self {
        uv_dirent_s {
            name: ::core::ptr::null(),
            type_0: 0,
        }
    }
}

impl Default for uv_fs_s {
    fn default() -> Self {
        uv_fs_s {
            data: ::core::ptr::null_mut(),
            type_0: 0,
            reserved: [::core::ptr::null_mut(); 6],
            fs_type: 0,
            loop_0: ::core::ptr::null_mut(),
            cb: None,
            result: 0,
            ptr: ::core::ptr::null_mut(),
            path: ::core::ptr::null(),
            statbuf: uv_stat_t::default(),
            new_path: ::core::ptr::null(),
            file: 0,
            flags: 0,
            mode: 0,
            nbufs: 0,
            bufs: ::core::ptr::null_mut(),
            off: 0,
            uid: 0,
            gid: 0,
            atime: 0.,
            mtime: 0.,
            work_req: uv__work::default(),
            bufsml: [uv_buf_t::default(); 4],
        }
    }
}
/// `Debug` for a union with no tag of its own: which arm is live is the
/// handle's type to say, so the impl names the union and prints no arm.
macro_rules! untagged_union_debug {
    ($($Union:ident),+ $(,)?) => {
        $(
            impl ::core::fmt::Debug for $Union {
                fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                    f.debug_struct(stringify!($Union)).finish_non_exhaustive()
                }
            }
        )+
    };
}

untagged_union_debug!(
    uv_async_s_u,
    uv_handle_s_u,
    uv_idle_s_u,
    uv_loop_s_active_reqs,
    uv_tty_s_u,
    uv_pipe_s_u,
    uv_process_s_u,
    uv_signal_s_u,
    uv_stdio_container_s_data,
    uv_stream_s_u,
    uv_tcp_s_u,
    uv_timer_s_node,
    uv_timer_s_u
);
