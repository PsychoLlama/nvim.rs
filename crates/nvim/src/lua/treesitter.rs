//! The editor as the tree-sitter binding's host.
//!
//! The binding itself -- `vim._ts_*` and the parser, tree, node, query and
//! cursor userdata -- is the `nvim-treesitter` crate. What it asks of the
//! editor is here: the allocator tree-sitter is to use, and the text of a
//! buffer a parser is pointed at by number.

#![forbid(unsafe_code)]

use luajit::stack::Stack;
use treesitter::{CHUNK_SIZE, Host};

use crate::memory::{xcalloc, xfree, xmalloc, xrealloc};
use crate::types::{Handle, LineNr};
use crate::winlayer;

/// What the binding is opened with.
static HOST: Host = Host {
    malloc: xmalloc,
    calloc: xcalloc,
    realloc: xrealloc,
    free: xfree,
    buffer_exists,
    read_buffer,
};

/// Register the `vim._ts_*` functions and their metatables on the table on
/// top, and route tree-sitter's allocations through the editor's allocator.
pub(crate) fn nlua_treesitter_init(stack: &mut Stack) {
    treesitter::open(stack, &HOST);
}

fn buffer_exists(handle: i32) -> bool {
    winlayer::buffer(Handle::new(handle)).is_some()
}

/// Up to [`CHUNK_SIZE`] bytes of line `row` of buffer `handle` from
/// `column` on, with the line break after its end (unless the last line
/// has none).
fn read_buffer(handle: i32, row: u32, column: u32, chunk: &mut [u8; CHUNK_SIZE]) -> usize {
    // Looked up afresh: a log callback runs Lua between two reads, and may
    // have wiped the buffer (or unloaded it). The rest of the text is then
    // simply not there.
    let Some(buffer) = winlayer::buffer(Handle::new(handle)).filter(|b| b.ml().ml_mfp.is_some())
    else {
        return 0;
    };
    let line_count = buffer.line_count();
    let row = i32::try_from(row).map_or(LineNr::MAX, LineNr::new);
    if row >= line_count {
        return 0;
    }
    let lnum = row + 1;
    let mut lines = buffer.lines();
    let line = lines.line(lnum);
    let Some(rest) = usize::try_from(column)
        .ok()
        .and_then(|column| line.get(column..))
    else {
        return 0;
    };
    let count = rest.len().min(CHUNK_SIZE);
    chunk[..count].copy_from_slice(&rest[..count]);
    drop(line);
    // The memline keeps a NUL as an NL.
    for byte in &mut chunk[..count] {
        if *byte == b'\n' {
            *byte = 0;
        }
    }
    let mut read = count;
    if count < CHUNK_SIZE
        && (lnum != line_count
            || buffer.b_p_bin() == 0 && buffer.b_p_fixeol() != 0
            || lnum != buffer.b_no_eol_lnum() && buffer.b_p_eol() != 0)
    {
        chunk[count] = b'\n';
        read += 1;
    }
    read
}
