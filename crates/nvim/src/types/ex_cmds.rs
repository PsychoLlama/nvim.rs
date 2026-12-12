#![forbid(unsafe_code)]

// Canonical type definitions, hoisted out of the per-module copies c2rust
// emitted. One definition per logical type; every module re-exports here.
use super::*;
use crate::ex_eval::defs::CondId;
use crate::types::CmdIdx;

#[derive(Clone, Debug)]
pub struct CmdParseInfo {
    pub cmdmod: CmdMod,
    pub magic: CmdParseMagic,
}
#[derive(Copy, Clone, Debug)]
pub struct CmdParseMagic {
    pub file: bool,
    pub bar: bool,
}
/// What an Ex command's range counts -- upstream's `ADDR_*`, the value
/// `ExArg::addr_type`, `CommandDefinition::cmd_addr_type` and
/// `UserCmd::addr_type` carry.
///
/// A range is `1,5` whatever it addresses; this is what those numbers *are*.
/// `:1,5delete` is line numbers, `:1,5bdelete` buffer numbers and `:1,5close`
/// window numbers, and the address parser reads `.`, `$` and `'m` differently
/// for each. c2rust gave the family a bare `c_uint`, so every one of the ~70
/// `match` sites over it needed a catch-all arm for values that cannot exist.
///
/// `#[repr(u32)]` with the upstream discriminants: `ExArg` and `UserCmd` are
/// `repr(C)`, and the discriminants are what `ex_cmds.lua` and the
/// `nvim_parse_cmd` API answer with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum CmdAddr {
    /// Buffer lines -- the default, and what `:1,5d` means.
    Lines = 0,
    /// Window numbers, as `:1,5close` counts them.
    Windows = 1,
    /// Argument-list indices.
    Arguments = 2,
    /// Buffer numbers, loaded buffers only.
    LoadedBuffers = 3,
    /// Buffer numbers, listed or not.
    Buffers = 4,
    /// Tab-page numbers.
    Tabs = 5,
    /// Tab pages counted from the current one (`:tabmove`).
    TabsRelative = 6,
    /// Quickfix entries, valid ones only.
    QuickfixValid = 7,
    /// Quickfix entry numbers.
    Quickfix = 8,
    /// A plain non-negative number the command reads itself.
    Unsigned = 9,
    /// Something only the command knows how to count.
    Other = 10,
    /// The command takes no range at all.
    NoRange = 11,
}

crate::flag_set! {
    /// What syntax an Ex command accepts -- upstream's `EX_*`, the bits
    /// `ExArg::argt` and the command table's `cmd_argt` carry. The whole
    /// of `:` is described by this one word: which of a range, a `!`, an
    /// argument, a register and a count the command takes, and where it is
    /// allowed to run.
    pub struct ExArgt;

    /// The command takes a range.
    const RANGE = 0x001;
    /// The command takes a `!` after its name.
    const BANG = 0x002;
    /// The command takes an argument.
    const EXTRA = 0x004;
    /// Expand `%`, `#` and the other wildcards in the argument.
    const XFILE = 0x008;
    /// The argument is one word: no spaces allowed.
    const NOSPC = 0x010;
    /// A missing range means the whole file, not the current line.
    const DFLALL = 0x020;
    /// Extend the range to whole closed folds.
    const WHOLEFOLD = 0x040;
    /// An argument is required.
    const NEEDARG = 0x080;
    /// A `|` ends the command, and so does a `"` comment.
    const TRLBAR = 0x100;
    /// A register name may follow the command.
    const REGSTR = 0x200;
    /// A count may follow the command.
    const COUNT = 0x400;
    /// A `"` does *not* start a comment: the command's own argument may
    /// contain one.
    const NOTRLCOM = 0x800;
    /// Line number zero is allowed in the range.
    const ZEROR = 0x1000;
    /// `CTRL-V` quotes the next character in the argument.
    const CTRLV = 0x2000;
    /// `++opt=arg` file options are copied into `eap->cmd`.
    const CMDARG = 0x4000;
    /// The argument names a buffer, for `:buffer`-style completion.
    const BUFNAME = 0x8000;
    /// The named buffer may be an unlisted one.
    const BUFUNL = 0x10000;
    /// `++opt=arg` file options are allowed.
    const ARGOPT = 0x20000;
    /// The command is allowed inside the `'sandbox'`.
    const SBOXOK = 0x40000;
    /// The command is allowed when the current buffer is `b_ro_locked`
    /// (inside a quickfix or diff critical section, say). Implies
    /// [`ExArgt::LOCK_OK`].
    const BUFLOCK_OK = 0x80000;
    /// The command changes the buffer, so `'modifiable'` and the text lock
    /// are checked first.
    const MODIFY = 0x100000;
    /// Trailing `l`, `#` or `p` flags are allowed.
    const FLAGS = 0x200000;
    /// The command is allowed when the buffer is locked against changes.
    const LOCK_OK = 0x1000000;
    /// A user command that keeps the script context of its definition.
    const KEEPSCRIPT = 0x4000000;
    /// The command has an `'inccommand'` preview implementation.
    const PREVIEW = 0x8000000;
    /// Completion keeps the spaces in the argument (`-nargs=_`): the whole
    /// argument is the text to complete, not its last word.
    const ARGSPACE = 0x40000000;
}
crate::flag_set! {
    /// The `:silent`, `:noautocmd`, `:keepmarks` … command modifiers, as the
    /// bits [`CmdMod::cmod_flags`] carries.
    pub struct CmdModFlags;

    /// `:sandbox` -- the command runs with `sandbox` raised.
    const SANDBOX = 1;
    /// `:silent` -- do not echo what the command says.
    const SILENT = 2;
    /// `:silent!` -- do not show its errors either.
    const ERRSILENT = 4;
    /// `:unsilent` -- say it even inside a `:silent`.
    const UNSILENT = 8;
    /// `:noautocmd` -- fire no autocommands for the duration.
    const NOAUTOCMD = 16;
    /// `:hide` -- a buffer left behind becomes hidden rather than unloaded.
    const HIDE = 32;
    /// `:browse` -- ask for a file name. There is no file dialog, so this
    /// only ever reaches the "not supported" arm.
    const BROWSE = 64;
    /// `:confirm` -- prompt before a destructive step.
    const CONFIRM = 128;
    /// `:keepalt` -- leave the alternate file alone.
    const KEEPALT = 256;
    /// `:keepmarks` -- leave the marks alone.
    const KEEPMARKS = 512;
    /// `:keepjumps` -- leave the jump list and the `\'` mark alone.
    const KEEPJUMPS = 1024;
    /// `:lockmarks` -- do not move the marks for lines the command adds or
    /// removes.
    const LOCKMARKS = 2048;
    /// `:keeppatterns` -- leave the search history alone.
    const KEEPPATTERNS = 4096;
    /// `:noswapfile` -- a buffer the command opens gets no swap file.
    const NOSWAPFILE = 8192;
}
/// The `:silent`/`:noautocmd`/`:tab`/… run in front of one Ex command.
///
/// Not `Copy`: the `:filter` pattern and the saved 'eventignore' are the
/// modifier set's own, and the trailing `cmod_*_save` fields are what
/// `apply_cmdmod` put aside so `undo_cmdmod` can put it back — a duplicate
/// of those would undo the same suppression twice. A clone *shares* the
/// `:filter` pattern, as upstream's struct copy shared the pointers.
#[derive(Clone, Debug)]
pub struct CmdMod {
    pub cmod_flags: CmdModFlags,
    pub cmod_split: ::core::ffi::c_int,
    pub cmod_tab: ::core::ffi::c_int,
    /// `:filter`'s pattern and its program.
    pub cmod_filter: Option<::std::rc::Rc<CmdFilter>>,
    pub cmod_filter_force: bool,
    pub cmod_verbose: ::core::ffi::c_int,
    /// The 'eventignore' `:noautocmd` put aside.
    pub cmod_save_ei: Option<crate::memory::XString>,
    pub cmod_did_sandbox: ::core::ffi::c_int,
    pub cmod_verbose_save: OptInt,
    pub cmod_save_msg_silent: ::core::ffi::c_int,
    pub cmod_save_msg_scroll: ::core::ffi::c_int,
    pub cmod_did_esilent: ::core::ffi::c_int,
}

impl CmdMod {
    /// No modifiers at all: the all-zero set a command starts from, and
    /// what the C reaches with `CLEAR_FIELD(cmdmod)`. A `const` because
    /// two other all-zero initialisers embed it.
    pub const NONE: CmdMod = CmdMod {
        cmod_flags: CmdModFlags::NONE,
        cmod_split: 0,
        cmod_tab: 0,
        cmod_filter: None,
        cmod_filter_force: false,
        cmod_verbose: 0,
        cmod_save_ei: None,
        cmod_did_sandbox: 0,
        cmod_verbose_save: 0,
        cmod_save_msg_silent: 0,
        cmod_save_msg_scroll: 0,
        cmod_did_esilent: 0,
    };
}

impl Default for CmdMod {
    fn default() -> Self {
        Self::NONE
    }
}

/// A `:filter` pattern, as the command line spelled it, and the program it
/// compiled to -- `None` when it did not compile.
pub struct CmdFilter {
    pub pat: ::std::ffi::CString,
    /// Taken out for the length of a match: the engines may replace the
    /// program (the NFA one falls back to the backtracking one), and a
    /// message given while matching asks the filter again.
    pub(crate) prog: ::core::cell::Cell<Option<crate::regexp::OwnedProg>>,
}
impl ::core::fmt::Debug for CmdFilter {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        f.debug_struct("CmdFilter")
            .field("pat", &self.pat)
            .field("prog", &format_args!("Cell {{ .. }}"))
            .finish()
    }
}

impl CmdFilter {
    /// The filter for `pat`, compiled with `re_flags`.
    pub(crate) fn new(pat: ::std::ffi::CString, re_flags: ::core::ffi::c_int) -> CmdFilter {
        let prog = crate::regexp::OwnedProg::compile(&pat, re_flags);
        CmdFilter {
            pat,
            prog: ::core::cell::Cell::new(prog),
        }
    }

    /// Whether the pattern compiled.
    pub(crate) fn compiled(&self) -> bool {
        let prog = self.prog.take();
        let compiled = prog.is_some();
        self.prog.set(prog);
        compiled
    }
}
/// Where the first NUL in `bytes` is, or their length when there is none.
///
/// Sixteen bytes a step, as a fixed-size fold the compiler turns into one
/// vector compare: this measures a command's whole argument each time an
/// expression command evaluates it, and a byte-at-a-time search there is a
/// measurable share of the parser's cost.
fn nul_at(bytes: &[u8]) -> usize {
    let mut base = 0;
    for chunk in bytes.as_chunks::<16>().0 {
        if chunk.iter().fold(false, |found, &byte| found | (byte == 0)) {
            break;
        }
        base += 16;
    }
    let tail = &bytes[base..];
    base + tail
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(tail.len())
}

/// One Ex command's line, and the cursors into it.
///
/// Upstream threads four raw pointers for this. `eap->cmdlinep` names the
/// line and is a `char **` rather than a `char *` because expanding `%` and
/// `` `cmd` `` *reallocates* the line mid-command; `eap->cmd`, `eap->arg`
/// and `eap->nextcmd` point into whatever it currently is, and every one of
/// them is silently stale the moment it does not. An offset into an owner
/// survives that reallocation, so the line is owned here and the cursors
/// are offsets.
///
/// The buffer is not one string. [`separate_nextcmd`] writes a NUL over the
/// `|` that ended the command, so `next` addresses a *second*
/// NUL-terminated string inside the same allocation, and the argument
/// expansion appends a third. [`rest_of`](CmdLine::rest_of) is what reads
/// one of them: from an offset to the next NUL, which is exactly what a C
/// consumer handed `eap->arg` sees.
///
/// [`separate_nextcmd`]: crate::ex_docmd::separate_nextcmd
#[derive(Clone, Default, Debug)]
pub struct CmdLine {
    /// The line's bytes, empty or ending in a NUL.
    text: Vec<u8>,
    /// The buffer a handler swapped out from under the command
    /// (`eap->cmdline_tofree` upstream): a `:function` body line or a range
    /// the command modifiers substitute *becomes* the line. The old bytes
    /// stay alive until the command ends, because the cursors of the command
    /// still running address them.
    retired: Option<Vec<u8>>,
    /// Where the command word starts, after the range and the modifiers.
    pub cmd: usize,
    /// Where the command's argument starts.
    pub arg: usize,
    /// Where the command after a `|` starts, if there is one. A `None` is
    /// upstream's null `nextcmd`: not "offset zero", but "no next command".
    pub next: Option<usize>,
    /// `nvim_cmd`'s pre-split argument vector, as `(offset, length)` pairs
    /// into the line it rendered. Empty for a command that was typed.
    pub args: Vec<(usize, usize)>,
    /// This line is the `+` Ex mode substitutes for an empty one, not a `+`
    /// the user typed. Upstream tells the two apart by comparing `eap->cmd`
    /// against the *address* of the static it substituted, which an owned
    /// line cannot do; `ex_range_without_command` is the one reader.
    pub substituted: bool,
}

impl CmdLine {
    /// No line at all: what an `ExArg` that has not been handed one holds.
    pub const EMPTY: CmdLine = CmdLine {
        text: Vec::new(),
        retired: None,
        cmd: 0,
        arg: 0,
        next: None,
        args: Vec::new(),
        substituted: false,
    };

    /// The line `text` holds, which must be empty or end in a NUL.
    pub fn from_vec(text: Vec<u8>) -> CmdLine {
        debug_assert!(
            text.last().is_none_or(|byte| *byte == 0),
            "a command line is a NUL-terminated buffer"
        );
        CmdLine {
            text,
            ..CmdLine::EMPTY
        }
    }

    /// The line `bytes` spells, which is copied and terminated.
    pub fn from_bytes(bytes: &[u8]) -> CmdLine {
        let mut text = Vec::with_capacity(bytes.len() + 1);
        text.extend_from_slice(bytes);
        text.push(0);
        CmdLine::from_vec(text)
    }

    /// The buffer back, terminator included, leaving the cursors behind.
    pub fn into_vec(self) -> Vec<u8> {
        self.text
    }

    /// How many bytes the buffer holds, terminator included.
    pub fn len(&self) -> usize {
        self.text.len()
    }

    /// Is there no line at all?
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The whole buffer, every string in it and every terminator.
    pub fn buffer(&self) -> &[u8] {
        &self.text
    }

    /// The whole buffer, writable.
    pub fn buffer_mut(&mut self) -> &mut [u8] {
        &mut self.text
    }

    /// The string that starts at `at`: up to, and not including, the next
    /// NUL. What a C consumer handed `line + at` reads.
    pub fn rest_of(&self, at: usize) -> &[u8] {
        let tail = &self.text[at.min(self.text.len())..];
        &tail[..nul_at(tail)]
    }

    /// [`rest_of`](CmdLine::rest_of) with its terminator, as a `&CStr`.
    ///
    /// # Panics
    /// If the buffer holds no NUL at or after `at`.
    pub fn cstr_from(&self, at: usize) -> &::core::ffi::CStr {
        ::core::ffi::CStr::from_bytes_until_nul(&self.text[at.min(self.text.len())..])
            .expect("a command line is a NUL-terminated buffer")
    }

    /// The byte at `at`, or a NUL past the end -- which is how the C's `*p`
    /// reads at the terminator, and what every "is this the end?" test here
    /// is comparing against.
    pub fn byte_at(&self, at: usize) -> u8 {
        self.text.get(at).copied().unwrap_or(0)
    }

    /// The whole line: the first string in the buffer, which is what
    /// upstream's `*eap->cmdlinep` names.
    pub fn line(&self) -> &[u8] {
        self.rest_of(0)
    }

    /// The command word and everything after it.
    pub fn cmd(&self) -> &[u8] {
        self.rest_of(self.cmd)
    }

    /// The command's argument.
    pub fn arg(&self) -> &[u8] {
        self.rest_of(self.arg)
    }

    /// A NUL-terminated copy of the argument, for a callee that walks a
    /// `char *` of its own -- and may cut it into words in place -- while the
    /// command is lent on or the line changes under it.
    pub fn arg_copy(&self) -> Vec<u8> {
        let mut copy = self.arg().to_vec();
        copy.push(0);
        copy
    }

    /// The command after the `|`, if there is one.
    pub fn next_cmd(&self) -> Option<&[u8]> {
        self.next.map(|at| self.rest_of(at))
    }

    /// Everything from `at` on, terminators and all.
    ///
    /// The *cheap* tail: [`rest_of`](CmdLine::rest_of) has to find the NUL
    /// first, which is a scan of the whole argument, so a walk that stops at
    /// a NUL of its own accord reads this instead and pays nothing. That is
    /// the difference between a `skipwhite` and a `strlen` at every step of
    /// the parse, and a bench said so: `evalbench` +2.5 % when these three
    /// and `check_for_word` went through `rest_of`.
    pub fn tail(&self, at: usize) -> &[u8] {
        &self.text[at.min(self.text.len())..]
    }

    /// Past the white space at `at`. Stops at the NUL, which is not white.
    pub fn skip_white(&self, at: usize) -> usize {
        at + crate::charset::skip::white(self.tail(at))
    }

    /// Past the non-white bytes at `at`. Bounded by the string, because a
    /// NUL *is* a non-white byte.
    pub fn skip_to_white(&self, at: usize) -> usize {
        at + crate::charset::skip::to_white(self.rest_of(at))
    }

    /// Past the decimal digits at `at`. Stops at the NUL.
    pub fn skip_digits(&self, at: usize) -> usize {
        at + crate::charset::skip::digits(self.tail(at))
    }

    /// Does the string at `at` start with `prefix`? Stops at the NUL, which
    /// matches nothing a caller passes.
    pub fn starts_with(&self, at: usize, prefix: &[u8]) -> bool {
        debug_assert!(!prefix.contains(&0), "a NUL would match past the end");
        self.tail(at).starts_with(prefix)
    }

    /// How many bytes of `name` the string at `at` matches, stopping at the
    /// first difference — and so at the NUL. [`starts_with`](CmdLine::starts_with)'s partial form.
    pub fn shared_prefix(&self, at: usize, name: &[u8]) -> usize {
        self.tail(at)
            .iter()
            .zip(name)
            .take_while(|(got, want)| got == want)
            .count()
    }

    /// The `len` bytes at `at`, without looking for a terminator.
    ///
    /// The caller already knows how long the word is -- it counted the
    /// bytes -- so this is [`tail`](CmdLine::tail) trimmed, not a scan.
    pub fn slice_at(&self, at: usize, len: usize) -> &[u8] {
        let end = (at + len).min(self.text.len());
        &self.text[at.min(end)..end]
    }

    /// Where the string that starts at `at` ends.
    pub fn end_of(&self, at: usize) -> usize {
        at + self.rest_of(at).len()
    }

    /// The command after `at`, if `at` is at the separator that
    /// introduces one. `check_nextcmd` upstream.
    pub fn check_next(&self, at: usize) -> Option<usize> {
        let at = self.skip_white(at);
        matches!(self.byte_at(at), b'|' | b'\n').then_some(at + 1)
    }

    /// The command after the next `|` or newline at or after `at`, if there
    /// is one. `find_nextcmd` upstream.
    ///
    /// [`check_next`](CmdLine::check_next) asks whether `at` *is* the
    /// separator; this looks for one. Neither skips a `|` inside a string
    /// or after a backslash -- the commands that call this take an
    /// argument no `|` can appear in.
    pub fn find_next(&self, at: usize) -> Option<usize> {
        let tail = self.tail(at);
        let end = tail
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(tail.len());
        tail[..end]
            .iter()
            .position(|byte| matches!(byte, b'|' | b'\n'))
            .map(|found| at + found + 1)
    }

    /// Write `byte` at `at`.
    pub fn set_byte(&mut self, at: usize, byte: u8) {
        self.text[at] = byte;
    }

    /// End the string that starts before `at` here, which is how a `|` is
    /// turned into two commands.
    pub fn terminate_at(&mut self, at: usize) {
        self.set_byte(at, 0);
    }

    /// Delete the byte at `at` by pulling the rest of *its own string*, the
    /// terminator included, over it.
    ///
    /// Only that string moves: anything the buffer holds past its NUL --
    /// the next command, an expanded argument -- stays where it is, so
    /// every offset except the ones inside this string keeps its meaning.
    /// That is exactly the `memmove(p, p + 1, strlen(p + 1) + 1)` upstream
    /// writes, and the reason this is not `Vec::remove`.
    pub fn drop_byte(&mut self, at: usize) {
        let end = self.end_of(at);
        self.text.copy_within(at + 1..=end, at);
    }

    /// Replace the `srclen` bytes at `at` with `repl`, and answer how much
    /// longer the buffer got.
    ///
    /// Every offset past the replacement moves by that amount; the caller
    /// owns the ones this type does not know about.
    pub fn splice(&mut self, at: usize, srclen: usize, repl: &[u8]) -> isize {
        let end = (at + srclen).min(self.text.len());
        self.text.splice(at..end, repl.iter().copied());
        let delta = repl.len().cast_signed() - (end - at).cast_signed();
        Self::shift(&mut self.cmd, at, delta);
        Self::shift(&mut self.arg, at, delta);
        if let Some(next) = self.next.as_mut() {
            Self::shift(next, at, delta);
        }
        for (offset, _) in &mut self.args {
            Self::shift(offset, at, delta);
        }
        delta
    }

    /// Move one offset by `delta`, if it is past `at`.
    fn shift(offset: &mut usize, at: usize, delta: isize) {
        if *offset > at {
            *offset = offset.wrapping_add_signed(delta);
        }
    }

    /// Throw away everything before `at`, so that what started there is now
    /// the whole line, and forget every cursor.
    ///
    /// What `do_cmdline` does between two `|`-separated commands: the tail
    /// moves to the front of the same allocation rather than becoming a
    /// second one.
    pub fn restart_at(&mut self, at: usize) {
        let end = self.end_of(at);
        self.text.copy_within(at..=end, 0);
        self.text.truncate(end - at + 1);
        self.cmd = 0;
        self.arg = 0;
        self.next = None;
        self.args.clear();
        self.retired = None;
        self.substituted = false;
    }

    /// Take `new` over as the line, retiring what was there.
    ///
    /// The cursors are *not* rebased: they still address the retired
    /// buffer, which is why it stays alive. Upstream's `eap->cmdline_tofree`
    /// dance, with the lifetime written down.
    pub fn take_over(&mut self, new: Vec<u8>) {
        self.retired = Some(::core::mem::replace(&mut self.text, new));
    }

    /// Does `p` point into the live buffer?
    pub fn contains(&self, p: *const ::core::ffi::c_char) -> bool {
        let base = self.text.as_ptr().addr();
        (base..=base + self.text.len()).contains(&p.addr())
    }

    /// Where `p`, which must point into the live buffer, is.
    ///
    /// # Panics
    /// In a debug build, if `p` is not inside the line. A cursor taken from
    /// somewhere else is the mistake this type exists to make impossible,
    /// and a wrapped offset would only hide it.
    pub fn offset_of(&self, p: *const ::core::ffi::c_char) -> usize {
        debug_assert!(self.contains(p), "a cursor from outside the line");
        p.addr() - self.text.as_ptr().addr()
    }
}

/// The `+cmd` a file command was given -- upstream's `eap->do_ecmd_cmd`.
///
/// Upstream threads a `char *` that is one of three things, and tells them
/// apart by *address*: null for no `+cmd`, a shared `"$"` static for a bare
/// `+`, and a pointer into the command line otherwise (which `getargcmd`
/// NUL-terminates in place). Only the third moves when `%` expansion
/// reallocates the line, so the caller had to compare against the static to
/// know whether to re-point it. Saying which it is removes the comparison.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum EcmdCmd {
    /// No `+cmd` at all.
    #[default]
    None,
    /// A bare `+`: go to the last line, which is what `:$` does.
    Dollar,
    /// The command at this offset into the command line.
    At(usize),
}

impl EcmdCmd {
    /// The `$` a bare `+` means, as the C string every consumer expects.
    const DOLLAR: &'static ::core::ffi::CStr = c"$";

    /// Is there no `+cmd`?
    pub fn is_none(self) -> bool {
        self == EcmdCmd::None
    }

    /// The command, borrowed from `line` (or the shared `$`); `None` when
    /// there is no `+cmd`.
    pub fn cstr(self, line: &CmdLine) -> Option<&::core::ffi::CStr> {
        match self {
            EcmdCmd::None => None,
            EcmdCmd::Dollar => Some(EcmdCmd::DOLLAR),
            EcmdCmd::At(at) => Some(line.cstr_from(at)),
        }
    }
}

/// One parsed Ex command line.
///
/// Not `Clone`: `line` is the buffer the command is parsed out of, owned for
/// as long as it runs, and `source` is the run's own, lent for as long.
#[derive(Debug)]
pub struct ExArg<'s> {
    /// The command line and the three cursors into it.
    pub line: CmdLine,
    pub cmdidx: CmdIdx,
    pub argt: ExArgt,
    pub skip: bool,
    pub forceit: bool,
    pub addr_count: ::core::ffi::c_int,
    /// The range, when `addr_type` counts buffer lines ([`CmdAddr::Lines`];
    /// also [`CmdAddr::NoRange`], whose unused ends stay where a fresh
    /// command starts them). For every other kind the range is in
    /// `number1`/`number2` and these are unspecified.
    pub line1: LineNr,
    pub line2: LineNr,
    /// The range, when `addr_type` counts anything but buffer lines: the
    /// numbers of windows, tab pages, buffers, argument-list or quickfix
    /// entries, or the plain number a [`CmdAddr::Other`]/[`CmdAddr::Unsigned`]
    /// command reads itself. Unspecified for the line kinds.
    ///
    /// Two pairs rather than one: every handler reads exactly one of them —
    /// no builtin command serves both a line kind and another — so a window
    /// command never sees a window number typed as a line, and a line
    /// command never converts one back.
    pub number1: ::core::ffi::c_int,
    pub number2: ::core::ffi::c_int,
    /// What the range counts. Written through [`ExArg::set_addr_kind`],
    /// which keeps the range in the pair the kind selects.
    pub addr_type: CmdAddr,
    pub flags: ::core::ffi::c_int,
    pub do_ecmd_cmd: EcmdCmd,
    pub do_ecmd_lnum: LineNr,
    pub append: bool,
    pub usefilter: bool,
    pub amount: ::core::ffi::c_int,
    /// The register the command names, unnamed for none.
    pub regname: crate::register::RegName,
    /// `++bin` (`Some(true)`) or `++nobin` (`Some(false)`); `None` leaves
    /// 'binary' to the buffer.
    pub force_bin: Option<bool>,
    pub read_edit: bool,
    pub mkdir_p: bool,
    /// `++ff=`'s first letter (`u`, `d` or `m`).
    pub force_ff: Option<u8>,
    /// Where `++enc=`'s value starts, as an offset from the command word:
    /// the `%` expansion that runs later reallocates the line.
    pub force_enc: Option<usize>,
    pub bad_char: ::core::ffi::c_int,
    pub useridx: ::core::ffi::c_int,
    /// Why the command failed, owned by whoever raised it.
    ///
    /// Upstream threads a `char *` here that may point at a static string
    /// or at one of two shared static buffers, so a second error assembled
    /// before the first was reported overwrote it. Owning the text removes
    /// the sharing.
    pub errmsg: Option<::std::ffi::CString>,
    /// Where the command reads further lines from (`:append`, a
    /// `:function` body, a heredoc); `None` for a command given no source.
    pub(crate) source: Option<&'s mut dyn crate::ex_docmd::ReadLines>,
    /// The condition stack of the command line this command runs in; `None`
    /// for a command run on its own.
    pub(crate) cond_stack: Option<CondId>,
}

impl ExArg<'_> {
    /// Make `text` the command's whole line, with `arg` at its start.
    ///
    /// What a handler does when it rewrites its own argument into a buffer
    /// of its own: `:diffget 3` builds the count, `:oldfiles` expands the
    /// name it picked, `:find` answers a path off `'path'`. Upstream points
    /// `eap->arg` at that other buffer and leaves the command line behind
    /// it, so the argument outlives the buffer or the buffer outlives the
    /// command; owning the text is the same rewrite with the lifetime
    /// written down.
    pub fn set_arg_text(&mut self, text: &[u8]) {
        self.line = CmdLine::from_bytes(text);
    }

    /// [`set_arg_text`](ExArg::set_arg_text), for a *synthetic command*:
    /// the whole line, command word included, is written here rather than
    /// typed. `prep_exarg`'s `:e ++enc=…` is the one caller.
    pub fn set_cmd_text(&mut self, text: &[u8]) {
        self.line = CmdLine::from_bytes(text);
    }

    /// Is the range in `line1`/`line2` rather than `number1`/`number2`?
    /// True for the line kind, and for `NoRange`: a command that takes no
    /// range keeps the line pair a fresh command starts with, so the
    /// common `:let`/`:call` path never moves a range between the pairs.
    #[inline]
    pub fn counts_lines(&self) -> bool {
        matches!(self.addr_type, CmdAddr::Lines | CmdAddr::NoRange)
    }

    /// The range's two ends as plain numbers, whichever pair holds them.
    ///
    /// What the kind-blind readers see: the address parser, which walks
    /// `,` and `;` the same way for every kind, and the places that hand
    /// the range on as numbers (`<line1>`/`<line2>`, a Lua command's
    /// `line1`/`line2`, a ranged function's `a:firstline`).
    pub fn range_numbers(&self) -> (::core::ffi::c_int, ::core::ffi::c_int) {
        if self.counts_lines() {
            (self.line1.get(), self.line2.get())
        } else {
            (self.number1, self.number2)
        }
    }

    /// Set the range from plain numbers.
    ///
    /// Both pairs are written: the one the kind selects is the range, the
    /// other is unspecified anyway, and writing it too keeps this a few
    /// stores with no branch on the command path.
    #[inline]
    pub fn set_range_numbers(&mut self, first: ::core::ffi::c_int, last: ::core::ffi::c_int) {
        self.line1 = LineNr::new(first);
        self.line2 = LineNr::new(last);
        self.number1 = first;
        self.number2 = last;
    }

    /// Set what the range counts before any range is read, when both pairs
    /// still hold the same fresh ends and nothing has to move: the
    /// per-command path, which [`set_addr_kind`](ExArg::set_addr_kind)'s
    /// check would otherwise tax on every `:let`.
    #[inline]
    pub fn set_kind_unread(&mut self, kind: CmdAddr) {
        debug_assert!(
            self.line1.get() == self.number1 && self.line2.get() == self.number2,
            "the address kind is chosen before a range is read"
        );
        self.addr_type = kind;
    }

    /// Change what the range counts, moving a range already read into the
    /// pair the new kind selects. A user command found by a `CmdUndefined`
    /// autocommand after its range was read is the case that needs it.
    #[inline]
    pub fn set_addr_kind(&mut self, kind: CmdAddr) {
        if matches!(kind, CmdAddr::Lines | CmdAddr::NoRange) != self.counts_lines() {
            let (first, last) = self.range_numbers();
            self.set_range_numbers(first, last);
        }
        self.addr_type = kind;
    }
}

impl Default for ExArg<'_> {
    /// The all-zero `ExArg` that `CLEAR_FIELD(ea)` produces upstream.
    fn default() -> Self {
        ExArg {
            line: CmdLine::EMPTY,
            cmdidx: CmdIdx::append,
            argt: ExArgt::NONE,
            skip: false,
            forceit: false,
            addr_count: 0,
            line1: LineNr::ZERO,
            line2: LineNr::ZERO,
            number1: 0,
            number2: 0,
            addr_type: CmdAddr::Lines,
            flags: 0,
            do_ecmd_cmd: EcmdCmd::None,
            do_ecmd_lnum: LineNr::ZERO,
            append: false,
            usefilter: false,
            amount: 0,
            regname: crate::register::RegName::UNNAMED,
            force_bin: None,
            read_edit: false,
            mkdir_p: false,
            force_ff: None,
            force_enc: None,
            bad_char: 0,
            useridx: 0,
            errmsg: None,
            source: None,
            cond_stack: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nul_at_finds_the_first_nul_in_every_lane() {
        for len in 0..40 {
            for at in 0..=len {
                let mut bytes = vec![b'x'; len];
                if at < len {
                    bytes[at] = 0;
                    if at + 1 < len {
                        bytes[at + 1] = 0;
                    }
                }
                assert_eq!(nul_at(&bytes), at, "len {len}, NUL at {at}");
            }
        }
    }

    #[test]
    fn rest_of_stops_at_the_strings_own_terminator() {
        let mut line = CmdLine::from_bytes(b"let x = 1 | echo x");
        line.terminate_at(10);
        assert_eq!(line.rest_of(0), b"let x = 1 ");
        assert_eq!(line.rest_of(11), b" echo x");
        assert_eq!(line.rest_of(line.len()), b"");
    }
}
