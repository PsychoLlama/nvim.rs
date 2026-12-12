//! Drawing a user format -- `'statusline'`, `'tabline'`, `'winbar'` and
//! `'rulerformat'`.
//!
//! [`win_redr_custom`] is the one renderer all four share, and it runs in
//! three stages: [`Target::of`] decides *where* to draw (which grid, which
//! row, how wide, with which fill character and highlight) and picks the
//! format up out of the right option; the expansion is then one [`StlJob`];
//! and [`paint_chunks`] walks the highlight runs the expander recorded,
//! painting each stretch of text with the attribute in force there -- or,
//! for `ext_messages`, packing the same stretches into the `msg_ruler`
//! event instead of drawing them.
//!
//! [`win_redr_winbar`] is the winbar entry point. [`redraw_ruler`] is the
//! `'ruler'` one: it decides whether the last line shows `'rulerformat'`
//! and hands it to [`win_redr_custom`]. There is no other ruler: the
//! default `'rulerformat'` is the one upstream's C used to draw
//! (ca07e505f9), and inside a status line it is part of `'statusline'`.
//!
//! Original: `src/nvim/statusline.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]

use crate::narrow::as_index;
use crate::narrow::number_as_int;
use crate::optionstr::{OptString, local_or_global};
use core::ffi::c_int;

use super::*;
use crate::ascii::ascii_isdigit;
use crate::charset::transstr_into;
use crate::drawscreen::state::RU_COL;
use crate::global_cell::GlobalCell;
use crate::grid::{default_grid_ref, schar_from_ascii};
use crate::highlight::Hlf;
use crate::highlight::state::{HIGHLIGHT_STLNC, HIGHLIGHT_USER};
use crate::highlight_group::{
    HLF_MSG, HLF_TPF, HLF_WBR, HLF_WBRNC, syn_id2attr, syn_name2id_bytes,
};
use crate::message::{msg_clr_eos, msg_grid_view};
use crate::normal::showcmd_update_clear_state;
use crate::option::defs::{OptIndex, OptionSetFlags};
use crate::option::find_option;
use crate::option::vars::{P_STL, P_WBR, p_ch, p_ru, p_ruf, p_sc, p_sloc, p_tal};
use crate::options::{OPT_RULERFORMAT, OPT_STATUSLINE, OPT_TABLINE, OPT_WINBAR};
use crate::optionstr::OptStringRef;
use crate::path::MAXPATHL;
use crate::state::mode::EDIT_SUBMODE;
use crate::statusline::defs::{StlHlRun, StlOpt};
use crate::types::{ApiString, Array, Integer, Object, OptInt, ScreenChar};
use crate::ui::state::UI_MESSAGES;
use crate::ui::state::{COLUMNS, ROWS};
use crate::ui::{ui_call_msg_ruler, ui_has};
use crate::window::lastwin_nofloating;

static DID_SHOW_EXT_RULER: GlobalCell<bool> = GlobalCell::new(false);

/// The screen grid itself, which is what everything but a floating window's
/// status line and the ruler-in-the-message-area is drawn on.
fn screen_canvas() -> GridRef {
    default_grid_ref()
}

/// Where one of the four formats is drawn, and what it is drawn with.
#[derive(Debug)]
struct Target {
    /// The grid and the row of it the line goes on.
    canvas: GridRef,
    row: c_int,
    /// The column the text starts at, and how many cells it may take.
    col: c_int,
    maxwidth: c_int,
    /// The pad character and the highlight the untouched cells carry.
    fillchar: ScreenChar,
    group: Hlf,
    attr: c_int,
}

/// The format to expand, a copy of the option's value, and which option it
/// came from.
#[derive(Debug)]
struct Source {
    fmt: Vec<u8>,
    opt: (OptIndex, OptionSetFlags),
}

impl Target {
    /// Set up for the task at hand: no `win` draws `'tabline'`, which belongs
    /// to no window; otherwise `draw_winbar` draws `'winbar'`, `draw_ruler`
    /// draws `'rulerformat'` (`ui_event` for a UI that has taken the message
    /// area over, the last line otherwise) and neither draws `'statusline'`.
    ///
    /// Answers `None` when there is nothing to draw -- a winbar scrolled off
    /// the top, a window without a status line, or a width of nothing.
    fn of(
        win: Option<Win>,
        draw_winbar: bool,
        draw_ruler: bool,
        ui_event: bool,
    ) -> Option<(Target, Source)> {
        let is_stl_global = stl_is_global();
        let floating = win.is_some_and(|w| w.w_floating()) && !is_stl_global;
        // A floating window owns its grid allocation.
        let own = || win.expect("a float is a window").grid_alloc();
        let canvas = if floating { own() } else { screen_canvas() };

        let Some(win) = win else {
            // 'tabline', always on the first row of the screen.
            let target = Target {
                canvas,
                row: 0,
                col: 0,
                maxwidth: COLUMNS.get(),
                fillchar: schar_from_ascii(b' '),
                group: HLF_TPF,
                attr: hl_attr(HLF_TPF),
            };
            let source = Source {
                fmt: p_tal(|value| value.to_bytes().to_vec()),
                opt: (OPT_TABLINE, OptionSetFlags::NONE),
            };
            return (target.maxwidth > 0).then_some((target, source));
        };

        if draw_winbar {
            let local = !win.read().w_onebuf_opt.wo_wbr.bytes().is_empty();
            let (mut row, mut col) = (-1, 0); // Row zero is the first row of text.
            // Scrolled off the top -- asked before the view is resolved,
            // since a window with no room for a winbar may have no grid.
            if row + win.w_grid().row_offset < 0 {
                return None;
            }
            let canvas = grid_adjust(win.w_grid(), &mut row, &mut col);
            let group = if win.is_current() { HLF_WBR } else { HLF_WBRNC };
            let maxwidth = win.w_view_width();
            reset_click_defs(win, ClickKind::Winbar, maxwidth);
            let target = Target {
                canvas,
                row,
                col,
                maxwidth,
                fillchar: win.fcs_wbr(),
                group,
                attr: win_hl(win, group as c_int),
            };
            let wbr = local_or_global(&win.read().w_onebuf_opt.wo_wbr, P_WBR).get();
            let source = Source {
                fmt: wbr.to_vec(),
                opt: (
                    OPT_WINBAR,
                    if local {
                        OptionSetFlags::LOCAL
                    } else {
                        OptionSetFlags::NONE
                    },
                ),
            };
            return (target.maxwidth > 0).then_some((target, source));
        }

        if draw_ruler {
            // The ruler is never part of a status line here: inside one it
            // is the status line's own `%{% &rulerformat %}`. It takes no
            // window-local highlights (b35a2e58e9, dc21aa07f7).
            let (fmt, row, col, maxwidth, canvas) = if ui_event {
                // A UI drawing the messages gets the whole format, its
                // item group expanded like any other (c5be331502), within
                // half the screen.
                let fmt = p_ruf(|value| value.to_bytes().to_vec());
                (fmt, 0, 0, COLUMNS.get() / 2, canvas)
            } else {
                // The leading group spec is what placed `RU_COL`; the ruler
                // runs from there to the right edge of the screen
                // (259e6fa9cc).
                let fmt = p_ruf(|value| ruler_body(value.to_bytes()).to_vec());
                let (mut row, mut col) = (ROWS.get() - 1, RU_COL.get().max(COLUMNS.get() / 2));
                let canvas = grid_adjust(msg_grid_view(), &mut row, &mut col);
                (fmt, row, col, COLUMNS.get() - col, canvas)
            };
            let target = Target {
                canvas,
                row,
                col,
                maxwidth,
                fillchar: schar_from_ascii(b' '),
                group: HLF_MSG,
                attr: hl_attr(HLF_MSG),
            };
            let source = Source {
                fmt,
                opt: (OPT_RULERFORMAT, OptionSetFlags::NONE),
            };
            return (target.maxwidth > 0).then_some((target, source));
        }

        // 'statusline'.
        let (row, col, maxwidth) = if is_stl_global {
            (ROWS.get() - number_as_int(p_ch()) - 1, 0, COLUMNS.get())
        } else if win.w_status_height() == 0 {
            return None;
        } else if win.w_floating() {
            (
                win.w_winrow_off() + win.w_view_height(),
                win.w_wincol_off(),
                win.w_view_width(),
            )
        } else {
            (
                win.w_winrow() + win.w_height(),
                win.w_wincol(),
                win.w_width(),
            )
        };
        let (group, fillchar) = fillchar_status_of(win);
        reset_click_defs(win, ClickKind::Status, maxwidth);
        let local = !win.read().w_onebuf_opt.wo_stl.bytes().is_empty();
        let stl = local_or_global(&win.read().w_onebuf_opt.wo_stl, P_STL).get();
        let source = Source {
            fmt: stl.to_vec(),
            opt: (
                OPT_STATUSLINE,
                if local {
                    OptionSetFlags::LOCAL
                } else {
                    OptionSetFlags::NONE
                },
            ),
        };
        let target = Target {
            canvas,
            row,
            col,
            maxwidth,
            fillchar,
            group,
            attr: win_hl(win, group as c_int),
        };
        (target.maxwidth > 0).then_some((target, source))
    }
}

/// `'rulerformat'` may open with `%-<width>(`, which reserves that many
/// columns; `RU_COL` already accounts for it, so the group spec is stepped
/// over here rather than expanded. Anything else after the `%` is a plain
/// item and the whole format is used.
fn ruler_body(ruf: &[u8]) -> &[u8] {
    let Some(&b'%') = ruf.first() else {
        return ruf;
    };
    let mut at = 1 + usize::from(ruf.get(1) == Some(&b'-'));
    // C reads the number with `atoi`, which stops at the first byte that is
    // not a digit -- and answers 0 for a leading zero run, which then is not
    // skipped. (A sign or blanks `atoi` would also take cannot start a
    // width here: the parser would not have accepted the option.)
    let digits = ruf[at..]
        .iter()
        .take_while(|&&b| ascii_isdigit(c_int::from(b)));
    // glibc's `atoi` is `(int) strtol`: saturated at a `long`, then cut.
    let value = digits.clone().fold(0i64, |acc, &digit| {
        acc.saturating_mul(10)
            .saturating_add(i64::from(digit - b'0'))
    });
    if number_as_int(value) != 0 {
        at += digits.count();
    }
    // Upstream reads the byte and steps past it in one `*stl++ != '('`, so a
    // format that is only a group spec ends up at the terminator.
    if ruf.get(at) == Some(&b'(') {
        &ruf[at + 1..]
    } else {
        ruf
    }
}

/// Which of a window's click definitions are meant.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ClickKind {
    Status,
    Winbar,
}

/// Free the click definitions recorded last time and make room for `width`
/// cells of new ones.
fn reset_click_defs(win: Win, kind: ClickKind, width: c_int) {
    let defs = match kind {
        ClickKind::Status => &mut win.edit().w_click_defs.status,
        ClickKind::Winbar => &mut win.edit().w_click_defs.winbar,
    };
    clear_click_defs(defs);
    reserve_click_defs(defs, width);
}

/// Spread this draw's click records over the definitions they belong in:
/// the tab page line's, or one of the window's two.
fn record_clicks(
    win: Option<Win>,
    draw_winbar: bool,
    recs: Vec<StlClickRecord>,
    text: &[u8],
    width: c_int,
) {
    match win {
        None => with_tab_click_defs(|defs| fill_click_defs(defs, recs, text, width, true)),
        // `Target::of` sized the window's definitions a moment ago.
        Some(w) => {
            let defs = if draw_winbar {
                &mut w.edit().w_click_defs.winbar
            } else {
                &mut w.edit().w_click_defs.status
            };
            fill_click_defs(defs, recs, text, width, false);
        }
    }
}

/// Paint the expanded line, one stretch per highlight run.
///
/// `content` packs the same stretches into an `ext_messages` array instead of
/// drawing them, which is how the ruler reaches a UI that has taken the
/// message area over.
///
/// Answers the column painting stopped at and the attribute in force there,
/// both of which the fill after it needs.
fn paint_chunks(
    target: &Target,
    line: &[u8],
    runs: &[StlHlRun],
    win: Option<Win>,
    mut content: Option<&mut Vec<Object>>,
) -> (c_int, c_int) {
    let mut transbuf = [0u8; MAXPATHL as usize];
    let mut col = target.col;
    let mut curattr = target.attr;
    let mut curgroup = target.group as c_int;
    let end = line.len();
    let mut p = 0;

    // A last turn past the runs closes the last stretch, at the end of the
    // line.
    for run in runs.iter().map(Some).chain(core::iter::once(None)) {
        let stop = run.map_or(end, |r| r.start);
        // Negative (`None`) is "to the end", as upstream's `ssize_t`.
        let textlen = stop.checked_sub(p);
        // Make all characters printable. `p` can be past the end of the
        // line -- the expander records a run at the truncation point -- and
        // there is then nothing left to transform.
        let src = line.get(p..).unwrap_or_default();
        let tsize = transstr_into(src, textlen, &mut transbuf, true);
        match content.as_deref_mut() {
            None => col += paint_text(col, &transbuf[..tsize], curattr),
            Some(content) => push_chunk(content, curattr, &transbuf[..tsize], curgroup),
        }

        let Some(run) = run else { break };
        p = run.start;
        (curattr, curgroup) = run_highlight(*run, target, curattr, win);
        if curattr != target.attr {
            curattr = combine_attr(target.attr, curattr);
        }
    }
    (col, curattr)
}

/// The attribute and highlight group one run switches to.
fn run_highlight(
    run: StlHlRun,
    target: &Target,
    curattr: c_int,
    win: Option<Win>,
) -> (c_int, c_int) {
    if run.userhl == 0 {
        return (target.attr, target.group as c_int);
    }
    if run.userhl < 0 {
        // A named group -- `%#Group#`, or the sign and fold columns' own.
        let new_attr = syn_id2attr(-run.userhl);
        let attr = if run.item == Some(StlOpt::HighlightComb) {
            combine_attr(curattr, new_attr)
        } else {
            new_attr
        };
        return (attr, -run.userhl);
    }
    // `%N*`: one of the nine User highlights -- or their "status line of a
    // window that is not the current one" counterparts, which only exist
    // for a window that has a status line of its own.
    let stlnc = win.is_some_and(|w| !w.is_current() && w.w_status_height() != 0);
    let idx = as_index(run.userhl - 1);
    let attr = if stlnc {
        HIGHLIGHT_STLNC.with(|hl| hl[idx])
    } else {
        HIGHLIGHT_USER.with(|hl| hl[idx])
    };
    let name = [b'U', b's', b'e', b'r', b"0123456789"[as_index(run.userhl)]];
    let group = syn_name2id_bytes(&name);
    (attr, group)
}

/// Append one `[attr, text, group]` chunk to an `ext_messages` array.
fn push_chunk(content: &mut Vec<Object>, attr: c_int, text: &[u8], group: c_int) {
    // The text is copied: the event outlives the buffer it was built in.
    let chunk = [
        Object::integer(Integer::from(attr)),
        Object::string(ApiString::from_bytes(text)),
        Object::integer(Integer::from(group)),
    ];
    content.push(Object::array(chunk));
}

/// Redraw the status line, window bar, ruler or tab line of `window` -- null for
/// `'tabline'`. `ui_event` sends the ruler to a UI that has taken the message
/// area over instead of drawing it.
pub(crate) fn win_redr_custom(
    window: Option<Win>,
    draw_winbar: bool,
    draw_ruler: bool,
    ui_event: bool,
) {
    static ENTERED: GlobalCell<bool> = GlobalCell::new(false);
    // A hidden window draws nothing, unless it is the current one under a
    // global status line.
    if !stl_is_global() && window.is_some_and(Win::config_hide) {
        return;
    }
    // There is a tiny chance of getting here recursively: redrawing a status
    // line can trigger redrawing the ruler or the tab line.
    if ENTERED.get() {
        return;
    }
    ENTERED.set(true);
    // Inside a context switch (an autocommand run for another buffer), draw
    // from the window the user is really in.
    let real_curwin =
        crate::context::switch::ctx_saved_curwin().map(crate::winlayer::graph::switch_to);
    draw_custom(window, draw_winbar, draw_ruler, ui_event);
    ENTERED.set(false);
    if let Some(saved) = real_curwin {
        saved.restore();
    }
}

/// [`win_redr_custom`] without the recursion guard.
fn draw_custom(window: Option<Win>, draw_winbar: bool, draw_ruler: bool, ui_event: bool) {
    let Some((target, source)) = Target::of(window, draw_winbar, draw_ruler, ui_event) else {
        return;
    };
    let (win, ewp) = (window, window.unwrap_or_else(Win::current));
    let opt_idx = source.opt.0;

    // Temporarily reset 'cursorbind': a side effect from moving the cursor
    // away and back is not wanted.
    let crb_save = ewp.wo_crb();
    ewp.set_wo_crb(0);
    let job = StlJob {
        win: ewp,
        fmt: source.fmt,
        opt: source.opt,
        fillchar: target.fillchar,
        maxwidth: target.maxwidth,
        room: MAXPATHL as usize,
        want_hl: true,
        // The ruler has no click definitions to fill.
        want_clicks: !draw_ruler,
        stc: None,
    };
    // The expander re-enters the editor; nothing is held across it.
    let built = job.run();
    if !draw_ruler {
        // Record where each click in the tab page line, status line or
        // window bar lands.
        record_clicks(win, draw_winbar, built.clicks, &built.text, target.maxwidth);
    }
    ewp.set_wo_crb(crb_save);

    let start_col = target.col;
    let mut content = ui_event.then(Vec::new);
    if !ui_event {
        screengrid_line_start(target.canvas, target.row, 0);
    }
    let (col, curattr) = paint_chunks(&target, &built.text, &built.hl, win, content.as_mut());

    // `%S` drew the pending command here, so it is shown (b2570e6852).
    if p_sc() && p_sloc(find_option) as c_int == opt_idx as c_int {
        showcmd_update_clear_state();
    }

    if let Some(content) = content {
        ui_call_msg_ruler(content.into());
        DID_SHOW_EXT_RULER.set(true);
        return;
    }
    paint_fill(col, start_col + target.maxwidth, target.fillchar, curattr);
    paint_flush();
}

/// Redraw `window`'s window bar from `'winbar'`.
pub fn win_redr_winbar(window: Win) {
    static ENTERED: GlobalCell<bool> = GlobalCell::new(false);
    // Reached recursively when the winbar contains an expression that
    // triggers a redraw.
    if ENTERED.get() {
        return;
    }
    ENTERED.set(true);
    let win = window;
    if win.w_winbar_height() != 0
        && is_redrawing()
        && (P_WBR.first_byte() != 0 || !win.read().w_onebuf_opt.wo_wbr.bytes().is_empty())
    {
        win_redr_custom(Some(window), true, false, false);
    }
    ENTERED.set(false);
}

// ---------------------------------------------------------------------------
// The ruler

/// Whether the ruler was last drawn on the last line, so that it can be
/// cleared again (81261804a8).
static DID_SHOW_RULER: GlobalCell<bool> = GlobalCell::new(false);

/// Redraw the ruler on the last line: `'rulerformat'`, whose default draws
/// `line,col` and the relative position (ca07e505f9).
pub fn redraw_ruler() {
    // The ruler belongs to the window it describes, unless that window has a
    // status line of its own to put it on -- then it is the last window's.
    // A hidden window (a context switch's) has none of its own.
    let cur = Win::current();
    let use_cur = !cur.config_hide() && cur.w_status_height() == 0;
    let win = if use_cur {
        cur
    } else {
        lastwin_nofloating(None)
    };
    let is_stl_global = stl_is_global();

    // Should the ruler be drawn at all? If not, clear what was drawn before.
    let part_of_status = win.w_status_height() != 0 || is_stl_global;
    if !p_ru() || part_of_status || (p_ch() == 0 as OptInt && !ui_has(UI_MESSAGES)) {
        if DID_SHOW_EXT_RULER.get() && ui_has(UI_MESSAGES) {
            ui_call_msg_ruler(Array::new());
            DID_SHOW_EXT_RULER.set(false);
        } else if DID_SHOW_RULER.get() && !ui_has(UI_MESSAGES) {
            msg_clr_eos();
        }
        DID_SHOW_RULER.set(false);
        return;
    }

    // `redraw_ruler()` can be called after deleting lines but before the
    // cursor has been corrected, so the line number may be out of range.
    if win.cursor().lnum() > win.buffer().line_count() {
        return;
    }
    // Not while insert-completion is running: it might overwrite the (long)
    // mode message.
    if EDIT_SUBMODE.get().is_some() {
        return;
    }

    win_redr_custom(Some(win), false, true, ui_has(UI_MESSAGES));
    DID_SHOW_RULER.set(!ui_has(UI_MESSAGES));
}
