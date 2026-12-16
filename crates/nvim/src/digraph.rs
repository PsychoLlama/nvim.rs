//! Digraphs in the editor: CTRL-K input, the `:digraphs` command and the
//! `digraph_get()`/`digraph_set()` family of functions. What a pair stands for
//! is [`::digraph`]'s.

#![forbid(unsafe_code)]

use crate::charset::char2cells;
use crate::cstr;
use crate::eval::funcs::builtin::EvalFuncData;
use crate::eval::typval::{
    NumBuf, list_items, list_iter, list_len, tv_check_for_opt_bool_arg, tv_get_bool, tv_list_alloc,
    tv_list_alloc_ret,
};
use crate::ex_getln::putcmdline;
use crate::ex_getln::state::CMDLINE_STAR;
use crate::global_cell::GlobalCell;
use crate::guard::Keys;
use crate::highlight_group::{HLF_8, HLF_CM};
use crate::input::plain_vgetc;
use crate::input::state::GOT_INT;
use crate::mbyte::{Codepoint, char_at, char_len, encode_char, utf_iscomposing_first};
use crate::memory::ThinCString;
use crate::message::msg_put_ascii;
use crate::message::state::MSG_COL;
use crate::message::{msg_advance, msg_display, msg_ext_set_kind};
use crate::message_fmt::emsg_text;
use crate::normal::add_to_showcmd;
use crate::option::vars::p_dg;
use crate::os::input::fast_breakcheck;
use crate::types::Key;
use crate::types::{BoolVarValue, Failed, List, TypVal, VAR_LIST};
use crate::ui::state::COLUMNS;
use ::digraph::{Backspaced, Definitions, Digraph, Digraphs, Refused, block_starting, pair};
use core::ffi::{CStr, c_int};
use i18n::gettext;
use i18n::tr;

const K_BOOL_VAR_FALSE: BoolVarValue = 0;
const K_BOOL_VAR_TRUE: BoolVarValue = 1;

/// Why a digraph could not be defined, and the message that says so --
/// upstream's texts. Reported once, by `:digraphs` or the builtin.
#[derive(Debug, thiserror::Error)]
pub(crate) enum DigraphError {
    /// What was given for the pair, decoded lossily as upstream's `%s`
    /// showed it -- `[NULL]` for a value that is not a string.
    #[error("{}", tr!("E1214: Digraph must be just two characters: {}", String::from_utf8_lossy(.0.as_bytes())))]
    NotTwoChars(ThinCString),
    #[error("{}", tr!("E104: Escape not allowed in digraph"))]
    Escape,
    #[error("{}", tr!("E39: Number expected"))]
    NumberExpected,
    /// What was given for the result, which is not one character.
    #[error("{}", tr!("E1215: Digraph must be one character: {}", String::from_utf8_lossy(.0.as_bytes())))]
    NotOneChar(ThinCString),
    #[error("{}", tr!("E1216: digraph_setlist() argument must be a list of lists with two items"))]
    NotAListOfPairs,
    /// A string argument that did not read as one: its message is out.
    #[error(transparent)]
    Reported(#[from] Failed),
}

// Two words, so a `Result` carrying one is no wider than it has to be.
#[cfg(not(randomized_layout))]
const _: () = assert!(size_of::<DigraphError>() <= 16);

impl DigraphError {
    /// Why `chars` was refused as the characters of a digraph.
    fn of(refused: Refused, chars: &[u8]) -> Self {
        match refused {
            Refused::NotAPair => Self::NotTwoChars(chars.into()),
            Refused::Alone(char1) => {
                let mut msg = [0u8; 7];
                let len = encode_char(char1, &mut msg);
                Self::NotTwoChars(msg[..len].into())
            }
            Refused::Escape => Self::Escape,
            Refused::NumberExpected => Self::NumberExpected,
        }
    }

    /// Puts the message out, unless it is already out.
    pub(crate) fn report(&self) {
        if !matches!(self, Self::Reported(_)) {
            emsg_text(self.to_string());
        }
    }
}

/// Every digraph there is.
static DIGRAPHS: GlobalCell<Digraphs> = GlobalCell::new(Digraphs::new());

/// How far the user is into typing `{char1} <BS> {char2}`.
static TYPING: GlobalCell<Backspaced> = GlobalCell::new(Backspaced::new());

/// Get the digraph for `char1` and `char2`, in either order. The answer is
/// `char2` when there is none, and when either is a special key.
pub fn digraph_get(char1: Key, char2: Key, meta_char: bool) -> Key {
    DIGRAPHS.with(|digraphs| digraphs.typed_keys(char1, char2, meta_char))
}

/// Forget a half-typed 'digraph' char1-BS-char2 sequence, as entering Insert
/// mode does.
pub(crate) fn reset_digraph() {
    TYPING.set(Backspaced::new());
}

/// Handle typed characters for the 'digraph' option: entering
/// char1-BS-char2 produces the digraph.
pub fn do_digraph(c: Key) -> Key {
    if p_dg() {
        TYPING.with_mut(|typing| DIGRAPHS.with(|digraphs| typing.typed(c, digraphs)))
    } else {
        TYPING.with_mut(|typing| typing.typed_plain(c));
        c
    }
}

/// Find a digraph that produces `val`, preferring user-defined ones.
/// Returns the two characters NUL-terminated, ready for `%s`.
pub fn get_digraph_for_char(val: Codepoint) -> Option<[u8; 3]> {
    DIGRAPHS
        .with(|digraphs| digraphs.standing_for(val))
        .map(|d| [d.char1, d.char2, 0])
}

/// Read the two characters of a digraph from the user (after CTRL-K, or
/// CTRL-R CTRL-K on the cmdline) and return the resulting character.
/// Returns NUL when ESC cancels the sequence.
pub fn get_digraph(cmdline: bool) -> Key {
    let raw_key = Keys::unmapped_with_codes();
    let c = plain_vgetc();
    drop(raw_key);
    if c == Key::ESC {
        // Special keys or ESC cancel CTRL-K.
        return Key::NUL;
    }
    if c.is_special() {
        return c;
    }
    if cmdline {
        if let Some(byte) = c.as_byte().filter(|&b| b < 128)
            && char2cells(Codepoint::from(byte)) == 1
            && CMDLINE_STAR.get() == 0
        {
            putcmdline(byte.cast_signed(), true);
        }
    } else {
        add_to_showcmd(c);
    }
    let raw_key = Keys::unmapped_with_codes();
    let cc = plain_vgetc();
    drop(raw_key);
    if cc != Key::ESC {
        return digraph_get(c, cc, true);
    }
    Key::NUL
}

/// Add digraphs from a `:digraph {char1}{char2} {number} ...` argument, up to
/// the first that is refused.
pub fn putdigraph(s: &[u8]) {
    for definition in Definitions::new(s) {
        match definition {
            Ok(d) => DIGRAPHS.with_mut(|digraphs| {
                digraphs.define(d.char1.into(), d.char2.into(), d.result);
            }),
            Err(refused) => DigraphError::of(refused, s).report(),
        }
    }
}

/// NUL-terminate `bytes` and print them with `msg_display`.
fn outtrans(bytes: &[u8], hl_id: c_int) {
    let mut buf = [0u8; 32];
    buf[..bytes.len()].copy_from_slice(bytes);
    // `bytes` is always shorter than `buf`, so it is terminated.
    msg_display(cstr::in_bytes(&buf), hl_id, false);
}

fn digraph_header(name: &'static CStr) {
    if MSG_COL.get() > 0 {
        newline();
    }
    msg_display(gettext(name), HLF_CM, false);
    newline();
}

/// `msg_putchar('\n')`: end the current message line.
fn newline() {
    msg_put_ascii(b'\n');
}

/// Print one digraph. With `previous`, print a section header when this
/// digraph starts a new Unicode block (`:digraphs!`).
fn printdigraph(dp: &Digraph, previous: Option<&mut Codepoint>) {
    const LIST_WIDTH: c_int = 13;
    let result = dp.result;
    if result.is_nul() {
        return;
    }
    if let Some(previous) = previous {
        if let Some(header) = block_starting(*previous, result) {
            digraph_header(header);
        }
        *previous = result;
    }
    if MSG_COL.get() > COLUMNS.get() - LIST_WIDTH {
        newline();
    }
    if MSG_COL.get() % LIST_WIDTH != 0 {
        msg_advance((MSG_COL.get() / LIST_WIDTH + 1) * LIST_WIDTH);
    }
    outtrans(&[dp.char1, dp.char2, b' '], 0);
    let mut buf = [0u8; 12];
    let mut len = 0;
    // buf has room for the longest UTF-8 sequence plus the leading space.
    if utf_iscomposing_first(result) {
        buf[0] = b' ';
        len = 1;
    }
    // `buf` has room for the longest sequence after the space.
    len += encode_char(result, &mut buf[len..]);
    outtrans(&buf[..len], HLF_8);
    let mut num = Vec::with_capacity(8);
    if char2cells(result) == 1 {
        num.push(b' ');
    }
    num.extend_from_slice(format!(" {:3}", result.get()).as_bytes());
    outtrans(&num, 0);
}

/// `:digraphs[!]` — list the active digraphs, with `use_headers` grouping
/// them under Unicode block headers.
pub fn listdigraphs(use_headers: bool) {
    msg_ext_set_kind(c"list_cmd");
    newline();
    // Printing reaches code that can define digraphs, so the list is a copy.
    let defaults: Vec<Digraph> = DIGRAPHS.with(|digraphs| digraphs.defaults().collect());
    let mut previous = Codepoint::NUL;
    for dp in &defaults {
        if GOT_INT.get() {
            break;
        }
        printdigraph(dp, use_headers.then_some(&mut previous));
        fast_breakcheck();
    }
    let custom = DIGRAPHS.with(|digraphs| digraphs.custom().to_vec());
    for (i, dp) in custom.iter().enumerate() {
        if GOT_INT.get() {
            break;
        }
        if i == 0 && use_headers {
            digraph_header(c"Custom");
        }
        printdigraph(dp, None);
        fast_breakcheck();
    }
}

/// Append `[chars, result]` to the `digraph_getlist()` result.
fn getlist_append_pair(dp: &Digraph, list: &mut List) {
    let chars = [dp.char1, dp.char2, 0];
    let mut buf = [0u8; 7];
    encode_char(dp.result, &mut buf);
    let pair = tv_list_alloc(2);
    pair.edit().push_str(Some(cstr::in_bytes(&chars)));
    pair.edit().push_str(Some(cstr::in_bytes(&buf)));
    list.push_list(Some(pair));
}

/// Build the `digraph_getlist()` result: user digraphs, plus the effective
/// defaults when `list_all` is given.
fn digraph_getlist_common(list_all: bool, result: &mut TypVal) {
    let digraphs = DIGRAPHS.with(|digraphs| {
        let defaults = digraphs.defaults().filter(|_| list_all);
        defaults
            .chain(digraphs.custom().iter().copied())
            .collect::<Vec<Digraph>>()
    });
    let capacity = isize::try_from(digraphs.len()).expect("a short table");
    let mut list = tv_list_alloc_ret(result, capacity);
    for dp in &digraphs {
        getlist_append_pair(dp, &mut list);
    }
}

/// The string value of `arg`, `None` when the typval is not one (which is
/// where `tv_get_string_buf_chk` reports its own error).
fn tv_string<'a>(arg: &'a TypVal, buf: &'a mut NumBuf) -> Option<&'a [u8]> {
    buf.string_chk(arg).ok().map(CStr::to_bytes)
}

/// The two digraph characters of `chars`. Not a string reads as "[NULL]" in
/// the message, which is what the C `%s` format path printed.
fn digraph_chars(chars: Option<&[u8]>) -> Result<(Codepoint, Codepoint), DigraphError> {
    let refused = match chars {
        Some(chars) => match pair(chars) {
            Ok(pair) => return Ok(pair),
            Err(refused) => refused,
        },
        None => Refused::NotAPair,
    };
    Err(DigraphError::of(refused, chars.unwrap_or(b"[NULL]")))
}

/// Shared body of `digraph_set()` and `digraph_setlist()`. The digraph
/// argument is only read once the characters check out, so a bad pair
/// reports its own error and nothing else.
fn digraph_set_common(argchars: &TypVal, argdigraph: &TypVal) -> Result<(), DigraphError> {
    let mut buf_chars = NumBuf::new();
    let chars = tv_string(argchars, &mut buf_chars);
    let (char1, char2) = digraph_chars(chars)?;
    let mut buf_digraph = NumBuf::new();
    let digraph = tv_string(argdigraph, &mut buf_digraph).ok_or(Failed)?;
    let n = if digraph.is_empty() {
        Codepoint::NUL
    } else if char_len(digraph) == digraph.len() {
        char_at(digraph)
    } else {
        return Err(DigraphError::NotOneChar(digraph.into()));
    };
    DIGRAPHS.with_mut(|digraphs| digraphs.define(char1, char2, n));
    Ok(())
}

/// A builtin's `v:true`, or its refusal reported and `v:false`.
fn set_or_report(set: Result<(), DigraphError>) -> bool {
    set.inspect_err(DigraphError::report).is_ok()
}

/// Store a `v:true`/`v:false` result.
fn set_bool_ret(result: &mut TypVal, value: bool) {
    result.write_boolean(if value {
        K_BOOL_VAR_TRUE
    } else {
        K_BOOL_VAR_FALSE
    });
}

/// `digraph_get()`.
pub fn f_digraph_get(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let mut numbuf = NumBuf::new();
    result.write_string(None);
    let Some(bytes) = numbuf.bytes_chk(&args[0]) else {
        return;
    };
    if bytes.len() != 2 {
        DigraphError::NotTwoChars(bytes.into()).report();
        return;
    }
    // The chars go through `char` in C, so a byte past ASCII arrived
    // negative, as a special key, which no digraph has: the answer is the
    // second byte as it stands.
    let mut buf = [bytes[1], 0, 0, 0, 0, 0, 0];
    let mut len = 1;
    if bytes.is_ascii() {
        len = encode_char(
            DIGRAPHS.with(|d| d.typed(bytes[0].into(), bytes[1].into(), false)),
            &mut buf,
        );
    }
    result.write_string(Some(ThinCString::from_bytes(&buf[..len])));
}

/// `digraph_getlist()`.
pub fn f_digraph_getlist(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    if tv_check_for_opt_bool_arg(args, 0).is_err() {
        return;
    }
    let list_all = !args.is_empty() && tv_get_bool(&args[0]) != 0;
    digraph_getlist_common(list_all, result);
}

/// `digraph_set()`.
pub fn f_digraph_set(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let set = digraph_set_common(&args[0], &args[1]);
    set_bool_ret(result, set_or_report(set));
}

/// `digraph_setlist()`.
pub fn f_digraph_setlist(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let set = digraph_setlist_common(&args[0]);
    set_bool_ret(result, set_or_report(set));
}

/// Body of `digraph_setlist()`: the argument must be a list of two-item
/// `[chars, digraph]` lists. Stops at the first bad entry, keeping the
/// digraphs registered before it.
fn digraph_setlist_common(arg: &TypVal) -> Result<(), DigraphError> {
    if arg.v_type() != VAR_LIST {
        return Err(DigraphError::NotAListOfPairs);
    }
    let Some(pl) = arg.list_ref() else {
        return Ok(());
    };
    // `digraph_set_common` does not touch the list it is reading from.
    for pli in list_iter(Some(&pl)) {
        if pli.li_tv.list_ref().is_none() || list_len(pli.li_tv.list_ref().as_deref()) != 2 {
            return Err(DigraphError::NotAListOfPairs);
        }
        let pair_list = pli.li_tv.list_ref();
        let pair = list_items(pair_list.as_deref());
        digraph_set_common(&pair[0].li_tv, &pair[1].li_tv)?;
        drop(pair_list);
    }
    Ok(())
}
