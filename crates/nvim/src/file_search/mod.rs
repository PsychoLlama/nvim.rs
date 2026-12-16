//! Finding the file a name means: along `'path'` and `'cdpath'`, and under the
//! cursor.
//!
//! The search itself is the `filesearch` crate's. Here are what it asks of the
//! editor ([`host`]), the options and messages around it ([`resolve`]), the
//! name under the cursor ([`cursor`]) and changing directory ([`chdir`]).

#![forbid(unsafe_code)]

mod chdir;
mod cursor;
mod host;
mod resolve;

pub(crate) use self::chdir::*;
pub(crate) use self::cursor::*;
pub(crate) use self::resolve::*;

crate::flag_set! {
    /// How to read the file name under the cursor -- upstream's `FNAME_*`,
    /// the `options` argument [`file_name_at_cursor`] and
    /// [`find_file_name_in_path`] thread.
    pub(crate) struct FileNameOpts;

    /// Say why, when no name could be read or no file found.
    const MESS = 1;
    /// Expand the name: environment variables, `~`, and a `'path'` search.
    const EXP = 2;
    /// Recognise a hypertext link (`http://…`) as a name.
    const HYP = 4;
    /// Run the name through `'includeexpr'` first.
    const INCL = 8;
    /// Answer the name relative to the current directory when that is
    /// shorter than the absolute one.
    const REL = 16;
    /// Undo the command line's backslash escaping in the name.
    const UNESC = 32;
}
