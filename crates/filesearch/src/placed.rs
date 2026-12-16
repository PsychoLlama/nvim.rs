//! Names that say themselves where they are.

#![forbid(unsafe_code)]

use filename::{is_separator, is_url, simplified, tail_start};

use crate::{Host, MAX_LEN, Settings, is_full, push_suffix};

/// Is `name` `"."`, `".."`, or something below one of them?
fn starts_with_dots(name: &[u8]) -> bool {
    let ends_component = |at: usize| name.get(at).is_none_or(|&b| is_separator(b));
    name.first() == Some(&b'.') && (ends_component(1) || (name[1] == b'.' && ends_component(2)))
}

/// Does `name` say where it is, so that no option has a say? An absolute name
/// and a URL do, and so does one that starts with `./` or `../`: it is meant
/// from the current directory.
pub fn is_placed(name: &[u8]) -> bool {
    is_full(name) || starts_with_dots(name)
}

/// Find `name`, which [`is_placed`]. One that starts with dots is tried from
/// the directory of [`Settings::relative_to`] first, if there is one, and then
/// from the current directory.
pub fn find_placed(name: &[u8], settings: &Settings<'_>, host: &impl Host) -> Option<Vec<u8>> {
    if is_url(name) {
        return Some(name.to_vec());
    }
    if let Some(file) = settings.relative_to
        && starts_with_dots(name)
        && file.len() + name.len() < MAX_LEN
    {
        let name = [&file[..tail_start(file)], name].concat();
        if let Some(found) = try_suffixes(&name, settings, host) {
            return Some(found);
        }
    }
    try_suffixes(name, settings, host)
}

/// The first of `name` and `name` with each suffix that is there.
fn try_suffixes(name: &[u8], settings: &Settings<'_>, host: &impl Host) -> Option<Vec<u8>> {
    let there = |name: &[u8]| {
        host.status(name)
            .is_some_and(|status| settings.kind.accepts(&status))
    };
    if there(name) {
        return Some(simplified(name, host));
    }
    settings.suffixes.iter().find_map(|suffix| {
        let mut name = name.to_vec();
        push_suffix(&mut name, suffix);
        there(&name).then(|| simplified(&name, host))
    })
}
