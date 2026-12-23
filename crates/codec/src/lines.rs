//! Bytes as a list of lines, the shape `readfile()` answers.
//!
//! An item is a line and the list has newlines *between* items, so bytes
//! ending in one leave an empty last item. A Vimscript string cannot hold a
//! NUL but can hold a newline, and a line cannot hold a newline: a NUL in the
//! bytes is stored as a newline in the item, and comes back as a NUL.

#![forbid(unsafe_code)]

use memory::ThinCString;
use typval::{Failed, List, TypVal, VAR_STRING};

/// The bytes of the string `list[at]` holds; empty for a null string, or
/// past the end.
#[inline(always)]
fn item_bytes(list: &List, at: usize) -> &[u8] {
    list.items()
        .get(at)
        .and_then(|li| li.li_tv.string_ref())
        .map_or(&[], ThinCString::as_bytes)
}

/// `line` as an item stores it.
fn stored(line: &[u8]) -> Vec<u8> {
    line.iter()
        .map(|&byte| if byte == 0 { b'\n' } else { byte })
        .collect()
}

/// Append `bytes` to `list`: up to the first newline they continue the last
/// item, and each newline starts another.
pub fn write(list: &mut List, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    let mut lines = bytes.split(|&byte| byte == b'\n');
    if let Some(last) = list.lv_items.last_mut() {
        let line = lines.next().expect("a split answers at least one part");
        if !line.is_empty() {
            let tail = stored(line);
            let tv = &mut last.li_tv;
            match tv.string_mut() {
                Some(text) => text.push_bytes(&tail),
                None => tv.write_string(Some(ThinCString::from_vec(tail))),
            }
        }
    }
    for line in lines {
        let owned = (!line.is_empty()).then(|| ThinCString::from_vec(stored(line)));
        list.push(TypVal::string(owned));
    }
}

/// The bytes `list` holds, or `None` when an item is not a String. A null
/// list is an empty one.
pub fn join(list: Option<&List>) -> Option<Vec<u8>> {
    let items = list.map_or(&[][..], List::items);
    let mut len = 0;
    for li in items {
        if li.li_tv.v_type() != VAR_STRING {
            return None;
        }
        // One newline per item, so the total is one too many.
        len += 1 + li.li_tv.string_bytes().len();
    }
    let mut buf = Vec::with_capacity(len.saturating_sub(1));
    for (at, li) in items.iter().enumerate() {
        if at > 0 {
            buf.push(b'\n');
        }
        buf.extend(
            li.li_tv
                .string_bytes()
                .iter()
                .map(|&byte| if byte == b'\n' { 0 } else { byte }),
        );
    }
    Some(buf)
}

/// Which side of a [`Reader::read`] ran out first.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    /// The list: the buffer holds the last of it.
    Drained,
    /// The buffer: the list has more.
    More,
}

/// A list being read back as bytes, a buffer at a time.
#[derive(Debug)]
pub struct Reader<'a> {
    list: &'a List,
    /// The item being read.
    at: usize,
    /// How far into it.
    offset: usize,
    /// Its length.
    item_len: usize,
}

impl<'a> Reader<'a> {
    /// Start reading `list` from its first item, which must hold a string
    /// or nothing.
    pub fn new(list: &'a List) -> Self {
        Reader {
            list,
            at: 0,
            offset: 0,
            item_len: item_bytes(list, 0).len(),
        }
    }

    /// Read bytes into `out`, the stored newlines turning back into NULs on
    /// the way -- which is what [`write()`] wrote them for.
    ///
    /// Answers which of the two ran out and how many bytes were written, or
    /// [`Failed`] (with the count so far) on an item that is not a string.
    pub fn read(&mut self, out: &mut [u8]) -> (Result<Progress, Failed>, usize) {
        let nbuf = out.len();
        let mut p = 0;
        while p < nbuf {
            let text = item_bytes(self.list, self.at);
            while self.offset < self.item_len && p < nbuf {
                let ch = text[self.offset];
                self.offset += 1;
                out[p] = if ch == b'\n' { 0 } else { ch };
                p += 1;
            }
            if p < nbuf {
                self.at += 1;
                let Some(item) = self.list.items().get(self.at) else {
                    return (Ok(Progress::Drained), p);
                };
                out[p] = b'\n';
                p += 1;
                if item.li_tv.v_type() != VAR_STRING {
                    return (Err(Failed), p);
                }
                self.offset = 0;
                self.item_len = item_bytes(self.list, self.at).len();
            }
        }
        let more = self.at + 1 < self.list.items().len();
        if self.offset < self.item_len || more {
            (Ok(Progress::More), nbuf)
        } else {
            (Ok(Progress::Drained), nbuf)
        }
    }
}
