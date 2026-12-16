//! What the items of a format say about a window and its buffer.
//!
//! Original: `src/nvim/statusline.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use super::TMPLEN;
use crate::ascii::{CAR, NL};
use crate::buffer::{append_arg_number, buf_is_quickfix, buf_spname, calc_percentage, get_rel_pos};
use crate::charset::{ptr2cells_at, strsize, trans_characters_in};
use crate::cstr;
use crate::decoration::SCL_NUM;
use crate::drawline::{fill_foldcolumn, use_cursor_line_highlight};
use crate::drawscreen::compute_foldcolumn;
use crate::env::home_to_tilde;
use crate::eval::eval_to_string_safe;
use crate::eval::vars::{do_unlet, get_vim_var_nr, set_internal_string_var};
use crate::fileio::EOL_MAC;
use crate::fold::FoldInfo;
use crate::grid::{SCHAR_BUF_SIZE, SCharBuf, schar_copy};
use crate::highlight_group::{HLF_CLF, HLF_FC, syn_name2id_bytes};
use crate::keymap::keymap_str;
use crate::mbyte::c_cluster_len;
use crate::memline::MlFlags;
use crate::narrow::{as_index, number_as_lnum};
use crate::normal::{SHOWCMD_BUF, set_visual_active, visual_active};
use crate::option::defs::OptIndex;
use crate::option::vars::{p_sc, p_sloc};
use crate::option::{find_option, get_fileformat};
use crate::options::OPT_INVALID;
use crate::optionstr::OptStringRef;
use crate::os::cshim::byte_toupper;
use crate::path::{MAXPATHL, tail_start};
use crate::quickfix::{MSG_LOCLIST, MSG_QFLIST};
use crate::sign::{SignTextAttrs, push_sign_text};
use crate::state::MODE_INSERT;
use crate::state::mode::STATE;
use crate::types::{ColNr, LineNr, ScreenChar, VarNumber, Vv};
use crate::undo::buf_is_changed;
use crate::winlayer::graph::{switch_buffer, switch_window};
use crate::winlayer::{Buf, Win};
use ::statusline::{Column, Host, Item, Layer, Side, Value};
use core::cell::Cell;
use core::ffi::{CStr, c_int};
use i18n::gettext;
/// Everything one expansion reads about the editor.
///
#[derive(Debug)]
pub(super) struct Env<'a> {
    /// The window the items describe. For `'tabline'` this is `curwin`.
    pub win: Win,
    /// Its buffer, which every item that names a file asks about.
    pub buf: Buf,
    /// The `'statuscolumn'` line, or `None` when this is not one.
    pub stc: Option<StcLine<'a>>,
    /// The option the format came from, or `OPT_INVALID`.
    pub opt_idx: OptIndex,
    /// Whether `%{}` and `%!` evaluate in the sandbox.
    pub sandbox: bool,
    /// Whether the cursor line is empty, which is what makes `%c` read 0.
    pub empty_line: bool,
    /// The character under the cursor, read before anything can move it.
    pub byteval: c_int,
}

/// What a `'statuscolumn'` expansion reads about its line, and the fold
/// column's virtual columns it answers.
#[derive(Debug)]
pub struct StcLine<'a> {
    /// The line's fold, and the line `%C` draws the fold column for.
    pub foldinfo: FoldInfo,
    pub lnum: LineNr,
    /// The cursor line's sign highlight, or 0 when this is not it.
    pub sign_cul_id: c_int,
    /// The line's signs, one per sign column; never empty.
    pub signs: &'a [SignTextAttrs],
    /// Written by `%C`, read back by the caller once the expansion is done.
    pub fold_vcol: Cell<[ColNr; 9]>,
}

impl Env<'_> {
    /// Whether this is a `'statuscolumn'` expansion.
    fn is_statuscol(&self) -> bool {
        self.stc.is_some()
    }

    /// The `'statuscolumn'` line, on a path only a `'statuscolumn'`
    /// expansion reaches.
    fn stc(&self) -> &StcLine<'_> {
        self.stc.as_ref().expect("a 'statuscolumn' item")
    }

    /// Evaluate `expr` for a `%{}` item, with the window and buffer the
    /// items describe made current.
    ///
    /// This can reach `nvim_eval_statusline()` and land back in
    /// [`Win::build_stl_str_hl`].
    fn eval(&self, expr: &[u8]) -> Option<Vec<u8>> {
        // Upstream publishes the *real* current buffer and window under
        // `g:actual_curbuf`/`g:actual_curwin`, because the two below are
        // about to be swapped out from under the expression.
        let (real_buf, real_win) = (Buf::current(), Win::current());
        set_str_var(c"g:actual_curbuf", real_buf.handle().get());
        set_str_var(c"g:actual_curwin", real_win.handle().get());

        let save_visual = visual_active();
        // Asked before the switch, because after it the answer is always yes.
        let moved = !self.win.is_current();
        // The window and the buffer move separately: a statusline is drawn
        // for a (window, buffer) pair that need not be a window and the
        // buffer it shows.
        let saved_win = switch_window(self.win);
        let saved_buf = switch_buffer(self.buf);
        if moved {
            // Visual mode is only valid in the current window.
            set_visual_active(false);
        }
        let str = eval_to_string_safe(expr, self.sandbox, false);
        saved_win.restore();
        saved_buf.restore();
        set_visual_active(save_visual);

        unlet(c"g:actual_curbuf");
        unlet(c"g:actual_curwin");
        str.map(|text| cstr::until_nul(&text).to_vec())
    }

    /// The `%f`/`%F`/`%t` file name: the buffer's special name if it has one,
    /// otherwise its path with `$HOME` folded away, made printable and
    /// optionally cut down to its last component.
    fn file_name(&self, full: bool, tail: bool, text: &mut Vec<u8>) {
        let room = MAXPATHL as usize;
        // Into a `MAXPATHL` buffer, where upstream's cuts the name.
        let mut buf = [0u8; MAXPATHL as usize];
        let name = match buf_spname(&self.buf) {
            Some(name) => name.to_bytes().to_vec(),
            None => {
                let held = self.buf.read();
                let path = if full {
                    held.name.full()
                } else {
                    held.name.shown()
                };
                path.map_or_else(Vec::new, |path| {
                    home_to_tilde(Some(self.buf), path, room, true).to_vec()
                })
            }
        };
        let len = name.len().min(room - 1);
        buf[..len].copy_from_slice(&name[..len]);
        trans_characters_in(&mut buf);
        let bytes = &buf[..buf.iter().position(|&b| b == 0).unwrap_or(room)];
        let from = if tail { tail_start(bytes) } else { 0 };
        text.extend_from_slice(&bytes[from.min(bytes.len())..]);
    }

    /// The byte offset of the cursor line, for `%o`/`%O`.
    fn line_offset(&self) -> Option<c_int> {
        self.buf
            .find_line_or_offset(self.win.cursor().lnum(), None, false)
    }

    /// `%p`: how far through the buffer the cursor is, as a percentage.
    fn percentage(&self) -> c_int {
        calc_percentage(
            i64::from(self.win.cursor().lnum()),
            i64::from(self.buf.line_count()),
        )
    }

    /// `%P`: the same, but as `Top`/`Bot`/`All` when it has a name.
    fn rel_pos(&self, text: &mut Vec<u8>) {
        text.extend_from_slice(&get_rel_pos(self.win, TMPLEN as usize));
    }

    /// `%a`: the argument list position, when there is one.
    fn arg_number(&self, text: &mut Vec<u8>) {
        text.extend_from_slice(&append_arg_number(self.win, TMPLEN as usize));
    }

    /// `%k`: the active `'keymap'`, in angle brackets.
    fn keymap(&self, text: &mut Vec<u8>) {
        let Some(name) = keymap_str(self.win) else {
            return;
        };
        let name = name.as_bytes();
        // Upstream formats through a `TMPLEN` buffer and drops the item when
        // the name does not fit, brackets included.
        if name.len() + 2 < TMPLEN as usize {
            text.push(b'<');
            text.extend_from_slice(name);
            text.push(b'>');
        }
    }

    /// `%q`: the quickfix or location list title, when this is one.
    fn quickfix_title(&self, text: &mut Vec<u8>) {
        if !buf_is_quickfix(Some(self.buf)) {
            return;
        }
        let msg = if self.win.w_llist_ref().is_none() {
            MSG_QFLIST
        } else {
            MSG_LOCLIST
        };
        text.extend_from_slice(gettext(msg).to_bytes());
    }

    /// `%m`/`%M`: whether the buffer has unsaved changes.
    fn is_changed(&self) -> bool {
        buf_is_changed(self.buf)
    }

    /// `%b`/`%B`: the character under the cursor, with the line ending the
    /// file format actually uses.
    fn byte_value(&self) -> c_int {
        let num = self.byteval;
        if num == c_int::from(NL) {
            0
        } else if num == c_int::from(CAR) && self.fileformat() == EOL_MAC {
            c_int::from(NL)
        } else {
            num
        }
    }

    /// The buffer's `'fileformat'`, resolved.
    fn fileformat(&self) -> c_int {
        get_fileformat(self.buf)
    }

    /// `%S`: `'showcmd'`'s pending keys, but only in the option
    /// `'showcmdloc'` names.
    fn showcmd(&self, text: &mut Vec<u8>) {
        if !p_sc() {
            return;
        }
        if self.opt_idx as c_int != OPT_INVALID as c_int {
            let loc = p_sloc(find_option);
            if loc as c_int != self.opt_idx as c_int {
                return;
            }
        }
        text.extend_from_slice(SHOWCMD_BUF.get().as_cstr().to_bytes());
    }

    /// How wide the fold column is here, which is what `%C` draws.
    fn fold_column_width(&self) -> c_int {
        compute_foldcolumn(self.win, 0)
    }

    /// Draw the fold column's `fdc` glyphs into `text`, answering the
    /// highlight group they draw in.
    fn fold_glyphs(&self, fdc: c_int, text: &mut Vec<u8>) -> c_int {
        let mut glyphs = [ScreenChar::EMPTY; 9];
        // The line the fold item describes is `v:lnum`, not the cursor line.
        let lnum = number_as_lnum(vim_var(Vv::Lnum));
        let stc = self.stc();
        let mut fold_vcol = stc.fold_vcol.get();
        fill_foldcolumn(
            self.win,
            stc.foldinfo,
            stc.lnum,
            fdc,
            vim_var(Vv::Virtnum) < 0,
            &mut fold_vcol,
            &mut glyphs,
        );
        stc.fold_vcol.set(fold_vcol);
        for &glyph in &glyphs[..as_index(fdc)] {
            text.extend_from_slice(&glyph_bytes(glyph));
        }
        let cul = use_cursor_line_highlight(self.win, lnum);
        if cul { HLF_CLF } else { HLF_FC }
    }

    /// The buffer's `'filetype'`, which `%y` and `%Y` bracket.
    fn with_filetype<R>(&self, f: impl FnOnce(&[u8]) -> R) -> R {
        // The borrow ends before anything can `:set` it.
        f(self.buf.read().b_p_ft.bytes())
    }

    /// The sign in column `i`, and the highlight group it draws in.
    ///
    /// Answers `None` where there is no sign, which is drawn as two blanks
    /// in the default highlight.
    fn sign_text(&self, i: usize, text: &mut Vec<u8>) -> Option<c_int> {
        // The caller's loop is bounded by `w_scwidth`, which the signs
        // cover.
        let stc = self.stc();
        let sattr = stc.signs[i];
        if sattr.text[0] == ScreenChar::EMPTY || vim_var(Vv::Virtnum) != 0 {
            text.extend_from_slice(b"  ");
            return None;
        }
        push_sign_text(&sattr.text, text);
        let cul = stc.sign_cul_id;
        Some(if cul != 0 { cul } else { sattr.hl_id })
    }

    /// Whether the sign column is the number column and already has a sign
    /// in it, which is what makes `%l` draw the sign instead.
    fn number_column_has_sign(&self) -> bool {
        self.stc().signs[0].text[0] != ScreenChar::EMPTY
    }
}

impl Host for Env<'_> {
    fn value(&self, item: Item, text: &mut Vec<u8>) -> Value {
        let number = |number: c_int| Value {
            number: u32::try_from(number).ok(),
            ..Value::default()
        };
        // A flag is there or not. Looking its translation up takes longer than
        // the rest, so that is only for one that is.
        let short = |text: &mut Vec<u8>, is_set: bool, flag: &[u8]| {
            if is_set {
                text.extend_from_slice(flag);
            }
            Value {
                is_flag: true,
                ..Value::default()
            }
        };
        let flag = |text: &mut Vec<u8>, is_set: bool, flag: &'static CStr| {
            short(text, is_set, if is_set { tr(flag) } else { b"" })
        };
        let name = Value {
            keep_blanks: true,
            ..Value::default()
        };
        match item {
            Item::Name | Item::FullName | Item::Tail => {
                self.file_name(item == Item::FullName, item == Item::Tail, text);
                name
            }
            Item::Argument => {
                self.arg_number(text);
                name
            }
            Item::Keymap => {
                self.keymap(text);
                name
            }
            Item::Line if self.is_statuscol() => self.statuscol_number(text),
            Item::Line if self.buf.ml_flags().has(MlFlags::EMPTY) => number(0),
            Item::Line => number(self.win.cursor().lnum().get()),
            Item::LineCount => number(self.buf.line_count().get()),
            Item::Column => number(self.cursor_column()),
            Item::ScreenColumn => number((self.win.w_virtcol() + 1).get()),
            Item::OtherScreenColumn => {
                let column = (self.win.w_virtcol() + 1).get();
                if column == self.cursor_column() {
                    Value::default()
                } else {
                    number(column)
                }
            }
            Item::Percentage => number(self.percentage()),
            // It can be a name like "Top".
            Item::Position => {
                self.rel_pos(text);
                Value::default()
            }
            Item::PendingCommand => {
                self.showcmd(text);
                Value::default()
            }
            // Only printing ever sets this.
            Item::Page => number(0),
            Item::Buffer => number(self.buf.handle().get()),
            Item::Offset | Item::OffsetHex => Value {
                hexadecimal: item == Item::OffsetHex,
                ..number(self.cursor_byte())
            },
            Item::Char | Item::CharHex => Value {
                hexadecimal: item == Item::CharHex,
                ..number(self.byte_value())
            },
            Item::ReadOnly => flag(text, self.buf.b_p_ro() != 0, c"[RO]"),
            Item::ReadOnlyShort => short(text, self.buf.b_p_ro() != 0, b",RO"),
            Item::Help => flag(text, self.buf.b_help(), c"[Help]"),
            Item::HelpShort => short(text, self.buf.b_help(), b",HLP"),
            Item::Preview => flag(text, self.win.wo_pvw() != 0, c"[Preview]"),
            Item::PreviewShort => short(text, self.win.wo_pvw() != 0, b",PRV"),
            Item::FileType => {
                self.with_filetype(|ft| {
                    // Only when it fits the buffer upstream has for it.
                    if !ft.is_empty() && ft.len() < TMPLEN as usize - 3 {
                        text.push(b'[');
                        text.extend_from_slice(ft);
                        text.push(b']');
                    }
                });
                Value::default()
            }
            Item::FileTypeShort => {
                self.with_filetype(|ft| {
                    if !ft.is_empty() && ft.len() < TMPLEN as usize - 2 {
                        text.push(b',');
                        text.extend(ft.iter().map(|&b| upper(b)));
                    }
                });
                short(text, false, b"")
            }
            Item::Modified | Item::ModifiedShort => {
                let is_short = item == Item::ModifiedShort;
                let mark: &[u8] = match (self.is_changed(), self.buf.b_p_ma() == 0) {
                    (true, false) if is_short => b",+",
                    (true, false) => b"[+]",
                    (false, true) if is_short => b",-",
                    (false, true) => b"[-]",
                    (true, true) if is_short => b",+-",
                    (true, true) => b"[+-]",
                    (false, false) => b"",
                };
                short(text, true, mark)
            }
            Item::Quickfix => {
                self.quickfix_title(text);
                Value::default()
            }
            Item::FoldColumn if self.is_statuscol() => {
                let width = self.fold_column_width();
                if width <= 0 {
                    return Value::default();
                }
                Value {
                    columns: vec![Column {
                        start: 0,
                        group: self.fold_glyphs(width, text),
                        shows: Layer::FoldColumn,
                    }],
                    ..Value::default()
                }
            }
            Item::SignColumn if self.is_statuscol() => {
                let width = usize::try_from(self.win.w_scwidth()).unwrap_or(0);
                self.signs(width, text)
            }
            Item::FoldColumn | Item::SignColumn => Value::default(),
        }
    }

    fn evaluate(&self, expression: &[u8]) -> Option<Vec<u8>> {
        self.eval(expression)
    }

    fn highlight_group(&self, name: &[u8]) -> i32 {
        syn_name2id_bytes(name)
    }

    fn width(&self, text: &[u8]) -> usize {
        as_index(strsize(text))
    }

    fn first_char(&self, text: &[u8]) -> (usize, usize) {
        (as_index(ptr2cells_at(text)), c_cluster_len(text))
    }
}

impl Env<'_> {
    /// `%c`: the cursor's column, which is 0 in an empty line.
    fn cursor_column(&self) -> c_int {
        if !in_insert_mode() && self.empty_line {
            0
        } else {
            (self.win.cursor().col() + 1).get()
        }
    }

    /// `%o`: the cursor's byte in the buffer, from 1.
    fn cursor_byte(&self) -> c_int {
        let line = self.line_offset().filter(|&line| line >= 0);
        match line {
            Some(line) if !self.buf.ml_flags().has(MlFlags::EMPTY) => {
                let column = if !in_insert_mode() && self.empty_line {
                    0
                } else {
                    self.win.cursor().col().get()
                };
                line + 1 + column
            }
            _ => 0,
        }
    }

    /// `%l` in `'statuscolumn'`: `v:lnum` or `v:relnum`, whichever 'number'
    /// and 'relativenumber' ask for, or the sign that is there instead of it.
    fn statuscol_number(&self, text: &mut Vec<u8>) -> Value {
        let (nu, rnu) = (self.win.wo_nu() != 0, self.win.wo_rnu() != 0);
        if !(nu || rnu) || vim_var(Vv::Virtnum) != 0 {
            return Value::default();
        }
        if self.win.w_maxscwidth() == SCL_NUM && self.number_column_has_sign() {
            return self.signs(1, text);
        }
        let int = |number| c_int::try_from(number).unwrap_or(c_int::MAX);
        let relnum = int(vim_var(Vv::Relnum));
        // With both options the cursor line has its own number, on the left.
        let is_cursor_line = nu && relnum == 0;
        let number = if !rnu || is_cursor_line {
            int(vim_var(Vv::Lnum))
        } else {
            relnum
        };
        Value {
            number: u32::try_from(number).ok(),
            separator: Some(if rnu && is_cursor_line {
                Side::After
            } else {
                Side::Before
            }),
            ..Value::default()
        }
    }

    /// The first `width` sign columns.
    fn signs(&self, width: usize, text: &mut Vec<u8>) -> Value {
        let columns = (0..width).map(|at| Column {
            start: text.len(),
            group: self.sign_text(at, text).unwrap_or(0),
            shows: Layer::SignColumn,
        });
        Value {
            columns: columns.collect(),
            ..Value::default()
        }
    }
}

/// Set `name` to the number `value` as a string, the way `%{}` publishes the
/// real current buffer and window.
fn set_str_var(name: &CStr, value: c_int) {
    set_internal_string_var(name.to_bytes(), Some(value.to_string().as_bytes()));
}

/// `:unlet!` a variable this expansion published.
pub(super) fn unlet(name: &CStr) {
    let _ = do_unlet(name.to_bytes(), true);
}

/// `v:lnum`, `v:relnum` and `v:virtnum`, which `'statuscolumn'` items read.
fn vim_var(idx: Vv) -> VarNumber {
    get_vim_var_nr(idx)
}

/// Whether the editor is in Insert mode, which `%c`/`%o` ask about.
fn in_insert_mode() -> bool {
    STATE.get() & MODE_INSERT != 0
}

/// `toupper()` in the current locale, which is what `%Y` upper-cases with.
fn upper(byte: u8) -> u8 {
    u8::try_from(byte_toupper(c_int::from(byte))).unwrap_or(byte)
}

/// The text of the glyph `glyph`.
pub(super) fn glyph_bytes(glyph: ScreenChar) -> Vec<u8> {
    let mut bytes: SCharBuf = [0; SCHAR_BUF_SIZE];
    let len = schar_copy(&mut bytes, glyph);
    bytes[..len].to_vec()
}

/// A translated message, as bytes.
fn tr(msg: &'static CStr) -> &'static [u8] {
    gettext(msg).to_bytes()
}
