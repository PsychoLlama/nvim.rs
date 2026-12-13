#![forbid(unsafe_code)]

//! Overriding a description field by field, by the names `$NVIM_TERMDEFS`
//! uses: what a user says about their terminal beats what any description
//! says.

use std::borrow::Cow;
use std::fmt;

use crate::caps::{Cap, KeyCap, MAX_FUNCTION_KEY};
use crate::entry::Entry;

/// A value given for a field, by the type it was written as.
#[derive(Debug, Clone)]
pub enum FieldValue<'a> {
    Boolean(bool),
    Integer(i64),
    String(&'a [u8]),
    /// A key's unshifted and shifted sequences; `None` for an element that
    /// is not a string.
    Array(Vec<Option<&'a [u8]>>),
    /// Anything else: no field takes it.
    Other,
}

/// Why (part of) a field override was skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldError {
    /// No field has this name, or it takes another type.
    Invalid(String),
    /// A key was given more than an unshifted and a shifted sequence.
    TooManyVariants(String),
    /// Element `1` of key `0`'s list is not a string.
    NotAString(String, usize),
}

impl fmt::Display for FieldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FieldError::Invalid(name) => {
                write!(f, "skipping invalid field in $NVIM_TERMDEFS: '{name}'")
            }
            FieldError::TooManyVariants(name) => write!(
                f,
                "skipping invalid field definition in $NVIM_TERMDEFS for {name}: array should \
                 have at most two entries for unshifted and shifted key variants."
            ),
            FieldError::NotAString(name, index) => write!(
                f,
                "skipping invalid field definition in $NVIM_TERMDEFS for {name}[{index}]: \
                 expected type 'string'"
            ),
        }
    }
}

/// What a field name refers to.
#[derive(Debug, Clone, Copy)]
enum Field {
    BackColorErase,
    Tc,
    Rgb,
    Su,
    MaxColors,
    Lines,
    Columns,
    Cap(Cap),
    Key(KeyCap),
    FunctionKey(usize),
}

impl Field {
    fn by_name(name: &[u8]) -> Option<Field> {
        let field = match name {
            b"back_color_erase" => Field::BackColorErase,
            b"Tc" => Field::Tc,
            b"RGB" => Field::Rgb,
            b"Su" => Field::Su,
            b"max_colors" => Field::MaxColors,
            b"lines" => Field::Lines,
            b"columns" => Field::Columns,
            _ => {
                if let Some(&cap) = Cap::ALL.iter().find(|cap| cap.name().as_bytes() == name) {
                    return Some(Field::Cap(cap));
                }
                let stem = name.strip_prefix(b"key_")?;
                if let Some(&key) = KeyCap::ALL.iter().find(|key| key.stem().as_bytes() == stem) {
                    return Some(Field::Key(key));
                }
                let number = std::str::from_utf8(stem.strip_prefix(b"f")?).ok()?;
                // The digits only: no sign, no leading zero.
                if number.starts_with(['0', '+']) {
                    return None;
                }
                let number = number.parse::<usize>().ok()?;
                return (1..=MAX_FUNCTION_KEY)
                    .contains(&number)
                    .then_some(Field::FunctionKey(number));
            }
        };
        Some(field)
    }
}

impl Entry {
    /// Set field `name` to `value`, as `$NVIM_TERMDEFS` does: the flags
    /// (`back_color_erase`, `Tc`, `RGB`, `Su`) take a boolean, the numbers
    /// (`max_colors`, `lines`, `columns`) an integer, a capability (by
    /// [`Cap::name`]) and `key_f1` to `key_f63` a string, a key `key_<stem>`
    /// a string when it has no shifted variant and a list of up to two when
    /// it has one (the list replaces both).
    ///
    /// Each problem is passed to `on_error`; a field with a wrong name or
    /// type is left alone.
    pub fn override_field(
        &mut self,
        name: &[u8],
        value: &FieldValue<'_>,
        mut on_error: impl FnMut(FieldError),
    ) {
        let owned = |seq: &[u8]| Some(Cow::Owned(seq.to_vec()));
        let invalid = || FieldError::Invalid(String::from_utf8_lossy(name).into_owned());
        let Some(field) = Field::by_name(name) else {
            return on_error(invalid());
        };
        match (field, value) {
            (Field::BackColorErase, &FieldValue::Boolean(yes)) => self.back_color_erase = yes,
            (Field::Tc, &FieldValue::Boolean(yes)) => self.tc = yes,
            (Field::Rgb, &FieldValue::Boolean(yes)) => self.rgb = yes,
            (Field::Su, &FieldValue::Boolean(yes)) => self.extended_underline = yes,
            (Field::MaxColors | Field::Lines | Field::Columns, &FieldValue::Integer(n)) => {
                // Out of an `int`'s range is no terminal's: clamp.
                let n = i32::try_from(n).unwrap_or(if n < 0 { i32::MIN } else { i32::MAX });
                match field {
                    Field::MaxColors => self.max_colors = n,
                    Field::Lines => self.lines = n,
                    _ => self.columns = n,
                }
            }
            (Field::Cap(cap), FieldValue::String(seq)) => self.caps[cap.index()] = owned(seq),
            (Field::FunctionKey(number), FieldValue::String(seq)) => {
                self.function_keys[number - 1] = owned(seq);
            }
            (Field::Key(key), FieldValue::String(seq)) if key.shifted().is_none() => {
                self.keys[key.index()][0] = owned(seq);
            }
            (Field::Key(key), FieldValue::Array(seqs)) if key.shifted().is_some() => {
                let name = String::from_utf8_lossy(name);
                if seqs.len() > 2 {
                    return on_error(FieldError::TooManyVariants(name.into_owned()));
                }
                let slot = &mut self.keys[key.index()];
                *slot = [None, None];
                for (index, seq) in seqs.iter().enumerate() {
                    match seq {
                        Some(seq) => slot[index] = owned(seq),
                        None => on_error(FieldError::NotAString(name.clone().into_owned(), index)),
                    }
                }
            }
            _ => on_error(invalid()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply(entry: &mut Entry, name: &str, value: &FieldValue<'_>) -> Vec<String> {
        let mut errors = Vec::new();
        entry.override_field(name.as_bytes(), value, |err| errors.push(err.to_string()));
        errors
    }

    #[test]
    fn fields_take_their_own_type() {
        let mut entry = Entry::builtin("xterm-256color");
        assert!(apply(&mut entry, "enter_ca_mode", &FieldValue::String(b"CA")).is_empty());
        assert_eq!(entry.get(Cap::EnterCaMode), Some(&b"CA"[..]));
        assert!(apply(&mut entry, "Su", &FieldValue::Boolean(true)).is_empty());
        assert!(entry.extended_underline());
        assert!(apply(&mut entry, "max_colors", &FieldValue::Integer(999)).is_empty());
        assert_eq!(entry.max_colors(), 999);
        assert!(apply(&mut entry, "key_f63", &FieldValue::String(b"MNO")).is_empty());
        assert_eq!(entry.function_key(63), Some(&b"MNO"[..]));
        assert!(apply(&mut entry, "key_npage", &FieldValue::String(b"np")).is_empty());
        assert_eq!(entry.key(KeyCap::Npage), Some(&b"np"[..]));

        assert_eq!(
            apply(&mut entry, "Su", &FieldValue::String(b"yes")),
            ["skipping invalid field in $NVIM_TERMDEFS: 'Su'"]
        );
        assert_eq!(
            apply(&mut entry, "key_f64", &FieldValue::String(b"x")).len(),
            1
        );
        assert_eq!(
            apply(&mut entry, "key_home", &FieldValue::String(b"x")).len(),
            1
        );
        assert_eq!(
            apply(&mut entry, "nonsense", &FieldValue::Boolean(true)).len(),
            1
        );
    }

    #[test]
    fn a_list_replaces_both_key_variants() {
        let mut entry = Entry::builtin("xterm-256color");
        let both = FieldValue::Array(vec![Some(b"ABC"), Some(b"DEF")]);
        assert!(apply(&mut entry, "key_home", &both).is_empty());
        assert_eq!(entry.key(KeyCap::Home), Some(&b"ABC"[..]));
        assert_eq!(entry.shifted_key(KeyCap::Home), Some(&b"DEF"[..]));

        let one = FieldValue::Array(vec![Some(b"GHI")]);
        assert!(apply(&mut entry, "key_end", &one).is_empty());
        assert_eq!(entry.key(KeyCap::End), Some(&b"GHI"[..]));
        assert_eq!(entry.shifted_key(KeyCap::End), None);

        let bad = FieldValue::Array(vec![None, Some(b"X")]);
        assert_eq!(apply(&mut entry, "key_end", &bad).len(), 1);
        assert_eq!(entry.key(KeyCap::End), None);
        assert_eq!(entry.shifted_key(KeyCap::End), Some(&b"X"[..]));

        let three = FieldValue::Array(vec![Some(b"a"), Some(b"b"), Some(b"c")]);
        assert_eq!(apply(&mut entry, "key_home", &three).len(), 1);
        assert_eq!(entry.key(KeyCap::Home), Some(&b"ABC"[..]));
    }
}
