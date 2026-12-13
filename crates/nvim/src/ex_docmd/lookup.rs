//! Resolving a command name to a row of `CMDNAMES`.
//!
//! `find_ex_command` is the hot path: `CMDIDXS1` and `CMDIDXS2` — two
//! generated tables indexed by the first and second letter — let it start
//! the linear scan at the first command that could match, rather than at
//! the head of a 557-row table. Everything else here is a special case the
//! table cannot express.
#![forbid(unsafe_code)]

use crate::types::CmdIdx;
use core::ffi::{CStr, c_int};

use crate::eval::typval::NumBuf;
use crate::ex_docmd::address::skip_range;
use crate::ex_docmd::modifier::{CMDMODS, shared_prefix};
use crate::ex_docmd::{CMDIDXS1, CMDIDXS2, CMDNAMES, COMMAND_COUNT, EXFLAG_LIST, EXFLAG_PRINT};
use crate::memory::ThinCString;
use crate::message::iemsg;
use crate::os::cshim::gettext;
use crate::startup::getout;

use crate::cmdexpand::defs::{Candidate, Expand};
use crate::eval::funcs::builtin::EvalFuncData;
use crate::types::{CmdAddr, CmdLine, ExArg, ExArgt, TypVal};
use crate::usercmd::{get_user_commands, user_command_name};

/// Is this index a *user* command rather than a row of `CMDNAMES`?
///
/// `find_ucmd` answers a negative index, whose magnitude has nothing to do
/// with `CMDNAMES` — `eap->useridx` says which user command it is. So a
/// negative `cmdidx` is the signal that the table must not be indexed.
pub fn is_user_cmd(cmdidx: CmdIdx) -> bool {
    matches!(cmdidx, CmdIdx::USER | CmdIdx::USER_BUF)
}

/// How many rows `CMDNAMES` has, as an index bound.
///
/// A `const` item rather than `CmdIdx::SIZE.code()` at each use: an
/// enum-to-integer conversion is a call at `-O0`, and this one bounds a
/// scan that runs per Ex command.
const ROWS: usize = COMMAND_COUNT as usize;

/// Whether the command line at `at` holds the word `name` (at least `min`
/// bytes of it), answering where the word ended, past the blanks after it;
/// [`check_for_word_in`] read off the command line in place. (Not *over*
/// `rest_of(at)`: that measures the rest of the line to its NUL, once per
/// modifier tried per Ex command -- +0.2 % of `evalbench` when it did.)
///
/// `None` is "not this command". `name` is the command spelled out and
/// `min` the shortest abbreviation of it the parse accepts, so `:sil`,
/// `:sile`, `:silen` and `:silent` are all `("silent", 3)` -- but `:silentx`
/// is not, because a letter after the abbreviation makes it a longer word.
pub(crate) fn check_for_word(line: &CmdLine, at: usize, name: &[u8], min: usize) -> Option<usize> {
    let matched = line.shared_prefix(at, name);
    let follows = line.byte_at(at + matched);
    (matched >= min && !follows.is_ascii_alphabetic()).then(|| line.skip_white(at + matched))
}

/// [`check_for_word`] over any text: where the word `name` -- at least `min`
/// bytes of it, and not followed by a letter -- that starts `text[at..]`
/// ends, past the blanks after it. Past the end of `text` reads as a NUL.
pub(crate) fn check_for_word_in(text: &[u8], at: usize, name: &[u8], min: usize) -> Option<usize> {
    let rest = text.get(at..).unwrap_or_default();
    let matched = rest.iter().zip(name).take_while(|(a, b)| a == b).count();
    let follows = rest.get(matched).copied().unwrap_or(0);
    (matched >= min && !follows.is_ascii_alphabetic())
        .then(|| at + matched + crate::charset::skip::white(&rest[matched..]))
}

/// The two commands whose one-letter spelling the table cannot express,
/// because a longer command starts with the same letter.
///
/// `:k` is a mark, unless the word is `:ke…` (`:keepmarks` and friends).
/// `:s` is a substitute, unless the word is one of `:scriptnames`,
/// `:scriptencoding`, `:sign`, `:simalt`, `:sil…`, `:sre…` and the rest —
/// which is what the nest of tests below spells out. It is upstream's, byte
/// for byte, including the `p[3]`/`p[4]` asymmetry in the `:sc…` arm.
pub(crate) fn one_letter_cmd(at: impl Fn(usize) -> u8) -> Option<CmdIdx> {
    if at(0) == b'k' && (at(1) != b'e' || (at(1) == b'e' && at(2) != b'e')) {
        return Some(CmdIdx::k);
    }
    if at(0) == b's'
        && (at(1) == b'c'
            && (at(2) == 0
                || (at(2) != b's'
                    && at(2) != b'r'
                    && (at(3) == 0 || (at(3) != b'i' && at(4) != b'p'))))
            || at(1) == b'g'
            || at(1) == b'i' && at(2) != b'm' && at(2) != b'l' && at(2) != b'g'
            || at(1) == b'I'
            || at(1) == b'r' && at(2) != b'e')
    {
        return Some(CmdIdx::substitute);
    }
    None
}

impl ExArg<'_> {
    /// Resolve `args.cmd` to a command index, and answer where the name ends.
    ///
    /// `args.cmdidx` comes back as `CmdIdx::SIZE` for a name nothing matched, and
    /// as a *negative* index for a user command. `full`, when given, is set
    /// when the name was spelled out in full rather than abbreviated. `None` is
    /// upstream's null answer: a user command the typed abbreviation cannot
    /// choose between.
    pub fn find_command(&mut self, mut full: Option<&mut bool>) -> Option<usize> {
        let cmd = self.line.cmd;
        if let Some(idx) = one_letter_cmd(|n| self.line.byte_at(cmd + n)) {
            self.cmdidx = idx;
            if let Some(full) = full.as_deref_mut() {
                *full = true;
            }
            return Some(cmd + 1);
        }

        let mut at = cmd;
        while self.line.byte_at(at).is_ascii_alphabetic() {
            at += 1;
        }
        // `:py3`, `:python3` and `:py3file` are the only commands with a
        // digit in the name.
        if self.line.byte_at(cmd) == b'p' && self.line.byte_at(cmd + 1) == b'y' {
            while self.line.byte_at(at).is_ascii_alphanumeric() {
                at += 1;
            }
        }
        // A command that is punctuation rather than a word.
        if at == cmd && b"@!=><&~#".contains(&self.line.byte_at(at)) {
            at += 1;
        }

        let mut len = at - cmd;
        // `:dl` and `:dp` are `:delete` with a trailing `l`/`p` flag stuck
        // to it, and only when the rest really is an abbreviation of
        // "delete" — `:dj` is `:djump`.
        let last = self.line.byte_at(at.wrapping_sub(1));
        if self.line.byte_at(cmd) == b'd' && (last == b'l' || last == b'p') {
            // `with_nul`, not `to_bytes`: the walk is over the *typed*
            // word, which may be longer than "delete", and it is the
            // terminator that stops it — `:ddddddddl` would otherwise
            // index past the end.
            let delete = c"delete".to_bytes_with_nul();
            let mut i = 0;
            while i < len && self.line.byte_at(cmd + i) == delete[i] {
                i += 1;
            }
            if i + 1 == len {
                len -= 1;
                if last == b'l' {
                    self.flags |= EXFLAG_LIST;
                } else {
                    self.flags |= EXFLAG_PRINT;
                }
            }
        }

        self.cmdidx = CmdIdx::SIZE;
        // `:def` is Vim9 script's, which this editor does not have; it must
        // not resolve to `:defer`.
        if !(len == 3 && self.line.starts_with(cmd, b"def")) {
            // The word, read once: the scan below asks about it per row, and
            // measuring the line each time is what made this the parse's
            // hottest function when the cursors became offsets.
            let word = self.line.slice_at(cmd, len);
            // The scan walks rows rather than `CmdIdx`es and names what it
            // stopped at once: stepping an enum would be a conversion per row.
            let mut row = start_index(word);
            while row < ROWS {
                let name = CMDNAMES[row].cmd_name;
                if name_matches(name, word) {
                    if let Some(full) = full.as_deref_mut()
                        && name.count_bytes() == len
                    {
                        *full = true;
                    }
                    self.cmdidx = CmdIdx::at_row(row);
                    break;
                }
                row += 1;
            }
        }

        // Nothing in the table, and it starts with an upper-case letter:
        // it may be a user command, whose name may hold digits too.
        let mut end = Some(at);
        if self.cmdidx == CmdIdx::SIZE && self.line.byte_at(cmd).is_ascii_uppercase() {
            let mut at = at;
            while self.line.byte_at(at).is_ascii_alphanumeric() {
                at += 1;
            }
            end = self.find_user_command(at, full, None, None);
        }
        if end == Some(cmd) {
            self.cmdidx = CmdIdx::SIZE;
        }
        // ":ho" is not ":horizontal", the only "ho*" entry: the modifier
        // needs three letters, "hor" (vim 9.2.0573).
        if self.cmdidx == CmdIdx::horizontal && end == Some(cmd + 2) {
            self.cmdidx = CmdIdx::SIZE;
        }
        end
    }
}

/// Do the first `word.len()` bytes of `name` spell `word`?
/// `strncmp(name, word, word.len()) == 0`: the terminator is compared too,
/// and differs from every byte of `word`, which the caller counted out of a
/// NUL-terminated line.
fn name_matches(name: &CStr, word: &[u8]) -> bool {
    // A loop rather than `starts_with`: nearly every row differs in its
    // first byte or two, and a `memcmp` call per row costs more than the
    // bytes it compares.
    let name = name.to_bytes_with_nul();
    word.len() <= name.len() && word.iter().zip(name).all(|(want, got)| want == got)
}

/// Where the linear scan over `CMDNAMES` starts for this name.
///
/// `CMDIDXS1[c1]` is the first command starting with `c1`, and
/// `CMDIDXS2[c1][c2]` the offset from there to the first one starting with
/// `c1c2`. Both are generated *from the table's row order*, so a table that
/// has been reordered without regenerating them sends the scan to the wrong
/// place — hence the `COMMAND_COUNT` check, which is upstream's own guard
/// against a stale generated header.
fn start_index(word: &[u8]) -> usize {
    let c1 = word.first().copied().unwrap_or(0);
    if !c1.is_ascii_lowercase() {
        return if c1.is_ascii_uppercase() {
            CmdIdx::Next.index()
        } else {
            CmdIdx::bang.index()
        };
    }
    if COMMAND_COUNT != CmdIdx::SIZE.code() {
        iemsg(gettext(
            c"E943: Command table needs to be updated, run 'make'",
        ));
        getout(1);
    }
    let c2 = word.get(1).copied().unwrap_or(0);
    let mut idx = CMDIDXS1[(c1 - b'a') as usize] as usize;
    if c2.is_ascii_lowercase() {
        idx += CMDIDXS2[(c1 - b'a') as usize][(c2 - b'a') as usize] as usize;
    }
    idx
}

/// `exists(":cmd")`: 0 for no, 1 for an abbreviation, 2 for a full name,
/// 3 for a name that is ambiguous between user commands.
pub fn cmd_exists(name: &CStr) -> c_int {
    let bytes = name.to_bytes();
    // A modifier is a command as far as `exists()` is concerned.
    for md in &CMDMODS {
        let j = shared_prefix(bytes, md.name);
        if j == bytes.len() && j >= md.minlen {
            return if md.name.to_bytes().len() == j { 2 } else { 1 };
        }
    }
    let mut ea = blank_exarg();
    ea.line = CmdLine::from_bytes(bytes);
    // `:2match`/`:3match` carry their count in the name.
    ea.line.cmd = usize::from(matches!(bytes.first(), Some(b'2' | b'3')));
    let mut full = false;
    let Some(at) = ea.find_command(Some(&mut full)) else {
        return 3;
    };
    // A leading digit is a range for every command but `:match`.
    if bytes.first().is_some_and(u8::is_ascii_digit) && ea.cmdidx != CmdIdx::r#match {
        return 0;
    }
    if ea.line.byte_at(ea.line.skip_white(at)) != 0 {
        return 0;
    }
    if ea.cmdidx == CmdIdx::SIZE {
        0
    } else if full {
        2
    } else {
        1
    }
}

/// `fullcommand()`: the full name of the command an abbreviation means.
///
/// The generated builtin-function table holds it as a `VimLFunc` fn
/// pointer, and apigen's line-based scan needs the declaration spelled out
/// literally.
pub fn f_fullcommand(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut numbuf = NumBuf::new();
    let name = numbuf.bytes(&args[0]);
    result.write_string(None);
    let name = &name[name.iter().take_while(|&&b| b == b':').count()..];
    // A null context is "not completing".
    let name = &name[skip_range(name, None)..];
    let mut ea = blank_exarg();
    ea.line = CmdLine::from_bytes(name);
    // `:2match`/`:3match` carry their count in the name.
    ea.line.cmd = usize::from(matches!(name.first(), Some(b'2' | b'3')));
    if ea.find_command(None).is_none() || ea.cmdidx == CmdIdx::SIZE {
        return;
    }
    let full = if is_user_cmd(ea.cmdidx) {
        user_command_name(ea.useridx, ea.cmdidx)
    } else {
        Some(ThinCString::from_cstr(CMDNAMES[ea.cmdidx.index()].cmd_name))
    };
    result.write_string(full);
}

/// A zeroed `ExArg` with the two fields a lookup needs set the way
/// `find_ex_command` expects: `CmdIdx::append` is index 0, the head of the
/// table, and no flags have been collected yet.
fn blank_exarg() -> ExArg<'static> {
    ExArg {
        cmdidx: CmdIdx::append,
        addr_type: CmdAddr::Lines,
        flags: 0,
        ..ExArg::default()
    }
}

/// The command whose name `text` starts
/// with, the name being its first `len` bytes. What follows the name is read
/// for the one-letter commands, as the C read past it; the end of `text`
/// reads as the NUL.
pub(crate) fn excmd_get_cmdidx_bytes(text: &[u8], len: usize) -> CmdIdx {
    // An empty name would match the table's first row from the head and
    // `:!` from the shortcut; the caller rejects it first, as upstream's does.
    debug_assert!(len > 0, "an empty command name");
    let name = &text[..len];
    if name == b"def" {
        return CmdIdx::SIZE;
    }
    if let Some(idx) = one_letter_cmd(|n| text.get(n).copied().unwrap_or(0)) {
        return idx;
    }
    // From the `cmdidxs` shortcut, as `find_ex_command` scans: insert-mode
    // command-line completion (CTRL-X CTRL-V) asks this per keystroke, and
    // the scan from the head of the table cost inbench 1 %. No row before
    // the shortcut's can share the name's first two letters, so the first
    // match is the same one.
    let mut row = start_index(name);
    while row < ROWS && !name_matches(CMDNAMES[row].cmd_name, name) {
        row += 1;
    }
    CmdIdx::at_row(row)
}

/// The `EX_*` flag set of a command.
pub fn excmd_get_argt(idx: CmdIdx) -> ExArgt {
    CMDNAMES[idx.index()].cmd_argt
}

/// The `idx`'th command name, for command-line completion. Indices past
/// the built-in table are user commands.
pub(crate) fn get_command_name(expand: &Expand, idx: usize) -> Option<Candidate> {
    match CMDNAMES.get(idx) {
        Some(row) => Some(Candidate::Borrowed(row.cmd_name)),
        None => get_user_commands(expand, idx - CMDNAMES.len()),
    }
}

/// The name of built-in command `idx`, borrowed from the table.
pub(crate) fn builtin_command_cstr(idx: CmdIdx) -> &'static CStr {
    CMDNAMES[idx.index()].cmd_name
}
