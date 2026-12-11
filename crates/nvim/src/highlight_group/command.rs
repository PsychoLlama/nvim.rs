//! [`do_highlight`], the `:highlight` command.
//!
//! It parses `:hi [default] {group} key=value ...` — and the `clear` and
//! `link` forms — writing what it finds into the group's table entry. Each
//! key family has its own rules about what `default` and `init` mean for an
//! already-set value, which is why they are one function each rather than a
//! table.

#![forbid(unsafe_code)]

use crate::highlight::{HlAttrFlags, hl_add_font_idx};
use crate::option::vars::P_BG;
use crate::semsg;
use core::ffi::{CStr, c_int};

use crate::ascii::ascii_isdigit;
use crate::drawscreen::state::UPDATING_SCREEN;
use crate::drawscreen::{UPD_NOT_VALID, UPD_SOME_VALID, redraw_all_later};
use crate::eval::vars::do_unlet;
use crate::ex_docmd::ends_excmd;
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
use crate::os::cshim::gettext;
use crate::runtime::state::CURRENT_SCTX;
use crate::startup::starting;
use crate::ui::state::T_COLORS;
use crate::ui::state::UI_LINEGRID;
use crate::ui::{ui_default_colors_set, ui_has, ui_refresh, ui_rgb_attached};

use crate::memory::ThinCString;

use super::{
    ATTR_NAMES, COLOR_IDX_NONE, E_GROUP_HAS_SETTINGS_HIGHLIGHT_LINK_IGNORED, HighlightError,
    SG_CTERM, SG_GUI, SG_LINK, cterm_color_index, group, highlight_attr_set_all, highlight_clear,
    highlight_list_one, highlight_num_groups, hl_has_settings, init_highlight, lookup_color,
    name_to_color, restore_cterm_colors, set_hl_attr, syn_check_group, syn_name2id_bytes,
    with_group,
};
use crate::highlight_group::highlight_changed;

/// The command line being parsed, as bytes plus the C string the error
/// messages need: several of them print the rest of the line from the key
/// that failed.
#[derive(Debug)]
struct Line<'a> {
    text: &'a CStr,
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Line<'a> {
    fn new(text: &'a CStr) -> Self {
        Self {
            text,
            bytes: text.to_bytes(),
            at: 0,
        }
    }

    fn peek(&self) -> u8 {
        self.bytes.get(self.at).copied().unwrap_or(0)
    }

    fn at_end(&self) -> bool {
        ends_excmd(self.peek())
    }

    /// The rest of the line from offset `at`, for `%s` in an error message.
    fn tail(&self, at: usize) -> &'a CStr {
        &self.text[at.min(self.bytes.len())..]
    }

    fn skip_white(&mut self) {
        while matches!(self.peek(), b' ' | b'\t') {
            self.at += 1;
        }
    }

    /// Consumes up to the next white space and answers what was skipped.
    fn word(&mut self) -> &'a [u8] {
        let start = self.at;
        while !matches!(self.peek(), 0 | b' ' | b'\t') {
            self.at += 1;
        }
        &self.bytes[start..self.at]
    }

    /// [`Self::word`] followed by the white space after it.
    fn word_then_space(&mut self) -> &'a [u8] {
        let word = self.word();
        self.skip_white();
        word
    }
}

/// Handles `:highlight`.
///
/// `forceit` is the `!`, which allows a link over a group that has its own
/// settings; `init` marks the compiled-in defaults and colour schemes, which
/// do not overwrite anything the user set. `:highlight clear` calls back in
/// with both set for every group.
pub(crate) fn do_highlight(text: &CStr, forceit: bool, init: bool) {
    let mut line = Line::new(text);

    // No argument: list all highlighting.
    if !init && line.at_end() {
        msg_ext_set_kind(c"list_cmd");
        let mut id = 1;
        while id <= highlight_num_groups() && !GOT_INT.get() {
            // TODO(brammool): only call when the group has attributes set
            highlight_list_one(id);
            id += 1;
        }
        return;
    }

    let mut name = line.word_then_space();
    let dodefault = b"default".starts_with(name);
    if dodefault {
        name = line.word_then_space();
    }
    // An else-if chain, not two tests: the empty word left by a bare
    // `:hi default` is a prefix of both, and upstream calls it `clear`.
    let doclear = b"clear".starts_with(name);
    let dolink = !doclear && b"link".starts_with(name);

    // ":highlight {group-name}": list highlighting for one group.
    if !doclear && !dolink && line.at_end() {
        let id = syn_name2id_bytes(name);
        if id == 0 {
            let shown = msg_bytes(name);
            semsg!("E411: Highlight group not found: {shown}");
        } else {
            msg_ext_set_kind(c"list_cmd");
            highlight_list_one(id);
        }
        return;
    }

    if dolink {
        highlight_link(&mut line, forceit, init, dodefault);
        return;
    }

    if doclear {
        name = line.word_then_space();
        if name.is_empty() {
            // ":highlight clear": back to the compiled-in defaults.
            let _ = do_unlet(b"g:colors_name", true);
            restore_cterm_colors();
            for id in 1..=highlight_num_groups() {
                highlight_clear(id);
            }
            init_highlight(true, true);
            highlight_changed();
            redraw_all_later(UPD_NOT_VALID);
            return;
        }
    }

    // Find the group name in the table. If it does not exist yet, add it.
    let id = syn_check_group(name);
    if id == 0 {
        return; // Failed.
    }

    // Return if "default" was used and the group already has settings.
    if dodefault && hl_has_settings(id, true) {
        return;
    }

    // A copy, so that the end can tell whether anything actually changed.
    let before = group(id);
    let is_normal_group = before.name_u == c"NORMAL";

    // Clear the highlighting for ":hi clear {group}" and ":hi clear".
    if doclear || (forceit && init) {
        highlight_clear(id);
        if !doclear {
            with_group(id, |entry| entry.set = 0);
        }
    }

    let mut state = KeyLoop {
        id,
        init,
        is_normal_group,
        did_change: false,
    };
    // A refusal stops the key loop; what it stored so far stays.
    let refused = !doclear && state.run(&mut line).map_err(|why| why.report()).is_err();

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
    with_group(id, |entry| {
        entry.script_ctx = CURRENT_SCTX.get();
        entry.script_ctx.sc_lnum += sourcing_lnum();
        nlua_set_sctx(&mut entry.script_ctx);
    });

    // Call `highlight_changed` once after a sequence of `:highlight`
    // commands, and only if an attribute actually changed.
    if (state.did_change || group(id) != before) && !did_highlight_changed {
        // Do not redraw while redrawing: evaluating 'statusline' can
        // change the StatusLine group.
        if !UPDATING_SCREEN.get() {
            redraw_all_later(UPD_NOT_VALID);
        }
        NEED_HIGHLIGHT_CHANGED.set(true);
    }
}

/// `SOURCING_LNUM`: the line of the script being sourced.
pub(crate) fn sourcing_lnum() -> c_int {
    crate::runtime::sourcing_lnum().get()
}

/// `:highlight [default] link {from} {to}`.
fn highlight_link(line: &mut Line, forceit: bool, init: bool, dodefault: bool) {
    // SAFETY: the caller's live line, and the editor's own tables.
    let from_at = line.at;
    let from = line.word_then_space();
    let to = line.word_then_space();
    if from.is_empty() || to.is_empty() {
        let arg0 = msg_cstr(line.tail(from_at));
        semsg!("E412: Not enough arguments: \":highlight link {arg0}\"");
        return;
    }
    if !line.at_end() {
        let arg0 = msg_cstr(line.tail(from_at));
        semsg!("E413: Too many arguments: \":highlight link {arg0}\"");
        return;
    }

    let from_id = syn_check_group(from);
    let to_id = if to.starts_with(b"NONE") {
        0
    } else {
        syn_check_group(to)
    };

    if from_id <= 0 {
        return;
    }
    if dodefault && (forceit || group(from_id).deflink == 0) {
        with_group(from_id, |entry| {
            entry.deflink = to_id;
            entry.deflink_sctx = CURRENT_SCTX.get();
            entry.deflink_sctx.sc_lnum += sourcing_lnum();
            nlua_set_sctx(&mut entry.deflink_sctx);
        });
    }

    let entry = group(from_id);
    if init && entry.set != 0 {
        return;
    }
    if to_id > 0 && !forceit && !init && hl_has_settings(from_id, dodefault) {
        // Don't allow a link when the group already has highlighting,
        // unless '!' is used.
        if sourcing_name_is_null() && !dodefault {
            emsg(gettext(E_GROUP_HAS_SETTINGS_HIGHLIGHT_LINK_IGNORED));
        }
    } else if entry.link != to_id
        || entry.script_ctx.sc_sid != CURRENT_SCTX.get().sc_sid
        || entry.cleared
    {
        with_group(from_id, |entry| {
            if !init {
                entry.set |= SG_LINK.cast_signed();
            }
            entry.link = to_id;
            entry.script_ctx = CURRENT_SCTX.get();
            entry.script_ctx.sc_lnum += sourcing_lnum();
            nlua_set_sctx(&mut entry.script_ctx);
            entry.cleared = false;
        });
        redraw_all_later(UPD_SOME_VALID);
        // Only call highlight_changed() once after multiple changes.
        NEED_HIGHLIGHT_CHANGED.set(true);
    }
}

/// `SOURCING_NAME == NULL`: whether the innermost entry names a script.
fn sourcing_name_is_null() -> bool {
    !crate::runtime::has_sourcing_name()
}

/// The `key=value` pairs of one `:highlight {group} ...` command.
#[derive(Debug)]
struct KeyLoop {
    id: c_int,
    init: bool,
    is_normal_group: bool,
    /// A `gui*=` handler said the value it wrote differs from the old one.
    did_change: bool,
}

impl KeyLoop {
    /// Applies every `key=value` pair, stopping at the first one refused.
    fn run(&mut self, line: &mut Line) -> Result<(), HighlightError> {
        while !line.at_end() {
            let key_at = line.at;
            let rest = |line: &Line| ThinCString::from_cstr(line.tail(key_at));
            if line.peek() == b'=' {
                return Err(HighlightError::UnexpectedEqualSign(rest(line)));
            }

            // Isolate the key: "term", "ctermfg", "guibg", ...
            let start = line.at;
            while !matches!(line.peek(), 0 | b' ' | b'\t' | b'=') {
                line.at += 1;
            }
            let key = line.bytes[start..line.at].to_ascii_uppercase();
            if key.len() > 63 {
                return Err(HighlightError::TooLong);
            }
            line.skip_white();

            if key == b"NONE" {
                if !self.init || group(self.id).set == 0 {
                    if !self.init {
                        with_group(self.id, |entry| {
                            entry.set |= (SG_CTERM + SG_GUI).cast_signed()
                        });
                    }
                    highlight_clear(self.id);
                }
                continue;
            }

            if line.peek() != b'=' {
                return Err(HighlightError::MissingEqualSign(rest(line)));
            }
            line.at += 1;
            line.skip_white();

            // Isolate the argument, which may be 'quoted'.
            let quoted = line.peek() == b'\'';
            let arg_at = line.at + usize::from(quoted);
            let end = if quoted {
                match line.bytes[arg_at..].iter().position(|&b| b == b'\'') {
                    Some(at) => arg_at + at,
                    None => return Err(HighlightError::InvalidArgument(rest(line))),
                }
            } else {
                let mut at = line.at;
                while !matches!(line.bytes.get(at).copied().unwrap_or(0), 0 | b' ' | b'\t') {
                    at += 1;
                }
                at
            };
            line.at = end;
            if end == arg_at {
                return Err(HighlightError::MissingArgument(rest(line)));
            }
            if end - arg_at > 511 {
                return Err(HighlightError::TooLong);
            }
            let arg = &line.bytes[arg_at..end];
            if quoted {
                line.at += 1;
            }

            self.store(&key, arg, line.tail(key_at))?;

            with_group(self.id, |entry| {
                entry.cleared = false;
                // When highlighting has been given for a group, don't
                // link it.
                if !self.init || entry.set & SG_LINK.cast_signed() == 0 {
                    entry.link = 0;
                }
            });
            line.skip_white();
        }
        Ok(())
    }

    /// Applies one `key=arg` pair. `key_start` is the rest of the command
    /// line from the key, for the messages.
    fn store(&mut self, key: &[u8], arg: &[u8], key_start: &CStr) -> Result<(), HighlightError> {
        match key {
            b"TERM" | b"CTERM" | b"GUI" => self.set_attrs(key, arg),
            b"CTERMFG" | b"CTERMBG" => self.set_cterm_color(key, arg, key_start),
            b"GUIFG" | b"GUIBG" | b"GUISP" => {
                self.set_gui_color(key, arg);
                Ok(())
            }
            // Upstream's chain tests the init guard in the key's own
            // condition, so a default `font=` for a group already given
            // `gui=` falls through to "Illegal argument".
            b"FONT" if !(self.init && group(self.id).set & SG_GUI.cast_signed() != 0) => {
                self.set_font(arg);
                Ok(())
            }
            // The raw terminal codes are ignored.
            b"START" | b"STOP" => Ok(()),
            b"BLEND" => {
                let blend = if arg == b"NONE" { -1 } else { parse_int(arg) };
                with_group(self.id, |entry| entry.blend = blend);
                Ok(())
            }
            _ => Err(HighlightError::IllegalKey(ThinCString::from_cstr(
                key_start,
            ))),
        }
    }

    /// `font=`: the font a GUI is to draw the group in, `NONE` for none.
    fn set_font(&mut self, arg: &[u8]) {
        let font = if arg == b"NONE" {
            -1
        } else {
            // An embedded NUL cannot reach here: the parse stopped at it.
            let owned = [arg, b"\0"].concat();
            CStr::from_bytes_with_nul(&owned).map_or(-1, hl_add_font_idx)
        };
        with_group(self.id, |entry| {
            if !self.init {
                entry.set |= SG_GUI.cast_signed();
            }
            entry.font = font;
        });
    }

    /// `term=`/`cterm=`/`gui=`: a comma-separated list of attribute names.
    fn set_attrs(&mut self, key: &[u8], arg: &[u8]) -> Result<(), HighlightError> {
        let mut attr = HlAttrFlags::NONE;
        let mut off = 0;
        while off < arg.len() {
            // Reverse order, as upstream: the longer names have to be tried
            // first, since `underdouble` starts with `under`.
            let found = ATTR_NAMES.iter().rev().find(|(name, _)| {
                let name = name.to_bytes();
                arg[off..].len() >= name.len()
                    && arg[off..off + name.len()].eq_ignore_ascii_case(name)
            });
            let Some(&(name, flag)) = found else {
                return Err(HighlightError::IllegalValue(ThinCString::from_bytes(arg)));
            };
            if flag.has(HlAttrFlags::UNDERLINE_MASK) {
                // The underline styles share a field.
                attr -= HlAttrFlags::UNDERLINE_MASK;
            }
            attr |= flag;
            off += name.count_bytes();
            if arg.get(off) == Some(&b',') {
                off += 1;
            }
        }

        // "term=" is accepted and ignored.
        if key[0] == b'C' {
            if !self.init || group(self.id).set & SG_CTERM.cast_signed() == 0 {
                with_group(self.id, |entry| {
                    if !self.init {
                        entry.set |= SG_CTERM.cast_signed();
                    }
                    entry.cterm = attr;
                    entry.cterm_bold = false;
                });
            }
        } else if key[0] == b'G' && (!self.init || group(self.id).set & SG_GUI.cast_signed() == 0) {
            with_group(self.id, |entry| {
                if !self.init {
                    entry.set |= SG_GUI.cast_signed();
                }
                entry.gui = attr;
            });
        }
        Ok(())
    }

    /// `ctermfg=`/`ctermbg=`: a number, `fg`/`bg`, or one of the sixteen
    /// colour names.
    fn set_cterm_color(
        &mut self,
        key: &[u8],
        arg: &[u8],
        key_start: &CStr,
    ) -> Result<(), HighlightError> {
        let foreground = key[5] == b'F';
        if self.init && group(self.id).set & SG_CTERM.cast_signed() != 0 {
            return Ok(());
        }
        if !self.init {
            with_group(self.id, |entry| entry.set |= SG_CTERM.cast_signed());
        }
        // Setting the foreground colour undoes a "bold" that was only
        // there to reach a light colour.
        if foreground && group(self.id).cterm_bold {
            with_group(self.id, |entry| {
                entry.cterm -= HlAttrFlags::BOLD;
                entry.cterm_bold = false;
            });
        }

        let color = if arg.first().is_some_and(|&b| ascii_isdigit(c_int::from(b))) {
            parse_int(arg)
        } else if arg.eq_ignore_ascii_case(b"fg") {
            if CTERM_NORMAL_FG_COLOR.get() == 0 {
                return Err(HighlightError::FgUnknown);
            }
            CTERM_NORMAL_FG_COLOR.get().wrapping_sub(1)
        } else if arg.eq_ignore_ascii_case(b"bg") {
            if CTERM_NORMAL_BG_COLOR.get() <= 0 {
                return Err(HighlightError::BgUnknown);
            }
            CTERM_NORMAL_BG_COLOR.get().wrapping_sub(1)
        } else {
            let name = arg.to_vec();
            let name =
                CStr::from_bytes_with_nul(&[name.as_slice(), b"\0"].concat()).map(CStr::to_owned);
            let idx = name.ok().and_then(|name| cterm_color_index(&name));
            let Some(idx) = idx else {
                let key_start = ThinCString::from_cstr(key_start);
                return Err(HighlightError::ColorNotRecognized(key_start));
            };
            let (color, bold) = lookup_color(idx, foreground);
            // Set or reset bold to get the light foreground colours some
            // terminals (e.g. "linux") only have that way.
            if bold == Some(true) {
                with_group(self.id, |entry| {
                    entry.cterm |= HlAttrFlags::BOLD;
                    entry.cterm_bold = true;
                });
            } else if bold == Some(false) {
                with_group(self.id, |entry| entry.cterm -= HlAttrFlags::BOLD);
            }
            color
        };

        // Stored plus one, so that 0 can mean "NONE" (colour -1). The
        // colour is only ever read back as its low 16 bits (`(int16_t)`), so
        // the sum wraps: `ctermbg=2147483647` stores what `ctermbg=65535`
        // does.
        let stored = color.wrapping_add(1);
        if foreground {
            with_group(self.id, |entry| entry.cterm_fg = stored);
            if self.is_normal_group {
                CTERM_NORMAL_FG_COLOR.set(stored);
            }
        } else {
            with_group(self.id, |entry| entry.cterm_bg = stored);
            if self.is_normal_group {
                CTERM_NORMAL_BG_COLOR.set(stored);
                self.guess_background(color);
            }
        }
        Ok(())
    }

    /// A dark `Normal` background means `'background'` should be `dark`; fix
    /// it if the user has not said otherwise.
    fn guess_background(&self, color: c_int) {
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

    /// `guifg=`/`guibg=`/`guisp=`.
    fn set_gui_color(&mut self, key: &[u8], arg: &[u8]) {
        if self.init && group(self.id).set & SG_GUI.cast_signed() != 0 {
            return;
        }
        if !self.init {
            with_group(self.id, |entry| entry.set |= SG_GUI.cast_signed());
        }

        let (color, idx) = if arg == b"NONE" {
            (-1, COLOR_IDX_NONE)
        } else {
            let owned = [arg, b"\0"].concat();
            match CStr::from_bytes_with_nul(&owned) {
                Ok(name) => name_to_color(name),
                // An embedded NUL cannot reach here: the parse stopped at it.
                Err(_) => (-1, COLOR_IDX_NONE),
            }
        };

        let changed = with_group(self.id, |entry| {
            let (old, old_idx) = match key[3] {
                b'F' => (entry.rgb_fg, entry.rgb_fg_idx),
                b'B' => (entry.rgb_bg, entry.rgb_bg_idx),
                _ => (entry.rgb_sp, entry.rgb_sp_idx),
            };
            match key[3] {
                b'F' => (entry.rgb_fg, entry.rgb_fg_idx) = (color, idx),
                b'B' => (entry.rgb_bg, entry.rgb_bg_idx) = (color, idx),
                _ => (entry.rgb_sp, entry.rgb_sp_idx) = (color, idx),
            }
            color != old || idx != old_idx
        });
        self.did_change = changed;

        if self.is_normal_group {
            let entry = group(self.id);
            match key[3] {
                b'F' => NORMAL_FG.set(entry.rgb_fg),
                b'B' => NORMAL_BG.set(entry.rgb_bg),
                _ => NORMAL_SP.set(entry.rgb_sp),
            }
        }
    }
}

/// `atoi`/`strtol`: leading digits, 0 for anything else.
fn parse_int(arg: &[u8]) -> c_int {
    let text = arg
        .iter()
        .position(|b| !b.is_ascii_digit() && *b != b'-' && *b != b'+')
        .map_or(arg, |at| &arg[..at]);
    core::str::from_utf8(text)
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0)
}
