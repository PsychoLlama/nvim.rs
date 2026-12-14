//! Showing the matches: the command-line popup menu and the wildmenu.
//!
//! The two renderings of the same match list.  [`cmdline_pum_create`] turns
//! it into `pum_display` items; [`redraw_wildmenu`] draws the one-line
//! statusline form instead.  [`cmdline_compl_use_pum`] is the choice between
//! them, and the `cmdline_compl_*` accessors are what the popup menu's own
//! drawing reads.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use super::*;
use crate::charset::{ptr2cells_at, transchar, transchar_byte};
use crate::cmdexpand::defs::{ExpandContext, MatchExtra};
use crate::cmdexpand::state::{SAVED_STATUS_OPTS, WILD_MENU_SHOWING};
use crate::cstr;
use crate::drawscreen::state::CMDLINE_ROW;
use crate::ex_getln::Cc;
use crate::ex_getln::cmd_screencol;
use crate::ex_getln::cmdline_ui_flush;
use crate::grid::{
    default_gridview, grid_line_fill, grid_line_flush, grid_line_puts, grid_line_start,
};
use crate::highlight::win_hl_attr;
use crate::highlight_group::HLF_WM;
use crate::mbyte::Codepoint;
use crate::mbyte::cluster_len;
use crate::menu::is_separator;
use crate::message::state::MSG_SCROLLED;
use crate::message::{msg_grid_view, msg_scroll_up};
use crate::option::csh_like_shell;
use crate::option::vars::{P_LS, P_WMH, WOP_FLAGS, p_ls, p_wmh};
use crate::options::OPT_WOP_FLAG_PUM;
use crate::popupmenu::{pum_display, pum_undisplay, pum_visible};
use crate::statusline::{fillchar_status_of, hl_attr};
use crate::ui::state::{COLUMNS, ROWS};
use crate::ui::state::{UI_CMDLINE, UI_POPUPMENU, UI_WILDMENU};
use crate::ui::ui_has;
use crate::window::{global_stl_height, last_status};
use crate::winlayer::graph::CMDLINE_WIN;
use crate::winlayer::{Win, current_topframe, last_window};
use core::ffi::{CStr, c_int, c_uint};
use std::rc::Rc;

/// The command line's completion popup menu: the rows, and what the menu's
/// drawing asks about the completion while it is up.
///
/// The rows own copies of the matches' text, and are shared with the menu.
#[derive(Debug)]
pub(crate) struct CmdlinePum {
    rows: Rc<[PumItem]>,
    /// The text the matches replaced, which the menu highlights in each
    /// item: upstream reads it as the command line's `xp_orig`.
    orig: Option<XString>,
    /// The context completed, for whether its matches were fuzzy.
    context: ExpandContext,
}

/// Create the completion popup menu with items from `matches`, or from the
/// completion's own matches when `matches` is `None`.
pub(crate) fn cmdline_pum_create(
    ccline: Cc,
    expand: &Expand,
    matches: Option<Vec<XString>>,
    showtail: bool,
    cmdline_unchanged: bool,
) {
    let list = matches.as_deref().unwrap_or(expand.matches());
    // Add all the completion matches, with what a `customlist` function
    // said about them.
    let extra = |i: usize| expand.extras.as_ref().and_then(|extras| extras.get(i));
    let rows = list
        .iter()
        .enumerate()
        .map(|(i, m)| {
            // C's string ends at the first NUL: a tag match under
            // 'wildoptions' "tagfile" packs the kind and file after its name.
            let m = m.as_cstr().to_bytes();
            let extra = extra(i);
            let field =
                |pick: fn(&MatchExtra) -> &Option<XString>| extra.and_then(|e| pick(e).clone());
            PumItem {
                // The abbreviation, or C's SHOW_MATCH(i).
                pum_text: field(|e| &e.abbr).unwrap_or_else(|| {
                    XString::from_bytes(if showtail {
                        &m[showmatches_gettail(m, false)..]
                    } else {
                        m
                    })
                }),
                pum_info: field(|e| &e.info),
                pum_extra: field(|e| &e.menu),
                pum_kind: field(|e| &e.kind),
                pum_cpt_source_idx: 0,
                pum_user_abbr_hlattr: -1,
                pum_user_kind_hlattr: -1,
            }
        })
        .collect();
    CMDLINE_PUM.set(Some(CmdlinePum {
        rows,
        orig: expand.orig.clone(),
        context: expand.context,
    }));

    // Compute the popup menu starting column.
    let line = ccline.bytes();
    let from = expand.pattern.min(line.len());
    let endpos = if showtail {
        from + showmatches_gettail(&line[from..], cmdline_unchanged)
    } else {
        from
    };
    let col = as_count(endpos);
    COMPL_STARTCOL.set(if ui_has(UI_CMDLINE) && CMDLINE_WIN.get().is_none() {
        col
    } else {
        cmd_screencol(col)
    });
}

pub fn cmdline_pum_display(changed_array: bool) {
    // Show a pending ext_cmdline first (after typeahead, say): the menu is
    // anchored to it.
    cmdline_ui_flush();
    // A share: placing the menu can run autocommands that remove it.
    let rows = CMDLINE_PUM.with(|pum| pum.as_ref().map(|pum| pum.rows.clone()));
    pum_display(
        rows.unwrap_or_else(|| Rc::from([])),
        COMPL_SELECTED.get(),
        changed_array,
        COMPL_STARTCOL.get(),
    );
}

/// True if the cmdline completion popup menu is being displayed.
pub fn cmdline_pum_active() -> bool {
    pum_visible() && CMDLINE_PUM.with(Option::is_some)
}

/// Remove the cmdline completion popup menu (if present) and free the list of
/// items.
pub fn cmdline_pum_remove(defer_redraw: bool) {
    pum_undisplay(!defer_redraw);
    CMDLINE_PUM.set(None);
}

pub(crate) fn cmdline_pum_cleanup(cclp: Cc) {
    cmdline_pum_remove(false);
    wildmenu_cleanup(cclp);
}

/// The text the cmdline completion's matches replaced, for the popup menu to
/// highlight in each item; `None` when there is no cmdline menu.
pub fn cmdline_compl_pattern() -> Option<XString> {
    CMDLINE_PUM.with(|pum| pum.as_ref().and_then(|pum| pum.orig.clone()))
}

/// True if the cmdline completion popup menu's matches are fuzzy ones.
pub fn cmdline_compl_is_fuzzy() -> bool {
    CMDLINE_PUM.with(|pum| {
        pum.as_ref().is_some_and(|pum| {
            let mut context = Expand::new();
            context.context = pum.context;
            cmdline_fuzzy_completion_supported(&context)
        })
    })
}

/// Whether the popup menu should be used for the cmdline completion wildmenu.
///
/// `need_wildmenu` says whether the current `'wildmode'` part wants one.
pub(crate) fn cmdline_compl_use_pum(need_wildmenu: bool) -> bool {
    (need_wildmenu
        && WOP_FLAGS.get() & OPT_WOP_FLAG_PUM as c_uint != 0
        && !(ui_has(UI_CMDLINE) && CMDLINE_WIN.get().is_none()))
        || ui_has(UI_WILDMENU)
        || (ui_has(UI_CMDLINE) && ui_has(UI_POPUPMENU))
}

/// The number of bytes that should be skipped in the wildmenu at the start
/// of `s`.
///
/// These are backslashes used for escaping.  Backslashes *are* shown in help
/// tags and in search pattern completion matches.
pub(crate) fn skip_wildmenu_char(expand: &Expand, s: &[u8]) -> usize {
    let at = |i: usize| s.get(i).copied().unwrap_or(0);
    let ctx = expand.context;
    let escaped = at(0) == b'\\' && at(1) != 0;
    if (escaped && ctx != ExpandContext::Help && ctx != ExpandContext::PatternInBuf)
        || ((ctx == ExpandContext::Menus || ctx == ExpandContext::Menunames)
            && (at(0) == b'\t' || escaped))
    {
        // TODO(bfredl): Why in the actual fuck are we special casing the
        // shell variety deep in the redraw logic?  Shell special
        // snowflakiness should already be eliminated multiple layers
        // before reaching the screen infrastructure.
        if expand.shell && csh_like_shell() && at(1) == b'\\' && at(2) == b'!' {
            return 2;
        }
        return 1;
    }
    0
}

/// The length of an item as it will be shown in the status line.
pub(crate) fn wildmenu_match_len(expand: &Expand, s: &CStr) -> c_int {
    let ctx = expand.context;
    let emenu = ctx == ExpandContext::Menus || ctx == ExpandContext::Menunames;

    // Check for menu separators - replace with '|'.
    if emenu && is_separator(s.to_bytes()) {
        return 1;
    }

    let s = s.to_bytes();
    let mut len = 0;
    let mut p = 0;
    while p < s.len() {
        p += skip_wildmenu_char(expand, &s[p..]);
        if p >= s.len() {
            break;
        }
        len += ptr2cells_at(&s[p..]);
        p += cluster_len(&s[p..]);
    }

    len
}

/// Show wildchar matches in the status line.
///
/// At least the `match_idx` item is shown.  We start at item `FIRST_MATCH` in
/// the list and show all matches that fit; if inversion is possible we use it,
/// else `=` characters are used.
pub(crate) fn redraw_wildmenu(
    expand: &Expand,
    matches: &[XString],
    match_idx: c_int,
    showtail: bool,
) {
    // Where the listing starts, remembered across redraws so that paging
    // through the matches does not jump.
    static FIRST_MATCH: GlobalCell<c_int> = GlobalCell::new(0);

    let num_matches = as_count(matches.len());
    // C's SHOW_MATCH().
    let show_match = |i: c_int| -> &CStr {
        let m = &matches[usize::try_from(i).unwrap_or(0)];
        let tail = if showtail {
            showmatches_gettail(m, false)
        } else {
            0
        };
        cstr::suffix(m.as_cstr(), tail)
    };

    let mut highlight = true;
    let mut selection: Option<(usize, c_int)> = None;
    let mut selend = 0;
    let mut add_left = false;
    let mut i;

    let mut match_idx = match_idx;
    if match_idx == -1 {
        // Don't show match but original text.
        match_idx = 0;
        highlight = false;
    }
    // Length in screen cells; count 1 for the ending ">".
    let mut clen = wildmenu_match_len(expand, show_match(match_idx)) + 3;
    if match_idx == 0 {
        FIRST_MATCH.set(0);
    } else if match_idx < FIRST_MATCH.get() {
        // Jumping left, as far as we can go.
        FIRST_MATCH.set(match_idx);
        add_left = true;
    } else {
        // Check if match fits on the screen.
        i = FIRST_MATCH.get();
        while i < match_idx {
            clen += wildmenu_match_len(expand, show_match(i)) + 2;
            i += 1;
        }
        if FIRST_MATCH.get() > 0 {
            clen += 2;
        }
        // Jumping right, put match at the left.
        if clen > COLUMNS.get() {
            FIRST_MATCH.set(match_idx);
            // If showing the last match, we can add some on the left.
            clen = 2;
            i = match_idx;
            while i < num_matches {
                clen += wildmenu_match_len(expand, show_match(i)) + 2;
                if clen >= COLUMNS.get() {
                    break;
                }
                i += 1;
            }
            if i == num_matches {
                add_left = true;
            }
        }
    }
    if add_left {
        while FIRST_MATCH.get() > 0 {
            clen += wildmenu_match_len(expand, show_match(FIRST_MATCH.get() - 1)) + 2;
            if clen >= COLUMNS.get() {
                break;
            }
            FIRST_MATCH.set(FIRST_MATCH.get() - 1);
        }
    }

    let (group, fillchar) = fillchar_status_of(Win::current());
    let attr = win_hl_attr(Win::current(), group as c_int);

    let mut buf = Vec::new();
    if FIRST_MATCH.get() > 0 {
        buf.extend_from_slice(b"< ");
    }
    clen = as_count(buf.len());

    i = FIRST_MATCH.get();
    while clen + wildmenu_match_len(expand, show_match(i)) + 2 < COLUMNS.get() {
        if i == match_idx {
            selection = Some((buf.len(), clen));
        }

        let s = show_match(i);
        // Check for menu separators - replace with '|'.
        let ctx = expand.context;
        let emenu = ctx == ExpandContext::Menus || ctx == ExpandContext::Menunames;
        if emenu && is_separator(s.to_bytes()) {
            let bar = transchar(Codepoint::byte(b'|'));
            let bar = cstr::in_bytes(&bar).to_bytes();
            buf.extend_from_slice(bar);
            clen += as_count(bar.len());
        } else {
            let s = s.to_bytes();
            let mut p = 0;
            while p < s.len() {
                p += skip_wildmenu_char(expand, &s[p..]);
                if p >= s.len() {
                    break;
                }
                clen += ptr2cells_at(&s[p..]);
                let l = cluster_len(&s[p..]);
                if l > 1 {
                    buf.extend_from_slice(&s[p..p + l]);
                    p += l;
                } else {
                    let shown = transchar_byte(s[p]);
                    buf.extend_from_slice(cstr::in_bytes(&shown).to_bytes());
                    p += 1;
                }
            }
        }
        if i == match_idx {
            selend = buf.len();
        }

        buf.extend_from_slice(b"  ");
        clen += 2;
        i += 1;
        if i == num_matches {
            break;
        }
    }

    if i != num_matches {
        buf.push(b'>');
        clen += 1;
    }

    let mut row = CMDLINE_ROW.get() - 1;
    if row >= 0 {
        if WILD_MENU_SHOWING.get() == 0 {
            if MSG_SCROLLED.get() > 0 {
                // Put the wildmenu just above the command line.  If there
                // is no room, scroll the screen one line up.
                if CMDLINE_ROW.get() == ROWS.get() - 1 {
                    msg_scroll_up(false, false);
                    MSG_SCROLLED.set(MSG_SCROLLED.get() + 1);
                } else {
                    CMDLINE_ROW.set(CMDLINE_ROW.get() + 1);
                    row += 1;
                }
                WILD_MENU_SHOWING.set(WM_SCROLLED);
            } else {
                // Create status line if needed by setting 'laststatus' to
                // 2.  Set 'winminheight' to zero to avoid that the window
                // is resized.
                if needs_status_line() {
                    SAVED_STATUS_OPTS.set(Some((p_ls(), p_wmh())));
                    P_LS.set(2);
                    P_WMH.set(0);
                    last_status(false);
                }
                WILD_MENU_SHOWING.set(WM_SHOWN);
            }
        }

        // Tricky: the wildmenu can be drawn either over a status line, or
        // at empty scrolled space in the message output.
        grid_line_start(
            if WILD_MENU_SHOWING.get() == WM_SCROLLED {
                msg_grid_view()
            } else {
                default_gridview()
            },
            row,
        );

        grid_line_puts(0, &buf, attr);
        if let Some((selstart, selstart_col)) = selection
            && highlight
        {
            grid_line_puts(
                selstart_col,
                &buf[selstart..selend],
                hl_attr(HLF_WM as c_int),
            );
        }

        grid_line_fill(clen, COLUMNS.get(), fillchar, attr);

        grid_line_flush();
    }

    current_topframe().redraw_last_status();
}

/// Whether the wildmenu has to turn 'laststatus' on to get a line to draw
/// in: upstream's `lastwin->w_status_height == 0 && global_stl_height() == 0`.
fn needs_status_line() -> bool {
    last_window().is_some_and(|wp| wp.w_status_height() == 0) && global_stl_height() == 0
}
