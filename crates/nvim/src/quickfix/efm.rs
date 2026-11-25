//! The editor's side of `'errorformat'`.
//!
//! The `errorformat` crate translates the option into patterns and matches
//! lines against them. What it leaves to its caller is here: the regexp
//! engine (so `\f` reads `'isfname'`), the file system, the buffer list,
//! the list's directory and file stacks, and the entry a `%C` line
//! continues.

#![forbid(unsafe_code)]

use super::*;
use crate::env::expand_env_within;
use crate::mbyte::Codepoint;
use crate::memory::XString;
use crate::os::fs::path_exists;
use crate::regexp::{OwnedProg, RE_MAGIC, RE_STRING};
use crate::types::Handle;
use core::ffi::{CStr, c_char};
use errorformat::{Engine, Errorformat, FIELD_MAX, Fields, FormatError, Groups, Host, LineError};

pub(crate) use errorformat::Line;

/// A compiled `'errorformat'`.
pub(crate) type Efm = Errorformat<OwnedProg>;

/// The message for a part of `'errorformat'` that does not compile:
/// E372–E378, upstream's texts, translated.
pub(crate) fn format_message(error: FormatError) -> String {
    match error {
        FormatError::TooMany(c) => tr!("E372: Too many %{} in format string", char::from(c)),
        FormatError::Unexpected(c) => {
            tr!("E373: Unexpected %{} in format string", char::from(c))
        }
        FormatError::MissingBracket => tr!("E374: Missing ] in format string"),
        FormatError::Unsupported(c) => {
            tr!("E375: Unsupported %{} in format string", char::from(c))
        }
        FormatError::InvalidPrefix(c) => {
            tr!("E376: Invalid %{} in format string prefix", char::from(c))
        }
        FormatError::Invalid(c) => tr!("E377: Invalid %{} in format string", char::from(c)),
        FormatError::NoPattern => tr!("E378: 'errorformat' contains no pattern"),
    }
}

/// The editor's regexp engine: magic patterns over one string.
struct Patterns;

impl Engine for Patterns {
    type Regex = OwnedProg;
    type Error = Failed;

    fn compile(&mut self, pattern: &CStr) -> Result<OwnedProg, Failed> {
        // The engine reports its own refusal.
        OwnedProg::compile(pattern, RE_MAGIC + RE_STRING).ok_or(Failed)
    }
}

impl errorformat::Regex for OwnedProg {
    fn exec(&mut self, line: &CStr) -> Option<Groups> {
        let found = OwnedProg::exec(self, line, 0, true)?;
        Some(Groups {
            starts: found.starts,
            ends: found.ends,
        })
    }
}

/// Compile `'errorformat'`, or answer why a part of it would not.
pub(crate) fn compile_efm(efm: &CStr) -> Result<Efm, QfError> {
    Errorformat::compile(efm.to_bytes(), &mut Patterns).map_err(|refused| match refused {
        errorformat::Error::Format(error) => QfError::Format(error),
        errorformat::Error::Pattern(reported) => QfError::Reported(reported),
    })
}

/// Match one line against the formats in `efm`, and act on what matched.
/// [`Line::Entry`] leaves `fields` describing the entry to add.
pub(crate) fn parse_line(
    qfl: Qfl,
    line: &CStr,
    efm: &mut Efm,
    fields: &mut Fields,
) -> Result<Line, QfError> {
    let mut state = qfl.read().efm_state.clone();
    let parsed = efm.parse_line(&mut state, line, fields, &mut ListHost { qfl });
    qfl.edit().efm_state = state;
    match parsed {
        Ok(Line::Continued) => {
            line_breakcheck();
            Ok(Line::Continued)
        }
        Ok(line) => Ok(line),
        Err(LineError::MissingDirectory) => {
            emsg(gettext(c"E379: Missing or empty directory name"));
            Err(QfError::Unparsable)
        }
        // A continuation line with nothing to continue.
        Err(LineError::NothingToContinue) => Err(QfError::Unparsable),
    }
}

/// The list being built, as the formats see it.
struct ListHost {
    qfl: Qfl,
}

impl Host for ListHost {
    /// `~/` and `$HOME/` are expanded.
    fn expand_name(&mut self, name: &[u8]) -> Vec<u8> {
        expand_env_within(XString::from_bytes(name).as_cstr(), FIELD_MAX + 1)
    }

    fn file_exists(&mut self, name: &[u8]) -> bool {
        path_exists(XString::from_bytes(name).as_cstr())
    }

    fn buffer_exists(&mut self, number: i32) -> bool {
        find_buf(Handle::from_number(number)).is_some()
    }

    fn enter_directory(&mut self, name: &[u8]) {
        let name = XString::from_bytes(name);
        qf_push_dir(name.as_cstr(), &mut self.qfl.edit().dir_stack, false);
    }

    fn leave_directory(&mut self) {
        qf_pop_dir(&mut self.qfl.edit().dir_stack);
    }

    fn enter_file(&mut self, name: &[u8]) {
        let name = XString::from_bytes(name);
        qf_push_dir(name.as_cstr(), &mut self.qfl.edit().file_stack, true);
    }

    fn leave_file(&mut self) {
        qf_pop_dir(&mut self.qfl.edit().file_stack);
    }

    fn continue_entry(&mut self, fields: &Fields) -> bool {
        let qfl = self.qfl;
        if qfl.is_empty() {
            return false;
        }
        let kind = fields.kind.cast_signed();
        let needs_fnum = {
            let mut edit = qfl.edit();
            let prev = edit.entries.last_mut().expect("tested above");
            if !fields.message.is_empty() {
                // Append the continuation as a new line of the message.
                prev.text.push_byte(b'\n');
                prev.text.push_bytes(&fields.message);
            }
            if prev.nr == -1 {
                prev.nr = fields.nr;
            }
            if vim_isprintc(Codepoint::from(fields.kind)) && prev.kind == 0 {
                // Only printable characters allowed.
                prev.kind = kind;
            }
            if prev.lnum == LineNr::ZERO {
                prev.lnum = LineNr::new(fields.lnum);
            }
            if prev.end_lnum == LineNr::ZERO {
                prev.end_lnum = LineNr::new(fields.end_lnum);
            }
            if prev.col == 0 {
                prev.col = fields.col;
                prev.viscol = c_char::from(fields.visual_col);
            }
            if prev.end_col == 0 {
                prev.end_col = fields.end_col;
            }
            let out = prev.fnum.is_none();
            drop(edit);
            out
        };
        if needs_fnum {
            // Naming the file can fire `BufNew`, so the entry is found again
            // afterwards.
            let mut text = EntryText::new(fields);
            let entry = text.entry(qfl);
            let fnum = qf_get_fnum(qfl, entry.dir, entry.fname);
            if let Some(prev) = qfl.edit().entries.last_mut() {
                prev.fnum = fnum;
            }
        }
        true
    }
}

/// What a parsed line's entry is made of, as the C strings an entry is
/// added from.
#[derive(Debug)]
pub(crate) struct EntryText<'a> {
    fields: &'a Fields,
    name: XString,
    module: XString,
    pattern: XString,
    message: XString,
    /// The list's directory and the file a `%P` line claimed, copied before
    /// the entry is made: naming the file can run an autocommand that
    /// changes the list.
    directory: Option<XString>,
    current_file: Option<XString>,
}

impl<'a> EntryText<'a> {
    pub(crate) fn new(fields: &'a Fields) -> EntryText<'a> {
        EntryText {
            fields,
            name: XString::from_bytes(&fields.name),
            module: XString::from_bytes(&fields.module),
            pattern: XString::from_bytes(&fields.pattern),
            message: XString::from_bytes(&fields.message),
            directory: None,
            current_file: None,
        }
    }

    /// The entry this parsed line makes; [`qf_add_entry`] copies what it
    /// keeps.
    ///
    /// The name is the one the line gave, or the file a `%P` claimed, or
    /// none at all.
    pub(crate) fn entry(&mut self, qfl: Qfl) -> NewEntry<'_> {
        self.directory = qfl
            .read()
            .directory()
            .map(|dir| XString::from_bytes(dir.bytes()));
        self.current_file = qfl
            .read()
            .current_file()
            .map(|file| XString::from_bytes(file.bytes()));
        let fields = self.fields;
        let fname = if fields.has_name() || self.directory.is_some() {
            Some(self.name.as_cstr())
        } else if fields.valid {
            self.current_file.as_ref().map(XString::as_cstr)
        } else {
            None
        };
        NewEntry {
            dir: self.directory.as_ref().map(XString::as_cstr),
            fname,
            module: Some(self.module.as_cstr()),
            bufnum: fields.buffer.and_then(Handle::from_number),
            mesg: self.message.as_cstr(),
            lnum: LineNr::new(fields.lnum),
            end_lnum: LineNr::new(fields.end_lnum),
            col: fields.col,
            end_col: fields.end_col,
            vis_col: c_char::from(fields.visual_col),
            pattern: Some(self.pattern.as_cstr()),
            nr: fields.nr,
            // The byte as C's signed `char`, so that one past 0x7f reads as
            // negative and `vim_isprintc` refuses it.
            kind: fields.kind.cast_signed(),
            user_data: None,
            valid: fields.valid,
        }
    }
}
