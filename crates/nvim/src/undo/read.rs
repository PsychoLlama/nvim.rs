//! `u_read_undo`: reading an undo tree back in, and grafting it onto a
//! buffer whose contents still hash the same.
//!
//! Every step can fail on a corrupt file, and the transpiled shape of that
//! was one 180-column staircase of `else` branches around a `goto error`.
//! Here each step is its own function answering `Option`, and the caller
//! that owns an allocation is the one that frees it.

#![forbid(unsafe_code)]

use crate::memory::XString;
use crate::message_fmt::msg_cstr;
use crate::os::fs::file_info;
use crate::os::libc::{time_t, uint64_t};
use crate::os::users::os_getuid;
use crate::smsg;
use crate::types::{ColNr, LineNr};
use crate::undo::node::{UndoHeader, UndoLink};
use crate::winlayer::Buf;
use core::ffi::CStr;
use std::collections::HashSet;

use super::file::*;
use super::format::*;
use super::*;

/// Reads an undo file into the current buffer's tree.
///
/// `name` is the file the user named (`:rundo`), or `None` to let
/// `'undodir'` pick one for `orig_name`. `hash` is the current buffer's
/// content hash: a file whose hash disagrees describes text this buffer no
/// longer holds and is refused rather than applied.
pub fn u_read_undo(
    name: Option<&CStr>,
    hash: &[u8; UNDO_HASH_SIZE as usize],
    orig_name: Option<&CStr>,
) {
    let picked;
    let file_name: &CStr = match name {
        Some(name) => name,
        None => {
            let full = Buf::current().read().name.full().map(XString::from_cstr);
            let Some(found) = u_get_undo_file_name(full.as_ref().map(XString::as_cstr), true)
            else {
                return;
            };
            // Upstream returns here without freeing the name it just built.
            if !owner_matches(found.as_cstr(), orig_name) {
                return;
            }
            picked = found;
            picked.as_cstr()
        }
    };

    // Always under 'verbose', even when the user named the file.
    verbosely(true, || {
        let file_name = msg_cstr(file_name);
        smsg!(0, "Reading undo file: {file_name}");
    });
    let path = <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(file_name.to_bytes());
    let automatic = name.is_none();
    let read = match std::fs::File::open(path) {
        // A file `'undodir'` picked that is not there is no surprise.
        Err(_) if automatic && p_verbose() <= 0 => Err(UndoFileError::Quiet),
        Err(_) => Err(UndoFileError::CannotOpenForReading),
        Ok(file) => {
            let mut bi = BufInfo::reader(Buf::current(), file);
            read_undo_file(&mut bi, hash)
        }
    };
    match read {
        Ok(()) if !automatic => {
            let file_name = msg_cstr(file_name);
            smsg!(0, "Finished reading undo file {file_name}");
        }
        Ok(()) => {}
        Err(err) => err.report(file_name, automatic),
    }
}

/// Whether the undo file at `file_name` may be trusted: either it belongs to
/// the same user as the edited file, or it belongs to us.
///
/// Says why not, under `'verbose'`.
fn owner_matches(file_name: &CStr, orig_name: Option<&CStr>) -> bool {
    let edited = orig_name.and_then(file_info);
    let undo = file_info(file_name);
    let foreign = match (edited, undo) {
        (Some(edited), Some(undo)) => {
            edited.stat.st_uid != undo.stat.st_uid
                && undo.stat.st_uid != uint64_t::from(os_getuid())
        }
        _ => false,
    };
    if !foreign {
        return true;
    }
    verbosely(true, || {
        let file_name = msg_cstr(file_name);
        smsg!(0, "Not reading undo file, owner differs: {file_name}");
    });
    false
}

/// Reads the whole of an open undo file and grafts it onto the current
/// buffer, or answers what was wrong with the file.
fn read_undo_file(
    bi: &mut BufInfo,
    hash: &[u8; UNDO_HASH_SIZE as usize],
) -> Result<(), UndoFileError> {
    let mut magic = [0u8; UF_START_MAGIC.len()];
    if !bi.read(&mut magic) || magic != UF_START_MAGIC {
        return Err(UndoFileError::NotAnUndoFile);
    }
    if bi.read_2c() != UF_VERSION {
        return Err(UndoFileError::Incompatible);
    }
    let mut read_hash = [0u8; UNDO_HASH_SIZE as usize];
    if !bi.read(&mut read_hash) {
        return Err(UndoFileError::Corrupt(Corruption::Hash));
    }
    let line_count = LineNr::new(bi.read_4c());
    // The tree describes text; a buffer holding different text cannot
    // have it applied.
    if *hash != read_hash || line_count != Buf::current().line_count() {
        return Err(UndoFileError::ContentsChanged);
    }

    let header = read_file_header(bi)?;
    let headers = read_headers(bi, header.num_head)?;
    graft(headers, header)
}

/// Everything the undo file says before its first header record.
#[derive(Debug)]
struct FileHeader {
    /// The `U` shadow line, and where it came from.
    line: Option<XString>,
    line_lnum: LineNr,
    line_colnr: ColNr,
    /// The three tree heads, still as the sequence numbers the file spells
    /// them as — a link *is* a sequence number, so no conversion happens.
    old_head: c_int,
    new_head: c_int,
    cur_head: c_int,
    /// How many header records follow.
    num_head: c_int,
    seq_last: c_int,
    seq_cur: c_int,
    seq_time: time_t,
    last_save_nr: c_int,
}

/// Reads the file header, or why not -- one whose shadow-line length is not
/// a length at all upstream rejects silently, and so does this.
///
/// `bi` is positioned at the shadow-line length.
fn read_file_header(bi: &mut BufInfo) -> Result<FileHeader, UndoFileError> {
    let str_len = bi
        .read_len(Corruption::LineLength)
        .map_err(UndoFileError::Corrupt)?;
    // A line the file ran out in the middle of is corruption.
    let line = if str_len > 0 {
        Some(undo_read_string(bi, str_len).ok_or(UndoFileError::Corrupt(Corruption::Truncated))?)
    } else {
        None
    };
    let line_lnum = LineNr::new(bi.read_4c());
    let line_colnr = bi.read_4c();
    if line_lnum < LineNr::ZERO || line_colnr < 0 {
        return Err(UndoFileError::Corrupt(Corruption::LineLnumCol));
    }
    let mut header = FileHeader {
        line,
        line_lnum,
        line_colnr: ColNr::new(line_colnr),
        old_head: bi.read_4c(),
        new_head: bi.read_4c(),
        cur_head: bi.read_4c(),
        num_head: bi.read_4c(),
        seq_last: bi.read_4c(),
        seq_cur: bi.read_4c(),
        seq_time: bi.read_time(),
        last_save_nr: 0,
    };
    // A truncated trailer is not an error here: upstream stops at EOF and
    // keeps whatever it had.
    for (what, value) in optional_fields(bi).unwrap_or_default() {
        if what == UF_LAST_SAVE_NR {
            header.last_save_nr = value;
        }
    }
    // The buffer steps these from where the file leaves them.
    if ![header.seq_last, header.seq_cur, header.last_save_nr]
        .into_iter()
        .all(is_counter)
    {
        return Err(UndoFileError::Corrupt(Corruption::Counter));
    }
    Ok(header)
}

/// Reads the `num_head` header records and the end marker after them.
///
/// The headers come back unlinked: their four link fields are the sequence
/// numbers the file carried and still have to be checked against the headers
/// that actually turned up. On failure nothing survives.
///
/// `bi` is positioned at the first header record.
fn read_headers(bi: &mut BufInfo, num_head: c_int) -> Result<Vec<UndoHeader>, UndoFileError> {
    let mut headers: Vec<UndoHeader> = Vec::new();
    loop {
        let c = bi.read_2c();
        if c != UF_HEADER_MAGIC {
            // The file claims a count of its own; a run that stops short
            // of it, or an end marker that is not one, is corruption.
            return if headers.len() != usize::try_from(num_head).unwrap_or(usize::MAX) {
                Err(UndoFileError::Corrupt(Corruption::NumHead))
            } else if c != UF_HEADER_END_MAGIC {
                Err(UndoFileError::Corrupt(Corruption::EndMarker))
            } else {
                Ok(headers)
            };
        }
        if headers.len() >= usize::try_from(num_head).unwrap_or(0) {
            return Err(UndoFileError::Corrupt(Corruption::NumHeadTooSmall));
        }
        headers.push(unserialize_uhp(bi)?);
    }
}

/// Replaces the current buffer's undo tree with the one the file describes.
///
/// Refused when a file names one header twice: that describes a tree with
/// two headers of the same name, which is not a tree.
fn graft(mut headers: Vec<UndoHeader>, header: FileHeader) -> Result<(), UndoFileError> {
    let mut seqs: HashSet<c_int> = HashSet::with_capacity(headers.len());
    for uh in &headers {
        if !seqs.insert(uh.seq) {
            return Err(UndoFileError::Corrupt(Corruption::DuplicateUhSeq));
        }
    }

    // A link to the header's own sequence number, or to one no header in
    // this file carries, links to nothing — which is what the scans
    // worked out to, since they skipped `i == j` and left NULL when
    // nothing matched.
    let resolve = |from: c_int, link: UndoLink| {
        if link.seq() == from || !seqs.contains(&link.seq()) {
            UndoLink::NONE
        } else {
            link
        }
    };
    for uh in &mut headers {
        let seq = uh.seq;
        uh.next = resolve(seq, uh.next);
        uh.prev = resolve(seq, uh.prev);
        uh.alt_next = resolve(seq, uh.alt_next);
        uh.alt_prev = resolve(seq, uh.alt_prev);
    }

    // `unserialize_uhp` refuses a header whose sequence number is not
    // positive, so a number the set holds is always a usable link.
    let head = |seq: c_int| {
        if seqs.contains(&seq) {
            UndoLink::to_seq(seq)
        } else {
            UndoLink::NONE
        }
    };
    if !is_tree(&headers, head(header.old_head), head(header.new_head)) {
        return Err(UndoFileError::Corrupt(Corruption::TreeShape));
    }

    let buf = Buf::current();
    u_blockfree(buf);
    // The links already name these headers; the store is what turns a
    // name back into one.
    for uh in headers {
        buf.adopt_header(Box::new(uh));
    }
    buf.set_b_u_oldhead(head(header.old_head));
    buf.set_b_u_newhead(head(header.new_head));
    buf.set_b_u_curhead(head(header.cur_head));
    buf.edit().b_u_line = header.line;
    buf.set_b_u_line_lnum(header.line_lnum);
    buf.set_b_u_line_colnr(header.line_colnr);
    buf.set_b_u_numhead(header.num_head);
    // Every header the file carried has already been handed out, so the
    // next sequence number must come after them all. A well-formed file
    // says so itself; a corrupt one would otherwise hand out a number
    // some header already has.
    buf.set_b_u_seq_last(header.seq_last.max(seqs.iter().copied().max().unwrap_or(0)));
    buf.set_b_u_seq_cur(header.seq_cur);
    buf.set_b_u_time_cur(header.seq_time);
    buf.set_b_u_save_nr_last(header.last_save_nr);
    buf.set_b_u_save_nr_cur(header.last_save_nr);
    buf.set_b_u_synced(true);
    Ok(())
}

/// Whether `headers`' links make the tree an undo tree is: what upstream's
/// `u_check_tree` (compiled only under `U_DEBUG`) checks.
///
/// From the oldest header, `prev` leads to the next newer change and
/// `alt_next` to the next alternative branch, and every header points back
/// along the way it was reached: its `next` to the header it is newer
/// than, its `alt_prev` to the branch before it. Every header is reached
/// exactly once. Each link resolves on its own, so a corrupt file could
/// otherwise link them into a cycle that every walk of the tree (`:undo 0`,
/// `undotree()`, `:earlier`) follows for ever.
fn is_tree(headers: &[UndoHeader], old_head: UndoLink, new_head: UndoLink) -> bool {
    if headers.is_empty() {
        return true;
    }
    let at: std::collections::HashMap<c_int, usize> = headers
        .iter()
        .enumerate()
        .map(|(i, uh)| (uh.seq, i))
        .collect();
    // The newest header has no newer change below it.
    let Some(&newest) = at.get(&new_head.seq()).filter(|_| new_head.is_some()) else {
        return false;
    };
    if headers[newest].prev.is_some() {
        return false;
    }
    let mut reached = vec![false; headers.len()];
    let mut count = 0;
    // A header still to visit, the `next` it must have, and the
    // `alt_prev` it must have. Iterative: a long history is a deep tree.
    let mut todo = vec![(old_head, UndoLink::NONE, UndoLink::NONE)];
    while let Some((link, next, alt_prev)) = todo.pop() {
        let Some(&i) = at.get(&link.seq()).filter(|_| link.is_some()) else {
            return false;
        };
        let uh = &headers[i];
        if reached[i] || uh.next != next || uh.alt_prev != alt_prev {
            return false;
        }
        reached[i] = true;
        count += 1;
        if uh.alt_next.is_some() {
            todo.push((uh.alt_next, uh.next, link));
        }
        if uh.prev.is_some() {
            todo.push((uh.prev, link, UndoLink::NONE));
        }
    }
    count == headers.len()
}
