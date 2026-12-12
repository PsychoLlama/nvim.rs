//! The text a Visual selection covers: `getregion()` and
//! `getregionpos()`.
#![forbid(unsafe_code)]

use crate::buffer::find_buf;
use crate::charset::getdigits_int_at;
use crate::eval::funcs::builtin::EvalFuncData;
use crate::eval::list2fpos;
use crate::eval::typval::{
    NumBuf, dict_get_bool, tv_check_for_list_arg, tv_check_for_opt_dict_arg, tv_list_alloc,
    tv_list_alloc_ret,
};
use crate::memline::{Lines, ml_get_buf_len};
use crate::memory::ThinCString;
use crate::message_fmt::{emsg_text, msg_cstr};
use crate::normal::defs::MotionType;
use crate::ops::{
    Region, block_def, charwise_block_def, getregionpos_line, getregionpos_prep, text_start,
};
use crate::option::vars::P_SEL;
use crate::register::defs::BlockDef;
use crate::state::mode::VIRTUAL_OP;
use crate::state::virtual_active;
use crate::tr;
use crate::types::Handle;
use crate::types::{ColNr, LIST_LEN_MAY_KNOW, LineNr, Pos, TypVal, VAR_DICT, VarNumber};
use core::ffi::{CStr, c_int};

use crate::ascii::CTRL_V;
use crate::winlayer::{Buf, Win};

/// Restores `CURBUF` and 'virtualedit' when the builtin returns.
///
/// Both entry points move the current buffer to the one the positions name
/// so that the line accessors answer for it, and both must put it back
/// however they leave.
#[derive(Debug)]
struct BufferSwap {
    buf: Buf,
    virtual_op: Option<bool>,
}

impl BufferSwap {
    fn save() -> Self {
        BufferSwap {
            buf: Buf::current(),
            virtual_op: VIRTUAL_OP.get(),
        }
    }
}

impl Drop for BufferSwap {
    fn drop(&mut self) {
        self.buf.make_current();
        // `curwin` is live for the whole of a builtin call.
        Win::current().set_w_buffer(self.buf);
        VIRTUAL_OP.set(self.virtual_op);
    }
}

/// Why the two positions name no region.
#[derive(Debug, thiserror::Error)]
enum Unresolved {
    /// An argument check said why.
    #[error("refused, already said")]
    Said,
    /// The positions do not parse, or name two buffers: upstream answers
    /// the empty list without a word.
    #[error("refused without a message")]
    Quiet,
    /// The buffer the positions name has no lines loaded.
    #[error("{}", tr!("E681: Buffer is not loaded"))]
    NotLoaded,
    /// The `type` option names no motion.
    #[error("{}", region_type_refused(.0))]
    Type(ThinCString),
    /// A corner's line is outside the buffer.
    #[error("{}", tr!("E966: Invalid line number: {}", .0))]
    Line(LineNr),
    /// A corner's column is outside its line.
    #[error("{}", tr!("E964: Invalid column number: {}", .0))]
    Column(ColNr),
}

#[cfg(not(randomized_layout))]
const _: () = assert!(size_of::<Unresolved>() <= 16);

impl Unresolved {
    /// Say the refusal, unless it was said or is upstream's silent one.
    #[cold]
    fn report(self) {
        if !matches!(self, Unresolved::Said | Unresolved::Quiet) {
            emsg_text(self.to_string());
        }
    }
}

/// `E475` for the `type` option, with the `{arg0}` its msgid was written with.
fn region_type_refused(spec: &ThinCString) -> String {
    let (arg0, spec) = (msg_cstr(c"type"), msg_cstr(spec.as_cstr()));
    tr!("E475: Invalid value for argument {arg0}: {spec}")
}

/// Resolve `getregion()`'s and `getregionpos()`'s shared arguments, leaving
/// the current buffer pointed at the one the positions name.
fn resolve(args: &[TypVal], result: &mut TypVal) -> Result<Region, Unresolved> {
    let mut numbuf = NumBuf::new();
    // Every line accessor below runs against `findbuf`, which is made
    // current before it is read from.
    tv_list_alloc_ret(result, LIST_LEN_MAY_KNOW as isize);
    if tv_check_for_list_arg(args, 0).is_err()
        || tv_check_for_list_arg(args, 1).is_err()
        || tv_check_for_opt_dict_arg(args, 2).is_err()
    {
        return Err(Unresolved::Said);
    }
    let (mut p1, mut p2) = (Pos::NOWHERE, Pos::NOWHERE);
    let (mut fnum1, mut fnum2) = (-1, -1);
    // The second is only read when the first parsed, as upstream's
    // short-circuit has it.
    if list2fpos(&args[0], &mut p1, Some(&mut fnum1), None, false).is_err()
        || list2fpos(&args[1], &mut p2, Some(&mut fnum2), None, false).is_err()
        || fnum1 != fnum2
    {
        return Err(Unresolved::Quiet);
    }

    // 'selection' decides the default exclusivity; an option dict may
    // override it and may name the region type.
    let opts =
        (args.get(2).is_some_and(|arg| arg.v_type() == VAR_DICT)).then(|| args[2].dict_ref());
    let exclusive_by_default = P_SEL.first_byte() == b'e';
    let (is_select_exclusive, spec) = match &opts {
        Some(d) => (
            dict_get_bool(
                d.as_deref(),
                b"exclusive",
                c_int::from(exclusive_by_default),
            ) != 0,
            numbuf.dict_string(d.as_deref(), b"type"),
        ),
        None => (exclusive_by_default, None),
    };
    let (region_type, block_width) = parse_type(spec.unwrap_or(c"v"))?;

    let findbuf = if fnum1 != 0 {
        find_buf(Handle::from_number(fnum1))
    } else {
        Buf::current_or_none()
    };
    let loaded = findbuf.filter(|b| b.ml().ml_mfp.is_some());
    let Some(findbuf) = loaded else {
        return Err(Unresolved::NotLoaded);
    };
    check_corner(findbuf, &mut p1)?;
    check_corner(findbuf, &mut p2)?;

    findbuf.make_current();
    Win::current().set_w_buffer(findbuf);
    VIRTUAL_OP.set(Some(virtual_active(Win::current())));

    // Columns are one-based on the way in and zero-based from here.
    p1.col -= 1;
    p2.col -= 1;
    Ok(getregionpos_prep(
        p1,
        p2,
        region_type,
        is_select_exclusive,
        block_width,
    ))
}

/// The `type` option: "v", "V", or CTRL-V optionally followed by a width.
fn parse_type(spec: &CStr) -> Result<(MotionType, c_int), Unresolved> {
    let bad = || Err(Unresolved::Type(ThinCString::from_cstr(spec)));
    match spec.to_bytes() {
        b"v" => Ok((MotionType::CharWise, 0)),
        b"V" => Ok((MotionType::LineWise, 0)),
        [CTRL_V, rest @ ..] => {
            // A bare CTRL-V means "as wide as the corners"; a width
            // must be a positive number and nothing else.
            if rest.is_empty() {
                return Ok((MotionType::BlockWise, 0));
            }
            let (width, past) = getdigits_int_at(spec.to_bytes(), 1, false, 0);
            if width <= 0 || past != spec.to_bytes().len() {
                return bad();
            }
            Ok((MotionType::BlockWise, width))
        }
        _ => bad(),
    }
}

/// Validate one corner against the buffer, resolving `MAXCOL` to the end of
/// its line.
fn check_corner(buffer: Buf, p: &mut Pos) -> Result<(), Unresolved> {
    if p.lnum < LineNr::ONE || p.lnum > buffer.line_count() {
        return Err(Unresolved::Line(p.lnum));
    }
    let len = ml_get_buf_len(buffer, p.lnum);
    if p.col == ColNr::MAX {
        p.col = len + 1;
    } else if p.col < ColNr::new(1) || p.col > len + 1 {
        return Err(Unresolved::Column(p.col));
    }
    Ok(())
}

/// The text a block description of `line` covers: its leading pad, its
/// bytes, then its trailing pad. The pads are what a blockwise selection
/// through a tab or a wide character turns into.
fn block_def2str(bd: &BlockDef, line: &[u8]) -> ThinCString {
    let pad = |n: c_int| core::iter::repeat_n(b' ', usize::try_from(n).unwrap_or(0));
    let at = text_start(bd, line);
    // A charwise block's first line counts its terminator, which copying
    // the C string stopped at.
    let text = &line[at..];
    let text = &text[..usize::try_from(bd.textlen).unwrap_or(0).min(text.len())];
    let mut bytes = Vec::with_capacity(text.len() + 1);
    bytes.extend(pad(bd.startspaces));
    bytes.extend_from_slice(text);
    bytes.extend(pad(bd.endspaces));
    ThinCString::from_vec(bytes)
}

/// `getregion({pos1}, {pos2} [, {opts}])` — the selected text, one String
/// per line.
pub fn f_getregion(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let _swap = BufferSwap::save();
    let Ok(r) = resolve(args, result).map_err(Unresolved::report) else {
        return;
    };
    for lnum in r.p1.lnum.through(r.p2.lnum) {
        let bd = if r.region_type == MotionType::BlockWise {
            Some(block_def(&r.op, lnum))
        } else if r.region_type == MotionType::LineWise || (r.p1.lnum < lnum && lnum < r.p2.lnum) {
            // A whole line: either the region is linewise, or this is
            // an interior line of a charwise region.
            None
        } else {
            Some(charwise_block_def(r.p1, r.p2, lnum, r.inclusive))
        };
        let mut lines = Lines::current();
        let line = lines.line(lnum);
        let text = match bd {
            Some(bd) => block_def2str(&bd, &line),
            None => ThinCString::from_bytes(&line),
        };
        drop(line);
        let mut list = result.list_mut().expect("the list `resolve` allocated");
        list.push(TypVal::string(Some(text)));
    }
}

/// `getregionpos({pos1}, {pos2} [, {opts}])` — the selection as a pair of
/// positions per line.
pub fn f_getregionpos(args: &[TypVal], result: &mut TypVal, _fptr: EvalFuncData) {
    let _swap = BufferSwap::save();
    let Ok(r) = resolve(args, result).map_err(Unresolved::report) else {
        return;
    };
    // Whether a position may sit one past the end of its line.
    let opts = args.get(2).filter(|arg| arg.v_type() == VAR_DICT);
    let opt =
        |key: &[u8]| opts.is_some_and(|arg| dict_get_bool(arg.dict_ref().as_deref(), key, 0) != 0);
    let allow_eol = opt(b"eol");

    if opt(b"bounds") {
        // Only the outer bounds are wanted: the lines between do not move
        // them, so they are not visited.
        let (start, mut end) = getregionpos_line(&r, r.p1.lnum, allow_eol);
        if r.p2.lnum != r.p1.lnum {
            end = getregionpos_line(&r, r.p2.lnum, allow_eol).1;
        }
        add_regionpos_range(result, start, end);
        return;
    }
    for lnum in r.p1.lnum.through(r.p2.lnum) {
        let (ret_p1, ret_p2) = getregionpos_line(&r, lnum, allow_eol);
        add_regionpos_range(result, ret_p1, ret_p2);
    }
}

/// Append one line's `[[bufnr, lnum, col, off], [bufnr, lnum, col, off]]`.
/// `result` holds the list being built, and `CURBUF` is the region's own
/// buffer -- the caller's `BufferSwap` has already put it there.
fn add_regionpos_range(result: &mut TypVal, p1: Pos, p2: Pos) {
    let pair = tv_list_alloc(2);
    for p in [p1, p2] {
        let pos = tv_list_alloc(4);
        let mut l = pos.edit();
        l.push_number(VarNumber::from(Buf::current().handle().get()));
        l.push_number(i64::from(p.lnum));
        l.push_number(i64::from(p.col));
        l.push_number(VarNumber::from(p.coladd));
        drop(l);
        pair.edit().push_list(Some(pos));
    }
    let mut list = result.list_mut().expect("the list `resolve` allocated");
    list.push_list(Some(pair));
}
