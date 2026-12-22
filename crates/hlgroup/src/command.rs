//! The `:highlight` command's language.
//!
//! [`parse`] reads `:hi [default] {group} key=value ...` and its `clear` and
//! `link` forms into a [`Command`]. A definition's pairs come one at a time
//! from [`Keys`], because a refused pair stops the command and what the pairs
//! before it stored stays; [`Group::apply`] stores one. Each key family has
//! its own rules about what `default` and `init` mean for an already-given
//! value: `init` marks the compiled-in defaults and colour-scheme reloads,
//! which never overwrite what the user gave.

#![forbid(unsafe_code)]

use core::ffi::CStr;

use attrtable::color::Spelling;
use attrtable::palette;
use cells::{HlAttrFlags, RgbValue};

use crate::error::{KeyError, LinkError};
use crate::group::{Group, GuiColor, Origin};
use crate::table::Groups;

/// The names `term=`/`cterm=`/`gui=` accept, and the attribute bit each one
/// means. `reverse` and `inverse` are the same bit; `NONE` is no bits.
pub static ATTR_NAMES: [(&CStr, HlAttrFlags); 18] = [
    (c"bold", HlAttrFlags::BOLD),
    (c"standout", HlAttrFlags::STANDOUT),
    (c"underline", HlAttrFlags::UNDERLINE),
    (c"undercurl", HlAttrFlags::UNDERCURL),
    (c"underdouble", HlAttrFlags::UNDERDOUBLE),
    (c"underdotted", HlAttrFlags::UNDERDOTTED),
    (c"underdashed", HlAttrFlags::UNDERDASHED),
    (c"italic", HlAttrFlags::ITALIC),
    (c"reverse", HlAttrFlags::INVERSE),
    (c"inverse", HlAttrFlags::INVERSE),
    (c"strikethrough", HlAttrFlags::STRIKETHROUGH),
    (c"altfont", HlAttrFlags::ALTFONT),
    (c"dim", HlAttrFlags::DIM),
    (c"blink", HlAttrFlags::BLINK),
    (c"conceal", HlAttrFlags::CONCEALED),
    (c"overline", HlAttrFlags::OVERLINE),
    (c"nocombine", HlAttrFlags::NOCOMBINE),
    (c"NONE", HlAttrFlags::NONE),
];

/// One `:highlight` command.
#[derive(Debug)]
pub enum Command<'a> {
    /// `:highlight`: list every group.
    ListAll,
    /// `:highlight {group}`: list one.
    List(&'a [u8]),
    /// `:highlight [default] link {from} {to}`.
    Link {
        /// `default` was given.
        default: bool,
        /// The group that links.
        from: &'a [u8],
        /// The group it links to; `NONE` for no link.
        to: &'a [u8],
    },
    /// `:highlight clear`: back to the compiled-in defaults.
    ClearAll,
    /// `:highlight [default] [clear] {group} key=value ...`.
    Define {
        /// `default` was given: only a group without settings takes these.
        default: bool,
        /// `clear` was given: the group is cleared and the pairs ignored.
        clear: bool,
        /// The group.
        name: &'a [u8],
        /// Its pairs.
        keys: Keys<'a>,
    },
}

/// The text of a command being read.
#[derive(Clone, Debug)]
struct Line<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Line<'a> {
    fn peek(&self) -> u8 {
        self.bytes.get(self.at).copied().unwrap_or(0)
    }

    /// Whether the command ends here, as an Ex command does: at the end of
    /// the line, a `|`, a `"` or a newline.
    fn at_end(&self) -> bool {
        matches!(self.peek(), 0 | b'|' | b'"' | b'\n')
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

/// Reads one `:highlight` command's argument, `text`.
///
/// Without `init` an empty argument lists every group; with it (the
/// compiled-in defaults), it reads as the words it is not, as upstream's.
pub fn parse(text: &[u8], init: bool) -> Result<Command<'_>, LinkError> {
    let mut line = Line { bytes: text, at: 0 };
    if !init && line.at_end() {
        return Ok(Command::ListAll);
    }

    let mut name = line.word_then_space();
    let default = b"default".starts_with(name);
    if default {
        name = line.word_then_space();
    }
    // An else-if chain, not two tests: the empty word left by a bare
    // `:hi default` is a prefix of both, and upstream calls it `clear`.
    let clear = b"clear".starts_with(name);
    let link = !clear && b"link".starts_with(name);

    if !clear && !link && line.at_end() {
        return Ok(Command::List(name));
    }

    if link {
        let from_at = line.at;
        let from = line.word_then_space();
        let to = line.word_then_space();
        if from.is_empty() || to.is_empty() {
            return Err(LinkError::NotEnoughArguments { from: from_at });
        }
        if !line.at_end() {
            return Err(LinkError::TooManyArguments { from: from_at });
        }
        return Ok(Command::Link { default, from, to });
    }

    if clear {
        name = line.word_then_space();
        if name.is_empty() {
            return Ok(Command::ClearAll);
        }
    }

    Ok(Command::Define {
        default,
        clear,
        name,
        keys: Keys { line, done: false },
    })
}

/// Which attribute list a `term=`/`cterm=`/`gui=` pair sets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AttrTarget {
    /// `term=`: accepted and ignored.
    Term,
    /// `cterm=`.
    Cterm,
    /// `gui=`.
    Gui,
}

/// A `ctermfg=`/`ctermbg=` value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CtermValue<'a> {
    /// A colour number.
    Number(i32),
    /// `fg`: `Normal`'s foreground.
    Fg,
    /// `bg`: `Normal`'s background.
    Bg,
    /// One of the sixteen colour names, or not a colour at all.
    Name(&'a [u8]),
}

/// Which of a group's RGB colours a pair sets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Which {
    /// `guifg=`.
    Fg,
    /// `guibg=`.
    Bg,
    /// `guisp=`: the colour of undercurls and the like.
    Sp,
}

/// One `key=value` pair.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key<'a> {
    /// `NONE`, which clears the group.
    None,
    /// `term=`/`cterm=`/`gui=`.
    Attrs {
        /// Which list.
        target: AttrTarget,
        /// The attributes it names.
        flags: HlAttrFlags,
    },
    /// `ctermfg=`/`ctermbg=`.
    Cterm {
        /// The foreground.
        fg: bool,
        /// The colour.
        value: CtermValue<'a>,
    },
    /// `guifg=`/`guibg=`/`guisp=`; `None` for `NONE`.
    Gui {
        /// Which colour.
        which: Which,
        /// Its name, or `#rrggbb`.
        name: Option<&'a [u8]>,
    },
    /// `font=`; `None` for `NONE`.
    Font(Option<&'a [u8]>),
    /// `blend=`; -1 for `NONE`.
    Blend(i32),
    /// `start=`/`stop=`: raw terminal codes, which are ignored.
    Ignored,
}

/// A definition's pairs, one at a time, with the offset each key starts at.
/// The first refusal ends them.
#[derive(Clone, Debug)]
pub struct Keys<'a> {
    line: Line<'a>,
    done: bool,
}

impl<'a> Iterator for Keys<'a> {
    type Item = Result<(usize, Key<'a>), KeyError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done || self.line.at_end() {
            return None;
        }
        let key = self.read();
        self.done = key.is_err();
        Some(key)
    }
}

impl<'a> Keys<'a> {
    /// The pair at the cursor, and the cursor past it.
    fn read(&mut self) -> Result<(usize, Key<'a>), KeyError> {
        let line = &mut self.line;
        let key_at = line.at;
        if line.peek() == b'=' {
            return Err(KeyError::UnexpectedEqualSign { key: key_at });
        }

        // Isolate the key: "term", "ctermfg", "guibg", ...
        while !matches!(line.peek(), 0 | b' ' | b'\t' | b'=') {
            line.at += 1;
        }
        let key = line.bytes[key_at..line.at].to_ascii_uppercase();
        if key.len() > 63 {
            return Err(KeyError::TooLong);
        }
        line.skip_white();

        if key == b"NONE" {
            return Ok((key_at, Key::None));
        }

        if line.peek() != b'=' {
            return Err(KeyError::MissingEqualSign { key: key_at });
        }
        line.at += 1;
        line.skip_white();

        // Isolate the argument, which may be 'quoted'.
        let quoted = line.peek() == b'\'';
        let arg_at = line.at + usize::from(quoted);
        let end = if quoted {
            match line.bytes[arg_at..].iter().position(|&b| b == b'\'') {
                Some(at) => arg_at + at,
                None => return Err(KeyError::InvalidArgument { key: key_at }),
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
            return Err(KeyError::MissingArgument { key: key_at });
        }
        if end - arg_at > 511 {
            return Err(KeyError::TooLong);
        }
        let arg = &line.bytes[arg_at..end];
        if quoted {
            line.at += 1;
        }
        let parsed = pair(key_at, &key, arg, arg_at..end)?;
        line.skip_white();
        Ok((key_at, parsed))
    }
}

/// What `key=arg` says.
fn pair<'a>(
    key_at: usize,
    key: &[u8],
    arg: &'a [u8],
    arg_span: core::ops::Range<usize>,
) -> Result<Key<'a>, KeyError> {
    let none = |arg: &'a [u8]| (arg != b"NONE").then_some(arg);
    Ok(match key {
        b"TERM" | b"CTERM" | b"GUI" => Key::Attrs {
            target: match key[0] {
                b'T' => AttrTarget::Term,
                b'C' => AttrTarget::Cterm,
                _ => AttrTarget::Gui,
            },
            flags: attr_list(arg).ok_or(KeyError::IllegalValue { value: arg_span })?,
        },
        b"CTERMFG" | b"CTERMBG" => Key::Cterm {
            fg: key[5] == b'F',
            value: if arg.first().is_some_and(u8::is_ascii_digit) {
                CtermValue::Number(parse_int(arg))
            } else if arg.eq_ignore_ascii_case(b"fg") {
                CtermValue::Fg
            } else if arg.eq_ignore_ascii_case(b"bg") {
                CtermValue::Bg
            } else {
                CtermValue::Name(arg)
            },
        },
        b"GUIFG" | b"GUIBG" | b"GUISP" => Key::Gui {
            which: match key[3] {
                b'F' => Which::Fg,
                b'B' => Which::Bg,
                _ => Which::Sp,
            },
            name: none(arg),
        },
        b"FONT" => Key::Font(none(arg)),
        b"START" | b"STOP" => Key::Ignored,
        b"BLEND" => Key::Blend(none(arg).map_or(-1, parse_int)),
        _ => return Err(KeyError::IllegalKey { key: key_at }),
    })
}

/// A comma-separated list of attribute names, or `None` if one is not.
fn attr_list(arg: &[u8]) -> Option<HlAttrFlags> {
    let mut attr = HlAttrFlags::NONE;
    let mut off = 0;
    while off < arg.len() {
        // Reverse order, as upstream: the longer names have to be tried
        // first, since `underdouble` starts with `under`.
        let &(name, flag) = ATTR_NAMES.iter().rev().find(|(name, _)| {
            let name = name.to_bytes();
            arg[off..].len() >= name.len() && arg[off..off + name.len()].eq_ignore_ascii_case(name)
        })?;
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
    Some(attr)
}

/// `atoi`/`strtol`: leading digits, 0 for anything else.
fn parse_int(arg: &[u8]) -> i32 {
    let text = arg
        .iter()
        .position(|b| !b.is_ascii_digit() && *b != b'-' && *b != b'+')
        .map_or(arg, |at| &arg[..at]);
    core::str::from_utf8(text)
        .ok()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0)
}

/// What a pair needs from the editor to be stored. None of these may reach
/// the group table: [`Group::apply`] asks them while it holds a group.
pub trait Resolve {
    /// `Normal`'s terminal colour, `fg` or `bg`, plus one; 0 for none.
    fn normal_cterm(&self, fg: bool) -> i32;
    /// How many colours the terminal has.
    fn terminal_colors(&self) -> i32;
    /// The RGB colour `name` means, and how that spells it.
    fn gui_color(&self, name: &[u8]) -> Option<(RgbValue, Spelling)>;
    /// The editor's index for the font `name`.
    fn font(&self, name: &[u8]) -> i32;
}

/// What storing a pair did, beyond the group, that the editor may have to
/// follow: `Normal`'s colours are the screen's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Effect {
    /// `NONE`: the group was cleared, or would have been but for `init`.
    /// The group is not [`Group::settle`]d after it.
    Cleared,
    /// Stored, or skipped for `init`.
    Stored,
    /// A terminal colour was stored.
    Cterm {
        /// The foreground.
        fg: bool,
        /// What the group holds: the colour plus one.
        stored: i32,
        /// The colour, -1 for none.
        color: i32,
    },
    /// An RGB colour was stored.
    Gui {
        /// Which.
        which: Which,
        /// Whether it differs from what was there.
        changed: bool,
    },
}

/// How `:highlight link` treats what is already there.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct LinkFlags {
    /// `default`: also the group's default link, and only if it has no
    /// settings.
    pub default: bool,
    /// `!`: over settings of the group's own.
    pub force: bool,
    /// The compiled-in defaults: nothing given explicitly is overwritten.
    pub init: bool,
}

/// What [`Groups::link`] did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Linked {
    /// Nothing changed.
    Unchanged,
    /// The group has settings of its own, and they win.
    Refused,
    /// The link was made.
    Changed,
}

impl<O: Origin> Group<O> {
    /// Stores the pair `key`, whose key starts at `key_at`. A refusal may
    /// come after part of the pair is stored, as upstream's did.
    pub fn apply(
        &mut self,
        key_at: usize,
        key: Key<'_>,
        init: bool,
        env: &impl Resolve,
    ) -> Result<Effect, KeyError> {
        match key {
            Key::None => {
                if !init || !self.given.any() {
                    if !init {
                        self.given.cterm = true;
                        self.given.gui = true;
                    }
                    self.clear();
                }
                return Ok(Effect::Cleared);
            }
            Key::Attrs { target, flags } => match target {
                AttrTarget::Term => {}
                AttrTarget::Cterm if !init || !self.given.cterm => {
                    self.given.cterm |= !init;
                    self.cterm = flags;
                    self.cterm_bold = false;
                }
                AttrTarget::Gui if !init || !self.given.gui => {
                    self.given.gui |= !init;
                    self.gui = flags;
                }
                AttrTarget::Cterm | AttrTarget::Gui => {}
            },
            Key::Cterm { fg, value } => {
                if init && self.given.cterm {
                    return Ok(Effect::Stored);
                }
                return self.set_cterm(key_at, fg, value, init, env);
            }
            Key::Gui { which, name } => {
                if init && self.given.gui {
                    return Ok(Effect::Stored);
                }
                self.given.gui |= !init;
                let found = name.and_then(|name| env.gui_color(name));
                let (value, spelling) = found.unwrap_or((-1, Spelling::Unset));
                let new = GuiColor { value, spelling };
                let slot = match which {
                    Which::Fg => &mut self.gui_fg,
                    Which::Bg => &mut self.gui_bg,
                    Which::Sp => &mut self.gui_sp,
                };
                let changed = *slot != new;
                *slot = new;
                return Ok(Effect::Gui { which, changed });
            }
            // Upstream's chain tests the init guard in the key's own
            // condition, so a default `font=` for a group already given
            // `gui=` falls through to "Illegal argument".
            Key::Font(_) if init && self.given.gui => {
                return Err(KeyError::IllegalKey { key: key_at });
            }
            Key::Font(name) => {
                self.font = name.map_or(-1, |name| env.font(name));
                self.given.gui |= !init;
            }
            Key::Blend(blend) => self.blend = blend,
            Key::Ignored => {}
        }
        Ok(Effect::Stored)
    }

    /// `ctermfg=`/`ctermbg=`, past the `init` guard.
    fn set_cterm(
        &mut self,
        key_at: usize,
        fg: bool,
        value: CtermValue<'_>,
        init: bool,
        env: &impl Resolve,
    ) -> Result<Effect, KeyError> {
        self.given.cterm |= !init;
        // Setting the foreground colour undoes a "bold" that was only
        // there to reach a light colour.
        if fg && self.cterm_bold {
            self.cterm -= HlAttrFlags::BOLD;
            self.cterm_bold = false;
        }

        let color = match value {
            CtermValue::Number(number) => number,
            CtermValue::Fg => match env.normal_cterm(true) {
                0 => return Err(KeyError::FgUnknown),
                stored => stored.wrapping_sub(1),
            },
            CtermValue::Bg => match env.normal_cterm(false) {
                stored if stored <= 0 => return Err(KeyError::BgUnknown),
                stored => stored.wrapping_sub(1),
            },
            CtermValue::Name(name) => {
                let Some(color) =
                    palette::Name::find(name).map(|name| name.color(env.terminal_colors()))
                else {
                    return Err(KeyError::ColorNotRecognized { key: key_at });
                };
                // Set or reset bold to get the light foreground colours some
                // terminals (e.g. "linux") only have that way.
                match color
                    .as_ref()
                    .and_then(|color| color.is_bold)
                    .filter(|_| fg)
                {
                    Some(true) => {
                        self.cterm |= HlAttrFlags::BOLD;
                        self.cterm_bold = true;
                    }
                    Some(false) => self.cterm -= HlAttrFlags::BOLD,
                    None => {}
                }
                color.map_or(-1, |color| color.number)
            }
        };

        // Stored plus one, so that 0 can mean "NONE" (colour -1). The
        // colour is only ever read back as its low 16 bits, so the sum
        // wraps: `ctermbg=2147483647` stores what `ctermbg=65535` does.
        let stored = color.wrapping_add(1);
        if fg {
            self.cterm_fg = stored;
        } else {
            self.cterm_bg = stored;
        }
        Ok(Effect::Cterm { fg, stored, color })
    }

    /// After a pair other than `NONE` is stored: the group has settings now,
    /// and highlighting given to a group unlinks it.
    pub fn settle(&mut self, init: bool) {
        self.cleared = false;
        if !init || !self.given.link {
            self.link = 0;
        }
    }
}

impl<O: Origin> Groups<O> {
    /// Links group `from` to `to` (0 for no link), as set from `origin`.
    pub fn link(&mut self, from: i32, to: i32, how: LinkFlags, origin: O) -> Linked {
        let has_settings = self.group(from).has_settings(how.default);
        let entry = self.group_mut(from);
        if how.default && (how.force || entry.deflink == 0) {
            entry.deflink = to;
            entry.deflink_origin = origin;
        }
        if how.init && entry.given.any() {
            return Linked::Unchanged;
        }
        if to > 0 && !how.force && !how.init && has_settings {
            return Linked::Refused;
        }
        if entry.link == to && entry.origin.same_script(&origin) && !entry.cleared {
            return Linked::Unchanged;
        }
        entry.given.link |= !how.init;
        entry.link = to;
        entry.origin = origin;
        entry.cleared = false;
        Linked::Changed
    }
}
