#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::cmdexpand::defs::Expand;
use crate::memory::XString;
use crate::message::IOSIZE;
use crate::os::libc::uint8_t;
use crate::os::libc::{ssize_t, uint32_t};
use crate::regexp::RegMatch;
use crate::types::OptInt;

use crate::global_cell::GlobalCell;
use crate::option::OptSlot;
use crate::options::vars::{BoolOpt, CbOpt, NumOpt, StrOpt};
use crate::winlayer::{Buf, Win};

crate::flag_set! {
    /// `STL_SYNTAX`: which of `'title'` and `'icon'` hold a *statusline
    /// format* rather than plain text, and so have to be re-evaluated
    /// whenever the window contents change.
    pub struct StlSyntax;

    const ICON = 1;
    const TITLE = 2;
}

crate::flag_set! {
    /// `option.h`'s `OptionSetFlags`: which scope an option-setting call
    /// means, plus the handful of behaviour switches that ride along with it.
    ///
    /// [`NONE`](Self::NONE) — neither scope named — is not "no scope": it is
    /// upstream's "both", the `:set` (as opposed to `:setlocal`/`:setglobal`)
    /// spelling, which sets the local value and the global one together.
    pub struct OptionSetFlags;

    /// Use the global value.
    const GLOBAL = 0x01;
    /// Use the local value.
    const LOCAL = 0x02;
    /// The option came from a modeline.
    const MODELINE = 0x04;
    /// Only set window-local options.
    const WINONLY = 0x08;
    /// Do not set window-local options.
    const NOWIN = 0x10;
    /// List options one per line.
    const ONECOLUMN = 0x20;
    /// `"skiprtp"` in `'sessionoptions'`.
    const SKIPRTP = 0x80;
}

pub type OptScope = ::core::ffi::c_uint;
pub type OptScopeFlags = uint8_t;
/// An option's value, and which of the three kinds of option it belongs to.
///
/// Distinct from [`OptValType`], which is what the option *table* declares a
/// row to be: [`OptVal::kind`] is how the two are compared. A value and its
/// row agree everywhere except [`OptVal::Nil`], which no row declares.
///
/// **A value owns its string.** Reading an option answers a copy, writing
/// one moves the value into the variable, and a setter's old value is its
/// own: a `did_set_*` callback or an `OptionSet` autocommand that sets the
/// same option again cannot free what the setter is holding.
///
/// Not `Eq`: [`OptVal::Lua`] never equals anything, itself included (see
/// [`LuaFn`]).
#[derive(Clone, PartialEq, Debug)]
pub enum OptVal {
    /// A global-local option with no value in this scope, and what the API
    /// reports as nil. `OPT_VAL_TYPE_NIL`.
    Nil,
    /// A boolean option's value: on, off, or **absent** — a global-local
    /// option with no value in this scope, which upstream spells as the
    /// third state of the option variable's `int` (-1) and reports to the
    /// API as nil. The variable keeps that alphabet; the value does not.
    /// `OPT_VAL_TYPE_BOOLEAN`.
    Boolean(Option<bool>),
    /// `OPT_VAL_TYPE_NUMBER`.
    Number(OptInt),
    /// `OPT_VAL_TYPE_STRING`.
    String(OptStr),
    /// A Lua function, the value of a callback ("func"/"expr") option set
    /// from Lua: upstream's `kObjectTypeLuaRef` option value. No row
    /// declares it; a callback option (declared a string) takes it.
    /// `OPT_VAL_TYPE_LUA`.
    Lua(LuaFn),
}

/// A Lua function an option value holds: a registry reference of its own,
/// taken again by `Clone` and released by `Drop`.
///
/// Two of them never compare equal, the same reference included: upstream's
/// `option_equal` answers false for any two Lua values, so that setting a
/// callback option to a function always counts as a change.
#[derive(Debug)]
pub struct LuaFn(crate::types::LuaRef);

impl LuaFn {
    /// A value taking a reference of its own to what `reference` names.
    pub(crate) fn new_ref(reference: crate::types::LuaRef) -> Self {
        LuaFn(crate::lua::executor::api_new_luaref(reference))
    }

    /// A value taking `reference` over: the caller's reference is now this
    /// value's to release.
    pub(crate) fn adopt(reference: crate::types::LuaRef) -> Self {
        LuaFn(reference)
    }

    /// The reference, which stays this value's.
    pub(crate) fn get(&self) -> crate::types::LuaRef {
        self.0
    }

    /// The reference, handed to the caller to release.
    pub(crate) fn into_raw(self) -> crate::types::LuaRef {
        let this = ::core::mem::ManuallyDrop::new(self);
        this.0
    }
}

impl Clone for LuaFn {
    fn clone(&self) -> Self {
        LuaFn::new_ref(self.0)
    }
}

impl Drop for LuaFn {
    fn drop(&mut self) {
        crate::lua::executor::release_luaref(self.0);
    }
}

impl PartialEq for LuaFn {
    fn eq(&self, _: &Self) -> bool {
        false
    }
}

/// A string option's value: a literal it borrows, or bytes of its own.
///
/// **Deliberately not [`ApiString`](crate::types::ApiString)**: the option table names its defaults
/// as `.rodata` literals, and a value set from one (`:set opt&`, the names
/// the editor sets itself) need not copy it until a variable takes it
/// over. Either way the bytes are what an option variable holds, so the
/// text stops at its first NUL.
#[derive(Clone, Debug)]
pub enum OptStr {
    /// A literal: the generated table's defaults, and the names the editor
    /// sets itself.
    Static(&'static ::core::ffi::CStr),
    /// Bytes of its own.
    Owned(XString),
}

impl OptStr {
    /// A view of a `.rodata` string.
    pub const fn borrowed(text: &'static ::core::ffi::CStr) -> Self {
        OptStr::Static(text)
    }

    /// The value as a C string.
    pub fn as_cstr(&self) -> &::core::ffi::CStr {
        match self {
            OptStr::Static(text) => text,
            OptStr::Owned(text) => text.as_cstr(),
        }
    }

    /// The bytes, not counting the terminator.
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            OptStr::Static(text) => text.to_bytes(),
            OptStr::Owned(text) => text,
        }
    }

    /// The bytes as a pointer, for the C-signature callees that still take
    /// one. It points into this value and lives as long as it does.
    pub fn data(&self) -> *const ::core::ffi::c_char {
        self.as_cstr().as_ptr()
    }

    /// The byte count, not counting the terminator.
    pub fn len(&self) -> usize {
        self.as_bytes().len()
    }

    pub fn is_empty(&self) -> bool {
        self.as_bytes().is_empty()
    }

    /// The bytes as a string of their own, copying a literal.
    pub fn into_xstring(self) -> XString {
        match self {
            OptStr::Static(text) => XString::from_cstr(text),
            OptStr::Owned(text) => text,
        }
    }
}

impl PartialEq for OptStr {
    fn eq(&self, other: &Self) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}

impl Eq for OptStr {}

impl OptVal {
    /// A string value over a `.rodata` literal. See [`OptStr::borrowed`].
    pub const fn static_string(text: &'static ::core::ffi::CStr) -> Self {
        OptVal::String(OptStr::borrowed(text))
    }

    /// A string value of its own, copying `bytes` up to their first NUL --
    /// all of them an option variable could hold.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        OptVal::String(OptStr::Owned(XString::from_bytes(&bytes[..end])))
    }

    /// A string value taking `text` over.
    pub fn from_xstring(text: XString) -> Self {
        OptVal::String(OptStr::Owned(text))
    }

    /// A string value copying `text`.
    pub fn from_cstr(text: &::core::ffi::CStr) -> Self {
        OptVal::String(OptStr::Owned(XString::from_cstr(text)))
    }

    /// The type this value is, as the option table spells one.
    pub const fn kind(&self) -> OptValType {
        match self {
            OptVal::Nil => -1,
            OptVal::Boolean(_) => 0,
            OptVal::Number(_) => 1,
            OptVal::String(_) => 2,
            OptVal::Lua(_) => OPT_VAL_TYPE_LUA,
        }
    }

    pub const fn is_nil(&self) -> bool {
        matches!(self, OptVal::Nil)
    }

    /// A boolean option's value, `None` for the unset global-local marker
    /// and for every other kind of option.
    pub const fn as_boolean(&self) -> Option<bool> {
        match self {
            OptVal::Boolean(boolean) => *boolean,
            _ => None,
        }
    }

    /// The tri-state word upstream's union held: 0 false, 1 true, -1 not
    /// set in this scope. Vimscript still reads a boolean option's value as
    /// a number, which is what this is for.
    pub const fn tristate(&self) -> Option<::core::ffi::c_int> {
        match self {
            OptVal::Boolean(None) => Some(-1),
            OptVal::Boolean(Some(false)) => Some(0),
            OptVal::Boolean(Some(true)) => Some(1),
            _ => None,
        }
    }

    pub const fn as_number(&self) -> Option<OptInt> {
        match self {
            OptVal::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// The string, for a string value.
    pub const fn as_string(&self) -> Option<&OptStr> {
        match self {
            OptVal::String(s) => Some(s),
            _ => None,
        }
    }
}

/// What the option table declares as an option's default: a value fixed at
/// compile time, which [`OptDefault::value`] turns into an [`OptVal`]
/// without copying the literal. `Copy`, so the table stays a `const`.
#[derive(Copy, Clone, Debug)]
pub enum OptDefault {
    Boolean(bool),
    Number(OptInt),
    String(&'static ::core::ffi::CStr),
}

impl OptDefault {
    /// The default as a value.
    pub const fn value(self) -> OptVal {
        match self {
            OptDefault::Boolean(boolean) => OptVal::Boolean(Some(boolean)),
            OptDefault::Number(number) => OptVal::Number(number),
            OptDefault::String(text) => OptVal::static_string(text),
        }
    }
}

pub type OptValType = ::core::ffi::c_int;

/// Why a `did_set_*` callback refused a value.
///
/// Upstream's callbacks answered a `char *` that was either one of the
/// message statics or a pointer into a buffer the *caller* had to supply
/// and keep alive -- `set_option` carried an `errbuf`/`errbuflen` pair down
/// four levels for that, and the frame held a third copy of it. A message
/// that names what it disliked owns its bytes here, so the buffer and both
/// parameters are gone and a callback's answer outlives its frame.
///
/// Whoever reports it says `emsg_text(err.to_string())`; the `:set` family
/// appends the argument it refused first.
#[derive(Debug, thiserror::Error)]
pub enum OptError {
    /// One of the message statics, translated when it is said.
    #[error("{}", crate::message_fmt::msg_cstr(crate::os::cshim::gettext(.0)))]
    Static(&'static ::core::ffi::CStr),
    /// A message the callback formatted, naming the value it disliked:
    /// already translated.
    #[error("{}", crate::message_fmt::msg_cstr(.0.as_cstr()))]
    Owned(crate::memory::ThinCString),
}

#[cfg(not(randomized_layout))]
const _: () = assert!(size_of::<OptError>() <= 16);

/// A value an option's parser could not read. Nothing is said where it is
/// found: the setter that asked answers "E474: Invalid argument" for it
/// (the `From` below), and a re-check of a value already set ignores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InvalidValue;

impl From<InvalidValue> for OptError {
    fn from(InvalidValue: InvalidValue) -> Self {
        OptError::Static(crate::message::E_INVARG)
    }
}

impl OptError {
    /// The room a formatted rejection is given, which is the size upstream
    /// told `vim_snprintf` its `errbuf` was.
    pub const ROOM: usize = IOSIZE as usize;

    /// A rejection a callback formatted (with [`tr!`](crate::tr)), cut to
    /// the [`ROOM`](Self::ROOM) upstream's buffer had.
    pub fn formatted(text: String) -> Self {
        let message = crate::message_fmt::to_message(text, Self::ROOM);
        OptError::Owned(crate::memory::ThinCString::from_cstr(&message))
    }

    /// The message as the C string a byte-level reporter (`:set`'s, the
    /// API's) builds on: translated, cut to [`ROOM`](Self::ROOM).
    pub fn to_cstring(&self) -> std::ffi::CString {
        crate::message_fmt::to_message(self.to_string(), Self::ROOM)
    }
}

impl From<&'static ::core::ffi::CStr> for OptError {
    fn from(message: &'static ::core::ffi::CStr) -> Self {
        OptError::Static(message)
    }
}

/// What the option table names to vet a candidate value before it is
/// stored: it reads the frame and nothing else, so it may run for a value
/// that is never set (`nvim_set_option_value`'s `dry_run`).
pub type OptValidateCb = Option<fn(&OptSet) -> Result<(), OptError>>;
/// What the option table names for an option that has just been set: a
/// callback that applies the stored value and updates what is derived from
/// it. Some still reject a value their validator does not cover.
pub type OptDidSetCb = Option<fn(&mut OptSet) -> Result<(), OptError>>;
/// A string option's completer: the option table's `opt_expand_cb`, which
/// answers the matches for what has been typed after `:set {option}=`.
pub type OptExpandCb = Option<fn(&mut OptExpand<'_>) -> Option<Vec<XString>>>;

/// What an option's completer is told: which option, its value, and what the
/// command line has typed for it -- upstream's `optexpand_T`.
#[derive(Debug)]
pub struct OptExpand<'a> {
    // Upstream carries an `oe_varp` here, and its two readers -- the
    // 'listchars'/'fillchars' and 'eventignore'/'eventignorewin' expansions
    // -- used it to tell one of a callback's two options from the other by
    // comparing addresses. Both ask `idx` instead, which is what the option
    // *is* rather than where it happens to live, so nothing reads a variable
    // here at all.
    /// The option being completed.
    pub idx: OptIndex,
    /// Its current value, escaped the way the command line spells it.
    pub value: XString,
    /// Whether the value is being added to (`+=`, `^=`).
    pub append: bool,
    /// Whether to offer the current value as the first match.
    pub include_orig_val: bool,
    /// The pattern the matches have to match.
    pub regmatch: &'a mut RegMatch,
    /// The completion this is part of: its line, and the pattern in it.
    pub xp: &'a Expand,
    /// Where the value being typed starts in the completion's line.
    pub set_arg: usize,
}

impl OptExpand<'_> {
    /// What has been typed for the value, to the end of the line.
    pub fn typed(&self) -> &[u8] {
        let line = &self.xp.line[..];
        let tail = line.get(self.set_arg..).unwrap_or_default();
        let end = tail.iter().position(|&c| c == 0).unwrap_or(tail.len());
        &tail[..end]
    }
}

#[derive(Debug)]
pub struct OptSet {
    /// The option's storage in the scope being set, with the type its row
    /// declares. `pub(crate)` because [`OptSlot`] is: every `did_set_*`
    /// callback that reads one lives in this crate, and the frame is opaque
    /// to everything outside it.
    pub(crate) os_varp: OptSlot,
    pub os_idx: OptIndex,
    pub os_flags: OptionSetFlags,
    /// The values the set is moving between. The C carried the bare union
    /// and left every `did_set_*` callback to know which arm was live from
    /// the row the table put it in; these carry their own kind.
    pub os_oldval: OptVal,
    pub os_newval: OptVal,
    pub os_value_checked: bool,
    pub os_value_changed: bool,
    /// The window and buffer the set is happening in, as handles taken
    /// where `set_option` built the frame and both were provably live.
    /// Upstream carried two `void *` and left every `did_set_*` callback to
    /// rebuild a window or buffer from an address the frame had been holding
    /// across whatever the set already ran.
    pub os_win: Win,
    pub os_buf: Buf,
}

impl OptSet {
    /// A frame for setting `opt_idx` to `newval` in the current window and
    /// buffer, its variable and old value not yet known.
    pub(crate) fn new(opt_idx: OptIndex, opt_flags: OptionSetFlags, newval: OptVal) -> Self {
        Self {
            os_varp: OptSlot::None,
            os_idx: opt_idx,
            os_flags: opt_flags,
            os_oldval: OptVal::Nil,
            os_newval: newval,
            os_value_checked: false,
            os_value_changed: false,
            os_win: Win::current(),
            os_buf: Buf::current(),
        }
    }
}
/// Where an option keeps its global value.
///
/// An option's variable is a tagged pointer — the same bytes are an `int`,
/// an `OptInt` or a `char *` depending on the row's `type_0` — and the
/// table used to state the tag once and the address once, with nothing
/// tying them together: `var` was a `*mut c_void` filled in from whichever
/// global the metadata named. Here the arm carries a *selector* naming one
/// field of [`crate::options::vars::Options`], so a row cannot point a
/// string option at a number and still compile, and the table holds no
/// address at all.
#[derive(Copy, Clone, Debug)]
pub enum OptVar {
    /// The option has no global variable: its value lives only in a window
    /// or a buffer.
    NoGlobal,
    /// A boolean option's field.
    Boolean(BoolOpt),
    /// A number option's field.
    Number(NumOpt),
    /// A string option's field.
    String(StrOpt),
    /// A callback ("func"/"expr") option's field: declared a string, held
    /// as the `Callback` its value names.
    Callback(CbOpt),
    /// An immutable option has nowhere to keep a value, so it reads its own
    /// default in place — the `def_val.data` of its own row, whose active
    /// member is this option's type. Nothing writes through it: `set_option`
    /// refuses the option long before it gets that far.
    OwnDefault,
}

impl OptVar {
    /// Whether the option has a global variable at all — the question the
    /// null `var` used to answer. An immutable option counts: its own
    /// default stands in for one.
    pub fn has_global(self) -> bool {
        !matches!(self, OptVar::NoGlobal)
    }

    /// Whether `type_0` describes the bytes this points at. The table
    /// asserts it for every row at compile time, which is what lets the
    /// `varp` plumbing read a variable as its option's type without
    /// checking first.
    pub const fn agrees_with(self, type_0: OptValType) -> bool {
        match self {
            // Neither carries a variable of its own to disagree with.
            OptVar::NoGlobal | OptVar::OwnDefault => true,
            OptVar::Boolean(_) => type_0 == OPT_VAL_TYPE_BOOLEAN,
            OptVar::Number(_) => type_0 == OPT_VAL_TYPE_NUMBER,
            OptVar::String(_) | OptVar::Callback(_) => type_0 == OPT_VAL_TYPE_STRING,
        }
    }
}

#[derive(Clone, Debug)]
pub struct VimOption {
    pub fullname: &'static ::core::ffi::CStr,
    /// The abbreviation, for an option that has one.
    pub shortname: Option<&'static ::core::ffi::CStr>,
    pub flags: uint32_t,
    pub type_0: OptValType,
    pub scope_flags: OptScopeFlags,
    pub var: OptVar,
    pub flags_var: Option<&'static GlobalCell<::core::ffi::c_uint>>,
    pub scope_idx: [ssize_t; 4],
    pub immutable: bool,
    /// The words a string option accepts, empty for one that accepts
    /// anything. Upstream kept the array and its length in two fields and
    /// terminated the array with a null pointer besides — three spellings of
    /// one fact, and the walk had to agree with all of them.
    pub values: &'static [&'static ::core::ffi::CStr],
    /// The grammar of a `dict` option (`schema.dict` in `options.lua`):
    /// the keys it accepts and what each takes. Empty for every other
    /// option, which is what makes an option a `dict` one.
    pub schema: &'static [OptSchemaItem],
    pub opt_validate_cb: OptValidateCb,
    pub opt_did_set_cb: OptDidSetCb,
    pub opt_expand_cb: OptExpandCb,
    /// The default the table declares — what `crate::option::state`
    /// answers until startup (or `-M`) gives the option one of its own, which
    /// is the one `:set opt&` then reads.
    pub def_val: OptDefault,
}

/// One key of a `dict` option's grammar: its name and what it takes.
#[derive(Debug)]
pub struct OptSchemaItem {
    pub name: &'static ::core::ffi::CStr,
    pub kind: OptSchemaKind,
}

/// What a key of a `dict` option takes after its name.
#[derive(Debug)]
pub enum OptSchemaKind {
    /// Nothing: a bare word, e.g. 'diffopt' "filler".
    Flag,
    /// `key:N`, a number that is not negative, e.g. 'diffopt' "context:4".
    Num,
    /// `key:N`, a number that may be, e.g. 'breakindentopt' "shift:-2".
    SNum,
    /// `key:value`, one of these words, e.g. 'diffopt' "algorithm:patience".
    Enum(&'static [&'static ::core::ffi::CStr]),
    /// `key:value`, any string shorter than 256 bytes.
    Str,
}

crate::char_flags! {
    /// A letter of `'cpoptions'` — which Vi compatibilities are switched on.
    /// Ask with [`cpo_has`](crate::option::cpo_has).
    pub struct CpoFlag;

    /// `a`: `:read` sets the alternate file name.
    const ALTREAD = b'a';
    /// `A`: `:write` sets the alternate file name.
    const ALTWRITE = b'A';
    /// `b`: `\|` ends a mapping.
    const BAR = b'b';
    /// `B`: a backslash in a mapping is not special.
    const BSLASH = b'B';
    /// `c`: searching continues at the end of the match.
    const SEARCH = b'c';
    /// `C`: do not concatenate sourced lines.
    const CONCAT = b'C';
    /// `d`: `./tags` in `'tags'` means the current directory.
    const DOTTAG = b'd';
    /// `D`: no digraph after `r`, `f`, etc.
    const DIGRAPH = b'D';
    /// `e`: an executed register ending in a newline runs its last line.
    const EXECBUF = b'e';
    /// `E`: operating on an empty region is an error.
    const EMPTYREGION = b'E';
    /// `f`: `:read file` sets the file name when there is none.
    const FNAMER = b'f';
    /// `F`: `:write file` sets the file name when there is none.
    const FNAMEW = b'F';
    /// `i`: interrupting a read leaves the buffer modified.
    const INTMOD = b'i';
    /// `I`: remove auto-indent more often.
    const INDENT = b'I';
    /// `J`: two spaces are needed to detect the end of a sentence.
    const ENDOFSENT = b'J';
    /// `K`: do not wait for a key code in mappings.
    const KOFFSET = b'K';
    /// `l`: the character after a backslash in a collection is literal.
    const LITERAL = b'l';
    /// `L`: `'list'` changes the effective `'wrapmargin'`.
    const LISTWM = b'L';
    /// `m`: `'showmatch'` waits half a second even on more input.
    const SHOWMATCH = b'm';
    /// `M`: `%` ignores the use of backslashes.
    const MATCHBSL = b'M';
    /// `n`: the `'number'` column is also used for wrapped text.
    const NUMCOL = b'n';
    /// `o`: a search offset is not kept for the next search.
    const LINEOFF = b'o';
    /// `O`: silently overwrite a file that appeared since the buffer opened.
    const OVERNEW = b'O';
    /// `P`: `:write >>file` sets the file name when there is none.
    const FNAMEAPP = b'P';
    /// `q`: `3J` leaves the cursor after the first join.
    const JOINCOL = b'q';
    /// `r`: `:s` with no pattern redoes the last `:s`, not the last search.
    const REDO = b'r';
    /// `R`: filtering lines removes their marks.
    const REMMARK = b'R';
    /// `s`: buffer-local options are copied on first entry to the buffer.
    const BUFOPT = b's';
    /// `S`: buffer-local options are copied on every entry to the buffer.
    const BUFOPTGLOB = b'S';
    /// `t`: the tag pattern is remembered for `n`.
    const TAGPAT = b't';
    /// `u`: `u` undoes itself.
    const UNDO = b'u';
    /// `v`: backspacing in Replace keeps the deleted text on screen.
    const BACKSPACE = b'v';
    /// `W`: `:w!` does not overwrite a read-only file.
    const FWRITE = b'W';
    /// `x`: `<Esc>` on the command line executes it.
    const ESC = b'x';
    /// `X`: `R` with a count deletes the characters only once.
    const REPLCNT = b'X';
    /// `y`: a yank can be redone with `.`.
    const YANK = b'y';
    /// `Z`: `:w!` does not reset `'readonly'`.
    const KEEPRO = b'Z';
    /// `$`: a one-line change draws a `$` instead of redrawing.
    const DOLLAR = b'$';
    /// `!`: a repeated filter command does not reuse the last external one.
    const FILTER = b'!';
    /// `%`: `%` does not match inside unmatched preprocessor directives.
    const MATCH = b'%';
    /// `+`: `:write file` resets `'modified'`.
    const PLUS = b'+';
    /// `>`: appending to a register inserts a newline first.
    const REGAPPEND = b'>';
    /// `;`: `,` and `;` skip over the character they are already on.
    const SCOLON = b';';
    /// `~`: do not resolve symlinks when changing directory.
    const NOSYMLINKS = b'~';
    /// `_`: `cw` on a blank changes only that blank.
    const CHANGEW = b'_';
}

crate::char_flags! {
    /// A letter of `'shortmess'` — which messages are shortened or dropped.
    /// Ask with [`shortmess`](crate::option::shortmess), which also honours
    /// [`ABBREVIATIONS`](Self::ABBREVIATIONS).
    pub struct ShmFlag;

    /// `r`: "readonly".
    const RO = b'r';
    /// `m`: "modified".
    const MOD = b'm';
    /// `l`: "L" instead of "lines".
    const LINES = b'l';
    /// `w`: `[w]` instead of "written".
    const WRI = b'w';
    /// `a`: shorten all of [`RO`](Self::RO), [`MOD`](Self::MOD),
    /// [`LINES`](Self::LINES) and [`WRI`](Self::WRI), and nothing else.
    const ABBREVIATIONS = b'a';
    /// `W`: do not say "written" at all.
    const WRITE = b'W';
    /// `t`: truncate file messages.
    const TRUNC = b't';
    /// `T`: truncate all messages.
    const TRUNCALL = b'T';
    /// `o`: overwrite file messages.
    const OVER = b'o';
    /// `O`: overwrite more messages.
    const OVERALL = b'O';
    /// `s`: no "search hit BOTTOM" messages.
    const SEARCH = b's';
    /// `A`: no ATTENTION messages.
    const ATTENTION = b'A';
    /// `I`: no intro message.
    const INTRO = b'I';
    /// `c`: no completion menu messages.
    const COMPLETIONMENU = b'c';
    /// `C`: no completion scanning messages.
    const COMPLETIONSCAN = b'C';
    /// `q`: no "recording" message.
    const RECORDING = b'q';
    /// `F`: no file info messages.
    const FILEINFO = b'F';
    /// `S`: no search count, the `[1/10]` indicator.
    const SEARCHCOUNT = b'S';
    /// `u`: no undo/redo messages.
    const UNDO = b'u';
}

crate::char_flags! {
    /// A letter of `'formatoptions'` — how automatic formatting behaves.
    /// Ask with [`has_format_option`](crate::textformat::has_format_option),
    /// which reads the *buffer's* value and answers no under `'paste'`.
    pub struct FoFlag;

    /// `t`: wrap text at `'textwidth'`.
    const WRAP = b't';
    /// `c`: wrap comments at `'textwidth'`, inserting the leader.
    const WRAP_COMS = b'c';
    /// `r`: insert the comment leader after hitting `<CR>`.
    const RET_COMS = b'r';
    /// `o`: insert the comment leader after `o` or `O`.
    const OPEN_COMS = b'o';
    /// `/`: with `o`, do not insert the leader for a trailing `//` comment.
    const NO_OPEN_COMS = b'/';
    /// `q`: `gq` formats comments too.
    const Q_COMS = b'q';
    /// `n`: recognise numbered lists when formatting.
    const Q_NUMBER = b'n';
    /// `2`: the second line of a paragraph gives the indent.
    const Q_SECOND = b'2';
    /// `v`: Vi-compatible wrapping — only on blanks typed this insert.
    const INS_VI = b'v';
    /// `l`: a line already longer than `'textwidth'` is not wrapped.
    const INS_LONG = b'l';
    /// `b`: wrap only on a blank at or before `'textwidth'`.
    const INS_BLANK = b'b';
    /// `m`: break before and after a multi-byte character.
    const MBYTE_BREAK = b'm';
    /// `M`: no space before or after a multi-byte character when joining.
    const MBYTE_JOIN = b'M';
    /// `B`: no space between two multi-byte characters when joining.
    const MBYTE_JOIN2 = b'B';
    /// `1`: do not break a line after a one-letter word.
    const ONE_LETTER = b'1';
    /// `w`: trailing white space continues the paragraph.
    const WHITE_PAR = b'w';
    /// `a`: reformat the paragraph on every change.
    const AUTO = b'a';
    /// `]`: respect `'textwidth'` rigorously.
    const RIGOROUS_TW = b']';
    /// `j`: remove comment leaders when joining lines.
    const REMOVE_COMS = b'j';
    /// `p`: do not break a single space after a period.
    const PERIOD_ABBR = b'p';
}

crate::char_flags! {
    /// A letter of `'backspace'` — what `<BS>` may erase in Insert mode.
    /// Ask with [`can_bs`](crate::option::can_bs).
    ///
    /// [`NOSTOP`](Self::NOSTOP) behaves exactly like [`START`](Self::START)
    /// except that it does not stop at the start of the insert point, so
    /// `can_bs(START)` deliberately answers yes for either letter.
    pub struct BsFlag;

    /// `i`: erase autoindent.
    const INDENT = b'i';
    /// `l`: erase past the start of the line.
    const EOL = b'l';
    /// `s`: erase past the start of the insert point.
    const START = b's';
    /// `p`: [`START`](Self::START), without stopping at the insert point.
    const NOSTOP = b'p';
}

/// The fixed value of `'maxcombine'`: the most composing characters that can
/// follow a base character.
pub const MAX_MCO: ::core::ffi::c_int = unicode::MAX_MCO;

/// No value at all -- the option is not set here.
pub const OPT_VAL_TYPE_NIL: OptValType = -1;

/// A `'boolean'` option's value.
pub const OPT_VAL_TYPE_BOOLEAN: OptValType = 0;

/// A `'number'` option's value.
pub const OPT_VAL_TYPE_NUMBER: OptValType = 1;

/// A `'string'` option's value.
pub const OPT_VAL_TYPE_STRING: OptValType = 2;

/// A Lua function: what a callback option set from Lua holds. No row
/// declares it.
pub(crate) const OPT_VAL_TYPE_LUA: OptValType = 3;

pub type OptIndex = ::core::ffi::c_int;
