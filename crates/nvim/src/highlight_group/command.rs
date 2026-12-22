//! [`do_highlight`], the `:highlight` command.
//!
//! The language is `hlgroup::command`'s; this is what the command does to
//! this editor: the listings, `Normal`'s colours becoming the screen's, the
//! redraws, and the messages.

#![forbid(unsafe_code)]

use crate::highlight::{color_by_name, hl_add_font_idx};
use crate::option::vars::P_BG;
use crate::semsg;
use ::attrtable::color::Spelling;
use core::ffi::{CStr, c_int};

use crate::drawscreen::state::UPDATING_SCREEN;
use crate::drawscreen::{UPD_NOT_VALID, UPD_SOME_VALID, redraw_all_later};
use crate::eval::vars::do_unlet;
use crate::highlight::state::{
    CTERM_NORMAL_BG_COLOR, CTERM_NORMAL_FG_COLOR, NEED_HIGHLIGHT_CHANGED, NORMAL_BG, NORMAL_FG,
    NORMAL_SP,
};
use crate::input::state::GOT_INT;
use crate::lua::executor::nlua_set_sctx;
use crate::message::{emsg, msg_ext_set_kind};
use crate::message_fmt::{msg_bytes, msg_cstr};
use crate::option::defs::{OptVal, OptionSetFlags};
use crate::option::{option_was_set, reset_option_was_set, set_option_value_give_err};
use crate::options::OPT_BACKGROUND;
use crate::runtime::state::CURRENT_SCTX;
use crate::startup::starting;
use crate::types::ScriptCtx;
use crate::ui::state::T_COLORS;
use crate::ui::state::UI_LINEGRID;
use crate::ui::{ui_default_colors_set, ui_has, ui_refresh, ui_rgb_attached};
use hlgroup::command::{self, Command, Effect, Keys, LinkFlags, Linked, Resolve, Which};
use hlgroup::{Given, LinkError};
use i18n::gettext;

use super::{
    E_GROUP_HAS_SETTINGS_HIGHLIGHT_LINK_IGNORED, HighlightError, group, highlight_attr_set_all,
    highlight_clear, highlight_list_one, highlight_num_groups, hl_has_settings, init_highlight,
    restore_cterm_colors, set_hl_attr, syn_check_group, syn_name2id_bytes, with_group, with_groups,
};
use crate::highlight_group::highlight_changed;

/// Handles `:highlight`.
///
/// `forceit` is the `!`, which allows a link over a group that has its own
/// settings; `init` marks the compiled-in defaults and colour schemes, which
/// do not overwrite anything the user set. `:highlight clear` calls back in
/// with both set for every group.
pub(crate) fn do_highlight(text: &CStr, forceit: bool, init: bool) {
    let command = match command::parse(text.to_bytes(), init) {
        Ok(command) => command,
        Err(why) => {
            let (LinkError::NotEnoughArguments { from } | LinkError::TooManyArguments { from }) =
                why;
            let arg0 = msg_cstr(&text[from..]);
            match why {
                LinkError::NotEnoughArguments { .. } => {
                    semsg!("E412: Not enough arguments: \":highlight link {arg0}\"");
                }
                LinkError::TooManyArguments { .. } => {
                    semsg!("E413: Too many arguments: \":highlight link {arg0}\"");
                }
            }
            return;
        }
    };

    match command {
        Command::ListAll => {
            msg_ext_set_kind(c"list_cmd");
            let mut id = 1;
            while id <= highlight_num_groups() && !GOT_INT.get() {
                // TODO(brammool): only call when the group has attributes set
                highlight_list_one(id);
                id += 1;
            }
        }
        Command::List(name) => {
            let id = syn_name2id_bytes(name);
            if id == 0 {
                let shown = msg_bytes(name);
                semsg!("E411: Highlight group not found: {shown}");
            } else {
                msg_ext_set_kind(c"list_cmd");
                highlight_list_one(id);
            }
        }
        Command::Link { default, from, to } => {
            let how = LinkFlags {
                default,
                force: forceit,
                init,
            };
            highlight_link(from, to, how);
        }
        Command::ClearAll => {
            let _ = do_unlet(b"g:colors_name", true);
            restore_cterm_colors();
            for id in 1..=highlight_num_groups() {
                highlight_clear(id);
            }
            init_highlight(true, true);
            highlight_changed();
            redraw_all_later(UPD_NOT_VALID);
        }
        Command::Define {
            default,
            clear,
            name,
            keys,
        } => define(
            text,
            name,
            keys,
            Define {
                default,
                clear,
                forceit,
                init,
            },
        ),
    }
}

/// The flags of one `:highlight {group} key=value ...`.
#[derive(Debug)]
struct Define {
    default: bool,
    clear: bool,
    forceit: bool,
    init: bool,
}

/// `:highlight [default] [clear] {name} key=value ...`, of the command
/// `text`.
fn define(text: &CStr, name: &[u8], keys: Keys<'_>, how: Define) {
    // Find the group name in the table. If it does not exist yet, add it.
    let id = syn_check_group(name);
    if id == 0 {
        return; // Failed.
    }

    // Return if "default" was used and the group already has settings.
    if how.default && hl_has_settings(id, true) {
        return;
    }

    // A copy, so that the end can tell whether anything actually changed.
    let before = group(id);
    let is_normal_group = before.is_normal();

    // Clear the highlighting for ":hi clear {group}" and ":hi clear".
    if how.clear || (how.forceit && how.init) {
        with_group(id, |entry| {
            entry.clear();
            if !how.clear {
                entry.given = Given::NONE;
            }
        });
    }

    // A refusal stops the pairs; what they stored so far stays.
    let mut did_change = false;
    let refused = !how.clear
        && store_keys(id, keys, how.init, is_normal_group, &mut did_change)
            .map_err(|why| HighlightError::of_key(why, text).report())
            .is_err();

    let mut did_highlight_changed = false;
    if !refused && is_normal_group {
        // Every group may be using "bg" and/or "fg", which just moved.
        highlight_attr_set_all();

        if !ui_has(UI_LINEGRID) && starting.get() == 0 {
            // Older UIs assume the screen is cleared after the Normal
            // group changes.
            ui_refresh();
        } else {
            // TUI and newer UIs repaint themselves; the UPD_NOT_VALID
            // redraw below still handles `guibg=fg` and friends.
            ui_default_colors_set();
        }
        did_highlight_changed = true;
        redraw_all_later(UPD_NOT_VALID);
    } else {
        set_hl_attr(id);
    }
    let origin = current_origin();
    with_group(id, |entry| entry.origin = origin);

    // Call `highlight_changed` once after a sequence of `:highlight`
    // commands, and only if an attribute actually changed.
    if (did_change || group(id) != before) && !did_highlight_changed {
        // Do not redraw while redrawing: evaluating 'statusline' can
        // change the StatusLine group.
        if !UPDATING_SCREEN.get() {
            redraw_all_later(UPD_NOT_VALID);
        }
        NEED_HIGHLIGHT_CHANGED.set(true);
    }
}

/// Stores each pair of `keys` in group `id`. `did_change` is what the last
/// RGB colour said about itself, as upstream's flag is.
fn store_keys(
    id: c_int,
    keys: Keys<'_>,
    init: bool,
    is_normal_group: bool,
    did_change: &mut bool,
) -> Result<(), hlgroup::KeyError> {
    for key in keys {
        let (key_at, key) = key?;
        let effect = with_group(id, |entry| entry.apply(key_at, key, init, &Editor))?;
        // Outside the borrow: 'background' can load a colour scheme.
        match effect {
            Effect::Cleared => continue,
            Effect::Stored => {}
            Effect::Cterm { fg, stored, color } => {
                if is_normal_group {
                    if fg {
                        CTERM_NORMAL_FG_COLOR.set(stored);
                    } else {
                        CTERM_NORMAL_BG_COLOR.set(stored);
                        guess_background(color);
                    }
                }
            }
            Effect::Gui { which, changed } => {
                *did_change = changed;
                if is_normal_group {
                    let entry = group(id);
                    match which {
                        Which::Fg => NORMAL_FG.set(entry.gui_fg.value),
                        Which::Bg => NORMAL_BG.set(entry.gui_bg.value),
                        Which::Sp => NORMAL_SP.set(entry.gui_sp.value),
                    }
                }
            }
        }
        with_group(id, |entry| entry.settle(init));
    }
    Ok(())
}

/// What a `:highlight` pair reads from the editor.
#[derive(Debug)]
struct Editor;

impl Resolve for Editor {
    fn normal_cterm(&self, fg: bool) -> i32 {
        if fg {
            CTERM_NORMAL_FG_COLOR.get()
        } else {
            CTERM_NORMAL_BG_COLOR.get()
        }
    }

    fn terminal_colors(&self) -> i32 {
        T_COLORS.get()
    }

    fn gui_color(&self, name: &[u8]) -> Option<(crate::highlight::RgbValue, Spelling)> {
        color_by_name(name)
    }

    fn font(&self, name: &[u8]) -> i32 {
        // An embedded NUL cannot reach here: the parse stopped at it.
        let owned = [name, b"\0"].concat();
        CStr::from_bytes_with_nul(&owned).map_or(-1, hl_add_font_idx)
    }
}

/// Where a setting made now comes from: the script and line being run, or
/// the Lua chunk.
pub(crate) fn current_origin() -> ScriptCtx {
    let mut origin = CURRENT_SCTX.get();
    origin.sc_lnum += sourcing_lnum();
    nlua_set_sctx(&mut origin);
    origin
}

/// `SOURCING_LNUM`: the line of the script being sourced.
pub(crate) fn sourcing_lnum() -> c_int {
    crate::runtime::sourcing_lnum().get()
}

/// `:highlight [default] link {from} {to}`.
fn highlight_link(from: &[u8], to: &[u8], how: LinkFlags) {
    let from_id = syn_check_group(from);
    let to_id = if to.starts_with(b"NONE") {
        0
    } else {
        syn_check_group(to)
    };
    if from_id <= 0 {
        return;
    }

    let origin = current_origin();
    match with_groups(|table| table.link(from_id, to_id, how, origin)) {
        Linked::Unchanged => {}
        Linked::Refused => {
            // Don't allow a link when the group already has highlighting,
            // unless '!' is used.
            if sourcing_name_is_null() && !how.default {
                emsg(gettext(E_GROUP_HAS_SETTINGS_HIGHLIGHT_LINK_IGNORED));
            }
        }
        Linked::Changed => {
            redraw_all_later(UPD_SOME_VALID);
            // Only call highlight_changed() once after multiple changes.
            NEED_HIGHLIGHT_CHANGED.set(true);
        }
    }
}

/// `SOURCING_NAME == NULL`: whether the innermost entry names a script.
fn sourcing_name_is_null() -> bool {
    !crate::runtime::has_sourcing_name()
}

/// A dark `Normal` background means `'background'` should be `dark`; fix
/// it if the user has not said otherwise.
fn guess_background(color: c_int) {
    // SAFETY: main-thread option calls.
    if ui_rgb_attached() || color < 0 {
        return;
    }
    let dark = if T_COLORS.get() < 16 {
        Some(color == 0 || color == 4)
    } else if color < 16 {
        // Limit the heuristic to the standard 16 colours.
        Some(color < 7 || color == 8)
    } else {
        None
    };
    let Some(dark) = dark else { return };
    if dark == (P_BG.first_byte() == b'd') || option_was_set(OPT_BACKGROUND) {
        return;
    }
    set_option_value_give_err(
        OPT_BACKGROUND,
        OptVal::static_string(if dark { c"dark" } else { c"light" }),
        OptionSetFlags::NONE,
    );
    reset_option_was_set(OPT_BACKGROUND);
}
