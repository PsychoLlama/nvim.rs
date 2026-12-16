//! Reading lines at any place in a file.

#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

use crate::find;

#[derive(Debug)]
pub(crate) struct Lines<R> {
    file: BufReader<R>,
    /// Where in the file the next line starts.
    at: u64,
    /// Where the line that was read starts.
    start: u64,
    pub(crate) line: Vec<u8>,
    /// Does the line end with the file?
    pub(crate) is_cut: bool,
}

impl<R: Read + Seek> Lines<R> {
    pub(crate) fn new(file: R) -> Self {
        Lines {
            file: BufReader::new(file),
            at: 0,
            start: 0,
            line: Vec::new(),
            is_cut: false,
        }
    }

    pub(crate) fn at(&self) -> u64 {
        self.at
    }

    pub(crate) fn start(&self) -> u64 {
        self.start
    }

    /// How long the file is. `None` when it is one to read once only.
    pub(crate) fn len(&mut self) -> Option<u64> {
        let len = self.file.seek(SeekFrom::End(0)).ok()?;
        let back = self.file.seek(SeekFrom::Start(self.at));
        back.is_ok().then_some(len)
    }

    /// Go on with the first line that starts at `at` or behind it.
    pub(crate) fn seek(&mut self, at: u64) {
        let before = at.saturating_sub(1);
        // This keeps what was read already.
        let distance = before.cast_signed() - self.at.cast_signed();
        if self.file.seek_relative(distance).is_ok() {
            self.at = before;
        }
        if at > 0 {
            self.skip_line();
        }
    }

    fn skip_line(&mut self) {
        while let Ok(read) = self.file.fill_buf()
            && !read.is_empty()
        {
            let end = find(read, b'\n').map(|end| end + 1);
            let len = end.unwrap_or(read.len());
            self.file.consume(len);
            self.at += len as u64;
            if end.is_some() {
                break;
            }
        }
    }

    /// Read the next line that has something in it. Its end is not part of
    /// it. `false` at the end of the file, and where that can not be read.
    pub(crate) fn read(&mut self) -> bool {
        loop {
            self.line.clear();
            self.start = self.at;
            let read = self.file.read_until(b'\n', &mut self.line);
            if self.line.is_empty() {
                return false;
            }
            // What was read before something went wrong counts.
            self.at += read.unwrap_or(self.line.len()) as u64;
            self.is_cut = self.line.last() != Some(&b'\n');
            if !self.is_cut {
                self.line.pop();
                if self.line.last() == Some(&b'\r') {
                    self.line.pop();
                }
            }
            if !self.line.iter().all(|b| matches!(b, b' ' | b'\t')) {
                return true;
            }
        }
    }
}
