//! Context: a snapshot of the whole editor state as one object.
//!
//! A [`Context`] holds four ShaDa-encoded msgpack blobs (registers, the
//! jumplist, the buffer list, global variables) plus an array of `:function`
//! definitions. `:function` bodies are captured by *executing* `func! {name}`
//! with output capture and restored by executing the text back — the same
//! round trip `nvim_get_context`/`nvim_load_context` expose.
//!
//! The dict form ([`ctx_to_dict`]/[`ctx_from_dict`]) is API surface: each
//! blob appears as an array of byte-strings (`readfile()` shape), and
//! [`array_to_string`] converts one back. Any change to that shape is a
//! change to what a saved context means, so it is fixed.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::api::keysets::KeyDict_exec_opts;
use crate::api::private::converter::object_into_vim;
use crate::api::private::helpers::{VIML_INTERNAL_CALL, string_to_array};
use crate::api::vimscript::exec_impl;
use crate::eval::encode::encode_vim_list_to_buf;
use crate::eval::userfunc::all_funcs;
use crate::ex_docmd::do_cmdline_cmd;
use crate::keycodes::K_SPECIAL;
use crate::mark::defs::FileMark;
use crate::register::defs::YankReg;
use crate::register::{NUM_SAVED_REGISTERS, get_y_register};
use crate::shada::{
    shada_encode_buflist, shada_encode_gvars, shada_encode_jumps, shada_encode_regs,
    shada_read_string,
};
use crate::types::DictBuilder;
use crate::types::{ApiDict, ApiString, Array, Error, KeyValuePair, Object, VAR_LIST};
use crate::types::{ColNr, Pos, VarNumber};
use crate::undo::node::VisualInfo;
use crate::winlayer::BufId;
use core::ffi::{CStr, c_int};

/// The `ContextTypeFlags` a `Context` can carry, one bit per section.
pub const CTX_FUNCS: c_int = 32;
pub const CTX_S_FUNCS: c_int = 16;
pub const CTX_G_VARS: c_int = 8;
pub const CTX_BUFS: c_int = 4;
pub const CTX_JUMPS: c_int = 2;
pub const CTX_REGS: c_int = 1;
/// The in-memory sections, never encoded (`context::cursor`): the cursor and
/// its curswant.
pub(crate) const CTX_CURSOR: c_int = 64;
/// The marks a command leaves: `'[ '] '.` and `'^`.
pub(crate) const CTX_MARKS: c_int = 128;
/// The Visual area: `'< '>` and `visualmode()`.
pub(crate) const CTX_VISUAL: c_int = 256;
/// The last Normal command's counts: `v:count`, `v:count1`, `v:prevcount`.
pub(crate) const CTX_COUNT: c_int = 512;
pub const SHA_DA_FORCEIT: c_int = 4;
pub const SHA_DA_WANT_INFO: c_int = 1;

/// `shada_read_string` flags for every restore: read the info sections,
/// overwrite what is already there, and leave the history alone (merging it
/// costs the whole history per read, and a context holds none).
const SHADA_RESTORE: c_int = SHA_DA_WANT_INFO | SHA_DA_FORCEIT | SHA_DA_NO_HISTORY;
/// Register timestamps in a context are nanoseconds, not ShaDa's seconds.
const SHA_DA_NANOS: c_int = 32;
/// Skip the history merge.
const SHA_DA_NO_HISTORY: c_int = 64;
/// Ignore `'shada'`: a context restores what it saved, whatever the option
/// says.
const SHA_DA_NO_OPT: c_int = 128;

/// How [`ctx_load`] restores (upstream's `CtxLoadFlags`): merge the
/// registers into the current ones instead of replacing them all.
pub(crate) const CTX_MERGE_REG: c_int = 1;

/// Every part a context can save.
pub const CTX_ALL: c_int = CTX_REGS | CTX_JUMPS | CTX_BUFS | CTX_G_VARS | CTX_S_FUNCS | CTX_FUNCS;

/// Free everything a context owns, its position-tracking extmarks
/// included, and leave it empty for reuse.
pub fn ctx_free(ctx: &mut Context) {
    super::cursor::free_marks(ctx);
    // Assigning the empty context releases the fields it replaces.
    *ctx = Context::default();
}

/// Save the editor state selected by `flags` into `ctx`.
pub fn ctx_save(ctx: &mut Context, flags: c_int) {
    if flags & (CTX_CURSOR | CTX_MARKS | CTX_VISUAL | CTX_COUNT) != 0 {
        super::cursor::save(ctx, flags);
    }
    if flags & CTX_REGS != 0 {
        ctx.regs = shada_encode_regs(false, 0);
    }
    if flags & CTX_JUMPS != 0 {
        ctx.jumps = shada_encode_jumps();
    }
    if flags & CTX_BUFS != 0 {
        ctx.bufs = shada_encode_buflist();
    }
    if flags & CTX_G_VARS != 0 {
        ctx.gvars = shada_encode_gvars();
    }
    if flags & CTX_FUNCS != 0 {
        ctx_save_funcs(ctx, false);
    } else if flags & CTX_S_FUNCS != 0 {
        ctx_save_funcs(ctx, true);
    }
}

/// Restore the editor state selected by `flags` from `ctx`. Registers are
/// restored exactly, every one the context left out emptied, unless
/// `loadflags` has [`CTX_MERGE_REG`].
pub fn ctx_load(ctx: &mut Context, flags: c_int, loadflags: c_int) {
    if flags & (CTX_CURSOR | CTX_MARKS | CTX_VISUAL | CTX_COUNT) != 0 {
        super::cursor::load(ctx, flags);
    }
    // Each blob is read as a copy.
    if flags & CTX_REGS != 0 {
        if loadflags & CTX_MERGE_REG == 0 {
            // Not ShaDa's merge, which keeps a newer register: exactly what
            // was saved.
            for i in 0..NUM_SAVED_REGISTERS {
                get_y_register(i).write(|reg| *reg = YankReg::EMPTY);
            }
        }
        shada_read_string(ctx.regs.clone(), SHADA_RESTORE | SHA_DA_NANOS);
    }
    if flags & CTX_JUMPS != 0 {
        shada_read_string(ctx.jumps.clone(), SHADA_RESTORE);
    }
    if flags & CTX_BUFS != 0 {
        shada_read_string(ctx.bufs.clone(), SHADA_RESTORE | SHA_DA_NO_OPT);
    }
    if flags & CTX_G_VARS != 0 {
        shada_read_string(ctx.gvars.clone(), SHADA_RESTORE | SHA_DA_NO_OPT);
    }
    if flags & CTX_FUNCS != 0 {
        ctx_restore_funcs(ctx);
    }
}

/// Capture every function's `:function` listing into `ctx.funcs`.
///
/// Lambdas are skipped (they have no name to redefine), and with
/// `scriptonly` so is everything but the script-local (`s:`) ones, whose
/// names start with the `K_SPECIAL` byte.
fn ctx_save_funcs(ctx: &mut Context, scriptonly: bool) {
    let mut funcs = Vec::new();
    // Collected before any of them is executed: upstream walks the table
    // with `exec_impl` running inside the walk, which is only safe because
    // listing a function cannot define or delete one.
    for func in all_funcs() {
        let bytes = func.name().as_bytes();
        let islambda = bytes.starts_with(b"<lambda>");
        let isscript = bytes.first() == Some(&K_SPECIAL);
        if islambda || (scriptonly && !isscript) {
            continue;
        }
        let mut cmd = Vec::with_capacity(b"func! ".len() + bytes.len());
        cmd.extend_from_slice(b"func! ");
        cmd.extend_from_slice(bytes);
        let mut opts = KeyDict_exec_opts { output: Some(true) };
        let src = ApiString::from_bytes(&cmd);
        if let Ok(func_body) = exec_impl(VIML_INTERNAL_CALL, src, &mut opts) {
            funcs.push(Object::string(func_body));
        }
    }
    ctx.funcs = funcs.into();
}

/// Re-execute the captured `:function` definitions.
fn ctx_restore_funcs(ctx: &Context) {
    for func in &ctx.funcs {
        // `funcs` is whatever array `ctx_from_dict` was handed, so an entry
        // need not be a string. The C read the string arm under any tag;
        // anything else is skipped here. A definition runs as far as its
        // first NUL, as the C string it was.
        let Some(cmd) = func.as_string() else {
            continue;
        };
        let _ = do_cmdline_cmd(cmd.as_cstr());
    }
}

/// Convert a `readfile()`-style array back to the msgpack blob it encodes.
fn array_to_string(array: Array) -> Result<ApiString, Error> {
    let list_tv = object_into_vim(Object::array(array));
    debug_assert!(
        list_tv.v_type() as ::core::ffi::c_uint == VAR_LIST as ::core::ffi::c_uint,
        "list_tv.v_type() == VAR_LIST"
    );
    match encode_vim_list_to_buf(list_tv.list_ref().as_deref()) {
        // An empty list is the NULL string, as upstream's buffer was.
        Some(bytes) if bytes.is_empty() => Ok(ApiString::NULL),
        Some(bytes) => Ok(ApiString::from_bytes(&bytes)),
        None => Err(Error::exception(
            c"E474: Failed to convert list to msgpack string buffer",
        )),
    }
}

/// Append one `key: [bytes...]` entry to a dict.
fn put_array(rv: &mut DictBuilder, key: &CStr, array: Array) {
    rv.insert(key, Object::array(array));
}

/// The dict form of a context: each blob as an array of byte-strings, plus
/// the function bodies. This shape is API surface — see the module docs.
pub fn ctx_to_dict(ctx: &Context) -> ApiDict {
    let mut rv = DictBuilder::with_capacity(5);
    put_array(&mut rv, c"regs", string_to_array(&ctx.regs, false));
    put_array(&mut rv, c"jumps", string_to_array(&ctx.jumps, false));
    put_array(&mut rv, c"bufs", string_to_array(&ctx.bufs, false));
    put_array(&mut rv, c"gvars", string_to_array(&ctx.gvars, false));
    put_array(&mut rv, c"funcs", ctx.funcs.clone());
    rv.into()
}

/// Read a context back out of its dict form, into `ctx`. Returns the
/// `kCtx*` flags for the sections the dict actually carried; entries that
/// are not arrays, and names that are not one of the five, are ignored.
///
/// The sections read before a refusal stay in `ctx`, which the caller frees
/// either way.
pub fn ctx_from_dict(dict: ApiDict, ctx: &mut Context) -> Result<c_int, Error> {
    let mut types = 0;
    for KeyValuePair { key, value } in dict {
        let Some(array) = value.into_array() else {
            continue;
        };
        match key.bytes() {
            b"regs" => {
                types |= CTX_REGS;
                ctx.regs = array_to_string(array)?;
            }
            b"jumps" => {
                types |= CTX_JUMPS;
                ctx.jumps = array_to_string(array)?;
            }
            b"bufs" => {
                types |= CTX_BUFS;
                ctx.bufs = array_to_string(array)?;
            }
            b"gvars" => {
                types |= CTX_G_VARS;
                ctx.gvars = array_to_string(array)?;
            }
            b"funcs" => {
                types |= CTX_FUNCS;
                ctx.funcs = array;
            }
            _ => {}
        }
    }
    Ok(types)
}

/// A snapshot of editor state: the encoded sections (`nvim_get_context`)
/// and, for a multicursor, its in-memory ones (`context::cursor`).
///
/// Not `Clone`: its position extmarks have one owner, which frees them
/// ([`ctx_free`]).
#[derive(Debug)]
pub struct Context {
    /// The cursor (a cache: `mark` is authoritative for a multicursor).
    pub pos: Pos,
    /// The extmark tracking `pos` across edits; 0 for none.
    pub mark: u32,
    /// The preferred column; `None` for "derive it from the position".
    pub curswant: Option<ColNr>,
    /// `b_visual_mode_eval` (`visualmode()`).
    pub visual_mode_eval: c_int,
    /// The previous Visual area (`'<`, `'>`, `gv`), a cache.
    pub visual: VisualInfo,
    /// `'[`, a cache.
    pub op_start: Pos,
    /// `']`, a cache.
    pub op_end: Pos,
    /// `'.`, a cache.
    pub last_change: FileMark,
    /// `'^`, a cache.
    pub last_insert: FileMark,
    /// The extmarks tracking the cached positions above, in that order (the
    /// Visual area's two first); 0 for none.
    pub pos_marks: [u32; 6],
    pub count: VarNumber,
    pub count1: VarNumber,
    pub prevcount: VarNumber,
    /// The buffer the positions are in.
    pub buf: Option<BufId>,
    pub regs: ApiString,
    pub jumps: ApiString,
    pub bufs: ApiString,
    pub gvars: ApiString,
    pub funcs: Array,
}

impl Default for Context {
    fn default() -> Self {
        Self {
            pos: Pos::NOWHERE,
            mark: 0,
            curswant: None,
            visual_mode_eval: 0,
            visual: VisualInfo::default(),
            op_start: Pos::NOWHERE,
            op_end: Pos::NOWHERE,
            last_change: FileMark::UNSET,
            last_insert: FileMark::UNSET,
            pos_marks: [0; 6],
            count: 0,
            count1: 0,
            prevcount: 0,
            buf: None,
            regs: ApiString::default(),
            jumps: ApiString::default(),
            bufs: ApiString::default(),
            gvars: ApiString::default(),
            funcs: Array::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::eval::test_fixture::Fixture;

    /// A context holds only the sections it was asked for; the others stay
    /// empty.
    #[test]
    fn a_context_saves_only_the_selected_sections() {
        let fx = Fixture::new();
        fx.run("let g:ctx_probe = 1");
        let saved = "nvim_get_context({'types': ['regs']})";
        assert_eq!(fx.eval(&format!("{saved}.gvars")), "[]");
        assert_eq!(fx.eval(&format!("{saved}.funcs")), "[]");
        assert_ne!(
            fx.eval("nvim_get_context({'types': ['gvars']}).gvars"),
            "[]"
        );
    }
}
