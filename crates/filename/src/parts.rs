//! Where the parts of a name are, and what kind of name it is.

#![forbid(unsafe_code)]

use core::ops::Range;

use crate::{SEPARATOR, cluster_len};

/// Is `byte` a path separator? A colon is not: it is an ordinary character in
/// a file name.
pub fn is_separator(byte: u8) -> bool {
    byte == SEPARATOR
}

/// Is `byte` what separates the entries of a list like `$PATH`?
pub fn is_list_separator(byte: u8) -> bool {
    byte == b':'
}

/// Is `at` just past a separator in `name`?
pub fn follows_separator(name: &[u8], at: usize) -> bool {
    at > 0 && is_separator(name[at - 1])
}

/// How long the head of `name` is: its leading separators.
pub fn head_len(name: &[u8]) -> usize {
    name.iter()
        .position(|&b| !is_separator(b))
        .unwrap_or(name.len())
}

/// Where the last component of `name` starts. The head is not part of a
/// component: `"/foo"` has its tail at `foo`, and `"dir/"` has an empty one.
pub fn tail_start(name: &[u8]) -> usize {
    let head = head_len(name);
    name[head..]
        .iter()
        .rposition(|&b| is_separator(b))
        .map_or(head, |at| head + at + 1)
}

/// Where the last component starts with the separators before it:
/// `"dir///file"` answers the index of `"///file"`. Never inside the head, so
/// `"/file"` keeps its one separator.
pub fn tail_start_with_separators(name: &[u8]) -> usize {
    let head = head_len(name);
    let mut tail = tail_start(name);
    while tail > head && follows_separator(name, tail) {
        tail -= 1;
    }
    tail
}

/// Where what is left of `name` after its first component starts, or its end
/// when there is nothing.
pub fn next_component_start(name: &[u8]) -> usize {
    name.iter()
        .position(|&b| is_separator(b))
        .map_or(name.len(), |at| at + 1)
}

/// Where the directory part of `name` ends: at the separator before its last
/// component, or 0 when it has no directory part. A separator at the end of
/// the name does not count, so `"a/b/c/"` and `"a/b/c"` both answer 3.
pub fn directory_end(name: &[u8]) -> usize {
    let mut dir_end = 0;
    let mut next_dir_end = 0;
    let mut look_for_sep = true;
    for (at, &b) in name.iter().enumerate() {
        if is_separator(b) {
            // The first separator of a run ends the component before it.
            if look_for_sep {
                next_dir_end = at;
                look_for_sep = false;
            }
        } else {
            // A component after a separator: what came before it was a
            // directory after all.
            if !look_for_sep {
                dir_end = next_dir_end;
            }
            look_for_sep = true;
        }
    }
    dir_end
}

/// Where the program's name is in a command line like `path/to/exe args`: the
/// last component of its path, up to the first space outside double quotes.
///
/// Inside quotes a backslash escapes the next byte, so
/// `"path/foo bar/bash" --login` names `bash`.
pub fn program_name(command: &[u8]) -> Range<usize> {
    let mut start = head_len(command);
    let mut end = start;
    let mut inquote = false;
    let mut at = start;
    while at < command.len() && (inquote || command[at] != b' ') {
        match command[at] {
            b'/' => {
                start = at + 1;
                end = start;
            }
            b'\\' if inquote => at += 1,
            b'"' => inquote = !inquote,
            _ => end = at + 1,
        }
        at += 1;
    }
    start..end
}

/// Does `name` start with a Windows drive letter (`"C:/"`)?
///
/// See <https://url.spec.whatwg.org/#start-with-a-windows-drive-letter>.
pub fn has_drive_letter(name: &[u8]) -> bool {
    name.len() >= 2
        && name[0].is_ascii_alphabetic()
        && (name[1] == b':' || name[1] == b'|')
        && (name.len() == 2 || matches!(name[2], b'/' | b'\\' | b'?' | b'#'))
}

/// Is `name` a URL rather than a file name? `"deno:/a"` and `"fugitive:///a"`
/// are; `"C:/a"` (a drive letter) and `"mailto:a"` are not.
pub fn is_url(name: &[u8]) -> bool {
    // A scheme starts with a letter — and a Windows drive letter, which
    // also does, is not a scheme.
    if !name.first().is_some_and(u8::is_ascii_alphabetic) || has_drive_letter(name) {
        return false;
    }
    // The rest of the scheme is what RFC 3986 allows, and may not end in
    // a `+`, `-` or `.`.
    let end = 1 + name[1..]
        .iter()
        .position(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')))
        .unwrap_or(name.len() - 1);
    if matches!(name[end - 1], b'+' | b'-' | b'.') {
        return false;
    }
    name[end..].starts_with(b":/")
}

/// Is `name` absolute? `~` counts: it names the home directory.
pub fn is_absolute(name: &[u8]) -> bool {
    matches!(name.first(), Some(b'/' | b'~'))
}

/// Does `name` end in `extension`, which has no dot? With `ignore_case`, case
/// makes no difference.
pub fn has_extension(ignore_case: bool, name: &[u8], extension: &[u8]) -> bool {
    let Some(dot) = name.iter().rposition(|&b| b == b'.') else {
        return false;
    };
    unicode::strcmp_ic_in(ignore_case, &name[dot + 1..], extension) == 0
}

/// A name does not fit in the room there is.
#[derive(Debug, PartialEq, Eq)]
pub struct TooLong;

/// Append `name` to `path`, with one separator between them. An empty name and
/// `"."` add nothing. `room` counts a NUL after the result; on an error the
/// separator may already be there.
pub fn append(path: &mut Vec<u8>, name: &[u8], room: usize) -> Result<(), TooLong> {
    if name.is_empty() || name == b"." {
        return Ok(());
    }
    if path.last().is_some_and(|&last| !is_separator(last)) {
        if path.len() + 2 > room {
            return Err(TooLong);
        }
        path.push(SEPARATOR);
    }
    if path.len() + name.len() + 1 > room {
        return Err(TooLong);
    }
    path.extend_from_slice(name);
    Ok(())
}

/// `name` with `keep` characters of each directory, at least one:
/// `"~/foo/../.bar/fname"` becomes `"~/f/../.b/fname"` with one. A leading `~`
/// or `.` does not count, and the last component stays whole.
pub fn shortened(name: &[u8], keep: usize) -> Vec<u8> {
    let tail = tail_start(name);
    let mut short = Vec::with_capacity(name.len());
    let mut kept = 0;
    let mut at = 0;
    while at < tail {
        let byte = name[at];
        if is_separator(byte) {
            short.push(byte);
            kept = 0;
            at += 1;
            continue;
        }
        if kept >= keep.max(1) {
            at += 1;
            continue;
        }
        // A character is kept whole, however many bytes it takes.
        let end = at + cluster_len(&name[at..]);
        short.extend_from_slice(&name[at..end]);
        if byte != b'~' && byte != b'.' {
            kept += 1;
        }
        at = end;
    }
    short.extend_from_slice(&name[at..]);
    short
}
