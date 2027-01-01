//! Handing a new window or buffer its own copy of the option values.
//!
//! A window's values are copied from the window it was split from; a
//! buffer's are copied from the global values. Both are field-by-field
//! rather than a struct assignment, because a string field has to be
//! duplicated and a few fields are deliberately *not* copied.
//!
//! A string option's local copy owns its bytes, and `None` is the shared
//! empty string every option with no value of its own used to point at — so
//! "duplicate the value" is a `clone` and "give it none" is `None`.

#![forbid(unsafe_code)]

use crate::buffer::{BCO_ALWAYS, BCO_ENTER, BCO_NOHELP, KEYMAP_INIT, free_buf_options};
use crate::narrow::as_index;
use crate::option::{OPT_FLAG_INSECURE, install_buf_callback, option_is_insecure};
use crate::os::libc::uint32_t;
use core::ffi::{CStr, c_int, c_uint};

use crate::charset::buf_init_isk_chartab;
use crate::ex_docmd::cmdmod_has;
use crate::indent::{TabStopArray, check_window_briopt, tabstop_array_of};
use crate::insexpand::set_buflocal_cpt_callbacks;
use crate::memory::XString;
use crate::option::vars::{
    P_CFU, P_CPO, P_FEX, P_FFS, P_IMINSERT, P_IMSEARCH, P_INDE, P_INEX, P_MA, P_OFU, P_TFU, P_VSTS,
    SPO_FLAGS, p_ai, p_bin, p_bomb, p_ci, p_cin, p_cink, p_cino, p_cinsd, p_cinw, p_cms, p_com,
    p_cpt, p_et, p_fenc, p_ff, p_fixeol, p_flp, p_fo, p_follow, p_iminsert, p_imsearch, p_indk,
    p_inf, p_isk, p_keymap, p_lisp, p_lop, p_ma, p_ml, p_mps, p_nf, p_pi, p_qe, p_scbk, p_si,
    p_smc, p_spc, p_spf, p_spl, p_spo, p_sts, p_sua, p_sw, p_swf, p_ts, p_tw, p_udf, p_vsts, p_vts,
    p_wm,
};

use super::check::bin_save;
use super::paste::{paste_saved, paste_saved_vsts};
use crate::option::defs::{CpoFlag, OptVal};
use crate::options::{
    BUF_OPT_AUTOINDENT, BUF_OPT_BINARY, BUF_OPT_BOMB, BUF_OPT_CINDENT, BUF_OPT_CINKEYS,
    BUF_OPT_CINOPTIONS, BUF_OPT_CINSCOPEDECLS, BUF_OPT_CINWORDS, BUF_OPT_COMMENTS,
    BUF_OPT_COMMENTSTRING, BUF_OPT_COMPLETE, BUF_OPT_COMPLETEFUNC, BUF_OPT_COPYINDENT,
    BUF_OPT_EXPANDTAB, BUF_OPT_FIXENDOFLINE, BUF_OPT_FOLLOW, BUF_OPT_FORMATEXPR,
    BUF_OPT_FORMATLISTPAT, BUF_OPT_FORMATOPTIONS, BUF_OPT_IDX, BUF_OPT_IMINSERT, BUF_OPT_IMSEARCH,
    BUF_OPT_INCLUDEEXPR, BUF_OPT_INDENTEXPR, BUF_OPT_INDENTKEYS, BUF_OPT_INFERCASE,
    BUF_OPT_ISKEYWORD, BUF_OPT_KEYMAP, BUF_OPT_LISP, BUF_OPT_LISPOPTIONS, BUF_OPT_MATCHPAIRS,
    BUF_OPT_MODELINE, BUF_OPT_MODIFIABLE, BUF_OPT_NRFORMATS, BUF_OPT_OMNIFUNC,
    BUF_OPT_PRESERVEINDENT, BUF_OPT_QUOTEESCAPE, BUF_OPT_SCROLLBACK, BUF_OPT_SHIFTWIDTH,
    BUF_OPT_SMARTINDENT, BUF_OPT_SOFTTABSTOP, BUF_OPT_SPELLCAPCHECK, BUF_OPT_SPELLFILE,
    BUF_OPT_SPELLLANG, BUF_OPT_SPELLOPTIONS, BUF_OPT_SUFFIXESADD, BUF_OPT_SWAPFILE,
    BUF_OPT_SYNMAXCOL, BUF_OPT_TABSTOP, BUF_OPT_TAGFUNC, BUF_OPT_TEXTWIDTH, BUF_OPT_UNDOFILE,
    BUF_OPT_VARSOFTTABSTOP, BUF_OPT_VARTABSTOP, BUF_OPT_WRAPMARGIN, BufOptIndex, OPT_MODIFIABLE,
};
use crate::optionstr::{
    OptStringRef, check_buf_options, check_window_signcolumn, set_window_chars_option,
};
use crate::spell::compile_cap_prog;
use crate::types::{CmdModFlags, ColNr, OptInt, ScriptCtx};
use crate::window::{check_window_colorcolumn, set_winbar_win};
use crate::winlayer::{Buf, Win};

use super::{
    FILLCHARS, LISTCHARS, change_option_default, check_blending, fill_culopt_flags,
    option_last_set, parse_winhl_opt,
};
use crate::option::cpo_has;

/// A buffer-local copy of a value a string option owns.
///
/// This is what a global string option's reader is handed to: the reader
/// projects the option's own string and this makes the copy the buffer's
/// field takes over, so the borrow never leaves the closure. A compiled-in
/// name (`c"mac"`) goes through the same door.
fn dup(value: &CStr) -> Option<XString> {
    Some(XString::from_cstr(value))
}

/// Give a window's option values to a freshly split one.
pub(crate) fn win_copy_options(wp_from: Win, wp_to: Win) {
    // Two windows, so the two borrows below are of two objects.
    debug_assert!(wp_from != wp_to);
    wp_to
        .edit()
        .w_onebuf_opt
        .copy_from(&wp_from.read().w_onebuf_opt);
    wp_to
        .edit()
        .w_allbuf_opt
        .copy_from(&wp_from.read().w_allbuf_opt);
    didset_window_options(wp_to, true);
}

/// Rebuild everything a window derives from its option values, after they
/// were copied or replaced wholesale.
///
/// `valid_cursor` says whether the window's cursor position can be trusted;
/// a window being created does not have one yet.
pub(crate) fn didset_window_options(window: Win, valid_cursor: bool) {
    // SAFETY: the caller's window. The handle borrows it for the one field
    // access that asked and never across a call, so none of the callees
    // below is reached while a `&mut Window` is live.
    let w = window;
    // 'wrap' and 'smoothscroll' scroll in different directions, and only
    // one of the two offsets can be non-zero.
    if w.wo_wrap() {
        w.set_w_leftcol(ColNr::ZERO);
    } else {
        w.set_w_skipcol(ColNr::ZERO);
    }
    let _ = check_window_colorcolumn(window);
    check_window_briopt(window);
    let _ = fill_culopt_flags(None, w);
    // Each value is read where it is used: the calls above parse other
    // options and this one must see whatever they left behind.
    let _ = set_window_chars_option(window, FILLCHARS, true);
    let _ = set_window_chars_option(window, LISTCHARS, true);
    parse_winhl_opt(None, Some(window));
    check_blending(window);
    // The signcolumn first: a winbar that makes room resizes the window,
    // which must see the signcolumn's width (a terminal's alternate screen
    // is lost otherwise).
    let _ = check_window_signcolumn(window);
    let _ = set_winbar_win(window, false, valid_cursor);
    w.grid_alloc().set_blending(w.wo_winbl() > 0 as OptInt);
}

/// Give a buffer the global value of each option listed, attributed to
/// whatever script set that: `setter = getter, index` for a number or flag,
/// `text field = getter, index` for a string, which is duplicated.
macro_rules! copy_global {
    ($b:ident; $(text $($field:ident).+ = $global:ident, $idx:ident;)+) => {$(
        $b.edit().$($field).+ = $global(dup);
        copy_sctx($b, $idx);
    )+};
    ($b:ident; $($setter:ident = $global:ident, $idx:ident;)+) => {$(
        $b.$setter($global());
        copy_sctx($b, $idx);
    )+};
}

/// Attribute a buffer-local option to whatever script set the global value
/// it was just copied from.
///
/// `BUF_OPT_IDX` maps every buffer-local row to a row of the option table.
fn copy_sctx(buffer: Buf, bv: BufOptIndex) {
    let opt_idx = BUF_OPT_IDX[as_index(bv)];
    buffer.edit().b_p_script_ctx[as_index(bv)] = option_last_set(opt_idx);
}

/// The global value's shared insecure mark, as the flag word a buffer
/// keeps for its copy: a value set from a sandbox or modeline stays
/// sandboxed in every buffer it is copied into.
fn global_insecure_word(bv: BufOptIndex) -> uint32_t {
    if option_is_insecure(BUF_OPT_IDX[as_index(bv)]) {
        OPT_FLAG_INSECURE
    } else {
        0
    }
}

/// Copy the global option values into one buffer's local ones.
///
/// `flags` is `BCO_ENTER` when the buffer is about to be entered,
/// `BCO_ALWAYS` to copy regardless, `BCO_NOHELP` to leave a help buffer's
/// own settings alone.
///
/// Whether the copy happens at all is 'cpo' 's' and 'S':
///
/// | 'S' | `BCO_ENTER` | initialized | 's' | copy |
/// | --- | --- | --- | --- | --- |
/// | yes | yes | — | — | yes |
/// | yes | no | yes | — | no |
/// | no | — | yes | — | no |
/// | — | no | no | yes | no |
/// | — | no | no | no | yes |
/// | no | yes | no | — | yes |
pub(crate) fn buf_copy_options(buffer: Buf, flags: c_int) {
    let mut did_isk = false;
    let b = buffer;

    // Before the defaults exist there is nothing to copy: `main` makes
    // the first buffer that early.
    // Upstream's `p_cpo != NULL`: an emptied 'cpoptions' (`SavedCpo` while
    // user code runs) is not this.
    if P_CPO.is_uninit() {
        check_buf_options(buffer);
        return;
    }

    let entering = flags & BCO_ENTER != 0;
    let keep_global = !cpo_has(CpoFlag::BUFOPTGLOB) || !entering;
    let keep_local = b.b_p_initialized() || (!entering && cpo_has(CpoFlag::BUFOPT));
    let should_copy = !(keep_global && keep_local);

    if should_copy || flags & BCO_ALWAYS != 0 {
        b.edit().b_p_script_ctx.fill(ScriptCtx::NONE);

        // A help buffer keeps its own settings when it already has them
        // — jumping back to one with CTRL-T or CTRL-O must not reset it.
        let dont_do_help = (flags & BCO_NOHELP != 0 && b.b_help()) || b.b_p_initialized();
        // 'iskeyword' is the one string that survives the free below.
        let save_p_isk = if dont_do_help {
            b.edit().b_p_isk.take()
        } else {
            None
        };

        reset_buffer_options(b);
        copy_editing_options(b);
        copy_completion_options(b);
        copy_text_options(b);
        copy_spell_options(b);
        copy_expression_options(b);
        copy_remaining_options(b);
        did_isk = copy_help_sensitive_options(b, dont_do_help, save_p_isk);
    }

    if should_copy {
        b.set_b_p_initialized(true);
    }

    check_buf_options(buffer);
    if did_isk {
        let _ = buf_init_isk_chartab(buffer);
    }
}

/// Before the copy: an initialized buffer's local strings freed (all but
/// 'iskeyword', taken already), a new buffer's also given the defaults a
/// copy does not set — 'readonly' off, 'fileencoding', the first of
/// 'fileformats', no 'bufhidden'/'buftype'.
fn reset_buffer_options(b: Buf) {
    if b.b_p_initialized() {
        free_buf_options(b, false);
    } else {
        free_buf_options(b, true);
        b.set_b_p_ro(false);
        b.edit().b_p_fenc = p_fenc(dup);
        // A new buffer takes the *first* of 'fileformats' rather
        // than 'fileformat', since nothing has been read yet.
        let value = match P_FFS.first_byte() {
            b'm' => dup(c"mac"),
            b'd' => dup(c"dos"),
            b'u' => dup(c"unix"),
            _ => p_ff(dup),
        };
        b.edit().b_p_ff = value;
    }
}

/// Indenting, text width, binary, end-of-line, modeline and swap file.
fn copy_editing_options(b: Buf) {
    copy_global! { b;
        set_b_p_ai = p_ai, BUF_OPT_AUTOINDENT;
        set_b_p_sw = p_sw, BUF_OPT_SHIFTWIDTH;
        set_b_p_scbk = p_scbk, BUF_OPT_SCROLLBACK;
        set_b_p_tw = p_tw, BUF_OPT_TEXTWIDTH;
        set_b_p_wm = p_wm, BUF_OPT_WRAPMARGIN;
        set_b_p_bin = p_bin, BUF_OPT_BINARY;
        set_b_p_bomb = p_bomb, BUF_OPT_BOMB;
        set_b_p_et = p_et, BUF_OPT_EXPANDTAB;
        set_b_p_fixeol = p_fixeol, BUF_OPT_FIXENDOFLINE;
        set_b_p_follow = p_follow, BUF_OPT_FOLLOW;
        set_b_p_ml = p_ml, BUF_OPT_MODELINE;
        set_b_p_inf = p_inf, BUF_OPT_INFERCASE;
    }
    b.set_b_p_ai_nopaste(paste_saved(|saved| saved.ai));
    b.set_b_p_tw_nopaste(paste_saved(|saved| saved.tw));
    b.set_b_p_tw_nobin(bin_save().tw);
    b.set_b_p_wm_nopaste(paste_saved(|saved| saved.wm));
    b.set_b_p_wm_nobin(bin_save().wm);
    b.set_b_p_et_nobin(bin_save().et);
    b.set_b_p_et_nopaste(paste_saved(|saved| saved.et));
    b.set_b_p_ml_nobin(bin_save().ml);

    // `:noswapfile` wins over the global 'swapfile', and leaves the
    // script context alone because nothing set it.
    if cmdmod_has(CmdModFlags::NOSWAPFILE) {
        b.set_b_p_swf(false);
    } else {
        copy_global! { b;
            set_b_p_swf = p_swf, BUF_OPT_SWAPFILE;
        }
    }
}

/// The completion sources and the completion, omni and tag functions.
fn copy_completion_options(b: Buf) {
    copy_global! { b;
        text b_p_cpt = p_cpt, BUF_OPT_COMPLETE;
    }
    b.edit().b_p_cpt_flags = global_insecure_word(BUF_OPT_COMPLETE);
    set_buflocal_cpt_callbacks(b);
    install_buf_callback(b.edit().map(|b| &mut b.b_p_cfu), Some(P_CFU.get()));
    copy_sctx(b, BUF_OPT_COMPLETEFUNC);
    install_buf_callback(b.edit().map(|b| &mut b.b_p_ofu), Some(P_OFU.get()));
    copy_sctx(b, BUF_OPT_OMNIFUNC);
    install_buf_callback(b.edit().map(|b| &mut b.b_p_tfu), Some(P_TFU.get()));
    copy_sctx(b, BUF_OPT_TAGFUNC);
}

/// Soft tab stops, comments, formatting, C/Lisp indenting and syntax.
fn copy_text_options(b: Buf) {
    copy_global! { b;
        set_b_p_sts = p_sts, BUF_OPT_SOFTTABSTOP;
        set_b_p_si = p_si, BUF_OPT_SMARTINDENT;
        set_b_p_ci = p_ci, BUF_OPT_COPYINDENT;
        set_b_p_cin = p_cin, BUF_OPT_CINDENT;
        set_b_p_pi = p_pi, BUF_OPT_PRESERVEINDENT;
        set_b_p_lisp = p_lisp, BUF_OPT_LISP;
        set_b_p_smc = p_smc, BUF_OPT_SYNMAXCOL;
    }
    copy_global! { b;
        text b_p_vsts = p_vsts, BUF_OPT_VARSOFTTABSTOP;
        text b_p_com = p_com, BUF_OPT_COMMENTS;
        text b_p_cms = p_cms, BUF_OPT_COMMENTSTRING;
        text b_p_fo = p_fo, BUF_OPT_FORMATOPTIONS;
        text b_p_flp = p_flp, BUF_OPT_FORMATLISTPAT;
        text b_p_nf = p_nf, BUF_OPT_NRFORMATS;
        text b_p_mps = p_mps, BUF_OPT_MATCHPAIRS;
        text b_p_cink = p_cink, BUF_OPT_CINKEYS;
        text b_p_cino = p_cino, BUF_OPT_CINOPTIONS;
        text b_p_cinsd = p_cinsd, BUF_OPT_CINSCOPEDECLS;
        text b_p_lop = p_lop, BUF_OPT_LISPOPTIONS;
        text b_p_cinw = p_cinw, BUF_OPT_CINWORDS;
    }
    b.set_b_p_sts_nopaste(paste_saved(|saved| saved.sts));
    let value = if P_VSTS.is_unset() {
        None
    } else {
        p_vsts(tabstop_array_of)
    };
    b.edit().b_p_vsts_array = value;
    b.edit().b_p_vsts_nopaste = paste_saved_vsts();

    b.set_b_p_channel(0 as OptInt);
}

/// The spell checking options, with the capital-check pattern compiled.
fn copy_spell_options(b: Buf) {
    copy_global! { b;
        text b_s.spell.b_p_spc = p_spc, BUF_OPT_SPELLCAPCHECK;
        text b_s.spell.b_p_spf = p_spf, BUF_OPT_SPELLFILE;
        text b_s.spell.b_p_spl = p_spl, BUF_OPT_SPELLLANG;
        text b_s.spell.b_p_spo = p_spo, BUF_OPT_SPELLOPTIONS;
    }
    let _ = compile_cap_prog(b.syntax());
    b.edit().b_s.spell.set_options(SPO_FLAGS.get());
}

/// The indent and format expressions, suffixes and the keymap with its
/// input-method states.
fn copy_expression_options(b: Buf) {
    copy_global! { b;
        set_b_p_iminsert = p_iminsert, BUF_OPT_IMINSERT;
        set_b_p_imsearch = p_imsearch, BUF_OPT_IMSEARCH;
    }
    copy_global! { b;
        text b_p_indk = p_indk, BUF_OPT_INDENTKEYS;
        text b_p_sua = p_sua, BUF_OPT_SUFFIXESADD;
        text b_p_keymap = p_keymap, BUF_OPT_KEYMAP;
    }
    install_buf_callback(b.edit().map(|b| &mut b.b_p_inde), Some(P_INDE.get()));
    copy_sctx(b, BUF_OPT_INDENTEXPR);
    b.edit().b_p_inde_flags = global_insecure_word(BUF_OPT_INDENTEXPR);
    install_buf_callback(b.edit().map(|b| &mut b.b_p_fex), Some(P_FEX.get()));
    copy_sctx(b, BUF_OPT_FORMATEXPR);
    b.edit().b_p_fex_flags = global_insecure_word(BUF_OPT_FORMATEXPR);
    b.set_b_kmap_state(b.b_kmap_state() | KEYMAP_INIT);
}

/// The flag words the global-local options cached, whose values
/// [`free_buf_options`] unset, and the last buffer-local options.
fn copy_remaining_options(b: Buf) {
    copy_global! { b;
        set_b_p_udf = p_udf, BUF_OPT_UNDOFILE;
    }
    copy_global! { b;
        text b_p_qe = p_qe, BUF_OPT_QUOTEESCAPE;
    }
    b.set_b_bkc_flags(0 as c_uint);
    b.set_b_tc_flags(0 as c_uint);
    b.set_b_cot_flags(0 as c_uint);
    install_buf_callback(b.edit().map(|b| &mut b.b_p_inex), Some(P_INEX.get()));
    copy_sctx(b, BUF_OPT_INCLUDEEXPR);
    b.edit().b_p_inex_flags = global_insecure_word(BUF_OPT_INCLUDEEXPR);
}

/// 'iskeyword', the tab stops, 'buftype' and 'modifiable', which a help
/// buffer keeping its settings does not take (it gets back the
/// 'iskeyword' saved in `save_p_isk`). Answers whether 'iskeyword' was
/// copied, so the character table must be rebuilt.
fn copy_help_sensitive_options(b: Buf, dont_do_help: bool, save_p_isk: Option<XString>) -> bool {
    if dont_do_help {
        b.edit().b_p_isk = save_p_isk;
        let value = vts_array(b);
        b.edit().b_p_vts_array = value;
        return false;
    }
    copy_global! { b;
        set_b_p_ts = p_ts, BUF_OPT_TABSTOP;
        set_b_p_ma = p_ma, BUF_OPT_MODIFIABLE;
    }
    copy_global! { b;
        text b_p_isk = p_isk, BUF_OPT_ISKEYWORD;
        text b_p_vts = p_vts, BUF_OPT_VARTABSTOP;
    }
    let value = vts_array(b);
    b.edit().b_p_vts_array = value;
    b.set_b_help(false);
    // The buffer is no longer a help buffer, so 'buftype' must not still
    // say "help".
    if b.read().b_p_bt.bytes().first() == Some(&b'h') {
        b.edit().b_p_bt = None;
    }
    true
}

/// The buffer's 'vartabstop' array after a copy: built from the global value
/// when the buffer has none yet, and otherwise **dropped**.
///
/// The drop is upstream behaviour (which leaks the old array); it is here
/// rather than inline so that the two identical call sites cannot drift.
fn vts_array(buffer: Buf) -> TabStopArray {
    p_vts(|vts| {
        if !vts.is_empty() && buffer.read().b_p_vts_array.is_none() {
            tabstop_array_of(vts)
        } else {
            None
        }
    })
}

/// `-M`: make every buffer unmodifiable, default included.
pub(crate) fn reset_modifiable() {
    Buf::current().set_b_p_ma(false);
    P_MA.set(false);
    change_option_default(OPT_MODIFIABLE, OptVal::Boolean(Some(false)));
}

/// Carry a buffer's 'iminsert' back to the global value, so that the next
/// buffer starts where this one left off.
pub(crate) fn set_iminsert_global(buffer: Buf) {
    P_IMINSERT.set(buffer.b_p_iminsert());
}

/// As [`set_iminsert_global`], for 'imsearch'.
pub(crate) fn set_imsearch_global(buffer: Buf) {
    P_IMSEARCH.set(buffer.b_p_imsearch());
}
