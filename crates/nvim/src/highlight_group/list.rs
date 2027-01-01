//! `:highlight` with no settings to apply: printing what is set.
//!
//! [`highlight_list_one`] prints one group as the `key=value` pairs that
//! would recreate it, [`ListValue`] renders one such value and
//! [`syn_list_header`] does the column arithmetic that keeps the output in
//! line. The `get_highlight_name*` pair is command-line completion.

#![forbid(unsafe_code)]

use crate::charset::skip;
use crate::cmdexpand::defs::Candidate;
use crate::cmdexpand::defs::{Detail, fixed};
use crate::cstr;
use crate::ex_docmd::cmdmod_filters_out;
use crate::narrow::as_index;
use crate::narrow::len_as_int;
use core::ffi::{CStr, c_int};

use crate::charset::vim_strsize_cstr;
use crate::cmdexpand::defs::{Expand, ExpandContext};
use crate::eval::last_set_msg;
use crate::highlight::{HlAttrFlags, hl_get_font};
use crate::input::state::GOT_INT;
use crate::message::state::{MSG_COL, MSG_SILENT};
use crate::message::{msg_advance, msg_clr_eos, msg_display, msg_str_hl};
use crate::option::vars::p_verbose;
use crate::os::time::os_delay;
use crate::ui::state::COLUMNS;
use crate::ui::state::UI_MESSAGES;
use crate::ui::{ui_flush, ui_has};

use hlgroup::command::ATTR_NAMES;

use super::{HLF_D, group, highlight_num_groups};
use crate::message::msg_put_ascii;

/// One value in `:highlight`'s `key=value` output for a group.
#[derive(Debug)]
enum ListValue<'a> {
    /// A set of attribute bits, spelled as the comma-separated names
    /// `cterm=`/`gui=` would take. An empty set prints nothing.
    Attrs(HlAttrFlags),
    /// A colour number plus one, so that 0 means "not set" and prints
    /// nothing. The plus one wraps, so every `int` round-trips (a colour
    /// of `INT_MAX` is stored as `INT_MIN`).
    Number(c_int),
    /// A ready-made string; `None` prints nothing.
    Text(Option<&'a CStr>),
}

impl<'a> ListValue<'a> {
    /// Renders the value, or `None` if this pair is not to be printed. The
    /// buffer is the caller's because the attribute spelling is built there.
    fn render<'b>(&self, buf: &'b mut ValueBuf) -> Option<&'b CStr>
    where
        'a: 'b,
    {
        match *self {
            ListValue::Text(text) => text,
            ListValue::Number(0) => None,
            ListValue::Number(value) => Some(buf.number(value.wrapping_sub(1))),
            ListValue::Attrs(bits) if bits.is_empty() => None,
            ListValue::Attrs(bits) => Some(buf.attrs(bits)),
        }
    }
}

/// Where an attribute list or a number is spelled out. 100 bytes, as
/// upstream: every attribute name and its comma fits twice over.
#[derive(Debug)]
struct ValueBuf {
    bytes: [u8; 100],
    len: usize,
}

impl ValueBuf {
    fn new() -> Self {
        Self {
            bytes: [0; 100],
            len: 0,
        }
    }

    fn finish(&self) -> &CStr {
        CStr::from_bytes_with_nul(&self.bytes[..self.len + 1]).expect("NUL-terminated")
    }

    fn number(&mut self, value: c_int) -> &CStr {
        let text = value.to_string();
        self.len = text.len();
        self.bytes[..self.len].copy_from_slice(text.as_bytes());
        self.bytes[self.len] = 0;
        self.finish()
    }

    /// `xstrlcat`'s truncating append, which is what upstream used here.
    fn push(&mut self, text: &CStr) {
        let text = text.to_bytes();
        let room = (self.bytes.len() - 1 - self.len).min(text.len());
        self.bytes[self.len..self.len + room].copy_from_slice(&text[..room]);
        self.len += room;
        self.bytes[self.len] = 0;
    }

    /// The comma-separated names for the `HL_*` bits in `bits`.
    ///
    /// The underline styles share a field, so one of those only prints when
    /// it is exactly the style set; every other bit is a plain test, and is
    /// cleared as it prints so that `inverse` does not follow `reverse`.
    fn attrs(&mut self, mut bits: HlAttrFlags) -> &CStr {
        self.len = 0;
        self.bytes[0] = 0;
        for &(name, flag) in &ATTR_NAMES {
            if flag.is_empty() {
                break;
            }
            let underline = flag.has(HlAttrFlags::UNDERLINE_MASK);
            let hit = if underline {
                bits.masked(HlAttrFlags::UNDERLINE_MASK) == flag
            } else {
                bits.has(flag)
            };
            if !hit {
                continue;
            }
            if self.len != 0 {
                self.push(c",");
            }
            self.push(name);
            if !underline {
                bits -= flag;
            }
        }
        self.finish()
    }
}

/// Prints one `key=value` pair, if the value is set.
///
/// Answers whether a header has been printed for this group by now, which is
/// threaded through the whole of [`highlight_list_one`].
fn list_arg(id: c_int, didh: bool, value: ListValue, name: &CStr) -> bool {
    if GOT_INT.get() {
        return false;
    }
    let mut buf = ValueBuf::new();
    let Some(text) = value.render(&mut buf) else {
        return didh;
    };

    let width = vim_strsize_cstr(text) + len_as_int(name.count_bytes()) + 1;
    syn_list_header(didh, width, id, false);
    if !GOT_INT.get() {
        if !name.is_empty() {
            msg_str_hl(name, HLF_D, false);
            msg_str_hl(c"=", HLF_D, false);
        }
        msg_display(text, 0, false);
    }
    true
}

/// Prints the group with id `id` the way `:highlight {group}` does.
pub(crate) fn highlight_list_one(id: c_int) {
    let entry = group(id);
    if cmdmod_filters_out(entry.name) {
        return;
    }
    // Don't list a specialized `@a.b` group if its parent is used instead.
    if entry.parent != 0 && entry.cleared {
        return;
    }

    // Each colour the way the group was given it.
    let fg = entry.gui_fg.spelling.text(entry.gui_fg.value);
    let bg = entry.gui_bg.spelling.text(entry.gui_bg.value);
    let sp = entry.gui_sp.spelling.text(entry.gui_sp.value);
    let font = hl_get_font(entry.font);
    let pairs: [(ListValue, &CStr); 9] = [
        (ListValue::Attrs(entry.cterm), c"cterm"),
        (ListValue::Number(entry.cterm_fg), c"ctermfg"),
        (ListValue::Number(entry.cterm_bg), c"ctermbg"),
        (ListValue::Attrs(entry.gui), c"gui"),
        (ListValue::Text(fg.as_deref()), c"guifg"),
        (ListValue::Text(bg.as_deref()), c"guibg"),
        (ListValue::Text(sp.as_deref()), c"guisp"),
        (ListValue::Number(entry.blend.wrapping_add(1)), c"blend"),
        (ListValue::Text(font.as_deref()), c"font"),
    ];

    let mut didh = false;
    for (value, name) in pairs {
        didh = list_arg(id, didh, value, name);
    }

    if entry.link != 0 && !GOT_INT.get() {
        syn_list_header(didh, 0, id, true);
        didh = true;
        msg_str_hl(c"links to", HLF_D, false);
        msg_put_ascii(b' ');
        msg_display(group(entry.link).name, 0, false);
    }

    if !didh {
        list_arg(id, didh, ListValue::Text(Some(c"cleared")), c"");
    }
    if p_verbose() > 0 {
        last_set_msg(entry.origin);
    }
}

/// Starts a line, or a column, for the next thing `:highlight` prints, and
/// prints the group's name and its `xxx` sample if this is the first.
///
/// Answers whether a new line was started, which is what the caller passes
/// back as `did_header` for the rest of the group.
pub(crate) fn syn_list_header(
    did_header: bool,
    outlen: c_int,
    id: c_int,
    force_newline: bool,
) -> bool {
    let mut endcol = 19;
    let mut newline = true;
    let mut name_col = 0;
    let mut adjust = true;

    // SAFETY: main-thread message calls.
    if !did_header {
        if !ui_has(UI_MESSAGES) || MSG_COL.get() > 0 {
            msg_put_ascii(b'\n');
        }
        if GOT_INT.get() {
            return true;
        }
        name_col = msg_display(group(id).name, 0, false);
        MSG_COL.set(name_col);
        endcol = 15;
    } else if (ui_has(UI_MESSAGES) || MSG_SILENT.get() != 0) && !force_newline {
        msg_put_ascii(b' ');
        adjust = false;
    } else if MSG_COL.get() + outlen + 1 >= COLUMNS.get() || force_newline {
        msg_put_ascii(b'\n');
        if GOT_INT.get() {
            return true;
        }
    } else if MSG_COL.get() >= endcol {
        // Wrapping around is like starting a new line.
        newline = false;
    }

    if adjust {
        if MSG_COL.get() >= endcol {
            // Output at least one space.
            endcol = MSG_COL.get() + 1;
        }
        msg_advance(endcol);
    }

    if !did_header {
        if endcol == COLUMNS.get() - 1 && endcol <= name_col {
            msg_put_ascii(b' ');
        }
        msg_str_hl(c"xxx", id, false);
        msg_put_ascii(b' ');
    }

    newline
}

/// The `:highlight Ni...` easter egg: flashes `NI!` at the user.
fn highlight_list() {
    // SAFETY: main-thread message calls.
    for i in (0..10).rev() {
        highlight_list_two(i, HLF_D);
    }
    for _ in 0..40 {
        highlight_list_two(99, 0);
    }
}

/// One frame of it: a slice of `"N \x08I \x08!  \x08"` chosen by `cnt`, which
/// is either 0..9 (the first frame) or 99 (the last).
fn highlight_list_two(cnt: c_int, id: c_int) {
    const FRAMES: &[u8] = b"N \x08I \x08!  \x08\0";
    // The index is 0 or 9, both inside.
    let at = as_index(cnt / 11);
    msg_str_hl(cstr::in_bytes(&FRAMES[at..]), id, false);
    msg_clr_eos();
    ui_flush();
    // TODO(justinmk): is this delay needed? ":hi" seems to work without it.
    os_delay(
        if cnt == 99 {
            40
        } else {
            u64::from(cnt.unsigned_abs()) * 50
        },
        false,
    );
}

/// The words a highlight group completion offers besides the groups.
#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct HighlightWords {
    /// `none`, for `:echohl` and `:match`.
    pub(crate) none: bool,
    /// `default`, for `:highlight`.
    pub(crate) default: bool,
    /// `link` and `clear`, for `:highlight`.
    pub(crate) link: bool,
}

/// Completion for `:highlight`: group names, plus the subcommand words that
/// could still be typed at this position. The argument starts at `arg` in
/// the completion's line.
pub(crate) fn set_context_in_highlight_cmd(expand: &mut Expand, arg: usize) {
    // Default: expand group names.
    expand.context = ExpandContext::Highlight;
    expand.pattern = arg;
    expand.detail = Detail::Highlight(HighlightWords {
        default: true,
        link: true,
        ..HighlightWords::default()
    });

    let line = expand.line_cstr().to_bytes().to_vec();
    let at = |i: usize| line.get(i).copied().unwrap_or(0);
    let skipwhite = |i: usize| i + skip::white(line.get(i..).unwrap_or_default());
    let skiptowhite = |i: usize| i + skip::to_white(line.get(i..).unwrap_or_default());

    if at(arg) == 0 {
        return;
    }

    // (Part of) a subcommand already typed.
    let mut arg = arg;
    let mut p = skiptowhite(arg);
    if at(p) == 0 {
        return;
    }

    // Past "default" or the group name.
    expand.detail = Detail::Highlight(HighlightWords {
        link: true,
        ..HighlightWords::default()
    });
    if b"default".starts_with(&line[arg..p]) {
        arg = skipwhite(p);
        expand.pattern = arg;
        p = skiptowhite(arg);
    }
    if at(p) == 0 {
        return;
    }

    // Past the group name.
    expand.detail = Detail::None;
    if at(arg + 1) == b'i' && at(arg) == b'N' {
        highlight_list();
    }
    if b"link".starts_with(&line[arg..p]) || b"clear".starts_with(&line[arg..p]) {
        expand.pattern = skipwhite(p);
        p = skiptowhite(expand.pattern);
        if at(p) != 0 {
            // Past the first group name.
            expand.pattern = skipwhite(p);
            p = skiptowhite(expand.pattern);
        }
    }
    if at(p) != 0 {
        // Past the group name(s).
        expand.context = ExpandContext::Nothing;
    }
}

/// The highlight groups that are not cleared, then whichever of `none`,
/// `default`, `link` and `clear` the command takes here.
pub(crate) fn get_highlight_name(expand: &Expand) -> Vec<Candidate> {
    let words = match expand.detail {
        Detail::Highlight(words) => words,
        _ => HighlightWords::default(),
    };
    let mut names: Vec<Candidate> = (1..=highlight_num_groups())
        .map(group)
        .filter(|group| !group.cleared)
        .map(|group| Candidate::Borrowed(group.name))
        .collect();
    if words.none {
        names.push(Candidate::Borrowed(c"none"));
    }
    if words.default {
        names.push(Candidate::Borrowed(c"default"));
    }
    if words.link {
        names.extend(fixed(&[c"link", c"clear"]));
    }
    names
}

/// The name of the highlight group with id `id`, or `None` when there is none.
pub(crate) fn highlight_name(id: c_int) -> Option<&'static CStr> {
    (1..=highlight_num_groups())
        .contains(&id)
        .then(|| group(id).name)
}
