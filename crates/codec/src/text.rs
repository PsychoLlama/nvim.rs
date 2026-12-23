//! `string()` and `:echo`: a value as the Vimscript source that would
//! rebuild it.
//!
//! One [`Sink`], in two forms that differ in how a self-reference comes out:
//! `string()` writes `{E724@N}` and complains, `:echo` writes `[...@N]` or
//! `{...@N}` and says nothing. `N` is how deep the container it refers to
//! is.
//!
//! Neither reads special dictionaries: those print as the plain two-key
//! dictionaries they are.

#![forbid(unsafe_code)]

use core::convert::Infallible;
use core::ffi::CStr;
use core::num::FpCategory;

use typval::{Float, TypVal, VAR_FUNC, VAR_STRING};

use crate::sink::{Container, Flow, Frames, Refused, Sink};
use crate::walk::walk;

/// A value's text, whole even when there is something to complain about.
#[derive(Debug, Default)]
pub struct Rendered {
    /// The text.
    pub bytes: Vec<u8>,
    /// What was wrong with the value, in the order it was met.
    pub complaints: Vec<Complaint>,
}

/// Something wrong with a value that has a text all the same.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Complaint {
    /// A container holds itself. Said once per dump.
    SelfReference,
    /// A Funcref with no name.
    NullFunction,
    /// A slot nothing was stored in: the text stops there.
    Unset,
}

/// Append `n` in decimal.
pub(crate) fn push_decimal(out: &mut Vec<u8>, n: impl Into<i128>) {
    let n: i128 = n.into();
    if n < 0 {
        out.push(b'-');
    }
    let mut digits = [0u8; 40];
    let mut at = digits.len();
    let mut rest = n.unsigned_abs();
    loop {
        at -= 1;
        digits[at] = b'0' + u8::try_from(rest % 10).expect("a decimal digit");
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    out.extend_from_slice(&digits[at..]);
}

/// Append `value` as `string()` writes a finite Float: C's `%g`, always with a
/// decimal point or an exponent.
pub fn push_float(out: &mut Vec<u8>, value: Float) {
    let mut text = [0u8; 32];
    let len = printf::format_g(value, &mut text);
    out.extend_from_slice(&text[..len]);
}

/// The digits a byte is written with.
pub(crate) const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";

/// The `string()`/`:echo` sink.
///
/// `ECHO` picks between the two, at compile time.
#[derive(Debug)]
struct TextSink<const ECHO: bool> {
    out: Rendered,
}

impl<const ECHO: bool> TextSink<ECHO> {
    /// A Vimscript string literal: single-quoted, with every `'` doubled.
    ///
    /// The bytes are copied as they are, NULs and invalid UTF-8 included,
    /// because a Vimscript string is bytes.
    fn quoted(&mut self, bytes: &[u8]) {
        let quotes = bytes.iter().filter(|&&c| c == b'\'').count();
        self.out.bytes.reserve(2 + bytes.len() + quotes);
        self.out.bytes.push(b'\'');
        for &c in bytes {
            if c == b'\'' {
                self.out.bytes.push(b'\'');
            }
            self.out.bytes.push(c);
        }
        self.out.bytes.push(b'\'');
    }

    /// How deep in the walk's stack `container` is: the `N` of the marker.
    fn depth_of(path: &Frames<'_>, container: Container<'_>) -> usize {
        path.iter()
            .position(|frame| frame.walks(container))
            .unwrap_or(path.len())
    }
}

impl<const ECHO: bool> Sink for TextSink<ECHO> {
    type Refusal = Infallible;

    fn nil(&mut self) {
        self.out.bytes.extend_from_slice(b"v:null");
    }

    fn bool(&mut self, num: bool) {
        self.out.bytes.extend_from_slice(if num {
            b"v:true".as_slice()
        } else {
            b"v:false".as_slice()
        });
    }

    fn number(&mut self, num: i64) {
        push_decimal(&mut self.out.bytes, num);
    }

    /// NaN and infinity have no Vimscript literal, so they come out as the
    /// `str2float()` call that rebuilds them.
    fn float(&mut self, flt: Float) -> Flow<Infallible> {
        match flt.classify() {
            FpCategory::Nan => self.out.bytes.extend_from_slice(b"str2float('nan')"),
            FpCategory::Infinite => {
                if flt < 0.0 {
                    self.out.bytes.push(b'-');
                }
                self.out.bytes.extend_from_slice(b"str2float('inf')");
            }
            _ => push_float(&mut self.out.bytes, flt),
        }
        Flow::Go
    }

    fn string(&mut self, bytes: &[u8]) -> Flow<Infallible> {
        self.quoted(bytes);
        Flow::Go
    }

    /// Never reached: only a special dictionary holds one, and this sink
    /// does not read those.
    fn ext(&mut self, _bytes: &[u8], _ext_type: i8) -> Flow<Infallible> {
        Flow::Go
    }

    fn blob(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            self.out.bytes.extend_from_slice(b"0z");
            return;
        }
        // Room for "0z", two hex digits a byte, and a "." after every four
        // bytes: "0z00112233.44556677.8899".
        self.out
            .bytes
            .reserve(2 + 2 * bytes.len() + (bytes.len() - 1) / 4);
        self.out.bytes.extend_from_slice(b"0z");
        for (at, &byte) in bytes.iter().enumerate() {
            if at > 0 && (at & 3) == 0 {
                self.out.bytes.push(b'.');
            }
            self.out.bytes.push(HEX_DIGITS[usize::from(byte >> 4)]);
            self.out.bytes.push(HEX_DIGITS[usize::from(byte & 0xf)]);
        }
    }

    /// `function('name'` — the closing paren is [`Self::func_end`]'s.
    fn func_start(
        &mut self,
        fun: Option<&CStr>,
        prefix: &'static CStr,
        _path: &Frames<'_>,
    ) -> Flow<Infallible> {
        let Some(fun) = fun else {
            self.out.complaints.push(Complaint::NullFunction);
            self.out.bytes.extend_from_slice(b"function(NULL");
            return Flow::Go;
        };
        self.out.bytes.extend_from_slice(b"function(");
        // The prefix is written before the quoted name and then swapped with
        // its opening quote in place: `g:'Name'` becomes `'g:Name'`.
        let name_off = self.out.bytes.len();
        let prefix = prefix.to_bytes();
        self.out.bytes.extend_from_slice(prefix);
        self.quoted(fun.to_bytes());
        self.out.bytes[name_off] = b'\'';
        self.out.bytes[name_off + 1..=name_off + prefix.len()].copy_from_slice(prefix);
        Flow::Go
    }

    fn func_before_args(&mut self, len: usize) {
        if len != 0 {
            self.out.bytes.extend_from_slice(b", ");
        }
    }

    fn func_before_self(&mut self, len: Option<usize>) {
        if len.is_some() {
            self.out.bytes.extend_from_slice(b", ");
        }
    }

    fn func_end(&mut self) {
        self.out.bytes.push(b')');
    }

    fn empty_list(&mut self) {
        self.out.bytes.extend_from_slice(b"[]");
    }

    fn empty_dict(&mut self) {
        self.out.bytes.extend_from_slice(b"{}");
    }

    fn list_start(&mut self, _len: usize) -> Flow<Infallible> {
        self.out.bytes.push(b'[');
        Flow::Go
    }

    fn list_next(&mut self) {
        self.out.bytes.extend_from_slice(b", ");
    }

    fn list_end(&mut self) {
        self.out.bytes.push(b']');
    }

    fn dict_start(&mut self, _len: usize) -> Flow<Infallible> {
        self.out.bytes.push(b'{');
        Flow::Go
    }

    fn dict_after_key(&mut self) {
        self.out.bytes.extend_from_slice(b": ");
    }

    fn dict_next(&mut self) {
        self.out.bytes.extend_from_slice(b", ");
    }

    fn dict_end(&mut self) {
        self.out.bytes.push(b'}');
    }

    /// The one hook the two forms disagree about.
    fn recurse(&mut self, container: Container<'_>, path: &Frames<'_>) -> Flow<Infallible> {
        if !ECHO && !self.out.complaints.contains(&Complaint::SelfReference) {
            self.out.complaints.push(Complaint::SelfReference);
        }
        let (open, close) = match container {
            _ if !ECHO => (&b"{E724@"[..], b'}'),
            Container::Dict(_) => (&b"{...@"[..], b'}'),
            Container::List(_) | Container::Pairs(_) => (&b"[...@"[..], b']'),
        };
        let depth = Self::depth_of(path, container);
        self.out.bytes.extend_from_slice(open);
        push_decimal(
            &mut self.out.bytes,
            u64::try_from(depth).unwrap_or(u64::MAX),
        );
        self.out.bytes.push(close);
        Flow::Go
    }
}

fn render<const ECHO: bool>(tv: &TypVal) -> Rendered {
    let mut sink = TextSink::<ECHO> {
        out: Rendered::default(),
    };
    let walked = walk(&mut sink, tv);
    let mut out = sink.out;
    match walked {
        Ok(()) => {}
        Err(Refused::Unset) => out.complaints.push(Complaint::Unset),
        Err(Refused::Sink(never)) => match never {},
    }
    out
}

/// `tv` as `string()` answers it: quoted, so that `eval()` can read it back.
pub fn string(tv: &TypVal) -> Rendered {
    render::<false>(tv)
}

/// `tv` as `:echo` shows it: a String or a function's name on its own is
/// written without quotes, and inside a container as [`string`] would.
pub fn echo(tv: &TypVal) -> Rendered {
    let bare = match tv.v_type() {
        VAR_STRING => tv.string_cstr(),
        VAR_FUNC => tv.callable_name(),
        _ => return render::<true>(tv),
    };
    Rendered {
        bytes: bare.map_or_else(Vec::new, |text| text.to_bytes().to_vec()),
        complaints: Vec::new(),
    }
}
