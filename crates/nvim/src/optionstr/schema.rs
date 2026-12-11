//! The "dict" options: a comma-separated list of `key` and `key:value`
//! parts whose grammar the option table carries ('diffopt',
//! 'breakindentopt', 'messagesopt', 'mousescroll', 'previewpopup').
//!
//! [`opt_strings_check`] vets a value against that grammar before it is
//! stored, whichever way it is being set; [`OptKeys`] reads a value that
//! passed. Upstream reifies the value into a generated struct per option
//! (`opt_keyset`); the parts are looked up by name here instead, which
//! answers the same questions — is a key there, what number or text does it
//! carry, the last spelling winning.

#![forbid(unsafe_code)]

use core::ffi::c_int;

use crate::charset::getdigits_int_at;
use crate::option::defs::{OptError, OptSchemaItem, OptSchemaKind};
use crate::tr;

use super::opt_values_err;

/// One part of a dict option's value: the key, and what follows its colon
/// (`None` when it has none).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct KeyVal<'a> {
    pub(crate) key: &'a [u8],
    pub(crate) val: Option<&'a [u8]>,
}

/// The parts of `value`, split at each comma and then at the first colon of
/// the part. `option_next_keyval`.
pub(crate) fn keyvals(value: &[u8]) -> impl Iterator<Item = KeyVal<'_>> {
    let value = &value[..value.iter().position(|&b| b == 0).unwrap_or(value.len())];
    // An empty value has no parts; a trailing comma adds none either.
    let mut rest = Some(value).filter(|v| !v.is_empty());
    core::iter::from_fn(move || {
        let s = rest?;
        let (part, after) = match s.iter().position(|&b| b == b',') {
            Some(comma) => (&s[..comma], Some(&s[comma + 1..]).filter(|a| !a.is_empty())),
            None => (s, None),
        };
        rest = after;
        Some(match part.iter().position(|&b| b == b':') {
            Some(colon) => KeyVal {
                key: &part[..colon],
                val: Some(&part[colon + 1..]),
            },
            None => KeyVal {
                key: part,
                val: None,
            },
        })
    })
}

/// "E474: '%s' …", naming a key cut to 63 bytes.
fn schema_err(key: &[u8], what: &str) -> OptError {
    let key = crate::message_fmt::msg_bytes(&key[..key.len().min(63)]);
    OptError::formatted(match what {
        "unknown" => tr!("E474: Unknown item '{key}'"),
        "flag" => tr!("E474: '{key}' does not take a value"),
        "number" => tr!("E474: '{key}' requires a number"),
        "range" => tr!("E474: '{key}' number is out of range"),
        "value" => tr!("E474: '{key}' requires a value"),
        _ => tr!("E474: '{key}' value is too long"),
    })
}

/// Whether `v` is a number an `int` holds: digits, after a `-` when
/// `signed`, and nothing else. `None` when it is not digits at all, `Some`
/// with whether it fits otherwise.
fn number_fits(v: &[u8], signed: bool) -> Option<bool> {
    let digits = if signed {
        v.strip_prefix(b"-").unwrap_or(v)
    } else {
        v
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let negative = digits.len() != v.len();
    let mut n: i64 = 0;
    for &d in digits {
        n = match n
            .checked_mul(10)
            .and_then(|n| n.checked_add(i64::from(d - b'0')))
        {
            Some(n) => n,
            None => return Some(false),
        };
    }
    let n = if negative { -n } else { n };
    Some(c_int::try_from(n).is_ok())
}

/// The longest text a `str` key's value may be: the size of the fixed
/// field upstream's keyset holds it in, less its terminator.
const KEYSET_STR_MAX: usize = 255;

/// Vet a dict option's `value` against its `schema`: every key known,
/// every flag bare, every number a number an `int` holds, every enum one
/// of its words, every text present and short enough. Empty parts are
/// tolerated.
pub(crate) fn opt_strings_check(value: &[u8], schema: &[OptSchemaItem]) -> Result<(), OptError> {
    for KeyVal { key, val } in keyvals(value) {
        if key.is_empty() && val.is_none() {
            continue;
        }
        let Some(item) = schema.iter().find(|item| item.name.to_bytes() == key) else {
            return Err(schema_err(key, "unknown"));
        };
        match item.kind {
            OptSchemaKind::Flag => {
                if val.is_some() {
                    return Err(schema_err(key, "flag"));
                }
            }
            OptSchemaKind::Num | OptSchemaKind::SNum => {
                let signed = matches!(item.kind, OptSchemaKind::SNum);
                match val.and_then(|v| number_fits(v, signed)) {
                    None => return Err(schema_err(key, "number")),
                    Some(false) => return Err(schema_err(key, "range")),
                    Some(true) => {}
                }
            }
            OptSchemaKind::Enum(words) => {
                if !val.is_some_and(|v| words.iter().any(|w| w.to_bytes() == v)) {
                    return Err(opt_values_err(c"E474: '%s' must be one of:", key, words));
                }
            }
            OptSchemaKind::Str => match val {
                None => return Err(schema_err(key, "value")),
                Some(v) if v.len() > KEYSET_STR_MAX => return Err(schema_err(key, "long")),
                Some(_) => {}
            },
        }
    }
    Ok(())
}

/// A dict option's value that passed [`opt_strings_check`], read by key.
#[derive(Debug)]
pub(crate) struct OptKeys<'a>(Vec<KeyVal<'a>>);

impl<'a> OptKeys<'a> {
    pub(crate) fn parse(value: &'a [u8]) -> Self {
        OptKeys(keyvals(value).collect())
    }

    /// The last part spelling `key`.
    fn last(&self, key: &[u8]) -> Option<&KeyVal<'a>> {
        self.0.iter().rev().find(|kv| kv.key == key)
    }

    /// Whether `key` is named at all. `HAS_KEY`, and a flag's value.
    pub(crate) fn has(&self, key: &[u8]) -> bool {
        self.last(key).is_some()
    }

    /// The number `key` carries, `None` when it is not named. A part that
    /// names it without digits reads as 0.
    pub(crate) fn int(&self, key: &[u8]) -> Option<c_int> {
        self.last(key)
            .map(|kv| getdigits_int_at(kv.val.unwrap_or_default(), 0, false, 0).0)
    }

    /// The text `key` carries, `None` when it is not named.
    pub(crate) fn str(&self, key: &[u8]) -> Option<&'a [u8]> {
        self.last(key).map(|kv| kv.val.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::{KeyVal, keyvals, number_fits};

    #[test]
    fn parts_split_at_commas_and_their_first_colon() {
        let parts: Vec<_> = keyvals(b"a,b:1,c:x:y,,").collect();
        assert_eq!(
            parts,
            [
                KeyVal {
                    key: b"a",
                    val: None
                },
                KeyVal {
                    key: b"b",
                    val: Some(b"1")
                },
                KeyVal {
                    key: b"c",
                    val: Some(b"x:y")
                },
                KeyVal {
                    key: b"",
                    val: None
                },
            ]
        );
        assert_eq!(keyvals(b"").count(), 0);
    }

    #[test]
    fn a_number_has_to_be_digits_that_fit_an_int() {
        assert_eq!(number_fits(b"12", false), Some(true));
        assert_eq!(number_fits(b"-12", false), None);
        assert_eq!(number_fits(b"-12", true), Some(true));
        assert_eq!(number_fits(b"-", true), None);
        assert_eq!(number_fits(b"2147483648", false), Some(false));
        assert_eq!(number_fits(b"-2147483648", true), Some(true));
        assert_eq!(number_fits(b"99999999999999999999999", false), Some(false));
        assert_eq!(number_fits(b"1x", false), None);
    }
}
