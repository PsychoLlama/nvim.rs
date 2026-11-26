#![forbid(unsafe_code)]
// the C library's typedefs, spelled as `<stdint.h>` and `<termios.h>` spell
// them.
#![allow(non_camel_case_types)]

// The nominal C aggregates every libc prototype names -- `FILE`, `termios`,
// `winsize`, `tm`, `iovec` -- are re-exports of the `libc` crate's, so a
// declaration there and a call site here agree by construction instead of by
// inspection.
//
// The scalar typedefs stay spelled out. A type alias is transparent, so
// `time_t = c_long` already *is* `libc::time_t`; re-exporting would buy no
// type identity.

// The standard descriptors, which a dozen modules had each spelled out.
pub use ::libc::{STDERR_FILENO, STDIN_FILENO, STDOUT_FILENO};

pub use ::libc::{FILE, iovec, termios, tm, winsize};

pub type __builtin_va_list = [__va_list_tag; 1];
pub type __compar_fn_t = Option<
    unsafe extern "C" fn(
        *const ::core::ffi::c_void,
        *const ::core::ffi::c_void,
    ) -> ::core::ffi::c_int,
>;
pub type __gnuc_va_list = __builtin_va_list;
#[repr(C)]
#[derive(Debug)]
pub struct __va_list_tag {
    pub gp_offset: ::core::ffi::c_uint,
    pub fp_offset: ::core::ffi::c_uint,
    pub overflow_arg_area: *mut ::core::ffi::c_void,
    pub reg_save_area: *mut ::core::ffi::c_void,
}
pub type cc_t = ::core::ffi::c_uchar;
pub type gid_t = ::core::ffi::c_uint;
pub type iconv_t = *mut ::core::ffi::c_void;
pub type int16_t = i16;
pub type int32_t = i32;
pub type int64_t = i64;
pub type int8_t = i8;
pub type intmax_t = ::libc::intmax_t;
pub type intptr_t = isize;
pub type mode_t = ::core::ffi::c_uint;
pub type off_t = ::core::ffi::c_long;
pub type pid_t = ::core::ffi::c_int;
pub type ptrdiff_t = isize;
pub type sa_family_t = ::core::ffi::c_ushort;
pub type size_t = usize;
pub type speed_t = ::core::ffi::c_uint;
pub type tcflag_t = ::core::ffi::c_uint;
pub type ssize_t = isize;
pub type time_t = ::core::ffi::c_long;
pub type uid_t = ::core::ffi::c_uint;
pub type uint16_t = u16;
pub type uint32_t = u32;
pub type uint64_t = u64;
pub type uint8_t = u8;
pub type uintmax_t = ::libc::uintmax_t;
pub type uintptr_t = usize;
pub type va_list = __gnuc_va_list;
