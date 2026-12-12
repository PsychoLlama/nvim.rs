//! What one `%` item evaluates to: a question for the window or the
//! buffer, asked through [`Env`], answered as a [`Value`] that
//! [`item::emit`](super::item) lays out.
//!
//! Original: `src/nvim/statusline.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::memline::MlFlags;
use crate::types::ColNr;
use core::ffi::c_int;

use super::{
    Env, Kind, NUM_BASE_DECIMAL, NUM_BASE_HEXADECIMAL, NumberBase, StlItem, StlScratch, TMPLEN,
    in_insert_mode, tr, upper, vim_var,
};
use crate::decoration::SCL_NUM;
use crate::statusline::defs::StlOpt;
use crate::types::Vv;

/// What one item evaluated to, apart from its text.
#[derive(Debug)]
pub(super) struct Value {
    /// The number to print, or negative for "no number".
    pub(super) num: c_int,
    /// Whether the number prints in hexadecimal.
    pub(super) base: NumberBase,
    /// Whether this is a flag like `[+]` or `,RO`, whose leading separator
    /// is dropped depending on what came before it.
    pub(super) itemisflag: bool,
    /// Whether blanks in the text are replaced by the fill character.
    pub(super) fillable: bool,
    /// Where the `'statuscolumn'` sign or fold items this item recorded
    /// start, which right-padding has to shift along with the text.
    pub(super) foldsignitem: Option<usize>,
    /// A `'statuscolumn'` number item that gets a `%=` of its own after it.
    pub(super) left_align_num: bool,
}

impl Default for Value {
    fn default() -> Self {
        Value {
            num: -1,
            base: NUM_BASE_DECIMAL,
            itemisflag: false,
            fillable: true,
            foldsignitem: None,
            left_align_num: false,
        }
    }
}

/// What the item `opt` evaluates to.
pub(super) fn value_of(
    env: &Env,
    s: &mut StlScratch,
    opt: StlOpt,
    pos: usize,
    text: &mut Vec<u8>,
) -> Value {
    let mut v = Value::default();
    match opt {
        // The file name, in full, relative, or just its last component.
        // Blanks in it are never replaced by the fill character.
        StlOpt::FilePath | StlOpt::FullPath | StlOpt::FileName => {
            v.fillable = false;
            env.file_name(opt == StlOpt::FullPath, opt == StlOpt::FileName, text);
        }
        // The line number, which `'statuscolumn'` overloads with `v:lnum`
        // and `v:relnum` -- and with a sign, when 'signcolumn' is "number".
        StlOpt::Line => {
            if env.is_statuscol()
                && (env.win.wo_nu() != 0 || env.win.wo_rnu() != 0)
                && vim_var(Vv::Virtnum) == 0
            {
                if env.win.w_maxscwidth() == SCL_NUM && env.number_column_has_sign() {
                    return statuscol_sign(env, s, opt, pos, text, v);
                }
                let relnum = c_int::try_from(vim_var(Vv::Relnum)).unwrap_or(c_int::MAX);
                let nu = env.win.wo_nu() != 0;
                let rnu = env.win.wo_rnu() != 0;
                v.num = if !rnu || (nu && relnum == 0) {
                    c_int::try_from(vim_var(Vv::Lnum)).unwrap_or(c_int::MAX)
                } else {
                    relnum
                };
                // With both 'number' and 'relativenumber' the cursor line's
                // own number is left-aligned, which is a `%=` after it
                // rather than before it.
                v.left_align_num = rnu && nu && relnum == 0;
                if !v.left_align_num {
                    s.push(Kind::Separate, pos);
                }
            } else if !env.is_statuscol() {
                v.num = if env.buf.ml_flags().has(MlFlags::EMPTY) {
                    0
                } else {
                    env.win.cursor().lnum().get()
                };
            }
        }
        StlOpt::NumLines => v.num = env.buf.line_count().get(),
        StlOpt::Column => {
            v.num = if !in_insert_mode() && env.empty_line {
                0
            } else {
                (env.win.cursor().col() + 1).get()
            };
        }
        StlOpt::VirtCol | StlOpt::VirtColAlt => {
            let virtcol = env.win.w_virtcol() + 1;
            let col = if !in_insert_mode() && env.empty_line {
                0
            } else {
                (env.win.cursor().col() + 1).get()
            };
            // `%V` is not shown when it says the same as `%c`.
            if !(opt == StlOpt::VirtColAlt && virtcol == ColNr::new(col)) {
                v.num = virtcol.get();
            }
        }
        StlOpt::Percentage => v.num = env.percentage(),
        // Not a number: `get_rel_pos()` can answer a name like "Top".
        StlOpt::AltPercent => env.rel_pos(text),
        StlOpt::ShowCmd => env.showcmd(text),
        StlOpt::ArgListStat => {
            v.fillable = false;
            env.arg_number(text);
        }
        StlOpt::Keymap => {
            v.fillable = false;
            env.keymap(text);
        }
        // The page number, which only printing ever sets.
        StlOpt::PageNum => v.num = 0,
        StlOpt::BufNo => v.num = env.buf.handle().get(),
        StlOpt::Offset | StlOpt::OffsetX => {
            if opt == StlOpt::OffsetX {
                v.base = NUM_BASE_HEXADECIMAL;
            }
            let offset = env.line_offset().filter(|&l| l >= 0);
            v.num = match offset {
                Some(l) if !env.buf.ml_flags().has(MlFlags::EMPTY) => {
                    l + 1
                        + if !in_insert_mode() && env.empty_line {
                            0
                        } else {
                            env.win.cursor().col().get()
                        }
                }
                _ => 0,
            };
        }
        StlOpt::ByteVal | StlOpt::ByteValX => {
            if opt == StlOpt::ByteValX {
                v.base = NUM_BASE_HEXADECIMAL;
            }
            v.num = env.byte_value();
        }
        StlOpt::RoFlag | StlOpt::RoFlagAlt => {
            v.itemisflag = true;
            if env.buf.b_p_ro() != 0 {
                if opt == StlOpt::RoFlagAlt {
                    text.extend_from_slice(b",RO");
                } else {
                    text.extend_from_slice(tr(c"[RO]"));
                }
            }
        }
        StlOpt::HelpFlag | StlOpt::HelpFlagAlt => {
            v.itemisflag = true;
            if env.buf.b_help() {
                if opt == StlOpt::HelpFlagAlt {
                    text.extend_from_slice(b",HLP");
                } else {
                    text.extend_from_slice(tr(c"[Help]"));
                }
            }
        }
        // The 'statuscolumn' fold and sign columns.
        StlOpt::FoldCol | StlOpt::SignCol => return statuscol_sign(env, s, opt, pos, text, v),
        StlOpt::FileType => env.with_filetype(|ft| {
            // Bracket it only when it fits the scratch buffer, brackets and
            // terminator included.
            if !ft.is_empty() && ft.len() < TMPLEN as usize - 3 {
                text.push(b'[');
                text.extend_from_slice(ft);
                text.push(b']');
            }
        }),
        StlOpt::FileTypeAlt => {
            v.itemisflag = true;
            env.with_filetype(|ft| {
                if !ft.is_empty() && ft.len() < TMPLEN as usize - 2 {
                    text.push(b',');
                    text.extend_from_slice(ft);
                    // The comma is upper-cased too; it has no upper case.
                    for byte in text.iter_mut() {
                        *byte = upper(*byte);
                    }
                }
            });
        }
        StlOpt::PreviewFlag | StlOpt::PreviewFlagAlt => {
            v.itemisflag = true;
            if env.win.wo_pvw() != 0 {
                if opt == StlOpt::PreviewFlagAlt {
                    text.extend_from_slice(b",PRV");
                } else {
                    text.extend_from_slice(tr(c"[Preview]"));
                }
            }
        }
        StlOpt::Quickfix => env.quickfix_title(text),
        StlOpt::Modified | StlOpt::ModifiedAlt => {
            v.itemisflag = true;
            let alt = c_int::from(opt == StlOpt::ModifiedAlt);
            let modified = c_int::from(env.is_changed()) * 2;
            let readonly = c_int::from(env.buf.b_p_ma() == 0) * 4;
            let flag: &[u8] = match alt + modified + readonly {
                2 => b"[+]",
                3 => b",+",
                4 => b"[-]",
                5 => b",-",
                6 => b"[+-]",
                7 => b",+-",
                _ => b"",
            };
            text.extend_from_slice(flag);
        }
        // The items with no value of their own: the highlight, group,
        // separator, truncation, tab-page and click letters, each handled
        // by the walk above before it gets here.
        _ => {}
    }
    v
}

/// The `'statuscolumn'` fold column (`%C`) and sign column (`%s`), and the
/// sign `%l` draws in place of the number when `'signcolumn'` is "number".
///
/// Each column is its own item, because each carries its own highlight.
fn statuscol_sign(
    env: &Env,
    s: &mut StlScratch,
    opt: StlOpt,
    pos: usize,
    text: &mut Vec<u8>,
    mut v: Value,
) -> Value {
    if !env.is_statuscol() {
        return v;
    }
    let fdc = if opt == StlOpt::FoldCol {
        env.fold_column_width()
    } else {
        0
    };
    // A fold column is one item wide; a sign column is as wide as the signs
    // need; `%l`'s sign is a single column.
    let width = if opt == StlOpt::FoldCol {
        c_int::from(fdc > 0)
    } else if opt == StlOpt::SignCol {
        env.win.w_scwidth()
    } else {
        1
    };
    if width <= 0 {
        return v;
    }
    v.foldsignitem = Some(s.curitem);

    let mut minwid = 0;
    if fdc > 0 {
        minwid = env.fold_glyphs(fdc, text);
    }
    let mut signlen = 0usize;
    for i in 0..usize::try_from(width).unwrap_or(0) {
        let start = pos + signlen;
        if fdc == 0 {
            let before = text.len();
            // No sign here draws two blanks in the default highlight.
            minwid = env.sign_text(i, text).unwrap_or(0);
            signlen += text.len() - before;
        }
        s.push_item(StlItem {
            start,
            minwid,
            kind: if fdc > 0 {
                Kind::HighlightFold
            } else {
                Kind::HighlightSign
            },
            ..StlItem::default()
        });
    }
    v
}
