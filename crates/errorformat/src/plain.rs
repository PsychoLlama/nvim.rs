//! The engine and host a caller with no editor behind it uses.

use core::ffi::CStr;

use regexp::CompileError;

use crate::format::{Engine, GROUPS, Groups, Regex};
use crate::line::{Fields, Host};

/// Vim's regular expressions with their default character classes, and a
/// world with no files, buffers or directories in it.
///
/// As an [`Engine`] it compiles each format with `nvim-regexp`. As a
/// [`Host`] it expands nothing in a file name, says every file and buffer
/// exists, ignores directory and file lines, and has no entry to continue
/// — so a `%C`/`%Z` line is an error. A caller that keeps entries
/// implements [`Host`] itself.
#[derive(Clone, Copy, Default, Debug)]
pub struct Plain;

/// A pattern [`Plain`] compiled.
#[derive(Debug)]
pub struct PlainRegex(regexp::Regex);

impl Engine for Plain {
    type Regex = PlainRegex;
    type Error = CompileError;

    fn compile(&mut self, pattern: &CStr) -> Result<PlainRegex, CompileError> {
        regexp::Regex::builder()
            .ignore_case(true)
            .build(pattern.to_bytes())
            .map(PlainRegex)
    }
}

impl Regex for PlainRegex {
    fn exec(&mut self, line: &CStr) -> Option<Groups> {
        // A match that fails for want of memory is no match, as in Vim.
        let captures = self.0.captures(line.to_bytes()).ok()??;
        let mut groups = Groups::default();
        for no in 0..GROUPS {
            if let Some(found) = captures.get(no) {
                groups.starts[no] = Some(found.start());
                groups.ends[no] = Some(found.end());
            }
        }
        Some(groups)
    }
}

impl Host for Plain {
    fn expand_name(&mut self, name: &[u8]) -> Vec<u8> {
        name.to_vec()
    }
    fn file_exists(&mut self, _name: &[u8]) -> bool {
        true
    }
    fn buffer_exists(&mut self, _number: i32) -> bool {
        true
    }
    fn enter_directory(&mut self, _name: &[u8]) {}
    fn leave_directory(&mut self) {}
    fn enter_file(&mut self, _name: &[u8]) {}
    fn leave_file(&mut self) {}
    fn continue_entry(&mut self, _fields: &Fields) -> bool {
        false
    }
}
