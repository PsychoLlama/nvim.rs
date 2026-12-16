//! Expanding a format for a window: what is around the `statusline` crate's
//! expansion.
//!
//! Original: `src/nvim/statusline.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use super::values::{Env, StcLine, glyph_bytes, unlet};
use crate::cstr;
use crate::drawline::MAX_STCWIDTH;
use crate::drawscreen::state::{REDRAW_NOT_ALLOWED, UPDATING_SCREEN};
use crate::eval::eval_to_string_safe;
use crate::eval::vars::set_var;
use crate::input::state::KEY_TYPED;
use crate::mbyte::char_at;
use crate::message::state::DID_EMSG;
use crate::narrow::{as_index, len_as_int};
use crate::option::defs::{OptIndex, OptionSetFlags};
use crate::option::{get_option_default, set_option_direct, was_set_insecurely};
use crate::options::OPT_INVALID;
use crate::runtime::SID_ERROR;
use crate::types::{ColNr, ScreenChar, TypVal, VarNumber};
use crate::winlayer::Win;
use ::statusline::{Click, Layout, Run, expand};
use core::ffi::c_int;

/// Where a format came from: the option that holds it, and the scope that
/// option was read in.
///
/// The pair decides two things and is never split: whether the expansion
/// runs in the sandbox (a `'statusline'` set from a modeline is not
/// trusted), and which option to reset to its default when expanding it
/// provokes an error.
#[derive(Debug)]
pub struct FmtSource {
    pub opt_idx: OptIndex,
    pub opt_scope: OptionSetFlags,
}

impl FmtSource {
    /// A format that is nobody's option — which is what switches the
    /// sandbox off, so `nvim_eval_statusline()` can never reach it.
    pub const NONE: FmtSource = FmtSource {
        opt_idx: OPT_INVALID,
        opt_scope: OptionSetFlags::NONE,
    };
}

/// What one expansion answered.
#[derive(Debug)]
pub struct StlOutput {
    /// The text, without a terminator.
    pub text: Vec<u8>,
    /// Its width in screen cells.
    pub width: c_int,
    /// The highlight runs. One can start past the end of the text.
    pub hl: Vec<Run>,
    /// Where each click region starts.
    pub clicks: Vec<(usize, Click)>,
    /// The fold column's virtual columns a `'statuscolumn'` `%C` wrote.
    pub fold_vcol: Option<[ColNr; 9]>,
}

impl Win {
    /// The text of [`Win::build_stl_str_hl`], without a fill character: for
    /// `'titlestring'` and `'iconstring'`.
    pub(crate) fn build_stl_text(
        self,
        room: usize,
        fmt: Vec<u8>,
        from: FmtSource,
        maxwidth: c_int,
    ) -> Vec<u8> {
        self.build_stl_str_hl(room, fmt, from, ScreenChar::EMPTY, maxwidth, None)
            .text
    }

    /// Build a string from the status line items in `fmt`, of fewer than `room`
    /// bytes. `stc` is the line of a `'statuscolumn'`.
    ///
    /// Normally works for this window, except when working for `'tabline'`,
    /// when it is `curwin`. `fmt` is the caller's own copy: expanding it can run
    /// a function that `:set`s the option it came from. This re-enters the
    /// editor, so nothing may be held across it.
    pub fn build_stl_str_hl(
        self,
        room: usize,
        fmt: Vec<u8>,
        from: FmtSource,
        fillchar: ScreenChar,
        maxwidth: c_int,
        stc: Option<StcLine<'_>>,
    ) -> StlOutput {
        let FmtSource { opt_idx, opt_scope } = from;
        let win = self;
        let save_redraw_not_allowed = REDRAW_NOT_ALLOWED.get();
        let save_key_typed = KEY_TYPED.get();
        let did_emsg_before = DID_EMSG.get();

        // Inside update_screen() we do not want redrawing a statusline, ruler or
        // title to trigger another redraw; it may loop forever.
        if UPDATING_SCREEN.get() {
            REDRAW_NOT_ALLOWED.set(true);
        }

        // A format set insecurely is evaluated in the sandbox. `opt_idx` is
        // `OPT_INVALID` when the caller is nvim_eval_statusline(), which is
        // therefore never sandboxed.
        let sandbox = opt_idx as c_int != OPT_INVALID as c_int && {
            was_set_insecurely(self, opt_idx, opt_scope)
        };

        // The format is read as the C string it stands for: to its first NUL.
        let mut fmt_bytes = fmt;
        fmt_bytes.truncate(cstr::until_nul(&fmt_bytes).len());
        // A format starting with "%!" is itself an expression, whose result is
        // the format actually used. Evaluating it can fail, in which case the
        // literal text is what gets rendered.
        let usefmt = if fmt_bytes.starts_with(b"%!") {
            let mut winid = TypVal::Number(VarNumber::from(win.handle().get()));
            let name = c"g:statusline_winid";
            set_var(name.to_bytes(), &mut winid, false);
            let expanded = eval_to_string_safe(&fmt_bytes[2..], sandbox, false);
            unlet(name);
            expanded.map_or(fmt_bytes, |text| cstr::until_nul(&text).to_vec())
        } else {
            fmt_bytes
        };

        let fill = glyph_bytes(if fillchar == ScreenChar::EMPTY {
            ScreenChar::ascii(b' ')
        } else {
            fillchar
        });

        // The cursor in windows other than the current one is not always
        // up to date, because of autocommands and timers.
        let buf = win.buffer();
        let lnum = win.cursor().lnum().min(buf.line_count());
        win.cursor().set_lnum(lnum);

        // Read the byte under the cursor now, in case an item needs it.
        let mut lines = buf.lines();
        let line = lines.line(lnum);
        let empty_line = line.is_empty();
        let len = ColNr::from_index(line.len());
        let byteval = if win.cursor().col() > len {
            // The line may have changed since the cursor column was checked, or
            // the line number was adjusted above.
            win.cursor().set_col(len);
            win.cursor().set_coladd(0);
            0
        } else {
            char_at(&line[win.cursor().col().as_usize()..]).get()
        };
        drop(line);

        let env = Env {
            win,
            buf,
            stc,
            opt_idx,
            sandbox,
            empty_line,
            byteval,
        };
        let layout = Layout {
            width: usize::try_from(maxwidth).unwrap_or(0),
            cut_above: env.stc.as_ref().map_or(0, |_| as_index(MAX_STCWIDTH)),
            fill: &fill,
            room,
        };
        let line = expand(usefmt, &layout, &env);

        REDRAW_NOT_ALLOWED.set(save_redraw_not_allowed);

        // An error here would mess up the display and might loop redrawing;
        // avoid that by setting the option back to its default.
        if opt_idx as c_int != OPT_INVALID as c_int && DID_EMSG.get() > did_emsg_before {
            let default = get_option_default(opt_idx, opt_scope);
            set_option_direct(opt_idx, default, opt_scope, SID_ERROR);
        }

        // A user function may reset KeyTyped; restore it.
        KEY_TYPED.set(save_key_typed);
        StlOutput {
            text: line.text,
            width: len_as_int(line.width),
            hl: line.runs,
            clicks: line.clicks,
            fold_vcol: env.stc.map(|stc| stc.fold_vcol.get()),
        }
    }
}
