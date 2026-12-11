//! The screen changed size, and the autocommands that report it.
//!
//! [`win_new_screensize`] is the entry point when `'lines'` or `'columns'`
//! moved: it redistributes the new room over the frame tree and recomputes
//! every window's position.  The rest is the `WinScrolled`/`WinResized`
//! machinery -- [`snapshot_windows_scroll_size`] records every window's view
//! and size, [`scan_windows`] compares the current state against that
//! snapshot, and [`may_trigger_win_scrolled_resized`] fires the events with the
//! `v:event` dict [`win_info_dict`] builds.
//!
//! Original: `src/nvim/window.c`, Vim/Neovim, Vim license.

#![forbid(unsafe_code)]
// The globals here keep upstream's spelling; upper-casing them is a per-module rewrite.

use crate::autocmd::apply_autocmds_win;
use crate::autocmd::defs::AutoEvent;
use crate::memory::XString;
use crate::winlayer::Buf;
use core::ffi::c_int;
use std::ffi::CString;

use super::arith::NextCurwin;
use super::*;
use crate::autocmd::{event_ignored, has_event};
use crate::buffer::BufRef;
use crate::eval::typval::{DictRef, ListRef, dict_extend, tv_dict_alloc, tv_list_alloc};
use crate::eval::{get_v_event, restore_v_event};
use crate::ex_getln::compute_cmdrow;
use crate::global_cell::GlobalCell;
use crate::option::option_was_set;
use crate::option::vars::{P_WINDOW, p_ch, p_window};
use crate::options::OPT_WINDOW;
use crate::optionstr::OptStringRef;
use crate::os::libc::ptrdiff_t;
use crate::types::{LineNr, OptInt, SaveVEvent, TypVal, VarNumber};
use crate::ui::state::{COLUMNS, ROWS};
use crate::window::state::SKIP_WIN_FIX_SCROLL;
use crate::winfloat::win_reconfig_floats;
use crate::winlayer::{Win, windows};

/// The rows the frame tree has to itself: the screen minus the command line,
/// the tab line and a global status line.
fn frame_rows() -> c_int {
    let rows = OptInt::from(ROWS.get())
        - p_ch()
        - OptInt::from(tabline_rows())
        - OptInt::from(global_stl_rows());
    c_int::try_from(rows).unwrap_or(c_int::MIN)
}

pub fn win_new_screensize() {
    static OLD_ROWS: GlobalCell<c_int> = GlobalCell::new(0);
    static OLD_COLUMNS: GlobalCell<c_int> = GlobalCell::new(0);
    if OLD_ROWS.get() != ROWS.get() {
        // If 'window' uses the whole screen, keep it using the whole screen.
        if p_window() == OptInt::from(OLD_ROWS.get() - 1)
            || (OLD_ROWS.get() == 0 && !option_was_set(OPT_WINDOW))
        {
            P_WINDOW.set(OptInt::from(ROWS.get() - 1));
        }
        OLD_ROWS.set(ROWS.get());
        new_screen_rows();
    }
    if OLD_COLUMNS.get() != COLUMNS.get() {
        OLD_COLUMNS.set(COLUMNS.get());
        new_screen_cols();
    }
}

pub fn win_new_screen_rows() {
    new_screen_rows();
}

/// Give the windows the new number of screen rows.
pub(crate) fn new_screen_rows() {
    if windows().next().is_none() {
        return; // not initialized yet
    }
    let top = current_topframe();
    let h = frame_rows().max(top.min_height(NextCurwin::Unset));
    // First try setting the heights of windows with 'winfixheight'; if that
    // does not result in the right height, forget about that option.
    new_height(top, h, false, true, false);
    if !top.check_height(h) {
        new_height(top, h, false, false, false);
    }
    comp_positions();
    win_reconfig_floats();
    compute_cmdrow();
    TabPage::current().set_tp_ch_used(p_ch());
    if !SKIP_WIN_FIX_SCROLL.get() {
        fix_scroll(true);
    }
}

pub fn win_new_screen_cols() {
    new_screen_cols();
}

/// Give the windows the new number of screen columns.
pub(crate) fn new_screen_cols() {
    if windows().next().is_none() {
        return; // not initialized yet
    }
    let top = current_topframe();
    // First try setting the widths of windows with 'winfixwidth'; if that does
    // not result in the right width, forget about that option.
    new_width(top, COLUMNS.get(), false, true);
    if !top.check_width(COLUMNS.get()) {
        new_width(top, COLUMNS.get(), false, false);
    }
    comp_positions();
    win_reconfig_floats();
}

// ---------------------------------------------------------------------------
// WinScrolled and WinResized

pub fn snapshot_windows_scroll_size() {
    for mut wp in windows() {
        snapshot_window(&mut wp);
    }
}

/// Remember one window's view and size, so the next check can tell whether
/// either moved.
fn snapshot_window(window: &mut Win) {
    window.set_w_last_topline(window.w_topline());
    window.set_w_last_topfill(window.w_topfill());
    window.set_w_last_leftcol(window.w_leftcol());
    window.set_w_last_skipcol(window.w_skipcol());
    window.set_w_last_width(window.w_width());
    window.set_w_last_height(window.w_height());
}

pub fn may_make_initial_scroll_size_snapshot() {
    if !DID_INITIAL_SCROLL_SIZE_SNAPSHOT.get() {
        DID_INITIAL_SCROLL_SIZE_SNAPSHOT.set(true);
        snapshot_windows_scroll_size();
    }
}

/// A dictionary with the six numbers a `WinScrolled`/`WinResized` `v:event`
/// entry carries.
fn win_info_dict(deltas: [c_int; 6]) -> DictRef {
    let d_held = new_dict();
    let keys = [
        c"width".to_bytes(),
        c"height".to_bytes(),
        c"topline".to_bytes(),
        c"topfill".to_bytes(),
        c"leftcol".to_bytes(),
        c"skipcol".to_bytes(),
    ];
    for (key, value) in keys.iter().zip(deltas) {
        let tv = TypVal::Number(VarNumber::from(value));
        // The key is a distinct literal, so the add cannot fail.
        let added = d_held.edit().add_tv(key, &tv);
        debug_assert!(added.is_ok(), "a fresh dictionary rejected a key");
    }
    d_held
}

/// A fresh dictionary with one reference held, which is how upstream's
/// `v:event` entries start.
fn new_dict() -> DictRef {
    tv_dict_alloc()
}

/// What [`scan_windows`] is collecting on this pass: the counts and first
/// windows `may_trigger_win_scrolled_resized` needs, the window list
/// `WinResized` reports, or the per-window dictionary `WinScrolled` does.
#[derive(Debug)]
enum Scan<'a> {
    /// The first pass: how many windows changed size, and the first window of
    /// each kind.
    Counts {
        size_count: &'a mut c_int,
        first_scroll: &'a mut Option<Win>,
        first_size: &'a mut Option<Win>,
    },
    /// A list of the handles of every window that changed size.
    Winlist(&'a ListRef),
    /// A dictionary of per-window deltas, plus an `all` entry.
    Deltas(&'a DictRef),
}

/// Look for windows whose size or view has moved since the last snapshot, and
/// record them the way `what` asks for.
fn scan_windows(what: &mut Scan) {
    let mut tot = [0 as c_int; 6];
    for mut wp in windows() {
        if wp.w_floating() && wp.w_last_topline() == LineNr::ZERO {
            // A just-created float has no previous size to compare with.
            snapshot_window(&mut wp);
            continue;
        }
        let (ignore_scroll, ignore_resize) = {
            let held = wp.read();
            let eiw = held.w_onebuf_opt.wo_eiw.bytes();
            let out = (
                event_ignored(AutoEvent::WinScrolled, eiw, true),
                event_ignored(AutoEvent::WinResized, eiw, true),
            );
            drop(held);
            out
        };
        let size_changed = !ignore_resize
            && (wp.w_last_width() != wp.w_width() || wp.w_last_height() != wp.w_height());
        if size_changed {
            match what {
                Scan::Winlist(list) => {
                    let tv = TypVal::Number(VarNumber::from(wp.handle()));
                    list.edit().push(tv);
                }
                Scan::Counts {
                    size_count,
                    first_scroll,
                    first_size,
                } => {
                    **size_count += 1;
                    first_size.get_or_insert(wp);
                    if !ignore_scroll {
                        first_scroll.get_or_insert(wp);
                    }
                }
                Scan::Deltas(_) => {}
            }
        }
        let scroll_changed = !ignore_scroll
            && (wp.w_last_topline() != wp.w_topline()
                || wp.w_last_topfill() != wp.w_topfill()
                || wp.w_last_leftcol() != wp.w_leftcol()
                || wp.w_last_skipcol() != wp.w_skipcol());
        if scroll_changed && let Scan::Counts { first_scroll, .. } = what {
            first_scroll.get_or_insert(wp);
        }
        let Scan::Deltas(v_event) = what else {
            continue;
        };
        if !size_changed && !scroll_changed {
            continue;
        }
        let deltas = [
            wp.w_width() - wp.w_last_width(),
            wp.w_height() - wp.w_last_height(),
            wp.w_topline().get() - wp.w_last_topline().get(),
            wp.w_topfill() - wp.w_last_topfill(),
            wp.w_leftcol().get() - wp.w_last_leftcol().get(),
            wp.w_skipcol().get() - wp.w_last_skipcol().get(),
        ];
        let d = win_info_dict(deltas);
        let winid = wp.handle().to_string();
        if v_event.edit().add_dict(winid.as_bytes(), Some(d)).is_err() {
            break;
        }
        for (total, delta) in tot.iter_mut().zip(deltas) {
            *total += delta.abs();
        }
    }
    let Scan::Deltas(v_event) = what else {
        return;
    };
    let alldict = win_info_dict(tot);
    let _ = v_event.edit().add_dict(b"all", Some(alldict));
}

/// The window whose id and buffer an event is reported against.
#[derive(Debug)]
struct Subject {
    win: WinId,
    winid: CString,
    bufref: BufRef,
}

impl Subject {
    fn of(win: Win) -> Self {
        Subject {
            win: win.id(),
            winid: CString::new(win.handle().to_string())
                .expect("a decimal window id holds no NUL"),
            bufref: BufRef::of_opt(win.buffer_or_none()),
        }
    }

    /// The buffer to fire the event for: the window's own if it is still
    /// there, the current one otherwise.
    fn buffer(&mut self) -> Buf {
        self.bufref.get().unwrap_or_else(Buf::current)
    }

    /// The window to tell the handlers (`ev.win`): this one if an earlier
    /// autocommand has not freed it, the current one otherwise.
    fn window(&self) -> Win {
        valid_win(self.win).unwrap_or_else(Win::current)
    }
}

pub fn may_trigger_win_scrolled_resized() {
    static RECURSIVE: GlobalCell<bool> = GlobalCell::new(false);
    let (do_resize, do_scroll) = (
        has_event(AutoEvent::WinResized),
        has_event(AutoEvent::WinScrolled),
    );
    if RECURSIVE.get() || !(do_scroll || do_resize) || !DID_INITIAL_SCROLL_SIZE_SNAPSHOT.get() {
        return;
    }

    let mut size_count = 0;
    let mut first_scroll = None;
    let mut first_size = None;
    scan_windows(&mut Scan::Counts {
        size_count: &mut size_count,
        first_scroll: &mut first_scroll,
        first_size: &mut first_size,
    });
    let trigger_resize = do_resize && size_count > 0;
    let trigger_scroll = do_scroll && first_scroll.is_some();
    if !trigger_resize && !trigger_scroll {
        return;
    }

    let mut windows_list = None;
    if trigger_resize {
        let held = tv_list_alloc(size_count as ptrdiff_t);
        scan_windows(&mut Scan::Winlist(&held));
        windows_list = Some(held);
    }
    let mut scroll_dict = None;
    if trigger_scroll {
        let held = new_dict();
        scan_windows(&mut Scan::Deltas(&held));
        scroll_dict = Some(held);
    }

    // Both events use the same snapshot, so take the new one before either
    // fires.
    snapshot_windows_scroll_size();
    RECURSIVE.set(true);

    let mut resize = first_size.map(Subject::of);
    let mut scroll = first_scroll.map(Subject::of);
    if let Some(resize) = resize.as_mut().filter(|_| trigger_resize) {
        fire_resized(resize, windows_list);
    }
    if let Some(scroll) = scroll.as_mut().filter(|_| trigger_scroll) {
        fire_scrolled(scroll, scroll_dict);
    }
    RECURSIVE.set(false);
}

/// Fire `WinResized` with `v:event.windows` set to the resized windows.
fn fire_resized(resize: &mut Subject, windows_list: Option<ListRef>) {
    let mut save = SaveVEvent::default();
    let v_event = get_v_event(&mut save);
    if v_event.edit().add_list(b"windows", windows_list).is_ok() {
        let buf = resize.buffer();
        let name = XString::from_cstr(resize.winid.as_c_str());
        v_event.edit().set_keys_readonly();
        apply_autocmds_win(
            AutoEvent::WinResized,
            Some(name.clone()),
            Some(name),
            false,
            Some(buf),
            Some(resize.window()),
        );
    }
    restore_v_event(v_event, &mut save);
}

/// Fire `WinScrolled` with `v:event` holding the per-window deltas.
fn fire_scrolled(scroll: &mut Subject, scroll_dict: Option<DictRef>) {
    let mut save = SaveVEvent::default();
    let v_event = get_v_event(&mut save);
    if let Some(from) = scroll_dict.as_ref() {
        dict_extend(&v_event, from, b'm');
    }
    v_event.edit().set_keys_readonly();
    drop(scroll_dict);
    let buf = scroll.buffer();
    let name = XString::from_cstr(scroll.winid.as_c_str());
    apply_autocmds_win(
        AutoEvent::WinScrolled,
        Some(name.clone()),
        Some(name),
        false,
        Some(buf),
        Some(scroll.window()),
    );
    restore_v_event(v_event, &mut save);
}

// ---------------------------------------------------------------------------
// Saving and restoring every window's size

pub fn win_size_save() -> Vec<c_int> {
    let room = windows().count() * 2 + 1;
    let mut sizes = Vec::with_capacity(room);
    // The total number of rows first, so a restore can tell the screen did not
    // change size in between.
    sizes.push(frame_rows() + global_stl_rows() - last_stl_rows(false));
    for wp in windows() {
        sizes.push(wp.w_width() + wp.w_vsep_width());
        sizes.push(wp.w_height());
    }
    sizes
}

pub fn win_size_restore(sizes: &[c_int]) {
    if windows().count() * 2 + 1 != sizes.len()
        || OptInt::from(sizes[0])
            != OptInt::from(frame_rows() + global_stl_rows() - last_stl_rows(false))
    {
        return;
    }
    // Do this twice to handle some window layouts properly.
    for _ in 0..2 {
        let mut i = 1;
        for wp in windows() {
            let (width, height) = (sizes[i], sizes[i + 1]);
            i += 2;
            if !wp.w_floating() {
                wp.frame().set_width(width, true);
                setheight_win(height, wp);
            }
        }
    }
    comp_positions();
}
