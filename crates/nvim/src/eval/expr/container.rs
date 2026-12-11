//! List and dict literals, including the `#{}` form.

#![forbid(unsafe_code)]

use crate::eval::Parsed;
use crate::eval::typval::TV_INITIAL_VALUE;
use crate::global_cell::GlobalCell;
use crate::memory::ThinCString;
use crate::message_fmt::msg_bytes;
use crate::semsg;

use crate::eval::typval::{NumBuf, dict_find, tv_clear, tv_dict_alloc, tv_list_alloc};
use crate::eval::{Cursor, eval1};
use crate::os::libc::ptrdiff_t;
use crate::types::{Failed, LIST_LEN_SHOULD_KNOW, TypVal};

/// `[a, b, c]`, with the cursor on the `[`.
pub(crate) fn eval_list(
    cursor: &mut Cursor<'_>,
    result: &mut TypVal,
    evaluate: bool,
) -> Result<(), Failed> {
    // The one reference to the list being built. A path that gives up
    // drops it, which is what upstream's `list_free` on a list still at
    // refcount zero was.
    let mut held = evaluate.then(|| tv_list_alloc(LIST_LEN_SHOULD_KNOW as ptrdiff_t));
    cursor.bump(1);
    cursor.skip_white();

    items(cursor, Literal::List, |cursor| {
        let mut tv = TV_INITIAL_VALUE;
        eval1(cursor, &mut tv, evaluate)?;
        if let Some(list) = held.as_mut() {
            list.edit().push(tv);
        }
        Ok(())
    })?;
    result.write_list(held);
    Ok(())
}

/// The bare word a `#{}` literal uses as a key: letters, digits, `_` and `-`.
pub(crate) fn get_literal_key(cursor: &mut Cursor<'_>, tv: &mut TypVal) -> Result<(), Failed> {
    let is_key_char = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    let rest = cursor.rest();
    let len = rest.iter().take_while(|&&b| is_key_char(b)).count();
    if len == 0 {
        return Err(Failed);
    }
    tv.write_string(Some(ThinCString::from_bytes(&rest[..len])));
    cursor.bump(len);
    cursor.skip_white();
    Ok(())
}

/// How deep the curly-braces check below is nested: a `{` inside the
/// expression it test-parses runs the check again.
static CURLY_CHECK_DEPTH: GlobalCell<u32> = GlobalCell::new(0);

/// `{k: v}` and, with `literal` set, `#{k: v}`.
///
/// Answers [`Parsed::NotThis`] when the `{` opened a curly-braces name rather than a
/// dictionary, which the caller then re-reads as a name.
pub(crate) fn eval_dict(
    cursor: &mut Cursor<'_>,
    result: &mut TypVal,
    evaluate: bool,
    literal: bool,
) -> Result<Parsed, Failed> {
    let mut tv = TV_INITIAL_VALUE;
    let mut buf = NumBuf::new();

    // Is this `{expr}` rather than a Dict? It has to be decided without
    // evaluating, or a function in it would be called twice. `{}` is an
    // empty Dict and `#{abc}` is never a curly-braces name.
    let mut curly = Cursor::new(cursor.text());
    curly.bump(cursor.offset() + 1);
    curly.skip_white();
    if curly.byte() != b'}' && !literal {
        // Inside an outer check, a failed check is not re-parsed as a Dict:
        // the outer one reports the error. Otherwise each level of unclosed
        // `{` doubled the work (vim 9.2.1407).
        let nested = CURLY_CHECK_DEPTH.get() > 0;
        CURLY_CHECK_DEPTH.set(CURLY_CHECK_DEPTH.get() + 1);
        let checked = eval1(&mut curly, &mut tv, false);
        CURLY_CHECK_DEPTH.set(CURLY_CHECK_DEPTH.get() - 1);
        if checked.is_err() && nested {
            return Err(Failed);
        }
        if checked.is_ok() && {
            curly.skip_white();
            curly.byte() == b'}'
        } {
            return Ok(Parsed::NotThis);
        }
    }

    // The one reference to the dictionary being built. A path that gives
    // up drops it, which is what upstream's `tv_dict_free` on a dictionary
    // still at refcount zero was.
    let mut held = evaluate.then(tv_dict_alloc);
    let mut tvkey = TV_INITIAL_VALUE;
    tv = TV_INITIAL_VALUE;
    cursor.bump(1);
    cursor.skip_white();

    items(cursor, Literal::Dict, |cursor| {
        if literal {
            get_literal_key(cursor, &mut tvkey)?;
        } else {
            eval1(cursor, &mut tvkey, evaluate)?;
        }
        if cursor.byte() != b':' {
            let at = msg_bytes(cursor.rest());
            semsg!("E720: Missing colon in Dictionary: {at}");
            tv_clear(&mut tvkey);
            return Err(Failed);
        }

        // The key borrows `buf`, so it must not outlive this pass.
        let mut key: &[u8] = b"";
        if evaluate {
            let Ok(text) = buf.string_chk(&tvkey) else {
                tv_clear(&mut tvkey);
                return Err(Failed);
            };
            key = text.to_bytes();
        }
        cursor.bump(1);
        cursor.skip_white();
        if eval1(cursor, &mut tv, evaluate).is_err() {
            tv_clear(&mut tvkey);
            return Err(Failed);
        }
        if let Some(dict) = held.as_mut() {
            if dict_find(Some(&dict.read()), key).is_some() {
                let key = msg_bytes(key);
                semsg!("E721: Duplicate key in Dictionary: \"{key}\"");
                tv_clear(&mut tvkey);
                tv_clear(&mut tv);
                return Err(Failed);
            }
            let _ = dict.edit().add_value(key, tv.take());
        }
        tv_clear(&mut tvkey);
        Ok(())
    })?;
    result.write_dict(held);
    Ok(Parsed::Done)
}

/// `#{...}`, with the cursor on the `#`.
pub(crate) fn eval_lit_dict(
    cursor: &mut Cursor<'_>,
    result: &mut TypVal,
    evaluate: bool,
) -> Result<Parsed, Failed> {
    if cursor.at(1) != b'{' {
        return Ok(Parsed::NotThis);
    }
    cursor.bump(1);
    eval_dict(cursor, result, evaluate, true)
}

/// Which literal [`items`] is reading: what closes it, and how its two
/// errors are worded.
#[derive(Clone, Copy, Debug)]
enum Literal {
    List,
    Dict,
}

impl Literal {
    fn close(self) -> u8 {
        match self {
            Literal::List => b']',
            Literal::Dict => b'}',
        }
    }

    /// E696/E722, quoting the text from where the comma should be.
    fn missing_comma(self, rest: &[u8]) {
        let at = msg_bytes(rest);
        match self {
            Literal::List => semsg!("E696: Missing comma in List: {at}"),
            Literal::Dict => semsg!("E722: Missing comma in Dictionary: {at}"),
        };
    }

    /// E697/E723, quoting the text from where the bracket should be.
    fn missing_end(self, rest: &[u8]) {
        let at = msg_bytes(rest);
        match self {
            Literal::List => semsg!("E697: Missing end of List ']': {at}"),
            Literal::Dict => semsg!("E723: Missing end of Dictionary '}}': {at}"),
        };
    }
}

/// The comma-separated items of a list or dictionary literal, the cursor
/// just past its opening bracket and any white space: `item` reads one, and
/// this reads the commas between them (a trailing one is allowed) and the
/// closing bracket, leaving the cursor past the white space after it.
fn items(
    cursor: &mut Cursor<'_>,
    literal: Literal,
    mut item: impl FnMut(&mut Cursor<'_>) -> Result<(), Failed>,
) -> Result<(), Failed> {
    let close = literal.close();
    while cursor.byte() != close && cursor.byte() != b'\0' {
        item(cursor)?;
        let had_comma = cursor.byte() == b',';
        if had_comma {
            cursor.bump(1);
            cursor.skip_white();
        }
        if cursor.byte() == close {
            break;
        }
        // A trailing comma is allowed; a missing one is not.
        if !had_comma {
            literal.missing_comma(cursor.rest());
            return Err(Failed);
        }
    }
    if cursor.byte() != close {
        literal.missing_end(cursor.rest());
        return Err(Failed);
    }
    cursor.bump(1);
    cursor.skip_white();
    Ok(())
}
