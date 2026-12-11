//! Options whose value is a set of flag letters or one word from a fixed
//! list.
//!
//! Two shapes, and they are not the same check.
//!
//! A **word list** option ('sessionoptions', 'switchbuf', 'backupcopy',
//! 'display', …) carries an array of accepted spellings in the generated
//! table. Matching a word sets its bit in the option's `flags_var`, so the
//! rest of the editor tests a bitmask instead of re-parsing the string.
//! [`opt_strings_mask`] is that check, and it is also the only thing that
//! keeps the mask in step with the value.
//!
//! A **flag letter** option ('formatoptions', 'cpoptions', 'shortmess',
//! 'whichwrap', …) carries a plain string of accepted letters and keeps its
//! value as a string. [`check_option_listflag`] only rejects a letter
//! outside that set; nothing derives a mask from it here.

#![forbid(unsafe_code)]

use crate::mbyte::Codepoint;
use core::ffi::{CStr, c_uint};

use crate::memory::ThinCString;
use crate::option::defs::{OptError, OptIndex, OptSet};
use crate::option::{OPT_FLAG_COMMA, OPT_FLAG_ONE_COMMA, get_option, option_var};
use crate::options::{OPT_FILEFORMAT, OPT_FILEFORMATS, OPT_SESSIONOPTIONS, OPT_VIEWOPTIONS};
use crate::os::cshim::gettext;

use super::frame::new_bytes;
use super::illegal_char;

/// The accepted words for an option, as the generated table lists them.
///
/// Two options borrow another row's list rather than repeating it —
/// 'viewoptions' takes 'sessionoptions'' and 'fileformats' takes
/// 'fileformat''s.
pub(crate) fn opt_values(idx: OptIndex) -> &'static [&'static CStr] {
    let shared = match idx {
        OPT_VIEWOPTIONS => OPT_SESSIONOPTIONS,
        OPT_FILEFORMATS => OPT_FILEFORMAT,
        _ => idx,
    };
    get_option(shared).values
}

/// Does `value` open with `word`, ending there or at a separating comma?
///
/// The comma only counts for a list option; for a single-word option the
/// word has to be the whole value.
fn opens_with(value: &[u8], word: &[u8], list: bool) -> bool {
    value.starts_with(word)
        && ((list && value.get(word.len()) == Some(&b',')) || value.len() == word.len())
}

/// Match an option's value against its accepted words, and answer a bitmask
/// with bit *i* set for the *i*th accepted word the value named.
///
/// `None` for a value naming anything that is not accepted. Upstream writes
/// the mask through an `unsigned *` instead, which is what made six option
/// masks reachable as raw addresses; the caller that keeps a mask stores it.
///
/// The empty value is where the two shapes diverge. A list option's empty
/// value names nothing and is fine — the loop simply does not run. A
/// single-word option still takes one pass, which looks `""` up among the
/// accepted words like any other spelling; no option accepts it, so
/// `:set fileformat=` fails. That forced pass is what `once` is for.
pub(crate) fn opt_strings_mask(mut rest: &[u8], values: &[&CStr], list: bool) -> Option<c_uint> {
    let once = rest.is_empty() && !list;
    let mut mask: c_uint = 0;
    while !rest.is_empty() || once {
        let (bit, word) = values
            .iter()
            .map(|word| word.to_bytes())
            .enumerate()
            .find(|&(_, word)| opens_with(rest, word, list))?;
        assert!(bit < c_uint::BITS as usize, "more accepted words than bits");
        mask |= 1 << bit;
        rest = &rest[word.len()..];
        rest = rest.strip_prefix(b",").unwrap_or(rest);
        if once {
            break;
        }
    }
    Some(mask)
}

/// Whether every word in `value` is one the option accepts — the question
/// the callers that keep no mask are asking.
pub(crate) fn opt_strings_ok(value: &[u8], values: &[&CStr], list: bool) -> bool {
    opt_strings_mask(value, values, list).is_some()
}

/// The rejection that names an item and lists what would have been
/// accepted: `fmt` (which holds one `%s`, for the item) followed by the
/// words, the first after a space and the rest after a comma.
///
/// The item is cut to 63 bytes and the whole to the room a rejection has,
/// as upstream's fixed buffers cut them.
pub(crate) fn opt_values_err(fmt: &'static CStr, item: &[u8], values: &[&CStr]) -> OptError {
    const ITEM_ROOM: usize = 63;
    let item = &item[..item.len().min(ITEM_ROOM)];
    let fmt = gettext(fmt).to_bytes();
    let mut message = Vec::with_capacity(fmt.len() + item.len() + 16 * values.len());
    match fmt.windows(2).position(|pair| pair == b"%s") {
        Some(at) => {
            message.extend_from_slice(&fmt[..at]);
            message.extend_from_slice(item);
            message.extend_from_slice(&fmt[at + 2..]);
        }
        None => message.extend_from_slice(fmt),
    }
    for (j, word) in values.iter().enumerate() {
        message.extend_from_slice(if j == 0 { b" " } else { b", " });
        message.extend_from_slice(word.to_bytes());
    }
    message.truncate(OptError::ROOM - 1);
    OptError::Owned(ThinCString::from_vec(message))
}

/// [`opt_strings_mask`] as a setter reports it: the mask, or the first item
/// that is not accepted, named in "E474: Invalid value '%s', expected one
/// of: …".
pub(crate) fn opt_strings_flags(
    value: &[u8],
    values: &[&CStr],
    list: bool,
) -> Result<c_uint, OptError> {
    let once = value.is_empty() && !list;
    let mut rest = value;
    let mut mask: c_uint = 0;
    while !rest.is_empty() || once {
        let Some((bit, word)) = values
            .iter()
            .map(|word| word.to_bytes())
            .enumerate()
            .find(|&(_, word)| opens_with(rest, word, list))
        else {
            let item = rest.split(|&b| b == b',').next().unwrap_or_default();
            return Err(opt_values_err(
                c"E474: Invalid value '%s', expected one of:",
                item,
                values,
            ));
        };
        assert!(bit < c_uint::BITS as usize, "more accepted words than bits");
        mask |= 1 << bit;
        rest = &rest[word.len()..];
        rest = rest.strip_prefix(b",").unwrap_or(rest);
        if once {
            break;
        }
    }
    Ok(mask)
}

/// The table callback for every option whose derived mask is re-read from
/// its stored value.
pub fn did_set_str_generic(args: &mut OptSet) -> Result<(), OptError> {
    let (idx, varp) = (args.os_idx, args.os_varp.string_var());
    check_str_opt(idx, Some(varp))
}

/// The validator for every option whose whole check is "is each word one
/// of the accepted ones": the candidate is matched, nothing is stored.
///
/// Only a `comma` option takes a list here, unlike [`check_str_opt`],
/// which also lets a `onecomma` one — upstream's two tests differ the
/// same way.
pub fn validate_str_generic(args: &OptSet) -> Result<(), OptError> {
    let opt = get_option(args.os_idx);
    let list = opt.flags & OPT_FLAG_COMMA != 0;
    opt_strings_flags(new_bytes(args), opt_values(args.os_idx), list).map(drop)
}

/// Reject the first letter of `value` that is not in `flags`.
pub(crate) fn check_option_listflag(value: &[u8], flags: &CStr) -> Result<(), OptError> {
    match value.iter().find(|byte| !flags.to_bytes().contains(byte)) {
        Some(&byte) => Err(illegal_char(Codepoint::from(byte))),
        None => Ok(()),
    }
}

/// Re-run an option's word-list check against its current value, refreshing
/// the mask. `varp` is the option's variable, or `None` for "wherever the
/// option keeps its global value".
pub(crate) fn check_str_opt(
    idx: OptIndex,
    varp: Option<crate::option::StrVar>,
) -> Result<(), OptError> {
    let opt = get_option(idx);
    let varp = varp.unwrap_or_else(|| option_var(idx).string_var());
    let list = opt.flags & (OPT_FLAG_COMMA | OPT_FLAG_ONE_COMMA) != 0;
    let mask = varp.with_bytes(|value| opt_strings_flags(value, opt_values(idx), list))?;
    // The table names the mask cell itself; an option with no mask has none.
    if let Some(cell) = opt.flags_var {
        cell.set(mask);
    }
    Ok(())
}

/// Is `p` one of "unix", "dos" or "mac"?
///
/// `:read ++ff=…` and `:write ++ff=…` check their argument with this before
/// touching a buffer, which is why it is reachable without going through
/// `did_set_*`.
pub fn is_ff_value(p: &CStr) -> bool {
    opt_strings_ok(p.to_bytes(), opt_values(OPT_FILEFORMAT), false)
}

#[cfg(test)]
mod tests {
    use super::{opens_with, opt_strings_mask};

    const WORDS: &[&core::ffi::CStr] = &[c"menu", c"menuone", c"popup"];

    #[test]
    fn a_list_sets_one_bit_per_word_named_and_repeats_are_harmless() {
        assert_eq!(opt_strings_mask(b"menu,popup", WORDS, true), Some(0b101));
        assert_eq!(
            opt_strings_mask(b"menuone,menu,menuone", WORDS, true),
            Some(0b011)
        );
        assert_eq!(opt_strings_mask(b"", WORDS, true), Some(0));
    }

    #[test]
    fn a_word_that_is_not_accepted_rejects_the_value() {
        assert_eq!(opt_strings_mask(b"menu,bogus", WORDS, true), None);
        assert_eq!(opt_strings_mask(b"menu,", WORDS, true), Some(0b001));
        assert_eq!(opt_strings_mask(b",menu", WORDS, true), None);
        assert_eq!(opt_strings_mask(b"menu,popup", WORDS, false), None);
    }

    #[test]
    fn a_single_word_option_looks_the_empty_value_up() {
        assert_eq!(opt_strings_mask(b"", WORDS, false), None);
        assert_eq!(opt_strings_mask(b"", &[c"", c"x"], false), Some(0b01));
        assert_eq!(opt_strings_mask(b"popup", WORDS, false), Some(0b100));
    }

    #[test]
    fn a_word_can_end_the_value_in_either_shape() {
        assert!(opens_with(b"unix", b"unix", false));
        assert!(opens_with(b"unix", b"unix", true));
    }

    #[test]
    fn only_a_list_may_carry_on_past_a_comma() {
        assert!(opens_with(b"unix,dos", b"unix", true));
        assert!(!opens_with(b"unix,dos", b"unix", false));
    }

    #[test]
    fn a_prefix_of_the_value_is_not_a_word() {
        assert!(!opens_with(b"unixy", b"unix", true));
        assert!(!opens_with(b"uni", b"unix", true));
    }

    #[test]
    fn the_empty_value_names_only_the_empty_word() {
        assert!(opens_with(b"", b"", false));
        assert!(!opens_with(b"", b"unix", false));
    }
}
