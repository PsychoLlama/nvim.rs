//! Reads a terminal's compiled terminfo description from the system database.
//!
//! This is a port of the subset of unibilium 2.1.4 that nvim used:
//! `unibi_from_term` (locate and parse the description for a terminal name)
//! plus the read-only capability getters. Copyright 2008, 2010-2013, 2015
//! Lukas Mai and the unibilium contributors; unibilium is LGPL-3.0-or-later,
//! and this port stays under that license (text: licenses/LGPL-3.0.txt).
//!
//! Behavior matches the C byte for byte, quirks included, because which
//! description gets loaded (or whether loading fails) is user-visible:
//!
//! - At most 32768 bytes of a description file are read; larger entries fail
//!   to parse and nvim falls back to its builtin terminfo.
//! - The search order is `$TERMINFO`, `$HOME/.terminfo`, `$TERMINFO_DIRS`,
//!   then the compiled-in directory list. Each directory is tried as
//!   `dir/<first char>/<name>`, then `dir/<first byte in hex>/<name>` (the
//!   macOS layout).
//! - An empty entry in a directory list (leading, doubled or trailing `:`)
//!   stands for the compiled-in default directory, as in ncurses -- once: a
//!   second empty entry in the same list ends the whole search.
//! - A corrupt description or unexpected I/O error aborts the whole search
//!   rather than moving on to the next directory.
//! - Capabilities are addressed by their position in terminfo's standard
//!   order (44 booleans, 39 numbers, 414 strings -- unibilium's chained enum
//!   values less the start of each range); what a description leaves out
//!   reads as absent.

#![forbid(unsafe_code)]

use crate::caps::{BOOL_COUNT, BoolCap, NUM_COUNT, NumCap, STR_COUNT, StrCap};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

const NBOOL: usize = BOOL_COUNT;
const NNUM: usize = NUM_COUNT;
const NSTR: usize = STR_COUNT;

/// The compiled-in search path, searched last. cmake.deps configured
/// unibilium's copy by probing `ncurses*-config --terminfo-dirs` and falling
/// back to this list; the Nix sandbox has no ncurses, so every shipped binary
/// got exactly this fallback.
const TERMINFO_DIRS: &[u8] = b"/etc/terminfo:/lib/terminfo:/usr/share/terminfo:/usr/lib/terminfo:\
      /usr/local/share/terminfo:/usr/local/lib/terminfo";

/// The compiled-in default directory an empty directory-list entry stands
/// for (unibilium's `TERMINFO`): probed from `ncurses*-config --terminfo`
/// with this fallback, which is what the sandboxed build got.
const TERMINFO: &[u8] = b"/usr/share/terminfo";

/// `unibi_from_fp`'s read cap: anything larger is truncated and fails to
/// parse.
const MAX_BUF: usize = 32768;

const MAGIC_16BIT: u16 = 0o432;
const MAGIC_32BIT: u16 = 0o1036;

/// Why a description could not be had.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The terminal name is empty, starts with a dot or holds a slash, so
    /// it names no file in a database directory.
    InvalidName,
    /// No directory of the search had a description under that name.
    NotFound,
    /// A directory list held a second empty entry, which ends the search
    /// before the directories after it (or the compiled-in ones) are tried.
    Exhausted,
    /// The bytes are not a compiled terminfo description -- or are the
    /// first 32768 bytes of one that is longer.
    Malformed,
    /// Reading a description failed for a reason other than its absence.
    Io(std::io::ErrorKind),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidName => f.write_str("not a usable terminal name"),
            Error::NotFound => f.write_str("no terminfo description found"),
            Error::Exhausted => f.write_str("terminfo search ended at an empty directory entry"),
            Error::Malformed => f.write_str("malformed terminfo description"),
            Error::Io(kind) => write!(f, "cannot read the terminfo description: {kind}"),
        }
    }
}

impl std::error::Error for Error {}

/// A parsed terminfo description: everything the system database says about
/// one terminal.
///
/// The C `unibi_term` also kept the extended numeric values; nothing here
/// reads those, so they are validated during parsing but not stored.
#[derive(Debug)]
pub struct Description {
    names: Vec<u8>,
    bools: [bool; NBOOL],
    nums: [i32; NNUM],
    strs: Vec<Option<Vec<u8>>>,
    ext_bools: Vec<bool>,
    ext_bool_names: Vec<Vec<u8>>,
    ext_strs: Vec<Option<Vec<u8>>>,
    ext_str_names: Vec<Vec<u8>>,
}

impl Description {
    /// Locate and parse the description of the terminal called `name`
    /// (`unibi_from_term`), searching the way the module documentation says.
    ///
    /// # Errors
    /// [`Error::InvalidName`] for a name no database file could have;
    /// [`Error::Malformed`] or [`Error::Io`] when a description that was
    /// found could not be used, which ends the search; [`Error::NotFound`]
    /// when the search ran out of directories.
    pub fn from_term(name: impl AsRef<[u8]>) -> Result<Self, Error> {
        from_term(name.as_ref())
    }

    /// Read and parse the description in the file at `path`
    /// (`unibi_from_file`). Only the first 32768 bytes are read.
    ///
    /// # Errors
    /// [`Error::NotFound`] when there is no such file, [`Error::Io`] when
    /// it cannot be read, [`Error::Malformed`] when it does not parse.
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self, Error> {
        match try_file(path.as_ref()) {
            Lookup::Found(description) => Ok(*description),
            Lookup::NotFound => Err(Error::NotFound),
            Lookup::Denied => Err(Error::Io(std::io::ErrorKind::PermissionDenied)),
            Lookup::Abort(error) => Err(error),
        }
    }

    /// Parse a compiled terminfo description (`unibi_from_mem`), in either
    /// the 16-bit or the 32-bit number format.
    ///
    /// # Errors
    /// [`Error::Malformed`], whatever is wrong with it.
    pub fn from_bytes(data: &[u8]) -> Result<Self, Error> {
        from_mem(data).ok_or(Error::Malformed)
    }

    /// The terminal's names: its primary name, any aliases, and last the
    /// long description, as the `|`-separated first field of the source
    /// entry had them.
    pub fn names(&self) -> impl Iterator<Item = &[u8]> {
        self.names.split(|&b| b == b'|')
    }

    /// Whether the terminal has boolean capability `capability`
    /// (`unibi_get_bool`).
    pub fn boolean(&self, capability: BoolCap) -> bool {
        self.bools[capability.index()]
    }

    /// Numeric capability `capability` (`unibi_get_num`); `None` when the terminal
    /// does not have it.
    pub fn number(&self, capability: NumCap) -> Option<i32> {
        Some(self.nums[capability.index()]).filter(|&n| n >= 0)
    }

    /// String capability `capability` (`unibi_get_str`); `None` when the terminal
    /// does not have it.
    pub fn string(&self, capability: StrCap) -> Option<&[u8]> {
        self.strs[capability.index()].as_deref()
    }

    /// The names of the extended boolean capabilities that are set.
    pub fn ext_booleans(&self) -> impl Iterator<Item = &[u8]> {
        self.ext_bools
            .iter()
            .zip(&self.ext_bool_names)
            .filter(|&(&set, _)| set)
            .map(|(_, name)| name.as_slice())
    }

    /// Is the extended boolean capability called `name` set?
    pub fn ext_boolean(&self, name: &[u8]) -> bool {
        self.ext_booleans().any(|set| set == name)
    }

    /// The extended string capabilities, as (name, value) pairs. A `None`
    /// value is an entry whose offset was absent or out of range, which the
    /// C API also reported as a present name with a NULL value.
    pub fn ext_strings(&self) -> impl Iterator<Item = (&[u8], Option<&[u8]>)> {
        self.ext_str_names
            .iter()
            .zip(&self.ext_strs)
            .map(|(name, val)| (name.as_slice(), val.as_deref()))
    }

    /// The value of the extended string capability called `name`: the first
    /// by that name, and `None` when that one has no value.
    pub fn ext_string(&self, name: &[u8]) -> Option<&[u8]> {
        let (_, value) = self.ext_strings().find(|&(n, _)| n == name)?;
        value
    }
}

/// The bytes of `table` up to its first NUL, or all of them.
fn until_nul(table: &[u8]) -> Vec<u8> {
    let end = table.iter().position(|&b| b == 0).unwrap_or(table.len());
    table[..end].to_vec()
}

/// A non-negative offset as the index it is.
fn as_index(offset: i32) -> usize {
    usize::try_from(offset).expect("the offset was tested non-negative")
}

fn ru16(p: &[u8], off: usize) -> usize {
    usize::from(u16::from_le_bytes([p[off], p[off + 1]]))
}

/// `get_short16`: absent (0xffff) and cancelled (0xfffe) both land above
/// 0x7fff and read as -1.
fn short16(p: &[u8], off: usize) -> i32 {
    let n = ru16(p, off);
    i32::try_from(n).ok().filter(|&n| n <= 0x7fff).unwrap_or(-1)
}

/// `get_int32`: same top-bit rule for the 32-bit number format.
fn int32(p: &[u8], off: usize) -> i32 {
    let n = u32::from_le_bytes([p[off], p[off + 1], p[off + 2], p[off + 3]]);
    if n <= 0x7fff_ffff {
        n.cast_signed()
    } else {
        -1
    }
}

/// `unibi_from_mem`: parse a compiled terminfo description. `None` is the
/// C's NULL-with-errno for every malformed-input path.
fn from_mem(data: &[u8]) -> Option<Description> {
    let mut p = data;
    if p.len() < 12 {
        return None;
    }
    let magic = u16::from_le_bytes([p[0], p[1]]);
    let numsize = match magic {
        MAGIC_16BIT => 2,
        MAGIC_32BIT => 4,
        _ => return None,
    };
    let namlen = ru16(p, 2);
    let boollen = ru16(p, 4);
    let numlen = ru16(p, 6);
    let strslen = ru16(p, 8);
    let tablsz = ru16(p, 10);
    p = &p[12..];

    // Terminal name and aliases.
    if p.len() < namlen {
        return None;
    }
    let names = until_nul(&p[..namlen]);
    p = &p[namlen..];

    if p.len() < boollen {
        return None;
    }
    let mut bools = [false; NBOOL];
    for i in 0..boollen.min(NBOOL) {
        bools[i] = p[i] != 0;
    }
    p = &p[boollen..];
    if (namlen + boollen) % 2 == 1 && !p.is_empty() {
        p = &p[1..];
    }

    if p.len() < numlen * numsize {
        return None;
    }
    let mut nums = [-1i32; NNUM];
    for (i, num) in nums.iter_mut().enumerate().take(numlen) {
        *num = if numsize == 2 {
            short16(p, i * 2)
        } else {
            int32(p, i * 4)
        };
    }
    p = &p[numlen * numsize..];

    if p.len() < strslen * 2 {
        return None;
    }
    let str_offs: Vec<i32> = (0..strslen.min(NSTR)).map(|i| short16(p, i * 2)).collect();
    p = &p[strslen * 2..];

    if p.len() < tablsz {
        return None;
    }
    let mut table = p[..tablsz].to_vec();
    if tablsz > 0 {
        table[tablsz - 1] = 0;
    }
    let mut strs: Vec<Option<Vec<u8>>> = Vec::with_capacity(NSTR);
    for i in 0..NSTR {
        strs.push(match str_offs.get(i) {
            Some(&off) if off >= 0 && as_index(off) < tablsz => {
                Some(until_nul(&table[as_index(off)..]))
            }
            _ => None,
        });
    }
    p = &p[tablsz..];
    if tablsz % 2 == 1 && !p.is_empty() {
        p = &p[1..];
    }

    let mut term = Description {
        names,
        bools,
        nums,
        strs,
        ext_bools: Vec::new(),
        ext_bool_names: Vec::new(),
        ext_strs: Vec::new(),
        ext_str_names: Vec::new(),
    };

    // The extended-capability section. Present iff at least a header remains
    // and every header field fits in 15 bits — otherwise it is silently
    // ignored, not an error. Errors *inside* the section reject the whole
    // description.
    if p.len() < 10 {
        return Some(term);
    }
    let extbool = ru16(p, 0);
    let extnum = ru16(p, 2);
    let extstr = ru16(p, 4);
    let extoff = ru16(p, 6);
    let exttab = ru16(p, 8);
    if [extbool, extnum, extstr, extoff, exttab]
        .iter()
        .any(|&n| n > 0x7fff)
    {
        return Some(term);
    }
    p = &p[10..];

    let extall = extbool + extnum + extstr;
    if p.len() < extbool + extbool % 2 + extnum * numsize + extstr * 2 + extall * 2 + exttab {
        return None;
    }

    term.ext_bools = p[..extbool].iter().map(|&b| b != 0).collect();
    p = &p[extbool + extbool % 2..];

    // Extended numerics: nvim never reads them, so only their space matters.
    p = &p[extnum * numsize..];

    // The string table holds the value strings first, then the names of all
    // extended capabilities. Value offsets are relative to the table start;
    // out-of-range ones are NULL values. The C computed each value's length
    // in the *raw* table (last byte not yet forced to NUL) and rejected any
    // layout where the values don't tile the table's front exactly.
    let raw_tbl = &p[extstr * 2 + extall * 2..][..exttab];
    let mut s_sum = 0usize;
    let mut s_max = 0usize;
    let mut val_offs: Vec<Option<usize>> = Vec::with_capacity(extstr);
    for i in 0..extstr {
        let v = short16(p, i * 2);
        if v < 0 || as_index(v) >= exttab {
            val_offs.push(None);
            continue;
        }
        let v = as_index(v);
        let end = match raw_tbl[v..].iter().position(|&b| b == 0) {
            Some(k) => v + k + 1,
            None => exttab,
        };
        s_sum += end - v;
        s_max = s_max.max(end);
        val_offs.push(Some(v));
    }
    p = &p[extstr * 2..];
    if s_max != s_sum {
        return None;
    }

    // Name offsets are relative to the tail of the table, after the values.
    let names_sz = exttab - s_sum;
    let mut name_offs: Vec<usize> = Vec::with_capacity(extall);
    for i in 0..extall {
        let v = short16(p, i * 2);
        if v < 0 || as_index(v) >= names_sz {
            return None;
        }
        name_offs.push(as_index(v));
    }
    p = &p[extall * 2..];

    let mut ext_table = p[..exttab].to_vec();
    if exttab > 0 {
        ext_table[exttab - 1] = 0;
    }
    term.ext_strs = val_offs
        .iter()
        .map(|off| off.map(|v| until_nul(&ext_table[v..])))
        .collect();
    let names: Vec<Vec<u8>> = name_offs
        .iter()
        .map(|&v| until_nul(&ext_table[s_sum + v..]))
        .collect();
    term.ext_bool_names = names[..extbool].to_vec();
    term.ext_str_names = names[extbool + extnum..].to_vec();

    Some(term)
}

/// How one lookup attempt ended, standing in for the C's errno protocol:
/// `NotFound`/`Denied` (ENOENT/EPERM/EACCES) move the search along, while
/// `Abort` (any other error, including a file that exists but fails to
/// parse) ends the whole search empty-handed.
#[derive(Debug)]
enum Lookup {
    Found(Box<Description>),
    NotFound,
    Denied,
    Abort(Error),
}

/// `unibi_from_file` + `unibi_from_fd`: read at most `MAX_BUF` bytes, then
/// parse whatever was read.
fn try_file(path: &Path) -> Lookup {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            return match e.kind() {
                std::io::ErrorKind::NotFound => Lookup::NotFound,
                std::io::ErrorKind::PermissionDenied => Lookup::Denied,
                kind => Lookup::Abort(Error::Io(kind)),
            };
        }
    };
    let mut buf = vec![0u8; MAX_BUF];
    let mut n = 0;
    while n < MAX_BUF {
        match file.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(r) => n += r,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Lookup::Abort(Error::Io(e.kind())),
        }
    }
    match from_mem(&buf[..n]) {
        Some(t) => Lookup::Found(Box::new(t)),
        None => Lookup::Abort(Error::Malformed),
    }
}

/// `from_dir`: try `dir[/mid]/<first char>/<term>`, then the macOS-style
/// `dir[/mid]/<first byte in hex>/<term>` if the first attempt's file did
/// not exist. Paths are assembled byte-wise like the C's sprintf, so an
/// empty `dir` yields an absolute path.
fn from_dir(dir: &OsStr, mid: Option<&str>, term: &[u8]) -> Lookup {
    let mut base = dir.as_bytes().to_vec();
    base.push(b'/');
    if let Some(mid) = mid {
        base.extend_from_slice(mid.as_bytes());
        base.push(b'/');
    }

    let mut letter = base.clone();
    letter.push(term[0]);
    letter.push(b'/');
    letter.extend_from_slice(term);
    match try_file(Path::new(&OsString::from_vec(letter))) {
        Lookup::NotFound => {}
        hit => return hit,
    }

    let mut hex = base;
    hex.extend_from_slice(format!("{:02x}", term[0]).as_bytes());
    hex.push(b'/');
    hex.extend_from_slice(term);
    try_file(Path::new(&OsString::from_vec(hex)))
}

/// `from_dirs`: a colon-separated directory list.
fn from_dirs(list: &[u8], term: &[u8]) -> Result<Description, Error> {
    from_dirs_or(list, TERMINFO, term)
}

/// `from_dirs` with the directory an empty entry stands for. That stand-in
/// is searched at most once (never, when `default_dir` is empty); a later
/// empty entry ends the search, as unibilium's does (it returns with `errno`
/// 0, which no caller reads as "keep looking").
fn from_dirs_or(list: &[u8], default_dir: &[u8], term: &[u8]) -> Result<Description, Error> {
    if list.is_empty() {
        return Err(Error::NotFound);
    }
    let mut default_searched = default_dir.is_empty();
    for dir in list.split(|&b| b == b':') {
        let dir = if !dir.is_empty() {
            dir
        } else if !default_searched {
            default_searched = true;
            default_dir
        } else {
            return Err(Error::Exhausted);
        };
        match from_dir(OsStr::from_bytes(dir), None, term) {
            Lookup::Found(t) => return Ok(*t),
            Lookup::NotFound | Lookup::Denied => {}
            Lookup::Abort(error) => return Err(error),
        }
    }
    Err(Error::NotFound)
}

/// `unibi_from_term`: locate and parse the description for a terminal name.
///
/// A name with a NUL in it was not spellable in C and names no file, so it
/// is refused with the other unusable names.
fn from_term(term: &[u8]) -> Result<Description, Error> {
    if term.is_empty() || term[0] == b'.' || term.contains(&b'/') || term.contains(&0) {
        return Err(Error::InvalidName);
    }

    // $TERMINFO is a single directory. Uniquely, any failure — even one that
    // would abort the search below — falls through to the next stage.
    if let Some(dir) = std::env::var_os("TERMINFO")
        && let Lookup::Found(t) = from_dir(&dir, None, term)
    {
        return Ok(*t);
    }

    if let Some(home) = std::env::var_os("HOME") {
        match from_dir(&home, Some(".terminfo"), term) {
            Lookup::Found(t) => return Ok(*t),
            Lookup::NotFound | Lookup::Denied => {}
            Lookup::Abort(error) => return Err(error),
        }
    }

    // $TERMINFO_DIRS comes before the compiled-in list, which is searched
    // only when the variable's directories (if any) lack the terminal.
    if let Some(dirs) = std::env::var_os("TERMINFO_DIRS") {
        match from_dirs(dirs.as_bytes(), term) {
            Err(Error::NotFound) => {}
            found_or_failed => return found_or_failed,
        }
    }
    from_dirs(TERMINFO_DIRS, term)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a compiled terminfo description from its sections.
    #[derive(Debug)]
    struct Entry {
        magic: u16,
        names: &'static [u8],
        bools: Vec<u8>,
        nums: Vec<u32>,
        str_offs: Vec<u16>,
        table: Vec<u8>,
        ext: Option<Ext>,
    }

    #[derive(Default, Debug)]
    struct Ext {
        bools: Vec<u8>,
        nums: Vec<u32>,
        val_offs: Vec<u16>,
        name_offs: Vec<u16>,
        table: Vec<u8>,
    }

    impl Entry {
        fn new() -> Self {
            Entry {
                magic: MAGIC_16BIT,
                names: b"test|Test terminal",
                bools: Vec::new(),
                nums: Vec::new(),
                str_offs: Vec::new(),
                table: Vec::new(),
                ext: None,
            }
        }

        fn build(&self) -> Vec<u8> {
            let numsize = if self.magic == MAGIC_16BIT { 2 } else { 4 };
            let mut out = Vec::new();
            for v in [
                usize::from(self.magic),
                self.names.len() + 1,
                self.bools.len(),
                self.nums.len(),
                self.str_offs.len(),
                self.table.len(),
            ] {
                out.extend_from_slice(
                    &u16::try_from(v)
                        .expect("a test fixture's count")
                        .to_le_bytes(),
                );
            }
            out.extend_from_slice(self.names);
            out.push(0);
            out.extend_from_slice(&self.bools);
            if out.len() % 2 == 1 {
                out.push(0);
            }
            for &n in &self.nums {
                out.extend_from_slice(&n.to_le_bytes()[..numsize]);
            }
            for &o in &self.str_offs {
                out.extend_from_slice(&o.to_le_bytes());
            }
            out.extend_from_slice(&self.table);
            if let Some(ext) = &self.ext {
                if out.len() % 2 == 1 {
                    out.push(0);
                }
                for v in [
                    ext.bools.len(),
                    ext.nums.len(),
                    ext.val_offs.len(),
                    ext.val_offs.len() + ext.bools.len() + ext.nums.len(),
                    ext.table.len(),
                ] {
                    out.extend_from_slice(
                        &u16::try_from(v)
                            .expect("a test fixture's count")
                            .to_le_bytes(),
                    );
                }
                out.extend_from_slice(&ext.bools);
                if ext.bools.len() % 2 == 1 {
                    out.push(0);
                }
                for &n in &ext.nums {
                    out.extend_from_slice(&n.to_le_bytes()[..numsize]);
                }
                for &o in &ext.val_offs {
                    out.extend_from_slice(&o.to_le_bytes());
                }
                for &o in &ext.name_offs {
                    out.extend_from_slice(&o.to_le_bytes());
                }
                out.extend_from_slice(&ext.table);
            }
            out
        }
    }

    fn num(index: usize) -> NumCap {
        NumCap::from_index(index).unwrap()
    }

    fn string(index: usize) -> StrCap {
        StrCap::from_index(index).unwrap()
    }

    #[test]
    fn parses_the_standard_sections() {
        let mut e = Entry::new();
        e.bools = vec![0; 29];
        e.bools[28] = 1;
        e.nums = vec![80, 0xffff, 24];
        e.str_offs = vec![0xffff, 0xfffe, 0];
        e.table = b"\r\0".to_vec();

        let t = from_mem(&e.build()).unwrap();
        assert!(t.boolean(BoolCap::BACK_COLOR_ERASE));
        assert!(!t.boolean(BoolCap::from_index(0).unwrap()));
        assert_eq!(t.number(NumCap::COLUMNS), Some(80));
        assert_eq!(t.number(NumCap::LINES), Some(24));
        // Absent: 0xffff in the file, or past the stored count.
        assert_eq!(t.number(num(1)), None);
        assert_eq!(t.number(num(38)), None);
        assert_eq!(t.string(StrCap::CARRIAGE_RETURN), Some(&b"\r"[..]));
        assert_eq!(t.string(string(0)), None); // 0xffff: absent
        assert_eq!(t.string(string(1)), None); // 0xfffe: cancelled
        assert_eq!(t.string(string(413)), None);
        let names: Vec<_> = t.names().collect();
        assert_eq!(names, [&b"test"[..], b"Test terminal"]);
    }

    #[test]
    fn parses_the_32bit_number_format() {
        let mut e = Entry::new();
        e.magic = MAGIC_32BIT;
        e.nums = vec![80, 0x12345, 0xffff_ffff];
        let t = from_mem(&e.build()).unwrap();
        assert_eq!(t.number(NumCap::COLUMNS), Some(80));
        assert_eq!(t.number(num(1)), Some(0x12345));
        assert_eq!(t.number(NumCap::LINES), None);
    }

    #[test]
    fn parses_the_extended_section() {
        let mut e = Entry::new();
        // Values first ("\x1b[s"), then a name per capability, booleans
        // before strings (Tc, Ns, RGB, Se).
        e.ext = Some(Ext {
            bools: vec![1, 0],
            val_offs: vec![0, 0xffff],
            name_offs: vec![0, 3, 6, 10],
            table: b"\x1b[s\0Tc\0Ns\0RGB\0Se\0".to_vec(),
            ..Ext::default()
        });

        let t = from_mem(&e.build()).unwrap();
        let set: Vec<_> = t.ext_booleans().map(<[u8]>::to_vec).collect();
        assert_eq!(set, vec![b"Tc".to_vec()]);
        let strs: Vec<_> = t
            .ext_strings()
            .map(|(n, v)| (n.to_vec(), v.map(<[u8]>::to_vec)))
            .collect();
        assert_eq!(
            strs,
            vec![
                (b"RGB".to_vec(), Some(b"\x1b[s".to_vec())),
                (b"Se".to_vec(), None),
            ]
        );
    }

    #[test]
    fn a_malformed_extended_section_rejects_the_description() {
        // Two value offsets pointing at the same string overlap, which the
        // tiling check rejects.
        let mut e = Entry::new();
        e.ext = Some(Ext {
            val_offs: vec![0, 0],
            name_offs: vec![4, 6],
            table: b"\x1bX\0\0a\0b\0".to_vec(),
            ..Ext::default()
        });
        assert!(from_mem(&e.build()).is_none());

        // A name offset out of range is likewise fatal.
        let mut e = Entry::new();
        e.ext = Some(Ext {
            name_offs: vec![9],
            table: b"a\0".to_vec(),
            bools: vec![1],
            ..Ext::default()
        });
        assert!(from_mem(&e.build()).is_none());
    }

    #[test]
    fn an_oversized_extended_header_is_ignored_not_fatal() {
        let e = Entry::new();
        let mut data = e.build();
        if data.len() % 2 == 1 {
            data.push(0);
        }
        // 5-field ext header with a field above 0x7fff: section ignored.
        data.extend_from_slice(&[0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0]);
        let t = from_mem(&data).unwrap();
        assert_eq!(t.ext_booleans().count(), 0);
    }

    #[test]
    fn truncated_input_is_rejected() {
        let mut e = Entry::new();
        e.bools = vec![1; 10];
        e.nums = vec![80];
        e.str_offs = vec![0];
        e.table = b"x\0".to_vec();
        let data = e.build();
        assert!(from_mem(&data).is_some());
        for len in 0..data.len() - 1 {
            // Every prefix must fail: the trailing table byte is load-bearing.
            assert!(from_mem(&data[..len]).is_none(), "prefix of {len} bytes");
        }
        assert!(from_mem(b"").is_none());
        assert!(from_mem(&[0u8; 12]).is_none()); // bad magic
    }

    #[test]
    fn lookup_walks_the_letter_then_hex_directories() {
        let tmp = std::env::temp_dir().join(format!("unibi-test-{}", std::process::id()));
        let mut e = Entry::new();
        e.nums = vec![80];
        let data = e.build();

        std::fs::create_dir_all(tmp.join("db/f")).unwrap();
        std::fs::write(tmp.join("db/f/foo"), &data).unwrap();
        std::fs::create_dir_all(tmp.join("db/62")).unwrap();
        std::fs::write(tmp.join("db/62/bar"), &data).unwrap();

        let list = tmp.join("db");
        let list = list.as_os_str().as_bytes();
        let foo = b"foo";
        let bar = b"bar";
        let baz = b"baz";
        assert!(from_dirs(list, foo).is_ok());
        assert!(from_dirs(list, bar).is_ok(), "hex fallback directory");
        assert_eq!(from_dirs(list, baz).err(), Some(Error::NotFound));
        assert!(Description::from_path(tmp.join("db/f/foo")).is_ok());
        assert_eq!(
            Description::from_path(tmp.join("db/f/nope")).err(),
            Some(Error::NotFound)
        );

        // A corrupt entry aborts the search: later directories that do have
        // the terminal are never consulted.
        std::fs::create_dir_all(tmp.join("bad/f")).unwrap();
        std::fs::write(tmp.join("bad/f/foo"), b"garbage").unwrap();
        let mut list2 = tmp.join("bad").as_os_str().as_bytes().to_vec();
        list2.push(b':');
        list2.extend_from_slice(list);
        assert_eq!(from_dirs(&list2, foo).err(), Some(Error::Malformed));

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn an_empty_list_entry_stands_for_the_default_directory_once() {
        let tmp = std::env::temp_dir().join(format!("unibi-empty-{}", std::process::id()));
        let mut e = Entry::new();
        e.nums = vec![80];
        let data = e.build();
        std::fs::create_dir_all(tmp.join("default/f")).unwrap();
        std::fs::write(tmp.join("default/f/foo"), &data).unwrap();
        std::fs::create_dir_all(tmp.join("listed/b")).unwrap();
        std::fs::write(tmp.join("listed/b/bar"), &data).unwrap();
        let default = tmp.join("default");
        let default = default.as_os_str().as_bytes();
        let listed = tmp.join("listed");
        let listed = listed.as_os_str().as_bytes();
        let list = |parts: &[&[u8]]| parts.join(&b':');

        // Leading, doubled and trailing separators each make an empty entry.
        for shape in [
            list(&[b"", listed]),
            list(&[listed, b"", b"/nonexistent"]),
            list(&[listed, b""]),
        ] {
            assert!(from_dirs_or(&shape, default, b"foo").is_ok(), "{shape:?}");
            assert!(from_dirs_or(&shape, default, b"bar").is_ok(), "{shape:?}");
        }
        // Without an empty entry the default directory is not consulted.
        assert_eq!(
            from_dirs_or(listed, default, b"foo").err(),
            Some(Error::NotFound)
        );
        // A second empty entry ends the search before `listed`.
        assert_eq!(
            from_dirs_or(&list(&[b"", b"", listed]), default, b"bar").err(),
            Some(Error::Exhausted)
        );
        // With no default directory, the first empty entry already does.
        assert_eq!(
            from_dirs_or(&list(&[b"", listed]), b"", b"bar").err(),
            Some(Error::Exhausted)
        );
        assert_eq!(
            from_dirs_or(b"", default, b"foo").err(),
            Some(Error::NotFound)
        );

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn a_description_past_four_kilobytes_is_read_whole() {
        let tmp = std::env::temp_dir().join(format!("unibi-large-{}", std::process::id()));
        let mut e = Entry::new();
        e.str_offs = vec![0];
        e.table = vec![b'x'; 8000];
        e.table.push(0);
        let data = e.build();
        assert!(data.len() > 4096);
        std::fs::create_dir_all(tmp.join("l")).unwrap();
        std::fs::write(tmp.join("l/large"), &data).unwrap();
        assert!(Description::from_path(tmp.join("l/large")).is_ok());

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn from_term_rejects_unusable_names() {
        for name in [&b""[..], b".hidden", b"a/b"] {
            assert_eq!(Description::from_term(name).err(), Some(Error::InvalidName));
        }
    }
}
