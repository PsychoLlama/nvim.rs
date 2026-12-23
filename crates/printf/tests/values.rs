//! The macros over a Rust caller's values.

use core::ffi::{c_int, c_long};

use printf::{FmtArg, format_g, format_into, formatted};

fn text(out: &[u8]) -> &[u8] {
    out.split(|&b| b == 0).next().expect("one piece at least")
}

#[test]
fn formats_and_truncates_at_every_size() {
    let name = c"na\u{ef}ve";
    let want = "[na\u{ef}ve|   42|ff  |2.72|x|%|0x10|-1.0e21]";
    for size in 0..=want.len() + 1 {
        // Exactly `size` bytes, so a write past it panics.
        let mut out = vec![0xa5; size];
        let len = format_into!(
            &mut out,
            b"[%s|%5d|%-4x|%.2f|%c|%%|%p|%g]",
            name,
            42 as c_int,
            255 as c_int,
            2.71875,
            c_int::from(b'x'),
            core::ptr::without_provenance::<u8>(16),
            -1e21,
        );
        assert_eq!(len, want.len());
        let keep = want.len().min(size.saturating_sub(1));
        assert_eq!(text(&out), &want.as_bytes()[..keep], "size {size}");
    }
}

#[test]
fn a_precision_bounds_how_much_text_is_taken() {
    // Three bytes and no terminator: the precision decides how many go
    // out, and a precision past the end stops at it.
    let bytes: &[u8] = b"abc";
    assert_eq!(formatted!(16, b"<%.3s>", bytes), b"<abc>");
    assert_eq!(formatted!(16, b"<%.2s>", bytes), b"<ab>");
    assert_eq!(formatted!(16, b"<%.0s>", bytes), b"<>");
    assert_eq!(
        formatted!(16, b"<%.40s|%.*S>", c"hi", 9 as c_int, c"hi"),
        b"<hi|hi>"
    );
}

#[test]
fn a_raw_pointer_is_never_read() {
    let args = [
        FmtArg::from(c"x".as_ptr()),
        FmtArg::Str(b"bytes"),
        FmtArg::from(-3 as c_int),
        FmtArg::from(7 as c_long),
    ];
    let mut out = [0u8; 32];
    let n = format_into(&mut out, b"%s %s %d %ld", &args);
    assert_eq!(&out[..n], b"[NULL] bytes -3 7");
    assert_eq!(out[n], 0);
}

#[test]
fn a_missing_argument_reads_as_nothing() {
    assert_eq!(formatted!(40, b"%d %s %.1f"), b"0 [NULL] 0.0");
}

/// What glibc prints: exact digits rounded half to even, a signed exponent of
/// two digits at least. `%g` is Vim's, which always shows a decimal point.
#[test]
fn floats_are_spelled_as_c_spells_them() {
    for (fmt, value, want) in [
        ("%.0f", 0.5, "0"),
        ("%.0f", 1.5, "2"),
        ("%.0f", 2.5, "2"),
        ("%.2f", 2.675, "2.67"),
        ("%.20f", 0.1, "0.10000000000000000555"),
        ("%e", 0.0, "0.000000e+00"),
        ("%.3e", 9.9995e9, "1.000e+10"),
        ("%E", -1.5e-300, "-1.500000E-300"),
        ("%+.1f", 3.0, "+3.0"),
        ("%+.1f", -0.0, "-0.0"),
        ("%08.2f", -1.5, "-0001.50"),
        ("% e", 5e-324, " 4.940656e-324"),
        ("%f", f64::INFINITY, "inf"),
        ("%F", f64::NEG_INFINITY, "-INF"),
        ("%05f", f64::NAN, "  nan"),
        ("%f", 1.1e307, "inf"),
        ("%g", 1.0, "1.0"),
        ("%g", 1e7, "1.0e7"),
        ("%g", 0.0001, "1.0e-4"),
        ("%G", 1.25e30, "1.25E30"),
        ("%g", 9999999.0, "9999999.0"),
    ] {
        let got = formatted!(100, fmt.as_bytes(), value);
        assert_eq!(String::from_utf8_lossy(&got), want, "{fmt} of {value:e}");
        if fmt == "%g" {
            let mut out = [0; 24];
            let len = format_g(value, &mut out);
            assert_eq!(&out[..len], want.as_bytes());
        }
    }
    // The widest a fixed conversion gets still fits the scratch buffer.
    let wide = formatted!(1000, b"%.400f", -9.9e306);
    assert_eq!(wide.len(), 1 + 307 + 1 + 34);
}
