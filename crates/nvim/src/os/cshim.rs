//! The C library surface the `libc` crate does not carry.
//!
//! Everything else comes straight from that crate: modules `use libc::{..}`
//! and link against the platform C library. What is left here is the genuine
//! remainder -- glibc's `__ctype_b_loc` table, the `getc`/`putc`
//! and `vsnprintf` prototypes the crate omits, `<wctype.h>`'s
//! `towupper`/`towlower`, `strtoimax`, `tzset`, and the four `static mut`
//! globals -- plus the Rust stand-ins the `just miri` lane needs for the
//! handful of string functions it reaches, which Miri cannot call through.

#![deny(unsafe_op_in_unsafe_fn)]
// Unsafe perimeter: the `os/` row in docs/perimeter.md.
#![allow(unsafe_code)]
// `wint_t`, from the C library's `<wctype.h>`.
#![allow(non_camel_case_types)]

// No forbid(unsafe_code): edition 2024 trips the unsafe_code lint on the
// extern block below, and declaring the foreign surface is this file's
// entire job.

use ::libc::{FILE, intmax_t, size_t};

/// `wchar_t` widened for `towupper`/`towlower`. The `libc` crate has no
/// `<wchar.h>` types, so this boundary owns its own argument type.
pub type wint_t = ::core::ffi::c_uint;

// Miri interprets MIR and cannot call the platform C library, so these six
// take the Rust definitions further down instead of the crate's declarations.
#[cfg(not(miri))]
pub use ::libc::{memmove, snprintf, strchr, strncasecmp, strncmp, strstr};

/// `strncasecmp` over two C strings: at most `len` bytes, folded with the
/// process locale's table. A `len` past the shorter string's end compares its
/// NUL too, so `len = b.count_bytes() + 1` asks whether the two are equal.
pub(crate) fn cstr_ncasecmp(
    a: &::core::ffi::CStr,
    b: &::core::ffi::CStr,
    len: usize,
) -> ::core::ffi::c_int {
    // SAFETY: both strings are NUL-terminated, and `strncasecmp` stops at the
    // first NUL of either.
    unsafe { strncasecmp(a.as_ptr(), b.as_ptr(), len) }
}

/// glibc's `__ctype_b_loc()` class bits, as [`ctype_bits`] answers them:
/// the upper-case bit, the one `isupper()` reads.
pub(crate) const IS_UPPER: ::core::ffi::c_ushort = 256;
/// `__ctype_b_loc()`'s lower-case bit, the one `islower()` reads.
pub(crate) const IS_LOWER: ::core::ffi::c_ushort = 512;
/// The alphabetic bit, the one `isalpha()` reads.  Locale-dependent.
pub(crate) const IS_ALPHA: ::core::ffi::c_ushort = 1024;
/// The alphanumeric bit of the C library's `__ctype_b_loc()` table, the one
/// `isalnum()` reads.  Locale-dependent by construction.
pub(crate) const IS_ALNUM: ::core::ffi::c_ushort = 8;

/// The whitespace bit, the one `isspace()` reads.  Locale-dependent.
pub(crate) const IS_SPACE: ::core::ffi::c_ushort = 8192;

/// The character-class bits glibc's table holds for byte `c` in the process
/// locale -- what `isalnum(c)` and friends test, `IS_ALNUM` and the rest.
pub(crate) fn ctype_bits(c: u8) -> ::core::ffi::c_ushort {
    // SAFETY: the table `__ctype_b_loc` answers is valid for every `unsigned
    // char` (and EOF) for the life of the thread.
    unsafe { *(*__ctype_b_loc()).add(usize::from(c)) }
}

/// `strtod` over the start of `text`: the value, and how many bytes it took
/// (none when `text` does not start with a number). The end of the slice
/// ends the number.
pub(crate) fn strtod_prefix(text: &[u8]) -> (f64, usize) {
    let mut terminated = Vec::with_capacity(text.len() + 1);
    terminated.extend_from_slice(text);
    terminated.push(0);
    let start = terminated.as_ptr().cast::<::core::ffi::c_char>();
    let mut end: *mut ::core::ffi::c_char = ::core::ptr::null_mut();
    // SAFETY: a NUL-terminated copy; `strtod` leaves `end` inside it.
    let value = unsafe { ::libc::strtod(start, &raw mut end) };
    (value, end.addr() - start.addr())
}

/// `towupper(c)`: the process locale's uppercase of wide character `c`.
pub(crate) fn wide_toupper(c: wint_t) -> wint_t {
    // SAFETY: a pure function of one wide character.
    unsafe { towupper(c) }
}

/// `towlower(c)`: the process locale's lowercase of wide character `c`.
pub(crate) fn wide_tolower(c: wint_t) -> wint_t {
    // SAFETY: a pure function of one wide character.
    unsafe { towlower(c) }
}

/// `toupper(c)`: the process locale's uppercase of byte value `c`, which
/// may differ from ASCII's (the Turkish dotless i).
pub(crate) fn byte_toupper(c: ::core::ffi::c_int) -> ::core::ffi::c_int {
    // SAFETY: a pure function of one byte value.
    unsafe { ::libc::toupper(c) }
}

/// `tolower(c)`, the mirror of [`byte_toupper`].
pub(crate) fn byte_tolower(c: ::core::ffi::c_int) -> ::core::ffi::c_int {
    // SAFETY: a pure function of one byte value.
    unsafe { ::libc::tolower(c) }
}

unsafe extern "C" {
    /// glibc's character-class table, which `isalpha` and friends index.
    pub fn __ctype_b_loc() -> *mut *const ::core::ffi::c_ushort;

    // `getc`/`putc` are macros in the C standard, so the crate skips them;
    // glibc exports the functions, and this is the spelling upstream used.
    pub fn getc(__stream: *mut FILE) -> ::core::ffi::c_int;
    pub fn putc(__c: ::core::ffi::c_int, __stream: *mut FILE) -> ::core::ffi::c_int;

    // `<wctype.h>`: the locale-sensitive wide-character case folds, absent
    // from the `libc` crate.
    #[cfg(not(miri))]
    pub fn towlower(__wc: wint_t) -> wint_t;
    #[cfg(not(miri))]
    pub fn towupper(__wc: wint_t) -> wint_t;

    /// Takes a `va_list`, which the `libc` crate has no spelling for.
    pub fn vsnprintf(
        __s: *mut ::core::ffi::c_char,
        __maxlen: size_t,
        __format: *const ::core::ffi::c_char,
        __arg: ::core::ffi::VaList,
    ) -> ::core::ffi::c_int;

    /// `<inttypes.h>`, which the `libc` crate does not cover.
    #[cfg(not(miri))]
    pub fn strtoimax(
        __nptr: *const ::core::ffi::c_char,
        __endptr: *mut *mut ::core::ffi::c_char,
        __base: ::core::ffi::c_int,
    ) -> intmax_t;

    /// `<time.h>`, absent from the `libc` crate.
    pub fn tzset();

    // The environment block and the two stdio streams. The `libc` crate
    // declares none of the three.
    pub static mut environ: *mut *mut ::core::ffi::c_char;
    pub static mut stderr: *mut FILE;
    pub static mut stdout: *mut FILE;
}

// Miri interprets MIR and cannot call the platform C library, so the pure
// string functions the `just miri` test lane reaches get Rust definitions
// with C-locale semantics here. Same import path, link-time symbol otherwise.
/// The exact format strings `vim_vsnprintf` constructs for the conversions it
/// delegates to libc, plus literal text around plain `%s`/`%d`/`%i`/`%u`/
/// `%c`/`%%` conversions -- what the editor's own message templates use.
/// `%g` never reaches here (vim rewrites it to `%e`/`%f` first), and neither
/// do inf/nan (vim formats those itself). Anything unrecognized is a loud
/// panic rather than a silent wrong answer.
///
/// # Safety
///
/// As C's `snprintf`: `__s` must point at `__maxlen` writable bytes the
/// caller owns, `__format` at a NUL-terminated format, and the variadic
/// arguments must be exactly the ones its conversions name, at the types they
/// name.
#[cfg(miri)]
pub unsafe extern "C" fn snprintf(
    __s: *mut ::core::ffi::c_char,
    __maxlen: size_t,
    __format: *const ::core::ffi::c_char,
    mut __args: ...
) -> ::core::ffi::c_int {
    fn exp_notation(v: f64, prec: usize, upper: bool) -> String {
        let s = format!("{v:.prec$e}");
        let (mantissa, exp) = s.split_once('e').expect("exponent in {:e} output");
        let exp: i32 = exp.parse().expect("numeric exponent");
        let e = if upper { 'E' } else { 'e' };
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{mantissa}{e}{sign}{:02}", exp.abs())
    }

    let mut ap: ::core::ffi::VaList;
    ap = __args.clone();
    let whole = unsafe { ::core::ffi::CStr::from_ptr(__format) }
        .to_str()
        .expect("snprintf shim: non-UTF-8 format");
    // One conversion at a time, the literal text between them copied: the
    // editor's own messages (`"Error in %s:"`) reach here too, not only the
    // single conversions `vim_vsnprintf` hands down.
    let mut out = String::new();
    let mut rest = whole;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        let spec_len = 1 + rest[at + 1..]
            .find(|c: char| !"+- #0123456789.lhz".contains(c))
            .map_or(rest.len() - at - 1, |n| n + 1);
        let fmt = &rest[at..at + spec_len];
        rest = &rest[at + spec_len..];
        let one = match fmt {
            "%%" => "%".to_string(),
            "%s" => {
                let p = unsafe { ap.next_arg::<*const ::core::ffi::c_char>() };
                unsafe { ::core::ffi::CStr::from_ptr(p) }
                    .to_string_lossy()
                    .into_owned()
            }
            // An integer conversion with an optional `-`/`0` flag, a width
            // and an `l` length: `"line %4ld:"`, `"%3d"`.
            _ if fmt.ends_with(['d', 'i', 'u', 'c'])
                && !fmt.contains(['.', '+', ' ', '#', 'h', 'z']) =>
            {
                let body = &fmt[1..fmt.len() - 1];
                let (left, body) = match body.strip_prefix('-') {
                    Some(body) => (true, body),
                    None => (false, body),
                };
                let (long, body) = match body.strip_suffix('l') {
                    Some(body) => (true, body),
                    None => (false, body),
                };
                let zero = body.starts_with('0');
                let width: usize = if body.is_empty() {
                    0
                } else {
                    body.parse()
                        .unwrap_or_else(|_| panic!("snprintf shim: bad format {fmt:?}"))
                };
                let text = match (fmt.as_bytes()[fmt.len() - 1], long) {
                    (b'c', _) => {
                        char::from(unsafe { ap.next_arg::<::core::ffi::c_int>() } as u8).to_string()
                    }
                    (b'u', true) => unsafe { ap.next_arg::<::core::ffi::c_ulong>() }.to_string(),
                    (b'u', false) => unsafe { ap.next_arg::<::core::ffi::c_uint>() }.to_string(),
                    (_, true) => unsafe { ap.next_arg::<::core::ffi::c_long>() }.to_string(),
                    (_, false) => unsafe { ap.next_arg::<::core::ffi::c_int>() }.to_string(),
                };
                if left {
                    format!("{text:<width$}")
                } else if zero {
                    match text.strip_prefix('-') {
                        Some(digits) => format!("-{digits:0>w$}", w = width.saturating_sub(1)),
                        None => format!("{text:0>width$}"),
                    }
                } else {
                    format!("{text:>width$}")
                }
            }
            _ => match fmt {
                "%p" => {
                    let p = unsafe { ap.next_arg::<*mut ::core::ffi::c_void>() };
                    if p.is_null() {
                        "(nil)".to_string()
                    } else {
                        format!("{:#x}", p.addr())
                    }
                }
                "%ld" => unsafe { ap.next_arg::<::core::ffi::c_long>() }.to_string(),
                "%lu" => unsafe { ap.next_arg::<::core::ffi::c_ulong>() }.to_string(),
                "%lo" => format!("{:o}", unsafe { ap.next_arg::<::core::ffi::c_ulong>() }),
                "%lx" => format!("{:x}", unsafe { ap.next_arg::<::core::ffi::c_ulong>() }),
                "%lX" => format!("{:X}", unsafe { ap.next_arg::<::core::ffi::c_ulong>() }),
                ".%d" => format!(".{}", unsafe { ap.next_arg::<::core::ffi::c_int>() }),
                _ => {
                    // The float formats: %[+ ]?(\.\d+)?[fFeE], default precision 6.
                    let rest = fmt
                        .strip_prefix('%')
                        .unwrap_or_else(|| panic!("snprintf shim: unsupported format {fmt:?}"));
                    let (sign_flag, rest) = match rest.as_bytes().first() {
                        Some(b'+') => (Some('+'), &rest[1..]),
                        Some(b' ') => (Some(' '), &rest[1..]),
                        _ => (None, rest),
                    };
                    let (prec, spec) = match rest.strip_prefix('.') {
                        Some(r) => {
                            let (digits, spec) = r.split_at(r.len() - 1);
                            (
                                digits.parse().unwrap_or_else(|_| {
                                    panic!("snprintf shim: bad format {fmt:?}")
                                }),
                                spec,
                            )
                        }
                        None => (6, rest),
                    };
                    let v = unsafe { ap.next_arg::<::core::ffi::c_double>() };
                    let mut s = match spec {
                        "f" | "F" => format!("{v:.prec$}"),
                        "e" => exp_notation(v, prec, false),
                        "E" => exp_notation(v, prec, true),
                        _ => panic!("snprintf shim: unsupported format {fmt:?}"),
                    };
                    if let Some(sign) = sign_flag {
                        if !s.starts_with('-') {
                            s.insert(0, sign);
                        }
                    }
                    s
                }
            },
        };
        out.push_str(&one);
    }
    out.push_str(rest);
    let bytes = out.as_bytes();
    if __maxlen > 0 {
        let n = bytes.len().min(__maxlen - 1);
        unsafe {
            ::core::ptr::copy_nonoverlapping(bytes.as_ptr(), __s as *mut u8, n);
            *__s.add(n) = 0;
        }
    }
    bytes.len() as ::core::ffi::c_int
}

/// # Safety
///
/// As C's `memmove`: `__dest` must point at `__n` writable bytes the caller
/// owns and `__src` at `__n` readable ones. They may overlap.
#[cfg(miri)]
pub unsafe fn memmove(
    __dest: *mut ::core::ffi::c_void,
    __src: *const ::core::ffi::c_void,
    __n: size_t,
) -> *mut ::core::ffi::c_void {
    unsafe { ::core::ptr::copy(__src as *const u8, __dest as *mut u8, __n) };
    __dest
}

/// Base-ten `strtoimax`, for Miri, which cannot call the C library's.
///
/// The digits, `errno` and the end pointer behave as C's does, saturating at
/// `intmax_t`'s bounds with `ERANGE` — which is exactly what
/// [`try_getdigits`](crate::charset::try_getdigits) reads back.
///
/// # Safety
///
/// `__nptr` must point at a NUL-terminated string; `__endptr` must be null or
/// point at a writable slot.
#[cfg(miri)]
pub unsafe fn strtoimax(
    __nptr: *const ::core::ffi::c_char,
    __endptr: *mut *mut ::core::ffi::c_char,
    __base: ::core::ffi::c_int,
) -> intmax_t {
    assert_eq!(__base, 10, "nothing in this tree asks for another base");
    // SAFETY: the caller's NUL-terminated string.
    let text = unsafe { ::core::ffi::CStr::from_ptr(__nptr) }.to_bytes();
    let (value, consumed, out_of_range) = parse_imax(text);
    if out_of_range {
        // SAFETY: the C library's own thread-local, which Miri does provide.
        unsafe { *::libc::__errno_location() = ::libc::ERANGE };
    }
    if !__endptr.is_null() {
        // SAFETY: a writable slot per the caller, and `consumed` is an offset
        // inside the string.
        unsafe { *__endptr = __nptr.add(consumed).cast_mut() };
    }
    value
}

/// The decimal number `text` starts with, how many bytes it took, and whether
/// it saturated. Nothing is consumed when there are no digits, which is how C
/// reports "no conversion".
#[cfg(miri)]
fn parse_imax(text: &[u8]) -> (intmax_t, usize, bool) {
    let mut at = 0;
    while matches!(
        text.get(at),
        Some(b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
    ) {
        at += 1;
    }
    let negative = match text.get(at) {
        Some(b'-') => {
            at += 1;
            true
        }
        Some(b'+') => {
            at += 1;
            false
        }
        _ => false,
    };
    let first_digit = at;
    let mut value: intmax_t = 0;
    let mut out_of_range = false;
    while let Some(&byte) = text.get(at).filter(|b| b.is_ascii_digit()) {
        let digit = intmax_t::from(byte - b'0');
        let next = value.checked_mul(10).and_then(|shifted| {
            if negative {
                shifted.checked_sub(digit)
            } else {
                shifted.checked_add(digit)
            }
        });
        value = next.unwrap_or_else(|| {
            out_of_range = true;
            if negative {
                intmax_t::MIN
            } else {
                intmax_t::MAX
            }
        });
        at += 1;
    }
    if at == first_digit {
        return (0, 0, false); // no conversion: the end pointer stays put
    }
    (value, at, out_of_range)
}

/// # Safety
///
/// `__s` must point at a NUL-terminated string.
#[cfg(miri)]
pub unsafe fn strchr(
    __s: *const ::core::ffi::c_char,
    __c: ::core::ffi::c_int,
) -> *mut ::core::ffi::c_char {
    let c = __c as u8 as ::core::ffi::c_char;
    let mut p = __s;
    loop {
        let b = unsafe { *p };
        if b == c {
            return p as *mut ::core::ffi::c_char;
        }
        if b == 0 {
            return ::core::ptr::null_mut();
        }
        p = unsafe { p.add(1) };
    }
}

/// # Safety
///
/// `__haystack` must point at a NUL-terminated string. `__needle` must point
/// at a NUL-terminated string.
#[cfg(miri)]
pub unsafe fn strstr(
    __haystack: *const ::core::ffi::c_char,
    __needle: *const ::core::ffi::c_char,
) -> *mut ::core::ffi::c_char {
    let hay = unsafe { ::core::ffi::CStr::from_ptr(__haystack) }.to_bytes();
    let needle = unsafe { ::core::ffi::CStr::from_ptr(__needle) }.to_bytes();
    if needle.is_empty() {
        return __haystack as *mut ::core::ffi::c_char;
    }
    match hay.windows(needle.len()).position(|w| w == needle) {
        Some(i) => unsafe { __haystack.add(i) as *mut ::core::ffi::c_char },
        None => ::core::ptr::null_mut(),
    }
}

/// Byte-for-byte, stopping at the first NUL — C's `strncmp`, which compares
/// as `unsigned char` however `c_char` is signed on the target.
///
/// # Safety
///
/// `__s1` must point at a NUL-terminated string. `__s2` must point at a NUL-
/// terminated string.
#[cfg(miri)]
pub unsafe extern "C" fn strncmp(
    __s1: *const ::core::ffi::c_char,
    __s2: *const ::core::ffi::c_char,
    __n: size_t,
) -> ::core::ffi::c_int {
    for i in 0..__n {
        let a = unsafe { *__s1.add(i) } as u8;
        let b = unsafe { *__s2.add(i) } as u8;
        if a != b || a == 0 {
            return a as ::core::ffi::c_int - b as ::core::ffi::c_int;
        }
    }
    0
}

/// # Safety
///
/// `__s1` must point at a NUL-terminated string. `__s2` must point at a NUL-
/// terminated string.
#[cfg(miri)]
pub unsafe extern "C" fn strncasecmp(
    __s1: *const ::core::ffi::c_char,
    __s2: *const ::core::ffi::c_char,
    __n: size_t,
) -> ::core::ffi::c_int {
    for i in 0..__n {
        let a = (unsafe { *__s1.add(i) } as u8).to_ascii_lowercase();
        let b = (unsafe { *__s2.add(i) } as u8).to_ascii_lowercase();
        if a != b || a == 0 {
            return a as ::core::ffi::c_int - b as ::core::ffi::c_int;
        }
    }
    0
}

// Miri cannot call libc. The tests never call setlocale, so glibc would run
// these in the C locale, where they fold ASCII only -- which is exactly what
// these definitions do. Declared unsafe, exactly as the real ones are, so a
// caller's block does not become `unused_unsafe` under `cargo miri`.
/// # Safety
///
/// None; the definition only mirrors the foreign one it stands in for.
#[cfg(miri)]
pub unsafe fn towlower(__wc: wint_t) -> wint_t {
    u8::try_from(__wc).map_or(__wc, |b| b.to_ascii_lowercase() as wint_t)
}
/// # Safety
///
/// None; the definition only mirrors the foreign one it stands in for.
#[cfg(miri)]
pub unsafe fn towupper(__wc: wint_t) -> wint_t {
    u8::try_from(__wc).map_or(__wc, |b| b.to_ascii_uppercase() as wint_t)
}

/// The C library's `strcoll()` of two strings: their order in the process
/// locale's collation, as `sort(l, 'l')` asks for it.
pub(crate) fn strcoll(a: &::core::ffi::CStr, b: &::core::ffi::CStr) -> ::core::ffi::c_int {
    #[cfg(not(miri))]
    {
        // SAFETY: two NUL-terminated strings, only read for the call.
        unsafe { ::libc::strcoll(a.as_ptr(), b.as_ptr()) }
    }
    // Miri cannot call the C library; the "C" locale collates by byte.
    #[cfg(miri)]
    match a.cmp(b) {
        ::core::cmp::Ordering::Less => -1,
        ::core::cmp::Ordering::Equal => 0,
        ::core::cmp::Ordering::Greater => 1,
    }
}

/// Write `bytes` to the C library's `stdout`, through its own buffer -- so
/// the order against every other write to the stream in the process is
/// the order of the calls, as `printf("%s", ..)` kept it.
pub(crate) fn write_c_stdout(bytes: &[u8]) {
    // SAFETY: the process's own stream, and `bytes.len()` readable bytes.
    unsafe { ::libc::fwrite(bytes.as_ptr().cast(), 1, bytes.len(), stdout) };
}

/// [`write_c_stdout`] for `stderr`, which the C library does not buffer.
pub(crate) fn write_c_stderr(bytes: &[u8]) {
    // SAFETY: as above.
    unsafe { ::libc::fwrite(bytes.as_ptr().cast(), 1, bytes.len(), stderr) };
}

/// Turn off the C library's buffering of `stdout`, so whatever is written to
/// it from here on goes out at once -- `setbuf(stdout, NULL)`.
pub(crate) fn unbuffer_c_stdout() {
    // SAFETY: the process's own stream, before anything has been read or
    // written through the buffer being dropped.
    unsafe { ::libc::setbuf(stdout, ::core::ptr::null_mut()) };
}

/// The C library's `islower()` of `byte`, under the current locale -- which
/// in a non-C locale covers more than `a`-`z`.
pub(crate) fn is_lower_in_locale(byte: u8) -> bool {
    // SAFETY: glibc's table is indexed by any `unsigned char`, and the
    // pointer it answers is the thread's own and live.
    let class = unsafe { *(*__ctype_b_loc()).add(usize::from(byte)) };
    class & IS_LOWER != 0
}

/// One double as `snprintf(out, .., "%<sign>.<precision><conv>", value)`
/// renders it -- `conv` one of `f e E` -- answering the length written,
/// which the caller's buffer bounds. The format is built here, so it names
/// exactly the one double it is handed.
///
/// Not under Miri, which cannot call the C library: the formatter takes
/// Rust's exact digits there instead.
#[cfg(not(miri))]
pub(crate) fn format_double(
    out: &mut [u8],
    sign: Option<u8>,
    precision: usize,
    conv: u8,
    value: f64,
) -> usize {
    debug_assert!(matches!(conv, b'f' | b'e' | b'E') && matches!(sign, None | Some(b'+' | b' ')));
    let mut fmt = [0u8; 16];
    let mut len = 0;
    for byte in [Some(b'%'), sign, Some(b'.')].into_iter().flatten() {
        fmt[len] = byte;
        len += 1;
    }
    // The precision's digits, most significant first; the caller bounds it
    // well below the five this has room for.
    let mut digits = [0u8; 5];
    let mut n = 0;
    let mut rest = precision.min(99_999);
    loop {
        digits[n] = b'0' + u8::try_from(rest % 10).unwrap_or(0);
        n += 1;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    for &digit in digits[..n].iter().rev() {
        fmt[len] = digit;
        len += 1;
    }
    fmt[len] = conv;
    // SAFETY: `fmt` is NUL-terminated (the array's tail) and names one
    // double, which is what is passed; `out` bounds the write.
    let written = unsafe {
        crate::snprintf!(
            out.as_mut_ptr().cast(),
            out.len(),
            fmt.as_ptr().cast(),
            value,
        )
    };
    usize::try_from(written)
        .unwrap_or(0)
        .min(out.len().saturating_sub(1))
}
