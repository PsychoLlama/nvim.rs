//! Byte offsets: where a line starts, and which line a byte is in.
//!
//! The tree does not store byte offsets, so [`MemLine::find_line_or_offset`]
//! walks it adding up block sizes. [`MemLine::update_chunks`] (upstream's
//! `ml_updatechunk`) maintains the chunk index that keeps that walk from
//! being O(lines) on every call: a run of between `MLCS_MINL` and
//! `MLCS_MAXL` consecutive lines, with their total byte size, so the walk
//! can skip whole runs and only visit blocks inside the run the answer
//! falls in.

use core::ffi::c_int;

use memfile::Report;
use pos::LineNr;

use crate::state::ChunkCursor;
use crate::{Action, DB_INDEX_MASK, DataBlock, Host, MLCS_MAXL, MLCS_MINL, MemLine, low32};

/// What happened to a line, as the chunk index has to hear it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ChunkUpdate {
    /// It was added: its bytes go to the chunk, which splits if it got too
    /// long.
    Added,
    /// It was deleted: its bytes leave the chunk, which may merge away.
    Deleted,
    /// It changed length, by a signed number of bytes.
    Resized,
}

/// How [`MemLine::find_line_or_offset`] counts line breaks.
#[derive(Debug, Default)]
pub struct Breaks {
    /// Count one byte per line break whatever the file's format is, which
    /// is what byte tracking wants.
    pub plain: bool,
    /// A line break is two bytes, CR and LF. Never with `plain`.
    pub crlf: bool,
    /// The last line has no line break after it.
    pub last_missing: bool,
}

impl<R: Report> MemLine<R> {
    /// Keep the chunk index up to date for a line that was added, removed
    /// or resized by `len_arg` bytes. Adding a line can split a chunk, which
    /// walks the tree.
    pub(crate) fn update_chunks(
        &mut self,
        line: LineNr,
        len_arg: c_int,
        update: ChunkUpdate,
        host: &mut impl Host,
    ) {
        if self.ml_chunks.is_off() || len_arg == 0 {
            return;
        }
        if !self.ml_chunks.is_built() {
            self.ml_chunks.build();
        }

        if update == ChunkUpdate::Resized && self.ml_line_count == LineNr::ONE {
            // First line in an empty memline, from a flush: reset.
            let textlen = self.cached_len();
            self.ml_chunks.reset_to_one(textlen.get());
            return;
        }

        // Find the chunk the line belongs to; `curline` ends up at the start
        // of it.
        let resumed = self
            .chunk_cursor
            .as_ref()
            .filter(|cursor| update == ChunkUpdate::Added && line == cursor.line + 1)
            .map(|cursor| (cursor.chunk_start, cursor.chunk));
        let (mut curline, mut curix) = resumed.unwrap_or((LineNr::ONE, 0));
        let chunks = &self.ml_chunks;
        if resumed.is_none() {
            while curix + 1 < chunks.len() && line >= curline + chunks.lines(curix) {
                curline += chunks.lines(curix);
                curix += 1;
            }
        } else if curix + 1 < chunks.len() && line >= curline + chunks.lines(curix) {
            // The cached position is one chunk stale; step it on.
            curline += chunks.lines(curix);
            curix += 1;
        }

        let len = if update == ChunkUpdate::Deleted {
            -len_arg
        } else {
            len_arg
        };
        self.ml_chunks.add_size(curix, len);

        match update {
            ChunkUpdate::Added => {
                if !self.chunk_add_line(line, curline, curix, host) {
                    return;
                }
            }
            ChunkUpdate::Deleted => {
                self.chunk_cursor = None; // force a recalc
                self.ml_chunks.delete_line(curix, MLCS_MINL);
                return;
            }
            ChunkUpdate::Resized => {}
        }

        self.chunk_cursor = Some(ChunkCursor {
            line,
            chunk_start: curline,
            chunk: curix,
        });
    }

    /// A line was added to chunk `curix`. Returns false if the caller must
    /// return without remembering its position — either the chunk was split
    /// (which invalidates it) or the walk failed.
    ///
    /// # Panics
    /// When the chunk index has no chunk `curix`.
    fn chunk_add_line(
        &mut self,
        line: LineNr,
        curline: LineNr,
        curix: usize,
        host: &mut impl Host,
    ) -> bool {
        self.ml_chunks.add_lines(curix, 1);

        if self.ml_chunks.lines(curix) >= MLCS_MAXL {
            return self.chunk_split(curix, curline, host);
        }

        if self.ml_chunks.lines(curix) >= MLCS_MINL
            && curix + 1 == self.ml_chunks.len()
            && self.ml_line_count - line <= 1
        {
            // This is the last chunk and starting another one after it is
            // cheap right now, so do it and save the walk later on.
            self.ml_chunks.push_empty();
            if line != self.ml_line_count {
                // The line is just before the last one, so move the last
                // line's size over. This is the common case while loading a
                // file.
                let last = self.ml_line_count;
                let Some(id) = self.find_line(last, Action::Find, host) else {
                    self.ml_chunks.switch_off();
                    return false;
                };
                let data = DataBlock(self.page(id));
                let rest = if data.line_count() == 1 {
                    data.txt_end().wrapping_sub(data.txt_start()).cast_signed()
                } else {
                    let last_but_one =
                        usize::try_from(data.line_count() - 2).expect("two lines or more");
                    data.line_start(last_but_one).cast_signed() - data.txt_start().cast_signed()
                };
                let chunks = &mut self.ml_chunks;
                chunks.set(curix + 1, 1, rest);
                chunks.add_size(curix, -rest);
                chunks.add_lines(curix, -1);
            }
        }
        true
    }

    /// Chunk `curix` grew past [`MLCS_MAXL`] lines: cut it in two at
    /// [`MLCS_MINL`], measuring the first half by walking the data blocks it
    /// covers.
    ///
    /// Always returns false — either it failed, or it invalidated the
    /// remembered position. Both mean the caller returns without
    /// remembering.
    ///
    /// # Panics
    /// When the chunk index has no chunk `curix`.
    fn chunk_split(&mut self, curix: usize, curline_arg: LineNr, host: &mut impl Host) -> bool {
        self.ml_chunks.split_at(curix);

        // Total size of the first MLCS_MINL lines of the chunk.
        let mut curline = curline_arg;
        let mut size = 0;
        let mut linecnt = 0;
        while curline < self.ml_line_count && linecnt < MLCS_MINL {
            let Some(id) = self.find_line(curline, Action::Find, host) else {
                self.ml_chunks.switch_off();
                return false;
            };
            let count = self.locked_high() - self.locked_low() + 1;
            let idx = curline - self.locked_low();
            curline = self.locked_high() + 1;

            // Index of the last line of this block that still counts.
            let rest = count - idx;
            let end_idx = if linecnt + rest > MLCS_MINL {
                let end_idx = idx + MLCS_MINL - linecnt - 1;
                linecnt = MLCS_MINL;
                end_idx
            } else {
                linecnt += rest;
                count - 1
            };

            // First line in the block has its text at the end of it.
            let data = DataBlock(self.page(id));
            let text_end = data.line_end(idx.cast_unsigned() as usize).cast_signed();
            size += text_end
                - data
                    .line_start(end_idx.cast_unsigned() as usize)
                    .cast_signed();
        }

        self.ml_chunks.add_lines(curix + 1, -linecnt);
        self.ml_chunks.add_size(curix + 1, -size);
        self.ml_chunks.set(curix, linecnt, size);
        self.chunk_cursor = None; // force a recalc
        false
    }

    /// Translate between line numbers and byte offsets, in whichever
    /// direction the caller left blank.
    ///
    /// With `lnum > 0` this returns the byte offset of the start of that
    /// line (and `offp` should be `None`). With `lnum == 0` it returns the
    /// line holding byte offset `*offp`, and writes the remaining column
    /// offset back through `offp`.
    ///
    /// The cached line is not looked at: a caller that wants a pending
    /// replacement counted flushes it first ([`Self::flush_line`]). With
    /// `remember`, the answer for `lnum` is kept with the cached line
    /// ([`Self::cached_offset`]), which must then be line `lnum`.
    ///
    /// `None` when there is nothing to answer from: no memline, a line past
    /// the end, or an offset one byte beyond it.
    ///
    /// The running byte count is 64 bits wide. Upstream's is an `int`, which a
    /// buffer past 2 GiB overflows: C wraps (by accident of the compiler) and a
    /// debug build of the port panicked. The walk now counts and compares
    /// without overflowing, and only the answer is cut to the `int` the callers
    /// take — wrapping, as upstream's did, so a file past 2 GiB still answers
    /// what it always answered for the offset of a line beyond that point.
    pub fn find_line_or_offset(
        &mut self,
        lnum: LineNr,
        mut offp: Option<&mut c_int>,
        breaks: Breaks,
        remember: bool,
        host: &mut impl Host,
    ) -> Option<c_int> {
        let ffdos = Wide::from(breaks.crlf);
        let mut extra: i32 = 0;

        if self.ml_chunks.is_off() || !self.ml_chunks.is_built() || lnum < LineNr::ZERO {
            // The memline is empty. If it is open at all it still behaves as
            // though it held one empty line.
            if breaks.plain && self.is_open() && (lnum == LineNr::ONE || lnum == LineNr::new(2)) {
                return Some((lnum - 1).get());
            }
            return None;
        }

        let offset = Wide::from(offp.as_deref().copied().unwrap_or(0));
        if lnum == LineNr::ZERO && offset <= 0 {
            // Not a "find offset", and offset 0 must be in line 1.
            return Some(1);
        }

        // Skip whole chunks, up to but not including the one the answer is
        // in. The last chunk is special: it never qualifies.
        let chunks = &self.ml_chunks;
        let lines_in = |at: usize| Wide::from(chunks.lines(at));
        let size_of_chunk = |at: usize| Wide::from(chunks.size(at));
        let mut curline: LineNr = LineNr::ONE;
        let mut curix = 0usize;
        let mut size: Wide = 0;
        while curix + 1 < chunks.len()
            && (lnum != LineNr::ZERO && lnum >= curline + chunks.lines(curix)
                || offset != 0 && offset > size + size_of_chunk(curix) + ffdos * lines_in(curix))
        {
            curline += chunks.lines(curix);
            size += size_of_chunk(curix);
            if offset != 0 && ffdos != 0 {
                size += lines_in(curix);
            }
            curix += 1;
        }

        // Then walk the data blocks of that chunk line by line. A find
        // changes no line count, so the bound is read once; each block is
        // read through one borrow of the memline, taken after the find.
        let line_count = self.ml_line_count;
        while lnum != LineNr::ZERO && curline < lnum || offset != 0 && size < offset {
            // The bounds test has to come first: ml_find_line complains about
            // a line past the end.
            if curline > line_count {
                return None;
            }
            let id = self.find_line(curline, Action::Find, host)?;
            let (locked_low, locked_high) = (self.locked_low(), self.locked_high());
            let count = locked_high - locked_low + 1;
            let start_idx = curline - locked_low;
            let mut idx = start_idx;
            let page = self.page(id);
            let data = DataBlock(page);
            let starts = data.index_entries(count.cast_unsigned() as usize);
            let start_of = |idx: c_int| {
                Wide::from(u32::from_ne_bytes(starts[idx.cast_unsigned() as usize]) & DB_INDEX_MASK)
            };
            // First line in the block has its text at the end of it.
            let text_end = Wide::from(data.line_end(idx.cast_unsigned() as usize));

            // Index of the last line of this block to account for.
            if lnum != LineNr::ZERO {
                if curline + (count - idx) >= lnum {
                    idx += lnum - curline - 1;
                } else {
                    idx = count - 1;
                }
            } else {
                extra = 0;
                while offset >= size + text_end - start_of(idx) + ffdos {
                    if ffdos != 0 {
                        size += 1;
                    }
                    if idx == count - 1 {
                        // The offset is past the last line of the block.
                        extra = 1;
                        break;
                    }
                    idx += 1;
                }
            }

            let len = text_end - start_of(idx);
            size += len;
            if offset != 0 && size >= offset {
                // A non-zero offset was read through `offp`, so it is there.
                let offp = offp.as_deref_mut().expect("an offset to answer through");
                // A column inside one line of a block, so it fits.
                *offp = if size + ffdos == offset {
                    0
                } else if idx == start_idx {
                    low32(offset - size + len).cast_signed()
                } else {
                    low32(offset - size + len - (text_end - start_of(idx - 1))).cast_signed()
                };
                curline += idx - start_idx + extra;
                if curline > line_count {
                    return None; // exactly one byte beyond the end
                }
                return Some(curline.get());
            }
            curline = locked_high + 1;
        }

        if lnum != LineNr::ZERO {
            // Count the extra CR characters.
            if ffdos != 0 {
                size += Wide::from(lnum - 1);
            }
            // Do not count a line break the last line does not have.
            if breaks.last_missing && lnum > self.ml_line_count {
                size -= ffdos + 1;
            }
        }

        if remember && size > 0 {
            self.set_cached_offset(usize::try_from(size).expect("checked positive"));
        }
        // Cut to the callers' `int`, wrapping as upstream's arithmetic did.
        Some(low32(size).cast_signed())
    }
}

/// The byte count [`MemLine::find_line_or_offset`] keeps while it walks.
type Wide = i64;
